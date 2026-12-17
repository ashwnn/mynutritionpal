//! OAuth 2.1 authorization server for remote MCP clients: authorization code
//! with PKCE (S256), dynamic client registration (RFC 7591), authorization
//! server metadata (RFC 8414), protected resource metadata (RFC 9728),
//! resource indicators (RFC 8707), refresh-token rotation and revocation (RFC 7009).

use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::{Duration as StdDuration, Instant},
};

use axum::{
    Form, Json, Router,
    extract::{Query, State},
    http::{HeaderMap, StatusCode, header},
    response::{Html, IntoResponse, Redirect, Response},
    routing::{get, post},
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use chrono::{Duration, Utc};
use serde::Deserialize;
use serde_json::json;
use sha2::{Digest, Sha256};

use super::{
    ACCESS_PREFIX, REFRESH_PREFIX, TokenRow, hash_secret, insert_token, new_secret,
    scopes::{Actor, DEFAULT_ASSISTANT_SCOPES, Scope, ScopeSet},
    verify_owner_password,
};
use crate::{Ledger, branding, error::Result, service::audit};

const ACCESS_TTL_SECS: i64 = 3600;
const REFRESH_TTL_DAYS: i64 = 90;
const CODE_TTL_SECS: i64 = 300;
const MAX_CLIENTS: i64 = 200;

/// OAuth and discovery routes, mounted at the server root.
pub fn router() -> Router<Arc<Ledger>> {
    Router::new()
        .route(
            "/.well-known/oauth-protected-resource",
            get(protected_resource),
        )
        .route(
            "/.well-known/oauth-protected-resource/{*path}",
            get(protected_resource),
        )
        .route(
            "/.well-known/oauth-authorization-server",
            get(authorization_server),
        )
        .route(
            "/.well-known/oauth-authorization-server/{*path}",
            get(authorization_server),
        )
        .route(
            "/.well-known/openid-configuration",
            get(authorization_server),
        )
        .route("/oauth/register", post(register))
        .route(
            "/oauth/authorize",
            get(authorize_page).post(authorize_submit),
        )
        .route("/oauth/token", post(token))
        .route("/oauth/revoke", post(revoke))
}

/// `WWW-Authenticate` value pointing clients at the resource metadata.
pub fn www_authenticate(ledger: &Ledger) -> String {
    format!(
        "Bearer resource_metadata=\"{}/.well-known/oauth-protected-resource/mcp\", scope=\"{}\"",
        ledger.config().base_url(),
        DEFAULT_ASSISTANT_SCOPES
    )
}

fn scopes_supported() -> Vec<&'static str> {
    let mut s: Vec<&str> = Scope::ALL.iter().map(|s| s.as_str()).collect();
    s.extend(["read", "write"]);
    s
}

async fn protected_resource(State(ledger): State<Arc<Ledger>>) -> impl IntoResponse {
    let base = ledger.config().base_url();
    Json(json!({
        "resource": ledger.config().mcp_resource(),
        "authorization_servers": [base],
        "scopes_supported": scopes_supported(),
        "bearer_methods_supported": ["header"],
        "resource_name": "MyNutritionPal",
        "resource_documentation": "https://github.com/ashwnn/mynutritionpal",
    }))
}

async fn authorization_server(State(ledger): State<Arc<Ledger>>) -> impl IntoResponse {
    let base = ledger.config().base_url();
    Json(json!({
        "issuer": base,
        "authorization_endpoint": format!("{base}/oauth/authorize"),
        "token_endpoint": format!("{base}/oauth/token"),
        "registration_endpoint": format!("{base}/oauth/register"),
        "revocation_endpoint": format!("{base}/oauth/revoke"),
        "response_types_supported": ["code"],
        "response_modes_supported": ["query"],
        "grant_types_supported": ["authorization_code", "refresh_token"],
        "code_challenge_methods_supported": ["S256"],
        "token_endpoint_auth_methods_supported": ["none"],
        "revocation_endpoint_auth_methods_supported": ["none"],
        "scopes_supported": scopes_supported(),
        "authorization_response_iss_parameter_supported": true,
    }))
}

fn oauth_error(status: StatusCode, error: &str, description: &str) -> Response {
    (
        status,
        [(header::CACHE_CONTROL, "no-store")],
        Json(json!({ "error": error, "error_description": description })),
    )
        .into_response()
}

fn internal(e: impl std::fmt::Debug) -> Response {
    tracing::error!(error = ?e, "oauth internal error");
    oauth_error(
        StatusCode::INTERNAL_SERVER_ERROR,
        "server_error",
        "internal error",
    )
}

/// Redirect URIs must be HTTPS, loopback HTTP, or a private-use scheme (native apps).
fn valid_redirect_uri(raw: &str) -> bool {
    let Ok(url) = url::Url::parse(raw) else {
        return false;
    };
    if url.fragment().is_some() {
        return false;
    }
    match url.scheme() {
        "https" => url.host_str().is_some(),
        "http" => matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]")),
        "javascript" | "data" | "file" | "vbscript" | "about" | "blob" | "ftp" | "ws" | "wss" => {
            false
        }
        scheme => scheme.contains('.') || scheme.len() > 2,
    }
}

/// Loopback redirect URIs may use any port (RFC 8252 §7.3).
fn redirect_matches(registered: &str, requested: &str) -> bool {
    if registered == requested {
        return true;
    }
    match (url::Url::parse(registered), url::Url::parse(requested)) {
        (Ok(mut a), Ok(mut b))
            if a.scheme() == "http"
                && matches!(a.host_str(), Some("localhost" | "127.0.0.1" | "[::1]")) =>
        {
            let _ = a.set_port(None);
            let _ = b.set_port(None);
            a == b
        }
        _ => false,
    }
}

#[derive(Deserialize)]
struct Registration {
    #[serde(default)]
    client_name: Option<String>,
    #[serde(default)]
    redirect_uris: Vec<String>,
    #[serde(default)]
    grant_types: Option<Vec<String>>,
    #[serde(default)]
    response_types: Option<Vec<String>>,
    #[serde(default)]
    token_endpoint_auth_method: Option<String>,
    #[serde(default)]
    scope: Option<String>,
}

async fn register(State(ledger): State<Arc<Ledger>>, body: axum::body::Bytes) -> Response {
    let Ok(reg) = serde_json::from_slice::<Registration>(&body) else {
        return oauth_error(
            StatusCode::BAD_REQUEST,
            "invalid_client_metadata",
            "body must be JSON client metadata",
        );
    };
    if reg.redirect_uris.is_empty()
        || reg.redirect_uris.len() > 10
        || !reg
            .redirect_uris
            .iter()
            .all(|u| u.len() <= 2000 && valid_redirect_uri(u))
    {
        return oauth_error(
            StatusCode::BAD_REQUEST,
            "invalid_redirect_uri",
            "redirect_uris must be 1–10 HTTPS, loopback HTTP or private-use scheme URIs",
        );
    }
    if let Some(m) = &reg.token_endpoint_auth_method
        && m != "none"
    {
        return oauth_error(
            StatusCode::BAD_REQUEST,
            "invalid_client_metadata",
            "only public clients (token_endpoint_auth_method=none) are supported",
        );
    }
    if reg.grant_types.as_ref().is_some_and(|g| {
        g.iter()
            .any(|g| g != "authorization_code" && g != "refresh_token")
    }) {
        return oauth_error(
            StatusCode::BAD_REQUEST,
            "invalid_client_metadata",
            "unsupported grant type",
        );
    }
    if reg
        .response_types
        .as_ref()
        .is_some_and(|r| r.iter().any(|r| r != "code"))
    {
        return oauth_error(
            StatusCode::BAD_REQUEST,
            "invalid_client_metadata",
            "only response_type=code is supported",
        );
    }
    let count: i64 =
        match sqlx::query_scalar("SELECT COUNT(*) FROM oauth_clients WHERE revoked_at IS NULL")
            .fetch_one(ledger.pool())
            .await
        {
            Ok(c) => c,
            Err(e) => return internal(e),
        };
    if count >= MAX_CLIENTS {
        return oauth_error(
            StatusCode::BAD_REQUEST,
            "invalid_client_metadata",
            "too many registered clients; revoke unused clients first",
        );
    }
    let name = reg
        .client_name
        .map(|n| crate::providers::untrusted(&n, 100))
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| "Unnamed MCP client".into());
    let client_id = format!(
        "nlc_{}",
        URL_SAFE_NO_PAD.encode(match super::random_bytes::<18>() {
            Ok(b) => b,
            Err(e) => return internal(e),
        })
    );
    let now = crate::now();
    let uris = serde_json::to_string(&reg.redirect_uris).unwrap_or_default();
    let mut tx = match ledger.pool().begin().await {
        Ok(t) => t,
        Err(e) => return internal(e),
    };
    let insert = sqlx::query("INSERT INTO oauth_clients (client_id, client_name, redirect_uris, created_at) VALUES (?, ?, ?, ?)")
        .bind(&client_id)
        .bind(&name)
        .bind(&uris)
        .bind(&now)
        .execute(&mut *tx)
        .await;
    if let Err(e) = insert {
        return internal(e);
    }
    let system = Actor::system("oauth");
    if let Err(e) = audit(
        &mut tx,
        &system,
        "register",
        "oauth_client",
        Some(&client_id),
        json!({ "client_name": name, "redirect_uris": reg.redirect_uris }),
    )
    .await
    {
        return internal(e);
    }
    if let Err(e) = tx.commit().await {
        return internal(e);
    }
    (
        StatusCode::CREATED,
        [(header::CACHE_CONTROL, "no-store")],
        Json(json!({
            "client_id": client_id,
            "client_id_issued_at": Utc::now().timestamp(),
            "client_name": name,
            "redirect_uris": reg.redirect_uris,
            "grant_types": ["authorization_code", "refresh_token"],
            "response_types": ["code"],
            "token_endpoint_auth_method": "none",
            "scope": reg.scope.unwrap_or_else(|| DEFAULT_ASSISTANT_SCOPES.into()),
        })),
    )
        .into_response()
}

#[derive(Debug, Clone, Deserialize)]
struct AuthorizeParams {
    #[serde(default)]
    response_type: String,
    #[serde(default)]
    client_id: String,
    #[serde(default)]
    redirect_uri: Option<String>,
    #[serde(default)]
    code_challenge: String,
    #[serde(default)]
    code_challenge_method: Option<String>,
    #[serde(default)]
    scope: Option<String>,
    #[serde(default)]
    state: Option<String>,
    #[serde(default)]
    resource: Option<String>,
}

struct ValidRequest {
    client_name: String,
    redirect_uri: String,
    offered_scopes: ScopeSet,
}

fn error_page(issuer: &str, message: &str) -> Response {
    (
        StatusCode::BAD_REQUEST,
        Html(page(
            issuer,
            "Authorization failed",
            &format!("<p class=\"error\">{}</p>", escape(message)),
        )),
    )
        .into_response()
}

fn redirect_error(
    redirect_uri: &str,
    error: &str,
    description: &str,
    state: Option<&str>,
    issuer: &str,
) -> Response {
    let mut url = match url::Url::parse(redirect_uri) {
        Ok(u) => u,
        Err(_) => return error_page(issuer, description),
    };
    {
        let mut q = url.query_pairs_mut();
        q.append_pair("error", error)
            .append_pair("error_description", description)
            .append_pair("iss", issuer);
        if let Some(s) = state {
            q.append_pair("state", s);
        }
    }
    Redirect::to(url.as_str()).into_response()
}

fn resource_ok(ledger: &Ledger, resource: Option<&str>) -> bool {
    let base = ledger.config().base_url();
    resource.is_none_or(|r| {
        let r = r.trim_end_matches('/');
        r == base || r == ledger.config().mcp_resource() || r == format!("{base}/api/v1")
    })
}

/// Validates an authorization request. `Err(Ok(resp))` errors are redirected to the client;
/// `Err(Err(resp))` errors are shown locally because the redirect URI cannot be trusted.
async fn validate(
    ledger: &Ledger,
    p: &AuthorizeParams,
) -> std::result::Result<ValidRequest, Response> {
    let issuer = ledger.config().base_url();
    let row: Option<(String, String, Option<String>)> = sqlx::query_as(
        "SELECT client_name, redirect_uris, revoked_at FROM oauth_clients WHERE client_id = ?",
    )
    .bind(&p.client_id)
    .fetch_optional(ledger.pool())
    .await
    .map_err(internal)?;
    let Some((client_name, uris, revoked)) = row else {
        return Err(error_page(
            issuer,
            "Unknown client. The application must register before requesting access.",
        ));
    };
    if revoked.is_some() {
        return Err(error_page(issuer, "This client's access has been revoked."));
    }
    let registered: Vec<String> = serde_json::from_str(&uris).unwrap_or_default();
    let redirect_uri = match &p.redirect_uri {
        Some(r) if registered.iter().any(|reg| redirect_matches(reg, r)) => r.clone(),
        Some(_) => {
            return Err(error_page(
                issuer,
                "The redirect URI does not match the client's registration.",
            ));
        }
        None if registered.len() == 1 => registered[0].clone(),
        None => return Err(error_page(issuer, "redirect_uri is required.")),
    };
    let state = p.state.as_deref();
    if p.response_type != "code" {
        return Err(redirect_error(
            &redirect_uri,
            "unsupported_response_type",
            "only response_type=code is supported",
            state,
            issuer,
        ));
    }
    if p.code_challenge.len() < 43
        || p.code_challenge.len() > 128
        || p.code_challenge_method.as_deref() != Some("S256")
    {
        return Err(redirect_error(
            &redirect_uri,
            "invalid_request",
            "PKCE with code_challenge_method=S256 is required",
            state,
            issuer,
        ));
    }
    if !resource_ok(ledger, p.resource.as_deref()) {
        return Err(redirect_error(
            &redirect_uri,
            "invalid_target",
            "unknown resource",
            state,
            issuer,
        ));
    }
    let mut offered_scopes = match ScopeSet::parse(
        p.scope
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(DEFAULT_ASSISTANT_SCOPES),
    ) {
        Ok(s) if !s.is_empty() => s,
        _ => {
            return Err(redirect_error(
                &redirect_uri,
                "invalid_scope",
                "unknown scope requested",
                state,
                issuer,
            ));
        }
    };
    offered_scopes.set(Scope::Delete, true);
    Ok(ValidRequest {
        client_name,
        redirect_uri,
        offered_scopes,
    })
}

fn escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

fn page(issuer: &str, title: &str, body: &str) -> String {
    let logo = branding::LOGO_PATH;
    let image_url = escape(&format!("{issuer}{logo}"));
    let description = escape(branding::DESCRIPTION);
    let blue = "#0C69E6";
    let emerald = "#10B47B";
    format!(
        r#"<!doctype html><html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1">
<link rel="icon" type="image/png" href="{logo}">
<meta name="theme-color" content="{blue}">
<meta name="description" content="{description}">
<meta property="og:title" content="MyNutritionPal">
<meta property="og:description" content="{description}">
<meta property="og:image" content="{image_url}">
<title>{title} · MyNutritionPal</title><style>
html{{scrollbar-gutter:stable}}
body{{font:16px/1.5 system-ui,sans-serif;max-width:32rem;margin:3rem auto;padding:0 1rem;color:#1d2433}}
header{{display:flex;align-items:center;gap:.75rem;margin-bottom:.75rem}}
header img{{flex-shrink:0}}
h1{{font-size:1.4rem;text-wrap:balance;line-height:1.2}} .card{{border:1px solid #d7dce5;border-radius:10px;padding:1.25rem}}
label.scope{{display:block;margin:.35rem 0}} input[type=checkbox]{{accent-color:{emerald}}}
small{{color:#5b6578}} .error{{color:#b42318}}
input[type=password]{{width:100%;padding:.55rem;margin:.4rem 0 1rem;border:1px solid #b8c0cc;border-radius:6px;box-sizing:border-box;font:inherit}}
button{{min-height:44px;padding:.6rem 1.1rem;border-radius:6px;border:1px solid {blue};background:{blue};color:#fff;font-size:1rem;cursor:pointer}}
:focus-visible{{outline:2px solid {blue};outline-offset:2px}}
button.secondary{{background:#fff;color:#1d2433;border-color:#b8c0cc;margin-left:.5rem}} code{{word-break:break-all}}
</style></head><body><header><img src="{logo}" width="88" height="88" alt="MyNutritionPal"><h1>{title}</h1></header>{body}</body></html>"#
    )
}

fn redirect_csp_source(uri: &str) -> Option<String> {
    let url = url::Url::parse(uri).ok()?;
    match url.scheme() {
        "http" | "https" => Some(url.origin().ascii_serialization()),
        scheme => Some(format!("{scheme}:")),
    }
}

fn consent_page(
    issuer: &str,
    p: &AuthorizeParams,
    v: &ValidRequest,
    sig: &str,
    error: Option<&str>,
) -> Response {
    let scopes: String = v
        .offered_scopes
        .iter()
        .map(|s| {
            let checked = if s == Scope::Delete { "" } else { " checked" };
            format!(
                "<label class=\"scope\"><input type=\"checkbox\" name=\"grant_scope\" value=\"{0}\"{checked}> <code>{0}</code><br><small>{1}</small></label>",
                s.as_str(),
                escape(s.description())
            )
        })
        .collect();
    let hidden = |name: &str, value: Option<&str>| {
        value.map_or_else(String::new, |v| {
            format!(
                "<input type=\"hidden\" name=\"{name}\" value=\"{}\">",
                escape(v)
            )
        })
    };
    let body = format!(
        r#"<div class="card"><p><strong>{client}</strong> wants to access your MyNutritionPal data.</p>
<p><small>It will be redirected to <code>{redirect}</code>. Only approve clients you set up yourself.</small></p>
{error}<form method="post" action="/oauth/authorize">
{h1}{h2}{h3}{h4}{h5}{h6}{h7}{h8}<input type="hidden" name="request_sig" value="{sig}">
<fieldset style="border:0;padding:0;margin:0 0 1rem"><legend>Permissions</legend>{scopes}</fieldset>
<label for="pw">Owner password</label><input id="pw" type="password" name="password" autocomplete="current-password" required autofocus>
<button type="submit" name="decision" value="approve">Approve</button><button class="secondary" type="submit" name="decision" value="deny" formnovalidate>Deny</button>
</form></div>"#,
        client = escape(&v.client_name),
        redirect = escape(&v.redirect_uri),
        error = error
            .map(|e| format!("<p class=\"error\">{}</p>", escape(e)))
            .unwrap_or_default(),
        h1 = hidden("response_type", Some(&p.response_type)),
        h2 = hidden("client_id", Some(&p.client_id)),
        h3 = hidden("redirect_uri", p.redirect_uri.as_deref()),
        h4 = hidden("code_challenge", Some(&p.code_challenge)),
        h5 = hidden("code_challenge_method", p.code_challenge_method.as_deref()),
        h6 = hidden("scope", p.scope.as_deref()),
        h7 = hidden("state", p.state.as_deref()),
        h8 = hidden("resource", p.resource.as_deref()),
    );
    let redirect_source = redirect_csp_source(&v.redirect_uri)
        .map(|source| format!(" {source}"))
        .unwrap_or_default();
    (
        [(header::CACHE_CONTROL, "no-store"), (header::X_FRAME_OPTIONS, "DENY")],
        [(
            header::HeaderName::from_static("content-security-policy"),
            format!(
                "default-src 'none'; img-src 'self'; style-src 'unsafe-inline'; form-action 'self'{redirect_source}; frame-ancestors 'none'"
            ),
        )],
        Html(page(issuer, "Authorize access", &body)),
    )
        .into_response()
}

fn request_signature(ledger: &Ledger, p: &AuthorizeParams) -> String {
    let canonical = serde_json::to_string(&json!([
        p.response_type,
        p.client_id,
        p.redirect_uri,
        p.code_challenge,
        p.code_challenge_method,
        p.scope,
        p.state,
        p.resource
    ]))
    .unwrap_or_default();
    ledger.confirmation_token("oauth_authorize", &canonical)
}

async fn authorize_page(
    State(ledger): State<Arc<Ledger>>,
    Query(p): Query<AuthorizeParams>,
) -> Response {
    match validate(&ledger, &p).await {
        Ok(v) => {
            let sig = request_signature(&ledger, &p);
            consent_page(ledger.config().base_url(), &p, &v, &sig, None)
        }
        Err(resp) => resp,
    }
}

#[derive(Deserialize)]
struct ConsentForm {
    #[serde(flatten)]
    params: AuthorizeParams,
    #[serde(default)]
    password: String,
    #[serde(default)]
    decision: String,
    #[serde(default)]
    request_sig: String,
    #[serde(default)]
    grant_scope: Vec<String>,
}

/// Simple in-process limiter for owner-password attempts.
static ATTEMPTS: Mutex<Option<HashMap<&'static str, (Instant, u32)>>> = Mutex::new(None);

fn too_many_attempts() -> bool {
    let mut guard = ATTEMPTS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let map = guard.get_or_insert_with(HashMap::new);
    let entry = map.entry("owner").or_insert((Instant::now(), 0));
    if entry.0.elapsed() > StdDuration::from_secs(300) {
        *entry = (Instant::now(), 0);
    }
    entry.1 += 1;
    entry.1 > 10
}

async fn authorize_submit(State(ledger): State<Arc<Ledger>>, body: axum::body::Bytes) -> Response {
    // `grant_scope` repeats, so parse with serde_html_form-style handling.
    let pairs: Vec<(String, String)> = url::form_urlencoded::parse(&body).into_owned().collect();
    let get = |k: &str| {
        pairs
            .iter()
            .find(|(key, _)| key == k)
            .map(|(_, v)| v.clone())
    };
    let form = ConsentForm {
        params: AuthorizeParams {
            response_type: get("response_type").unwrap_or_default(),
            client_id: get("client_id").unwrap_or_default(),
            redirect_uri: get("redirect_uri"),
            code_challenge: get("code_challenge").unwrap_or_default(),
            code_challenge_method: get("code_challenge_method"),
            scope: get("scope"),
            state: get("state"),
            resource: get("resource"),
        },
        password: get("password").unwrap_or_default(),
        decision: get("decision").unwrap_or_default(),
        request_sig: get("request_sig").unwrap_or_default(),
        grant_scope: pairs
            .iter()
            .filter(|(k, _)| k == "grant_scope")
            .map(|(_, v)| v.clone())
            .collect(),
    };
    let p = &form.params;
    let v = match validate(&ledger, p).await {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    let canonical = serde_json::to_string(&json!([
        p.response_type,
        p.client_id,
        p.redirect_uri,
        p.code_challenge,
        p.code_challenge_method,
        p.scope,
        p.state,
        p.resource
    ]))
    .unwrap_or_default();
    let issuer = ledger.config().base_url();
    if !crate::service::verify_confirmation(
        ledger.secret(),
        "oauth_authorize",
        &canonical,
        &form.request_sig,
    ) {
        return error_page(
            issuer,
            "This authorization form has expired. Start the connection again from your client.",
        );
    }
    if form.decision != "approve" {
        return redirect_error(
            &v.redirect_uri,
            "access_denied",
            "the owner denied access",
            p.state.as_deref(),
            issuer,
        );
    }
    if too_many_attempts() {
        return consent_page(
            issuer,
            p,
            &v,
            &form.request_sig,
            Some("Too many attempts. Wait five minutes and try again."),
        );
    }
    match verify_owner_password(ledger.pool(), &form.password).await {
        Ok(true) => {}
        Ok(false) => {
            tokio::time::sleep(StdDuration::from_millis(500)).await;
            return consent_page(
                issuer,
                p,
                &v,
                &form.request_sig,
                Some("Incorrect owner password."),
            );
        }
        Err(e) => return internal(e),
    }
    let chosen = match ScopeSet::parse(&form.grant_scope.join(" ")) {
        Ok(selected) => {
            let mut chosen = selected.intersect(&v.offered_scopes);
            chosen.set(
                Scope::Delete,
                form.grant_scope
                    .iter()
                    .any(|scope| scope == Scope::Delete.as_str()),
            );
            chosen
        }
        Err(_) => ScopeSet::default(),
    };
    if chosen.is_empty() {
        return consent_page(
            issuer,
            p,
            &v,
            &form.request_sig,
            Some("Select at least one permission."),
        );
    }
    let code = match new_secret("nlo_") {
        Ok(c) => c,
        Err(e) => return internal(e),
    };
    let expires = (Utc::now() + Duration::seconds(CODE_TTL_SECS))
        .to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
    let insert = sqlx::query(
        "INSERT INTO oauth_codes (code_hash, client_id, redirect_uri, code_challenge, scopes, resource, expires_at) VALUES (?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(hash_secret(&code))
    .bind(&p.client_id)
    .bind(&v.redirect_uri)
    .bind(&p.code_challenge)
    .bind(chosen.to_string())
    .bind(p.resource.as_deref().unwrap_or(&ledger.config().mcp_resource()))
    .bind(expires)
    .execute(ledger.pool())
    .await;
    if let Err(e) = insert {
        return internal(e);
    }
    let mut url = match url::Url::parse(&v.redirect_uri) {
        Ok(u) => u,
        Err(_) => return error_page(issuer, "invalid redirect URI"),
    };
    {
        let mut q = url.query_pairs_mut();
        q.append_pair("code", &code).append_pair("iss", issuer);
        if let Some(s) = &p.state {
            q.append_pair("state", s);
        }
    }
    Redirect::to(url.as_str()).into_response()
}

#[derive(Deserialize)]
struct TokenRequest {
    grant_type: String,
    #[serde(default)]
    code: Option<String>,
    #[serde(default)]
    redirect_uri: Option<String>,
    #[serde(default)]
    client_id: Option<String>,
    #[serde(default)]
    code_verifier: Option<String>,
    #[serde(default)]
    refresh_token: Option<String>,
    #[serde(default)]
    scope: Option<String>,
    #[serde(default)]
    resource: Option<String>,
}

fn pkce_ok(verifier: &str, challenge: &str) -> bool {
    if !(43..=128).contains(&verifier.len())
        || !verifier
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '.' | '_' | '~'))
    {
        return false;
    }
    let digest = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
    subtle::ConstantTimeEq::ct_eq(digest.as_bytes(), challenge.as_bytes()).into()
}

async fn issue(
    ledger: &Ledger,
    client_id: &str,
    client_name: &str,
    scopes: &ScopeSet,
    resource: &str,
    grant_id: &str,
) -> Result<serde_json::Value> {
    let access = new_secret(ACCESS_PREFIX)?;
    let refresh = new_secret(REFRESH_PREFIX)?;
    let now = Utc::now();
    let fmt = |t: chrono::DateTime<Utc>| t.to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
    let mut tx = ledger.pool().begin().await?;
    for (kind, secret, expires) in [
        (
            "oauth_access",
            &access,
            now + Duration::seconds(ACCESS_TTL_SECS),
        ),
        (
            "oauth_refresh",
            &refresh,
            now + Duration::days(REFRESH_TTL_DAYS),
        ),
    ] {
        insert_token(
            &mut tx,
            TokenRow {
                kind,
                name: client_name,
                secret,
                scopes,
                client_id: Some(client_id),
                grant_id: Some(grant_id),
                resource: Some(resource),
                expires_at: Some(fmt(expires)),
            },
        )
        .await?;
    }
    tx.commit().await?;
    Ok(json!({
        "access_token": access,
        "token_type": "Bearer",
        "expires_in": ACCESS_TTL_SECS,
        "refresh_token": refresh,
        "scope": scopes.to_string(),
    }))
}

async fn token(
    State(ledger): State<Arc<Ledger>>,
    headers: HeaderMap,
    Form(req): Form<TokenRequest>,
) -> Response {
    let _ = headers;
    let ok = |v: serde_json::Value| {
        (
            [
                (header::CACHE_CONTROL, "no-store"),
                (header::PRAGMA, "no-cache"),
            ],
            Json(v),
        )
            .into_response()
    };
    match req.grant_type.as_str() {
        "authorization_code" => {
            let (Some(code), Some(client_id), Some(verifier)) =
                (&req.code, &req.client_id, &req.code_verifier)
            else {
                return oauth_error(
                    StatusCode::BAD_REQUEST,
                    "invalid_request",
                    "code, client_id and code_verifier are required",
                );
            };
            let row: Option<(String, String, String, String, Option<String>, String, Option<String>)> = match sqlx::query_as(
                "SELECT client_id, redirect_uri, code_challenge, scopes, resource, expires_at, used_at FROM oauth_codes WHERE code_hash = ?",
            )
            .bind(hash_secret(code))
            .fetch_optional(ledger.pool())
            .await
            {
                Ok(r) => r,
                Err(e) => return internal(e),
            };
            let Some((code_client, redirect_uri, challenge, scopes, resource, expires_at, used_at)) =
                row
            else {
                return oauth_error(
                    StatusCode::BAD_REQUEST,
                    "invalid_grant",
                    "unknown authorization code",
                );
            };
            let grant_id = format!("grant_{}", hash_secret(code).get(..24).unwrap_or_default());
            if used_at.is_some() {
                // Code replay: revoke everything issued from it.
                let _ = sqlx::query("UPDATE api_tokens SET revoked_at = ? WHERE grant_id = ? AND revoked_at IS NULL")
                    .bind(crate::now())
                    .bind(&grant_id)
                    .execute(ledger.pool())
                    .await;
                return oauth_error(
                    StatusCode::BAD_REQUEST,
                    "invalid_grant",
                    "authorization code already used",
                );
            }
            if &code_client != client_id || expires_at <= crate::now() {
                return oauth_error(
                    StatusCode::BAD_REQUEST,
                    "invalid_grant",
                    "authorization code is invalid or expired",
                );
            }
            if req
                .redirect_uri
                .as_deref()
                .is_some_and(|r| r != redirect_uri)
            {
                return oauth_error(
                    StatusCode::BAD_REQUEST,
                    "invalid_grant",
                    "redirect_uri mismatch",
                );
            }
            if !pkce_ok(verifier, &challenge) {
                return oauth_error(
                    StatusCode::BAD_REQUEST,
                    "invalid_grant",
                    "PKCE verification failed",
                );
            }
            let resource = resource.unwrap_or_else(|| ledger.config().mcp_resource());
            if req
                .resource
                .as_deref()
                .is_some_and(|r| r.trim_end_matches('/') != resource.trim_end_matches('/'))
            {
                return oauth_error(
                    StatusCode::BAD_REQUEST,
                    "invalid_target",
                    "resource does not match the authorization request",
                );
            }
            let marked = sqlx::query(
                "UPDATE oauth_codes SET used_at = ? WHERE code_hash = ? AND used_at IS NULL",
            )
            .bind(crate::now())
            .bind(hash_secret(code))
            .execute(ledger.pool())
            .await;
            match marked {
                Ok(r) if r.rows_affected() == 1 => {}
                Ok(_) => {
                    return oauth_error(
                        StatusCode::BAD_REQUEST,
                        "invalid_grant",
                        "authorization code already used",
                    );
                }
                Err(e) => return internal(e),
            }
            let client_name: String = match sqlx::query_scalar(
                "SELECT client_name FROM oauth_clients WHERE client_id = ? AND revoked_at IS NULL",
            )
            .bind(client_id)
            .fetch_optional(ledger.pool())
            .await
            {
                Ok(Some(n)) => n,
                Ok(None) => {
                    return oauth_error(
                        StatusCode::BAD_REQUEST,
                        "invalid_client",
                        "client revoked",
                    );
                }
                Err(e) => return internal(e),
            };
            let scopes = match ScopeSet::parse(&scopes) {
                Ok(s) => s,
                Err(e) => return internal(e),
            };
            let system = Actor::system("oauth");
            if let Ok(mut tx) = ledger.pool().begin().await {
                let _ = audit(
                    &mut tx,
                    &system,
                    "grant",
                    "oauth_client",
                    Some(client_id),
                    json!({ "scopes": scopes.to_string() }),
                )
                .await;
                let _ = tx.commit().await;
            }
            match issue(
                &ledger,
                client_id,
                &client_name,
                &scopes,
                &resource,
                &grant_id,
            )
            .await
            {
                Ok(v) => ok(v),
                Err(e) => internal(e),
            }
        }
        "refresh_token" => {
            let Some(refresh) = &req.refresh_token else {
                return oauth_error(
                    StatusCode::BAD_REQUEST,
                    "invalid_request",
                    "refresh_token is required",
                );
            };
            let row: Option<(String, String, String, String, String, Option<String>, Option<String>, Option<String>)> = match sqlx::query_as(
                "SELECT t.id, t.client_id, t.grant_id, t.scopes, t.name, t.resource, t.expires_at, t.revoked_at
                 FROM api_tokens t JOIN oauth_clients c ON c.client_id = t.client_id
                 WHERE t.token_hash = ? AND t.kind = 'oauth_refresh' AND c.revoked_at IS NULL",
            )
            .bind(hash_secret(refresh))
            .fetch_optional(ledger.pool())
            .await
            {
                Ok(r) => r,
                Err(e) => return internal(e),
            };
            let Some((id, client_id, grant_id, scopes, name, resource, expires_at, revoked_at)) =
                row
            else {
                return oauth_error(
                    StatusCode::BAD_REQUEST,
                    "invalid_grant",
                    "unknown refresh token",
                );
            };
            if req.client_id.as_deref().is_some_and(|c| c != client_id) {
                return oauth_error(
                    StatusCode::BAD_REQUEST,
                    "invalid_grant",
                    "refresh token was issued to another client",
                );
            }
            if revoked_at.is_some() {
                // Reuse of a rotated refresh token: revoke the grant.
                let _ = sqlx::query("UPDATE api_tokens SET revoked_at = ? WHERE grant_id = ? AND revoked_at IS NULL")
                    .bind(crate::now())
                    .bind(&grant_id)
                    .execute(ledger.pool())
                    .await;
                return oauth_error(
                    StatusCode::BAD_REQUEST,
                    "invalid_grant",
                    "refresh token was already used",
                );
            }
            if expires_at.is_some_and(|e| e <= crate::now()) {
                return oauth_error(
                    StatusCode::BAD_REQUEST,
                    "invalid_grant",
                    "refresh token expired",
                );
            }
            let granted = match ScopeSet::parse(&scopes) {
                Ok(s) => s,
                Err(e) => return internal(e),
            };
            let scopes = match req.scope.as_deref().map(ScopeSet::parse) {
                Some(Ok(asked)) => asked.intersect(&granted),
                Some(Err(_)) => {
                    return oauth_error(StatusCode::BAD_REQUEST, "invalid_scope", "unknown scope");
                }
                None => granted,
            };
            let rotated = sqlx::query(
                "UPDATE api_tokens SET revoked_at = ? WHERE id = ? AND revoked_at IS NULL",
            )
            .bind(crate::now())
            .bind(&id)
            .execute(ledger.pool())
            .await;
            match rotated {
                Ok(r) if r.rows_affected() == 1 => {}
                Ok(_) => {
                    return oauth_error(
                        StatusCode::BAD_REQUEST,
                        "invalid_grant",
                        "refresh token was already used",
                    );
                }
                Err(e) => return internal(e),
            }
            let resource = resource.unwrap_or_else(|| ledger.config().mcp_resource());
            match issue(&ledger, &client_id, &name, &scopes, &resource, &grant_id).await {
                Ok(v) => ok(v),
                Err(e) => internal(e),
            }
        }
        _ => oauth_error(
            StatusCode::BAD_REQUEST,
            "unsupported_grant_type",
            "use authorization_code or refresh_token",
        ),
    }
}

#[derive(Deserialize)]
struct RevokeRequest {
    token: String,
}

async fn revoke(State(ledger): State<Arc<Ledger>>, Form(req): Form<RevokeRequest>) -> Response {
    let grant: Option<Option<String>> = sqlx::query_scalar(
        "SELECT grant_id FROM api_tokens WHERE token_hash = ? AND kind != 'personal'",
    )
    .bind(hash_secret(&req.token))
    .fetch_optional(ledger.pool())
    .await
    .unwrap_or(None);
    if let Some(Some(grant)) = grant
        && let Err(e) = sqlx::query(
            "UPDATE api_tokens SET revoked_at = ? WHERE grant_id = ? AND revoked_at IS NULL",
        )
        .bind(crate::now())
        .bind(grant)
        .execute(ledger.pool())
        .await
    {
        return internal(e);
    }
    StatusCode::OK.into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redirect_uri_rules() {
        assert!(valid_redirect_uri(
            "https://claude.ai/api/mcp/auth_callback"
        ));
        assert!(valid_redirect_uri("http://localhost:6274/oauth/callback"));
        assert!(valid_redirect_uri("http://127.0.0.1:33418/callback"));
        assert!(valid_redirect_uri(
            "cursor://anysphere.cursor-mcp/oauth/callback"
        ));
        assert!(!valid_redirect_uri("http://evil.example/callback"));
        assert!(!valid_redirect_uri("javascript:alert(1)"));
        assert!(redirect_matches(
            "http://127.0.0.1/callback",
            "http://127.0.0.1:5555/callback"
        ));
        assert!(!redirect_matches(
            "https://a.example/cb",
            "https://a.example/cb2"
        ));
    }

    #[test]
    fn redirect_csp_sources() {
        assert_eq!(
            redirect_csp_source("https://chatgpt.com/connector_platform_oauth_redirect"),
            Some("https://chatgpt.com".into())
        );
        assert_eq!(
            redirect_csp_source("http://127.0.0.1:5555/callback"),
            Some("http://127.0.0.1:5555".into())
        );
        assert_eq!(
            redirect_csp_source("cursor://anysphere.cursor-mcp/oauth/callback"),
            Some("cursor:".into())
        );
    }

    #[test]
    fn consent_csp_includes_redirect_origin() {
        let p = AuthorizeParams {
            response_type: "code".into(),
            client_id: "client".into(),
            redirect_uri: Some("https://chatgpt.com/connector_platform_oauth_redirect".into()),
            code_challenge: "a".repeat(43),
            code_challenge_method: Some("S256".into()),
            scope: None,
            state: None,
            resource: None,
        };
        let v = ValidRequest {
            client_name: "ChatGPT".into(),
            redirect_uri: "https://chatgpt.com/connector_platform_oauth_redirect".into(),
            offered_scopes: ScopeSet::parse("read delete").unwrap(),
        };
        let response = consent_page("https://nutrition.example", &p, &v, "signature", None);
        let csp = response.headers()["content-security-policy"]
            .to_str()
            .unwrap();
        assert!(csp.contains("img-src 'self';"), "{csp}");
        assert!(
            csp.contains("form-action 'self' https://chatgpt.com;"),
            "{csp}"
        );
    }

    #[test]
    fn pkce_s256() {
        // RFC 7636 appendix B
        assert!(pkce_ok(
            "dBjftJeZ4CVP-mB92K27uhbUJU1p1r7wW1gWFrp1jXk",
            "PBxPgjLVyF6BYpdVySZe_QiIY4lZm3bkDAlf58UeNlI"
        ));
        assert!(!pkce_ok(
            "dBjftJeZ4CVP-mB92K27uhbUJU1p1r7wW1gWFrp1jXk",
            "wrong"
        ));
    }
}

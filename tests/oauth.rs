//! OAuth 2.1 authorization-code + PKCE flow through the HTTP router.

use std::sync::Arc;

use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Request, StatusCode, header},
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use mynutritionpal::{Config, Ledger};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;

const REDIRECT: &str = "http://127.0.0.1:9999/cb";
const RESOURCE: &str = "http://localhost:8080/mcp";
const PASSWORD: &str = "correct horse battery staple";

async fn send(app: &Router, req: Request<Body>) -> (StatusCode, Option<String>, String) {
    let resp = app.clone().oneshot(req).await.unwrap();
    let status = resp.status();
    let location = resp
        .headers()
        .get(header::LOCATION)
        .map(|v| v.to_str().unwrap().to_owned());
    let body = to_bytes(resp.into_body(), 1 << 20).await.unwrap();
    (status, location, String::from_utf8(body.to_vec()).unwrap())
}

fn form(path: &str, pairs: &[(&str, &str)]) -> Request<Body> {
    let body = url::form_urlencoded::Serializer::new(String::new())
        .extend_pairs(pairs)
        .finish();
    Request::builder()
        .method("POST")
        .uri(path)
        .header(header::HOST, "localhost")
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
        .body(Body::from(body))
        .unwrap()
}

fn get(path: &str, bearer: Option<&str>) -> Request<Body> {
    let mut req = Request::builder()
        .uri(path)
        .header(header::HOST, "localhost");
    if let Some(t) = bearer {
        req = req.header(header::AUTHORIZATION, format!("Bearer {t}"));
    }
    req.body(Body::empty()).unwrap()
}

fn unescape(s: &str) -> String {
    s.replace("&quot;", "\"")
        .replace("&#x27;", "'")
        .replace("&#39;", "'")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&amp;", "&")
}

/// Extracts `(name, value)` pairs of hidden inputs from the consent page.
fn hidden_fields(html: &str) -> Vec<(String, String)> {
    html.split("<input type=\"hidden\" name=\"")
        .skip(1)
        .map(|rest| {
            let (name, rest) = rest.split_once('"').unwrap();
            let value = rest
                .split_once("value=\"")
                .unwrap()
                .1
                .split_once('"')
                .unwrap()
                .0;
            (name.to_owned(), unescape(value))
        })
        .collect()
}

fn query_param(location: &str, key: &str) -> Option<String> {
    url::Url::parse(location)
        .unwrap()
        .query_pairs()
        .find(|(k, _)| k == key)
        .map(|(_, v)| v.into_owned())
}

#[tokio::test]
async fn authorization_code_flow_with_refresh_rotation() {
    let dir = tempfile::tempdir().unwrap();
    let ledger = Ledger::open(Config::for_tests(dir.path().join("t.db")))
        .await
        .unwrap();
    let app = mynutritionpal::server::app(Arc::clone(&ledger), CancellationToken::new()).unwrap();

    let (status, _, body) =
        send(&app, get("/.well-known/oauth-protected-resource/mcp", None)).await;
    assert_eq!(status, StatusCode::OK);
    let meta: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(meta["resource"], json!(RESOURCE));

    let reg = Request::builder()
        .method("POST")
        .uri("/oauth/register")
        .header(header::HOST, "localhost")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(
            json!({ "client_name": "Test", "redirect_uris": [REDIRECT] }).to_string(),
        ))
        .unwrap();
    let (status, _, body) = send(&app, reg).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let client_id = serde_json::from_str::<Value>(&body).unwrap()["client_id"]
        .as_str()
        .unwrap()
        .to_owned();

    let verifier = "a-very-long-pkce-code-verifier-0123456789-abcdefghijklmnop";
    let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
    let query = url::form_urlencoded::Serializer::new(String::new())
        .extend_pairs([
            ("response_type", "code"),
            ("client_id", &client_id),
            ("redirect_uri", REDIRECT),
            ("code_challenge", &challenge),
            ("code_challenge_method", "S256"),
            ("scope", "read write"),
            ("state", "xyz"),
            ("resource", RESOURCE),
        ])
        .finish();
    let (status, _, html) = send(&app, get(&format!("/oauth/authorize?{query}"), None)).await;
    assert_eq!(status, StatusCode::OK, "{html}");
    let fields = hidden_fields(&html);
    assert!(!fields.is_empty());

    let submit = |password: &'static str| {
        let mut pairs: Vec<(String, String)> = fields.clone();
        pairs.push(("password".into(), password.into()));
        pairs.push(("decision".into(), "approve".into()));
        for s in ["foods:read", "diary:read", "diary:write"] {
            pairs.push(("grant_scope".into(), s.into()));
        }
        let borrowed: Vec<(&str, &str)> = pairs
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect();
        form("/oauth/authorize", &borrowed)
    };
    let (_, location, page) = send(&app, submit("wrong password")).await;
    assert!(location.is_none(), "bad password must not redirect");
    assert!(page.contains("Incorrect owner password"));
    let (status, location, body) = send(&app, submit(PASSWORD)).await;
    assert!(status.is_redirection(), "{status} {body}");
    let location = location.unwrap();
    assert_eq!(query_param(&location, "state").as_deref(), Some("xyz"));
    let code = query_param(&location, "code").unwrap();

    let exchange = [
        ("grant_type", "authorization_code"),
        ("code", code.as_str()),
        ("redirect_uri", REDIRECT),
        ("client_id", client_id.as_str()),
        ("code_verifier", verifier),
        ("resource", RESOURCE),
    ];
    let mut wrong_verifier = exchange;
    wrong_verifier[4].1 = "not-the-verifier-not-the-verifier-not-the-verifier";
    let (status, _, _) = send(&app, form("/oauth/token", &wrong_verifier)).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    let (status, _, body) = send(&app, form("/oauth/token", &exchange)).await;
    // A failed PKCE attempt burns the code, so request a fresh one if needed.
    let tokens: Value = if status == StatusCode::OK {
        serde_json::from_str(&body).unwrap()
    } else {
        let (_, location, _) = send(&app, submit(PASSWORD)).await;
        let code = query_param(&location.unwrap(), "code").unwrap();
        let mut retry = exchange;
        retry[1].1 = &code;
        let (status, _, body) = send(&app, form("/oauth/token", &retry)).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        serde_json::from_str(&body).unwrap()
    };
    let access = tokens["access_token"].as_str().unwrap().to_owned();
    let refresh = tokens["refresh_token"].as_str().unwrap().to_owned();
    assert!(access.starts_with("nla_") && refresh.starts_with("nlr_"));

    let (status, _, me) = send(&app, get("/api/v1/me", Some(&access))).await;
    assert_eq!(status, StatusCode::OK, "{me}");
    assert!(!me.contains("foods:write"), "only granted scopes: {me}");

    let refresh_req = [
        ("grant_type", "refresh_token"),
        ("refresh_token", refresh.as_str()),
        ("client_id", client_id.as_str()),
    ];
    let (status, _, body) = send(&app, form("/oauth/token", &refresh_req)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let rotated: Value = serde_json::from_str(&body).unwrap();
    let new_access = rotated["access_token"].as_str().unwrap().to_owned();
    assert_ne!(rotated["refresh_token"].as_str().unwrap(), refresh);

    // Reusing the old refresh token revokes the whole grant.
    let (status, _, _) = send(&app, form("/oauth/token", &refresh_req)).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, _, _) = send(&app, get("/api/v1/me", Some(&new_access))).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

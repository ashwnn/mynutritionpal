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

#[path = "support/mcp.rs"]
mod mcp;

const REDIRECT: &str = "http://127.0.0.1:9999/cb";
const RESOURCE: &str = "http://localhost:8080/mcp";
const PASSWORD: &str = "correct horse battery staple";
const VERIFIER: &str = "a-very-long-pkce-code-verifier-0123456789-abcdefghijklmnop";
const SCOPES: [&str; 12] = [
    "foods:read",
    "foods:write",
    "diary:read",
    "diary:write",
    "goals:read",
    "goals:write",
    "body:read",
    "body:write",
    "delete",
    "data:export",
    "data:import",
    "admin",
];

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

fn scope_choices(html: &str) -> impl Iterator<Item = (&str, bool)> {
    html.split("name=\"grant_scope\" value=\"")
        .skip(1)
        .map(|raw| {
            let (scope, rest) = raw.split_once('"').unwrap();
            (scope, rest.starts_with(" checked>"))
        })
}

async fn register(app: &Router) -> Value {
    let reg = Request::builder()
        .method("POST")
        .uri("/oauth/register")
        .header(header::HOST, "localhost")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(
            json!({ "client_name": "Test", "redirect_uris": [REDIRECT] }).to_string(),
        ))
        .unwrap();
    let (status, _, body) = send(app, reg).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    serde_json::from_str(&body).unwrap()
}

#[tokio::test]
async fn branding_assets_are_public_pngs() {
    let dir = tempfile::tempdir().unwrap();
    let ledger = Ledger::open(Config::for_tests(dir.path().join("t.db")))
        .await
        .unwrap();
    let app = mynutritionpal::server::app(ledger, CancellationToken::new()).unwrap();

    for path in ["/logo.png", "/favicon.ico"] {
        let response = app.clone().oneshot(get(path, None)).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK, "{path}");
        assert_eq!(response.headers()[header::CONTENT_TYPE], "image/png");
        assert_eq!(
            response.headers()[header::CACHE_CONTROL],
            "public, max-age=86400"
        );
        let bytes = to_bytes(response.into_body(), 1 << 20).await.unwrap();
        assert_eq!(bytes.as_ref(), include_bytes!("../assets/logo.png"));
    }
}

fn assert_branding(html: &str) {
    let description = "Self-hosted nutrition tracking: food library, diary, recipes, goals, body metrics and analytics";
    for tag in [
        r#"<link rel="icon" type="image/png" href="/logo.png">"#,
        r##"<meta name="theme-color" content="#0C69E6">"##,
        &format!(r#"<meta name="description" content="{description}">"#),
        r#"<meta property="og:title" content="MyNutritionPal">"#,
        &format!(r#"<meta property="og:description" content="{description}">"#),
        r#"<meta property="og:image" content="http://localhost:8080/logo.png">"#,
        r#"<img src="/logo.png" width="88" height="88" alt="MyNutritionPal">"#,
    ] {
        assert!(html.contains(tag), "missing {tag}");
    }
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

    let registration = register(&app).await;
    let client_id = registration["client_id"].as_str().unwrap().to_owned();
    let verifier = VERIFIER;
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
    assert!(html.contains("name=\"grant_scope\" value=\"delete\">"));
    assert!(html.contains("name=\"grant_scope\" value=\"data:export\">"));
    assert_branding(&html);
    let invalid_query = query.replace(&client_id, "unknown-client");
    let (status, _, error_html) = send(
        &app,
        get(&format!("/oauth/authorize?{invalid_query}"), None),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{error_html}");
    assert!(error_html.contains("Unknown client."));
    assert_branding(&error_html);
    let fields = hidden_fields(&html);
    assert!(!fields.is_empty());

    let submit = |password: &'static str| {
        let mut pairs: Vec<(String, String)> = fields.clone();
        pairs.push(("password".into(), password.into()));
        pairs.push(("decision".into(), "approve".into()));
        for s in ["foods:read", "diary:read", "diary:write"] {
            pairs.push(("grant_scope".into(), s.into()));
        }
        pairs.push(("grant_scope".into(), "delete".into()));
        pairs.push(("grant_scope".into(), "data:export".into()));
        let borrowed: Vec<(&str, &str)> = pairs
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect();
        form("/oauth/authorize", &borrowed)
    };
    let (_, location, page) = send(&app, submit("wrong password")).await;
    assert!(location.is_none(), "bad password must not redirect");
    assert!(page.contains("Incorrect owner password"));
    assert!(page.contains("name=\"grant_scope\" value=\"delete\">"));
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
    assert_eq!(
        tokens["scope"],
        json!("foods:read diary:read diary:write delete data:export")
    );

    let (status, _, me) = send(&app, get("/api/v1/me", Some(&access))).await;
    assert_eq!(status, StatusCode::OK, "{me}");
    assert!(!me.contains("foods:write"), "only granted scopes: {me}");

    let mcp = mcp::Mcp::connect(&app, access.clone()).await;
    let shake = json!({"name": "Protein shake", "nutrients": {"calories": 150}});
    let first = mcp.tool("quick_add", &shake).await.unwrap();
    let duplicate = mcp.tool("quick_add", &shake).await.unwrap();
    assert_ne!(first["id"], duplicate["id"]);
    let deleted = mcp
        .tool("delete_diary_entry", &json!({"id": duplicate["id"]}))
        .await
        .unwrap();
    assert_eq!(deleted["deleted"], true);
    assert_eq!(deleted["id"], duplicate["id"]);
    let duplicate_path = format!(
        "/api/v1/diary/entries/{}",
        duplicate["id"].as_str().unwrap()
    );
    let (status, _, _) = send(&app, get(&duplicate_path, Some(&access))).await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    let delete = Request::builder()
        .method("DELETE")
        .uri(format!(
            "/api/v1/diary/entries/{}",
            first["id"].as_str().unwrap()
        ))
        .header(header::AUTHORIZATION, format!("Bearer {access}"))
        .body(Body::empty())
        .unwrap();
    let (status, _, body) = send(&app, delete).await;
    assert_eq!(status, StatusCode::OK, "{body}");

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
    assert_eq!(rotated["scope"], tokens["scope"]);

    // Reusing the old refresh token revokes the whole grant.
    let (status, _, _) = send(&app, form("/oauth/token", &refresh_req)).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, _, _) = send(&app, get("/api/v1/me", Some(&new_access))).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn mcp_oauth_offers_delete_and_requires_opt_in() {
    let dir = tempfile::tempdir().unwrap();
    let ledger = Ledger::open(Config::for_tests(dir.path().join("t.db")))
        .await
        .unwrap();
    let app = mynutritionpal::server::app(ledger, CancellationToken::new()).unwrap();

    let response = app.clone().oneshot(get("/mcp", None)).await.unwrap();
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    let challenge = response.headers()[header::WWW_AUTHENTICATE]
        .to_str()
        .unwrap();
    assert!(
        challenge.contains("scope=\"read write delete\""),
        "{challenge}"
    );
    let mut advertised = SCOPES.to_vec();
    advertised.extend(["read", "write"]);
    for path in [
        "/.well-known/oauth-protected-resource/mcp",
        "/.well-known/oauth-authorization-server",
    ] {
        let (status, _, body) = send(&app, get(path, None)).await;
        assert_eq!(status, StatusCode::OK);
        let meta: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(meta["scopes_supported"], json!(advertised));
    }
    let registration = register(&app).await;
    assert_eq!(registration["scope"], json!("read write delete"));
    let client_id = registration["client_id"].as_str().unwrap();
    let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(VERIFIER.as_bytes()));

    for (requested, approve_delete) in [
        (None, true),
        (Some(""), false),
        (Some("read write"), false),
        (Some("foods:write delete"), true),
        (Some("admin"), false),
    ] {
        let mut params = vec![
            ("response_type", "code"),
            ("client_id", client_id),
            ("redirect_uri", REDIRECT),
            ("code_challenge", &challenge),
            ("code_challenge_method", "S256"),
            ("resource", RESOURCE),
        ];
        if let Some(scope) = requested {
            params.push(("scope", scope));
        }
        let query = url::form_urlencoded::Serializer::new(String::new())
            .extend_pairs(params)
            .finish();
        let (status, _, html) = send(&app, get(&format!("/oauth/authorize?{query}"), None)).await;
        assert_eq!(status, StatusCode::OK, "{html}");
        assert!(
            html.contains("name=\"grant_scope\" value=\"delete\">"),
            "{html}"
        );
        assert_eq!(
            scope_choices(&html)
                .map(|(name, _)| name)
                .collect::<Vec<_>>(),
            SCOPES
        );
        let checked: Vec<_> = scope_choices(&html)
            .filter_map(|(name, checked)| checked.then_some(name))
            .collect();
        let expected_checked = match requested {
            Some("admin") => &["admin"][..],
            Some("foods:write delete") => &["foods:write"][..],
            _ => &SCOPES[..8],
        };
        assert_eq!(checked, expected_checked);
        if requested == Some("admin") {
            assert!(html.contains("Full access, including all permissions"));
            continue;
        }
        assert!(html.contains("name=\"grant_scope\" value=\"foods:write\" checked>"));

        let fields = hidden_fields(&html);
        let mut pairs: Vec<_> = fields
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect();
        pairs.extend([("password", PASSWORD), ("decision", "approve")]);
        if requested == Some("read write") {
            let (status, location, body) = send(&app, form("/oauth/authorize", &pairs)).await;
            assert_eq!(status, StatusCode::OK, "{body}");
            assert!(location.is_none() && body.contains("Select at least one permission."));
            pairs.extend([
                ("grant_scope", "foods:write"),
                ("grant_scope", "foods:write,delete"),
                ("grant_scope", "all"),
            ]);
            let (status, location, body) = send(&app, form("/oauth/authorize", &pairs)).await;
            assert_eq!(status, StatusCode::OK, "{body}");
            assert!(location.is_none() && body.contains("Unknown permission selected."));
            continue;
        }
        let approve_all = requested == Some("foods:write delete");
        if approve_all {
            pairs.extend(SCOPES.map(|scope| ("grant_scope", scope)));
        } else {
            pairs.push(("grant_scope", "foods:write"));
            if approve_delete {
                pairs.push(("grant_scope", "delete"));
            }
        }
        let (status, location, body) = send(&app, form("/oauth/authorize", &pairs)).await;
        assert!(status.is_redirection(), "{status} {body}");
        let code = query_param(&location.unwrap(), "code").unwrap();
        let exchange = [
            ("grant_type", "authorization_code"),
            ("code", code.as_str()),
            ("redirect_uri", REDIRECT),
            ("client_id", client_id),
            ("code_verifier", VERIFIER),
            ("resource", RESOURCE),
        ];
        let (status, _, body) = send(&app, form("/oauth/token", &exchange)).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let tokens: Value = serde_json::from_str(&body).unwrap();
        let (expected_scope, expected_status) = if approve_all {
            (SCOPES.join(" "), StatusCode::NOT_FOUND)
        } else if approve_delete {
            ("foods:write delete".to_owned(), StatusCode::NOT_FOUND)
        } else {
            ("foods:write".to_owned(), StatusCode::FORBIDDEN)
        };
        assert_eq!(tokens["scope"], json!(expected_scope));
        if approve_all {
            let refresh = [
                ("grant_type", "refresh_token"),
                ("refresh_token", tokens["refresh_token"].as_str().unwrap()),
                ("client_id", client_id),
            ];
            let (status, _, body) = send(&app, form("/oauth/token", &refresh)).await;
            assert_eq!(status, StatusCode::OK, "{body}");
            assert_eq!(
                serde_json::from_str::<Value>(&body).unwrap()["scope"],
                tokens["scope"]
            );
        }

        // A nonexistent record is reached only after the scope checks pass.
        let delete = Request::builder()
            .method("DELETE")
            .uri("/api/v1/foods/missing")
            .header(
                header::AUTHORIZATION,
                format!("Bearer {}", tokens["access_token"].as_str().unwrap()),
            )
            .body(Body::empty())
            .unwrap();
        let (status, _, body) = send(&app, delete).await;
        assert_eq!(status, expected_status, "{body}");
        if !approve_delete {
            assert_eq!(
                serde_json::from_str::<Value>(&body).unwrap()["error"],
                json!("insufficient_scope")
            );
        }
    }
}

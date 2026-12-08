//! End-to-end tests through the HTTP router (REST + MCP).

use std::sync::Arc;

use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Request, StatusCode, header},
};
use mynutritionpal::{
    Config, Ledger,
    auth::{NewToken, scopes::Actor},
};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;

struct App {
    router: Router,
    _dir: tempfile::TempDir,
    ledger: Arc<Ledger>,
}

impl App {
    async fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let mut config = Config::for_tests(dir.path().join("test.db"));
        config.backup_dir = Some(dir.path().join("backups"));
        let ledger = Ledger::open(config).await.unwrap();
        let router =
            mynutritionpal::server::app(Arc::clone(&ledger), CancellationToken::new()).unwrap();
        Self {
            router,
            _dir: dir,
            ledger,
        }
    }

    async fn token(&self, scopes: &str) -> String {
        self.ledger
            .create_token(
                &Actor::local(),
                NewToken {
                    name: "test".into(),
                    scopes: scopes.into(),
                    expires_in_days: None,
                },
            )
            .await
            .unwrap()
            .token
    }

    async fn call(
        &self,
        method: &str,
        path: &str,
        token: Option<&str>,
        body: Option<Value>,
        extra: &[(&str, &str)],
    ) -> (StatusCode, Value) {
        let mut req = Request::builder()
            .method(method)
            .uri(path)
            .header(header::HOST, "localhost");
        if let Some(t) = token {
            req = req.header(header::AUTHORIZATION, format!("Bearer {t}"));
        }
        for (k, v) in extra {
            req = req.header(*k, *v);
        }
        let req = match body {
            Some(b) => req
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(b.to_string())),
            None => req.body(Body::empty()),
        }
        .unwrap();
        let resp = self.router.clone().oneshot(req).await.unwrap();
        let status = resp.status();
        let bytes = to_bytes(resp.into_body(), 4 << 20).await.unwrap();
        let text = String::from_utf8_lossy(&bytes);
        let value = serde_json::from_str(&text).unwrap_or_else(|_| {
            // Streamable HTTP responses arrive as SSE; take the last data line.
            text.lines()
                .filter_map(|l| l.strip_prefix("data:"))
                .rfind(|d| !d.trim().is_empty())
                .and_then(|d| serde_json::from_str(d.trim()).ok())
                .unwrap_or(Value::String(text.to_string()))
        });
        (status, value)
    }
}

fn oats() -> Value {
    json!({
        "name": "Rolled oats",
        "nutrients": { "calories": 379, "protein": 13.2, "fat": 6.5, "carbs": 67.7 },
        "servings": [{ "label": "cup", "mass_g": 81 }],
        "confidence": "verified",
        "sources": [{ "kind": "label", "title": "Package" }]
    })
}

#[tokio::test]
async fn rejects_missing_and_invalid_tokens() {
    let app = App::new().await;
    let (status, _) = app.call("GET", "/api/v1/me", None, None, &[]).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, _) = app
        .call("GET", "/api/v1/me", Some("nlp_bogus"), None, &[])
        .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, _) = app.call("POST", "/mcp", None, Some(json!({})), &[]).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn read_only_token_cannot_write() {
    let app = App::new().await;
    let token = app.token("read").await;
    let (status, body) = app
        .call("POST", "/api/v1/foods", Some(&token), Some(oats()), &[])
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    let (status, _) = app
        .call("GET", "/api/v1/foods", Some(&token), None, &[])
        .await;
    assert_eq!(status, StatusCode::OK);
}

#[tokio::test]
async fn log_food_freezes_snapshot_and_summarises() {
    let app = App::new().await;
    let t = app.token("read write delete").await;
    let (status, food) = app
        .call("POST", "/api/v1/foods", Some(&t), Some(oats()), &[])
        .await;
    assert_eq!(status, StatusCode::CREATED, "{food}");
    let id = food["food"]["id"].as_str().unwrap().to_owned();

    let entry = json!({ "food_id": id, "quantity": 0.5, "unit": "cup", "meal": "breakfast", "date": "2026-01-05" });
    let (status, logged) = app
        .call(
            "POST",
            "/api/v1/diary",
            Some(&t),
            Some(entry.clone()),
            &[("idempotency-key", "abc")],
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{logged}");
    assert_eq!(logged["mass_g"], json!(40.5));
    let (_, again) = app
        .call(
            "POST",
            "/api/v1/diary",
            Some(&t),
            Some(entry),
            &[("idempotency-key", "abc")],
        )
        .await;
    assert_eq!(
        again["id"], logged["id"],
        "idempotent retry must not duplicate"
    );

    // Changing the food later does not rewrite history.
    let (status, _) = app
        .call(
            "PATCH",
            &format!("/api/v1/foods/{id}"),
            Some(&t),
            Some(json!({ "nutrients": { "calories": 500, "protein": 13.2 } })),
            &[],
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    let (_, day) = app
        .call("GET", "/api/v1/diary/days/2026-01-05", Some(&t), None, &[])
        .await;
    assert_eq!(day["entries"].as_array().unwrap().len(), 1);
    let kcal = day["totals"]["energy_kcal"]["amount"].as_f64().unwrap();
    assert!((kcal - 153.495).abs() < 0.01, "snapshot kcal was {kcal}");

    let (_, summary) = app
        .call(
            "GET",
            "/api/v1/summary/day?date=2026-01-05",
            Some(&t),
            None,
            &[],
        )
        .await;
    let energy = summary["nutrients"]
        .as_array()
        .unwrap()
        .iter()
        .find(|n| n["key"] == "energy_kcal")
        .unwrap();
    assert!((energy["amount"].as_f64().unwrap() - 153.5).abs() < 0.1);
}

#[tokio::test]
async fn unknown_nutrients_make_totals_partial() {
    let app = App::new().await;
    let t = app.token("read write").await;
    for (name, sodium) in [("A", Some(100.0)), ("B", None)] {
        let mut nutrients = json!({ "calories": 100 });
        if let Some(s) = sodium {
            nutrients["sodium"] = json!(s);
        }
        let (status, body) = app
            .call(
                "POST",
                "/api/v1/diary/quick-add",
                Some(&t),
                Some(json!({ "name": name, "date": "2026-02-01", "nutrients": nutrients })),
                &[],
            )
            .await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
    }
    let (_, summary) = app
        .call(
            "GET",
            "/api/v1/summary/day?date=2026-02-01",
            Some(&t),
            None,
            &[],
        )
        .await;
    let sodium = summary["nutrients"]
        .as_array()
        .unwrap()
        .iter()
        .find(|n| n["key"] == "sodium_mg")
        .unwrap();
    assert_eq!(sodium["partial"], json!(true));
    assert_eq!(sodium["coverage"], json!("1/2"));
}

#[tokio::test]
async fn destructive_delete_requires_confirmation() {
    let app = App::new().await;
    let t = app.token("read write delete").await;
    let (_, food) = app
        .call("POST", "/api/v1/foods", Some(&t), Some(oats()), &[])
        .await;
    let path = format!("/api/v1/foods/{}", food["food"]["id"].as_str().unwrap());
    let (status, preview) = app.call("DELETE", &path, Some(&t), None, &[]).await;
    assert_eq!(status, StatusCode::CONFLICT, "{preview}");
    let token = preview["confirmation_token"].as_str().unwrap().to_owned();
    let (status, _) = app
        .call(
            "DELETE",
            &path,
            Some(&t),
            None,
            &[("x-confirmation-token", "1.bad")],
        )
        .await;
    assert_ne!(status, StatusCode::OK);
    let (status, body) = app
        .call(
            "DELETE",
            &path,
            Some(&t),
            None,
            &[("x-confirmation-token", &token)],
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, _) = app.call("GET", &path, Some(&t), None, &[]).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn recipe_scales_by_cooked_weight() {
    let app = App::new().await;
    let t = app.token("read write").await;
    let (_, rice) = app
        .call(
            "POST",
            "/api/v1/foods",
            Some(&t),
            Some(json!({ "name": "Rice, raw", "nutrients": { "calories": 365 } })),
            &[],
        )
        .await;
    let (_, oil) = app
        .call(
            "POST",
            "/api/v1/foods",
            Some(&t),
            Some(json!({ "name": "Olive oil", "nutrients": { "calories": 884, "fat": 100 }, "servings": [{ "label": "tbsp", "mass_g": 13.5 }] })),
            &[],
        )
        .await;
    let recipe = json!({
        "name": "Pilaf", "servings": 4, "cooked_weight_g": 900,
        "ingredients": [
            { "food_id": rice["food"]["id"], "quantity": 300, "unit": "g" },
            { "food_id": oil["food"]["id"], "quantity": 2, "unit": "tbsp", "fraction": 0.8 }
        ]
    });
    let (status, r) = app
        .call("POST", "/api/v1/recipes", Some(&t), Some(recipe), &[])
        .await;
    assert_eq!(status, StatusCode::CREATED, "{r}");
    let total = 300.0 * 3.65 + 27.0 * 0.8 * 8.84;
    let per_serving = r["food"]["nutrients"]["energy_kcal"]["amount"]
        .as_f64()
        .unwrap();
    assert!((per_serving - total / 4.0).abs() < 0.01);
    let entry =
        json!({ "food_id": r["food"]["id"], "quantity": 225, "unit": "g", "date": "2026-03-01" });
    let (_, logged) = app
        .call("POST", "/api/v1/diary", Some(&t), Some(entry), &[])
        .await;
    let kcal = logged["nutrients"]["energy_kcal"]["amount"]
        .as_f64()
        .unwrap();
    assert!(
        (kcal - total / 4.0).abs() < 0.01,
        "225 g of 900 g is one serving, got {kcal}"
    );
}

#[tokio::test]
async fn goals_are_historical() {
    let app = App::new().await;
    let t = app.token("read write").await;
    for (from, kcal) in [("2026-01-01", 2000), ("2026-02-01", 1800)] {
        let (status, body) = app
            .call("POST", "/api/v1/goals", Some(&t), Some(json!({ "effective_from": from, "targets": { "energy_kcal": { "target": kcal } } })), &[])
            .await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
    }
    let (_, jan) = app
        .call("GET", "/api/v1/goals?date=2026-01-15", Some(&t), None, &[])
        .await;
    assert_eq!(jan["targets"]["energy_kcal"]["target"], json!(2000.0));
    let (_, feb) = app
        .call("GET", "/api/v1/goals?date=2026-02-15", Some(&t), None, &[])
        .await;
    assert_eq!(feb["targets"]["energy_kcal"]["target"], json!(1800.0));
}

#[tokio::test]
async fn export_import_round_trip() {
    let source = App::new().await;
    let t = source.token("admin").await;
    let (_, food) = source
        .call("POST", "/api/v1/foods", Some(&t), Some(oats()), &[])
        .await;
    let entry =
        json!({ "food_id": food["food"]["id"], "quantity": 40, "unit": "g", "date": "2026-04-01" });
    source
        .call("POST", "/api/v1/diary", Some(&t), Some(entry), &[])
        .await;
    let (status, export) = source
        .call("GET", "/api/v1/export", Some(&t), None, &[])
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(export["format"], json!("mynutritionpal-export"));

    let target = App::new().await;
    let t2 = target.token("admin").await;
    let (status, preview) = target
        .call(
            "POST",
            "/api/v1/import",
            Some(&t2),
            Some(export.clone()),
            &[],
        )
        .await;
    assert_eq!(status, StatusCode::CONFLICT, "{preview}");
    let token = preview["confirmation_token"].as_str().unwrap().to_owned();
    let (status, report) = target
        .call(
            "POST",
            "/api/v1/import",
            Some(&t2),
            Some(export),
            &[("x-confirmation-token", &token)],
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{report}");
    let (_, day) = target
        .call("GET", "/api/v1/diary/days/2026-04-01", Some(&t2), None, &[])
        .await;
    assert_eq!(day["entries"].as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn mcp_initialise_and_call_tool() {
    let app = App::new().await;
    let t = app.token("read write").await;
    let accept = [("accept", "application/json, text/event-stream")];
    let init = json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize",
        "params": { "protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": { "name": "test", "version": "0" } } });
    let req = Request::builder()
        .method("POST")
        .uri("/mcp")
        .header(header::HOST, "localhost")
        .header(header::AUTHORIZATION, format!("Bearer {t}"))
        .header(header::CONTENT_TYPE, "application/json")
        .header("accept", "application/json, text/event-stream")
        .body(Body::from(init.to_string()))
        .unwrap();
    let resp = app.router.clone().oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let session = resp
        .headers()
        .get("mcp-session-id")
        .unwrap()
        .to_str()
        .unwrap()
        .to_owned();
    let headers = [
        accept[0],
        ("mcp-session-id", session.as_str()),
        ("mcp-protocol-version", "2025-06-18"),
    ];
    let (status, _) = app
        .call(
            "POST",
            "/mcp",
            Some(&t),
            Some(json!({ "jsonrpc": "2.0", "method": "notifications/initialized" })),
            &headers,
        )
        .await;
    assert_eq!(status, StatusCode::ACCEPTED);

    let (_, tools) = app
        .call(
            "POST",
            "/mcp",
            Some(&t),
            Some(json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" })),
            &headers,
        )
        .await;
    let names: Vec<&str> = tools["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|t| t["name"].as_str())
        .collect();
    for expected in [
        "search_foods",
        "create_food",
        "log_food",
        "daily_summary",
        "search_external_foods",
        "set_goals",
        "today_progress",
        "intake_history",
    ] {
        assert!(names.contains(&expected), "missing tool {expected}");
    }

    let call = json!({ "jsonrpc": "2.0", "id": 3, "method": "tools/call",
        "params": { "name": "quick_add", "arguments": { "name": "Apple", "nutrients": { "calories": 95 } } } });
    let (_, result) = app
        .call("POST", "/mcp", Some(&t), Some(call), &headers)
        .await;
    assert_eq!(
        result["result"]["structuredContent"]["food_name"],
        json!("Apple"),
        "{result}"
    );

    let read = json!({ "jsonrpc": "2.0", "id": 4, "method": "resources/read", "params": { "uri": "skill://nutrition-tracking/SKILL.md" } });
    let (_, skill) = app
        .call("POST", "/mcp", Some(&t), Some(read), &headers)
        .await;
    assert!(
        skill["result"]["contents"][0]["text"]
            .as_str()
            .unwrap()
            .contains("nutrition-tracking")
    );
}

#[tokio::test]
async fn mcp_rejects_foreign_host() {
    let app = App::new().await;
    let t = app.token("read").await;
    let req = Request::builder()
        .method("POST")
        .uri("/mcp")
        .header(header::HOST, "attacker.example")
        .header(header::AUTHORIZATION, format!("Bearer {t}"))
        .header(header::CONTENT_TYPE, "application/json")
        .header("accept", "application/json, text/event-stream")
        .body(Body::from(r#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#))
        .unwrap();
    let resp = app.router.clone().oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn today_progress_and_history_windows() {
    let app = App::new().await;
    let t = app.token("read write").await;
    let (status, _) = app
        .call("POST", "/api/v1/goals", Some(&t), Some(json!({ "effective_from": "2020-01-01", "targets": { "energy_kcal": { "target": 2000 }, "protein_g": { "min": 120 } } })), &[])
        .await;
    assert_eq!(status, StatusCode::CREATED);
    let now = chrono::Utc::now();
    let recent = (now - chrono::Duration::hours(1)).to_rfc3339();
    let old = (now - chrono::Duration::days(20)).date_naive().to_string();
    for body in [
        json!({ "name": "Lunch", "nutrients": { "calories": 600, "protein": 40 }, "consumed_at": recent }),
        json!({ "name": "Old dinner", "nutrients": { "calories": 900 }, "date": old, "meal": "dinner" }),
    ] {
        let (status, b) = app
            .call("POST", "/api/v1/diary/quick-add", Some(&t), Some(body), &[])
            .await;
        assert_eq!(status, StatusCode::CREATED, "{b}");
    }

    let (status, today) = app
        .call("GET", "/api/v1/progress/today", Some(&t), None, &[])
        .await;
    assert_eq!(status, StatusCode::OK, "{today}");
    // `recent` may fall on yesterday right after midnight UTC; only assert when it is today.
    if (now - chrono::Duration::hours(1)).date_naive() == now.date_naive() {
        assert_eq!(today["calories"]["consumed_kcal"], json!(600.0), "{today}");
        assert_eq!(today["calories"]["remaining_kcal"], json!(1400.0));
        assert_eq!(today["calories"]["status"], json!("under"));
        assert_eq!(today["goal_nutrients"][0]["key"], json!("protein_g"));
    }
    assert_eq!(today["calories"]["target_kcal"], json!(2000.0));

    let total = |h: &Value| {
        h["totals"]
            .as_array()
            .unwrap()
            .iter()
            .find(|n| n["key"] == "energy_kcal")
            .map(|n| n["amount"].as_f64().unwrap())
    };
    let (_, h24) = app
        .call("GET", "/api/v1/history/24h", Some(&t), None, &[])
        .await;
    assert_eq!(total(&h24), Some(600.0), "{h24}");
    let (_, h7) = app
        .call("GET", "/api/v1/history/7d", Some(&t), None, &[])
        .await;
    assert_eq!(h7["days_in_period"], json!(7));
    assert_eq!(total(&h7), Some(600.0));
    let (_, h30) = app
        .call("GET", "/api/v1/history/30d", Some(&t), None, &[])
        .await;
    assert_eq!(total(&h30), Some(1500.0));
    assert_eq!(h30["days"].as_array().unwrap().len(), 30);
    let (_, h90) = app
        .call("GET", "/api/v1/history/90d", Some(&t), None, &[])
        .await;
    assert!(
        h90["days"].is_null() && !h90["buckets"].as_array().unwrap().is_empty(),
        "{h90}"
    );
    let (_, all) = app
        .call("GET", "/api/v1/history/all", Some(&t), None, &[])
        .await;
    assert_eq!(all["from"], json!(old));
    assert_eq!(all["entries"], json!(2));
    let (status, _) = app
        .call("GET", "/api/v1/history/1y", Some(&t), None, &[])
        .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
}

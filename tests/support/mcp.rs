use std::collections::BTreeSet;

use mynutritionpal::auth::scopes::ScopeSet;

use super::*;

async fn access_token(app: &Router, client: &str, scopes: &str) -> String {
    let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(VERIFIER.as_bytes()));
    let query = url::form_urlencoded::Serializer::new(String::new())
        .extend_pairs([
            ("response_type", "code"),
            ("client_id", client),
            ("redirect_uri", REDIRECT),
            ("code_challenge", &challenge),
            ("code_challenge_method", "S256"),
            ("scope", scopes),
            ("resource", RESOURCE),
        ])
        .finish();
    let (status, _, html) = send(app, get(&format!("/oauth/authorize?{query}"), None)).await;
    assert_eq!(status, StatusCode::OK, "{html}");
    let fields = hidden_fields(&html);
    let mut pairs: Vec<_> = fields
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect();
    pairs.extend([("password", PASSWORD), ("decision", "approve")]);
    let selected = ScopeSet::parse(scopes).unwrap();
    pairs.extend(selected.iter().map(|s| ("grant_scope", s.as_str())));
    let (status, location, body) = send(app, form("/oauth/authorize", &pairs)).await;
    assert!(status.is_redirection(), "{status} {body}");
    let code = query_param(&location.unwrap(), "code").unwrap();
    let (status, _, body) = send(
        app,
        form(
            "/oauth/token",
            &[
                ("grant_type", "authorization_code"),
                ("code", &code),
                ("redirect_uri", REDIRECT),
                ("client_id", client),
                ("code_verifier", VERIFIER),
                ("resource", RESOURCE),
            ],
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    serde_json::from_str::<Value>(&body).unwrap()["access_token"]
        .as_str()
        .unwrap()
        .to_owned()
}

pub(super) struct Mcp<'a> {
    app: &'a Router,
    token: String,
    session: String,
    protocol: String,
    info: Value,
}

impl<'a> Mcp<'a> {
    pub(super) async fn connect(app: &'a Router, token: String) -> Self {
        let mut mcp = Self {
            app,
            token,
            session: String::new(),
            protocol: String::new(),
            info: Value::Null,
        };
        let response = mcp.request("POST", Some(json!({
            "jsonrpc": "2.0", "id": 1, "method": "initialize",
            "params": {"protocolVersion": "2025-11-25", "capabilities": {}, "clientInfo": {"name": "OAuth probe", "version": "1"}}
        }))).await;
        mcp.session = response.headers()["mcp-session-id"]
            .to_str()
            .unwrap()
            .to_owned();
        mcp.info = rpc_body(response).await["result"].clone();
        mcp.protocol = mcp.info["protocolVersion"].as_str().unwrap().to_owned();
        let response = mcp
            .request(
                "POST",
                Some(json!({"jsonrpc": "2.0", "method": "notifications/initialized"})),
            )
            .await;
        assert_eq!(response.status(), StatusCode::ACCEPTED);
        mcp
    }

    async fn request(&self, method: &str, message: Option<Value>) -> axum::response::Response {
        let mut req = Request::builder()
            .method(method)
            .uri("/mcp")
            .header(header::HOST, "localhost")
            .header(header::AUTHORIZATION, format!("Bearer {}", self.token))
            .header(header::ACCEPT, "application/json, text/event-stream");
        if !self.session.is_empty() {
            req = req.header("mcp-session-id", &self.session);
        }
        if !self.protocol.is_empty() {
            req = req.header("mcp-protocol-version", &self.protocol);
        }
        let req = if let Some(body) = message {
            if self.protocol == "2026-07-28" {
                req = req.header("mcp-method", body["method"].as_str().unwrap());
                if let Some(name) = body["params"]["name"].as_str() {
                    req = req.header("mcp-name", name);
                }
            }
            req.header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(body.to_string()))
        } else {
            req.body(Body::empty())
        }
        .unwrap();
        self.app.clone().oneshot(req).await.unwrap()
    }

    async fn rpc(&self, method: &str, params: Value) -> Value {
        rpc_body(
            self.request(
                "POST",
                Some(json!({
                    "jsonrpc": "2.0", "id": 2, "method": method, "params": params
                })),
            )
            .await,
        )
        .await
    }

    async fn result(&self, method: &str, params: Value) -> Value {
        let response = self.rpc(method, params).await;
        assert!(response.get("result").is_some(), "{method}: {response}");
        response["result"].clone()
    }

    pub(super) async fn tool(&self, name: &str, arguments: &Value) -> Result<Value, Value> {
        let result = self
            .result("tools/call", json!({"name": name, "arguments": arguments}))
            .await;
        let text = result["content"][0]["text"].as_str();
        if result["isError"] == true {
            Err(serde_json::from_str(text.unwrap()).unwrap())
        } else {
            Ok(result
                .get("structuredContent")
                .cloned()
                .unwrap_or_else(|| json!(text)))
        }
    }
}

async fn rpc_body(response: axum::response::Response) -> Value {
    let status = response.status();
    let bytes = to_bytes(response.into_body(), 4 << 20).await.unwrap();
    let body = std::str::from_utf8(&bytes).unwrap();
    assert_eq!(status, StatusCode::OK, "{body}");
    if let Ok(json) = serde_json::from_str(body) {
        return json;
    }
    body.lines()
        .filter_map(|line| line.strip_prefix("data:"))
        .filter_map(|line| serde_json::from_str::<Value>(line.trim()).ok())
        .find(|v| v.get("id").is_some())
        .unwrap_or_else(|| panic!("No JSON-RPC response: {body}"))
}

struct Tools<'a> {
    full: Mcp<'a>,
    read: Mcp<'a>,
    write: Mcp<'a>,
    checked: BTreeSet<String>,
}

impl Tools<'_> {
    async fn run(&mut self, name: &str, required: &str, args: Value) -> Value {
        self.check_scope(name, required, &args).await;
        self.full
            .tool(name, &args)
            .await
            .unwrap_or_else(|e| panic!("{name}: {e}"))
    }

    async fn check_scope(&mut self, name: &str, required: &str, args: &Value) {
        let restricted = if required.ends_with(":write") {
            &self.read
        } else {
            &self.write
        };
        let error = restricted.tool(name, args).await.expect_err(name);
        assert_eq!(error["error"], "insufficient_scope", "{name}: {error}");
        assert_eq!(
            error["message"],
            format!("missing required scope `{required}`"),
            "{name}"
        );
        self.checked.insert(name.to_owned());
    }

    async fn confirm(&mut self, name: &str, required: &str, mut args: Value) -> Value {
        self.check_scope(name, required, &args).await;
        let preview = self.full.tool(name, &args).await.expect_err(name);
        assert_eq!(
            preview["error"], "confirmation_required",
            "{name}: {preview}"
        );
        assert!(preview["preview"].is_object(), "{name}: {preview}");
        let token = preview["confirmation_token"].as_str().unwrap();
        args["confirmation_token"] = json!("invalid");
        let rejected = self.full.tool(name, &args).await.expect_err(name);
        assert_eq!(rejected["error"], "validation_error", "{name}: {rejected}");
        args["confirmation_token"] = json!(token);
        self.full
            .tool(name, &args)
            .await
            .unwrap_or_else(|e| panic!("{name}: {e}"))
    }
}

#[tokio::test]
async fn every_mcp_tool_and_protocol_surface_with_oauth() {
    let dir = tempfile::tempdir().unwrap();
    let ledger = Ledger::open(Config::for_tests(dir.path().join("mcp.db")))
        .await
        .unwrap();
    let app = mynutritionpal::server::app(ledger, CancellationToken::new()).unwrap();
    let registration = register(&app).await;
    let client = registration["client_id"].as_str().unwrap();
    let mut t = Tools {
        full: Mcp::connect(
            &app,
            access_token(&app, client, "read write delete data:import data:export").await,
        )
        .await,
        read: Mcp::connect(&app, access_token(&app, client, "read").await).await,
        write: Mcp::connect(&app, access_token(&app, client, "write").await).await,
        checked: BTreeSet::new(),
    };
    protocol_catalogs(&t.full, &t.write).await;
    food_and_diary(&mut t).await;
    analytics_and_exchange(&mut t).await;

    let tools = t.full.result("tools/list", json!({})).await;
    let listed = tools["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| {
            assert_eq!(tool["inputSchema"]["type"], "object", "{tool}");
            tool["name"].as_str().unwrap().to_owned()
        })
        .collect::<BTreeSet<_>>();
    assert_eq!(
        t.checked, listed,
        "every advertised tool needs a scope and behavior check"
    );
    assert_eq!(
        t.full.request("DELETE", None).await.status(),
        StatusCode::ACCEPTED
    );
    assert_eq!(
        t.full.request("GET", None).await.status(),
        StatusCode::NOT_FOUND
    );
    let (status, _, _) = send(&app, form("/oauth/revoke", &[("token", &t.read.token)])).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        t.read.request("GET", None).await.status(),
        StatusCode::UNAUTHORIZED
    );
}

async fn protocol_catalogs(mcp: &Mcp<'_>, restricted: &Mcp<'_>) {
    let instructions = mcp.info["instructions"].as_str().unwrap();
    assert!(instructions.contains("client-native cards") && instructions.contains("Markdown"));
    let icons = json!([{
        "src": "http://localhost:8080/logo.png",
        "mimeType": "image/png",
        "sizes": ["410x410"],
    }]);
    assert_eq!(mcp.info["serverInfo"]["icons"], icons);
    assert_eq!(mcp.protocol, "2025-11-25");
    assert_eq!(mcp.result("ping", json!({})).await, json!({}));
    let stream = mcp.request("GET", None).await;
    assert_eq!(stream.status(), StatusCode::OK);
    assert_eq!(stream.headers()[header::CONTENT_TYPE], "text/event-stream");
    drop(stream);

    let stateless = Mcp {
        app: mcp.app,
        token: mcp.token.clone(),
        session: String::new(),
        protocol: "2026-07-28".into(),
        info: Value::Null,
    };
    let meta = json!({
        "io.modelcontextprotocol/protocolVersion": stateless.protocol,
        "io.modelcontextprotocol/clientCapabilities": {},
    });
    let discovery = stateless
        .result("server/discover", json!({"_meta": meta}))
        .await;
    assert_eq!(discovery["instructions"], instructions);
    assert_eq!(
        discovery["_meta"]["io.modelcontextprotocol/serverInfo"]["icons"],
        icons
    );
    assert!(
        discovery["supportedVersions"]
            .as_array()
            .unwrap()
            .contains(&json!(stateless.protocol))
    );
    let result = stateless
        .result(
            "tools/call",
            json!({
                "_meta": meta, "name": "search_foods", "arguments": {}
            }),
        )
        .await;
    assert_eq!(result["structuredContent"]["count"], 0);

    let prompts = mcp.result("prompts/list", json!({})).await;
    let names = prompts["prompts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["name"].as_str().unwrap())
        .collect::<BTreeSet<_>>();
    assert_eq!(names, BTreeSet::from(["log-meal", "review"]));
    for (name, arguments, needle) in [
        (
            "log-meal",
            json!({"description": "50 g oats", "meal": "breakfast"}),
            "50 g oats",
        ),
        ("review", json!({"period": "week"}), "this week"),
    ] {
        let prompt = mcp
            .result("prompts/get", json!({"name": name, "arguments": arguments}))
            .await;
        assert!(
            prompt["messages"][0]["content"]["text"]
                .as_str()
                .unwrap()
                .contains(needle)
        );
    }
    assert!(mcp.rpc("prompts/get", json!({"name": "unknown"})).await["error"].is_object());
    assert_eq!(
        mcp.result("resources/templates/list", json!({})).await["resourceTemplates"],
        json!([])
    );

    let listed = mcp.result("resources/list", json!({})).await;
    let actual = listed["resources"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["uri"].as_str().unwrap())
        .collect::<BTreeSet<_>>();
    let skill_uris = [
        "skill://nutrition-calculation/SKILL.md",
        "skill://nutrition-presentation/SKILL.md",
        "skill://nutrition-tracking/SKILL.md",
    ];
    let dynamic = [
        "mynutritionpal://nutrients",
        "mynutritionpal://diary/today",
        "mynutritionpal://goals/current",
    ];
    assert_eq!(actual, skill_uris.into_iter().chain(dynamic).collect());
    let skills = mcp.result("skills/list", json!({})).await;
    assert_eq!(
        skills["skills"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| s["uri"].as_str().unwrap())
            .collect::<BTreeSet<_>>(),
        BTreeSet::from(skill_uris)
    );
    for uri in skill_uris {
        let skill = mcp.result("skills/get", json!({"uri": uri})).await;
        assert_eq!(skill["skill"]["uri"], uri);
        let (directory, _) = uri.rsplit_once('/').unwrap();
        let listing = mcp
            .result("resources/directory/read", json!({"uri": directory}))
            .await;
        assert!(
            listing["resources"]
                .as_array()
                .unwrap()
                .iter()
                .any(|r| r["uri"] == uri)
        );
        let resource = mcp.result("resources/read", json!({"uri": uri})).await;
        let text = resource["contents"][0]["text"].as_str().unwrap();
        assert!(text.starts_with("---\nname:"));
        if uri.contains("nutrition-presentation") {
            assert!(text.contains("Markdown table") && text.contains("progress bar"));
            assert!(text.contains("#0C69E6") && text.contains("#10B47B"));
        }
    }
    let dir = mcp
        .result(
            "resources/directory/read",
            json!({"uri": "skill://nutrition-tracking/references"}),
        )
        .await;
    let names = dir["resources"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["uri"].as_str().unwrap())
        .collect::<BTreeSet<_>>();
    let references = [
        "skill://nutrition-tracking/references/data-model.md",
        "skill://nutrition-tracking/references/portion-math.md",
    ];
    assert_eq!(names, BTreeSet::from(references));
    for uri in references {
        assert!(
            !mcp.result("resources/read", json!({"uri": uri})).await["contents"][0]["text"]
                .as_str()
                .unwrap()
                .is_empty()
        );
    }
    for (uri, scope) in dynamic
        .into_iter()
        .zip(["foods:read", "diary:read", "goals:read"])
    {
        let data = mcp.result("resources/read", json!({"uri": uri})).await;
        let content = &data["contents"][0];
        assert_eq!(content["mimeType"], "application/json");
        let parsed: Value = serde_json::from_str(content["text"].as_str().unwrap()).unwrap();
        if uri.ends_with("current") {
            assert!(parsed.is_null());
        } else if uri.ends_with("today") {
            assert_eq!(parsed["entries"], 0);
        } else {
            assert!(!parsed.as_array().unwrap().is_empty());
        }
        let error = restricted.rpc("resources/read", json!({"uri": uri})).await;
        assert_eq!(
            error["error"]["data"]["error"], "insufficient_scope",
            "{error}"
        );
        assert_eq!(
            error["error"]["data"]["message"],
            format!("missing required scope `{scope}`")
        );
    }
    for method in ["resources/read", "skills/get", "resources/directory/read"] {
        assert!(
            mcp.rpc(method, json!({"uri": "skill://unknown"})).await["error"].is_object(),
            "{method}"
        );
    }
}

async fn food_and_diary(t: &mut Tools<'_>) {
    let read = "foods:read";
    let write = "foods:write";
    assert_eq!(t.run("search_foods", read, json!({})).await["count"], 0);
    assert!(
        t.run("list_nutrients", read, json!({})).await["count"]
            .as_u64()
            .unwrap()
            > 0
    );
    assert_eq!(
        t.run(
            "define_nutrient",
            write,
            json!({"key": "leucine_g", "name": "Leucine", "unit": "g"})
        )
        .await["key"],
        "leucine_g"
    );
    let food = t.run("create_food", write, json!({
        "name": "Oats", "barcode": "012345678905", "nutrients": {"calories": 380, "protein": 13},
        "sources": [{"kind": "provider", "provider": "off", "external_id": "fixture-oats"}],
    })).await;
    let id = food["food"]["id"].as_str().unwrap();
    assert_eq!(
        t.run("get_food", read, json!({"id": id})).await["name"],
        "Oats"
    );
    assert_eq!(
        t.run("find_barcode", read, json!({"barcode": "012345678905"}))
            .await["food"]["id"],
        id
    );
    let external = t
        .run(
            "search_external_foods",
            read,
            json!({"query": "oats", "providers": ["off"]}),
        )
        .await;
    assert_eq!(external["providers"][0]["provider"], "off");
    assert_eq!(external["providers"][0]["results"], json!([]));
    assert!(
        external["providers"][0]["error"]
            .as_str()
            .unwrap()
            .contains("not enabled")
    );
    assert_eq!(
        t.run(
            "import_external_food",
            write,
            json!({"provider": "off", "external_id": "fixture-oats"})
        )
        .await["food"]["id"],
        id
    );
    assert_eq!(
        t.run(
            "update_food",
            write,
            json!({"id": id, "patch": {"name": "Rolled oats"}})
        )
        .await["food"]["name"],
        "Rolled oats"
    );
    assert!(t.run("archive_food", write, json!({"id": id})).await["archived_at"].is_string());
    assert_eq!(
        t.run("search_foods", read, json!({"query": "rolled oats"}))
            .await["count"],
        0
    );
    t.run("archive_food", write, json!({"id": id, "archived": false}))
        .await;
    assert_eq!(
        t.run("search_foods", read, json!({"query": "rolled oats"}))
            .await["count"],
        1
    );

    let item = json!({"food_id": id, "quantity": 50, "unit": "g"});
    let recipe = json!({"name": "Porridge", "ingredients": [item], "servings": 2});
    assert_eq!(
        t.run("preview_recipe", read, recipe.clone()).await["ingredients"][0]["food_id"],
        id
    );
    let recipe = t.run("create_recipe", write, recipe).await;
    let recipe_id = recipe["food"]["id"].as_str().unwrap();
    assert_eq!(
        t.run("get_recipe", read, json!({"id": recipe_id})).await["food"]["name"],
        "Porridge"
    );
    assert_eq!(
        t.run(
            "update_recipe",
            write,
            json!({"id": recipe_id, "patch": {"name": "Breakfast porridge"}})
        )
        .await["food"]["name"],
        "Breakfast porridge"
    );

    assert_eq!(t.run("list_saved_meals", read, json!({})).await["count"], 0);
    let meal = t
        .run(
            "create_saved_meal",
            write,
            json!({"name": "Breakfast", "items": [item]}),
        )
        .await;
    let meal_id = meal["id"].as_str().unwrap();
    assert_eq!(
        t.run(
            "update_saved_meal",
            write,
            json!({"id": meal_id, "meal": {"name": "Usual", "items": [item]}})
        )
        .await["name"],
        "Usual"
    );
    assert_eq!(t.run("list_saved_meals", read, json!({})).await["count"], 1);

    let read = "diary:read";
    let write = "diary:write";
    assert_eq!(
        t.run("get_diary", read, json!({"date": "today"})).await["entries"],
        json!([])
    );
    assert_eq!(
        t.run(
            "log_saved_meal",
            write,
            json!({"meal_id": meal_id, "meal": "breakfast"})
        )
        .await["count"],
        1
    );
    let entry = t.run("log_food", write, item).await;
    let entry_id = entry["id"].as_str().unwrap();
    assert_eq!(
        t.run(
            "update_diary_entry",
            write,
            json!({"id": entry_id, "patch": {"quantity": 75}})
        )
        .await["quantity"],
        75.0
    );
    assert_eq!(
        t.run("delete_diary_entry", "delete", json!({"id": entry_id}))
            .await["deleted"],
        true
    );
    assert_eq!(
        t.run(
            "quick_add",
            write,
            json!({"name": "Apple", "nutrients": {"calories": 95}})
        )
        .await["food_name"],
        "Apple"
    );
    assert_eq!(
        t.run(
            "list_diary_entries",
            read,
            json!({"from": "today", "to": "today"})
        )
        .await["count"],
        2
    );
    assert!(
        !t.run("recent_foods", read, json!({})).await["result"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        t.run(
            "copy_diary_entries",
            write,
            json!({"from_date": "today", "to_date": "yesterday"})
        )
        .await["count"],
        2
    );
    assert_eq!(
        t.confirm("clear_diary_day", "delete", json!({"date": "yesterday"}))
            .await["count"],
        2
    );
    assert_eq!(
        t.run("clear_diary_day", "delete", json!({"date": "yesterday"}))
            .await["count"],
        0
    );
    assert_eq!(
        t.run("delete_saved_meal", "delete", json!({"id": meal_id}))
            .await["deleted"],
        true
    );
    assert_eq!(
        t.confirm("delete_food", "delete", json!({"id": recipe_id}))
            .await["deleted"],
        true
    );
    assert_eq!(
        t.confirm("delete_food", "delete", json!({"id": id})).await["deleted"],
        true
    );
    assert_eq!(
        t.full
            .tool("get_food", &json!({"id": id}))
            .await
            .unwrap_err()["error"],
        "not_found"
    );
}

async fn analytics_and_exchange(t: &mut Tools<'_>) {
    let older = t
        .run(
            "set_goals",
            "goals:write",
            json!({
                "effective_from": "yesterday", "targets": {"energy_kcal": {"target": 1900}}
            }),
        )
        .await;
    let goal = t
        .run(
            "set_goals",
            "goals:write",
            json!({"targets": {"energy_kcal": {"target": 2000}}}),
        )
        .await;
    assert_eq!(
        t.run("get_goals", "goals:read", json!({})).await["goals"]["id"],
        goal["id"]
    );
    let history = t.run("goal_history", "goals:read", json!({})).await;
    assert_eq!(history["count"], 2);
    assert_eq!(history["items"][0]["id"], goal["id"]);
    assert_eq!(history["items"][1]["id"], older["id"]);
    assert_eq!(
        t.run("daily_summary", "diary:read", json!({})).await["entries"],
        2
    );
    assert_eq!(
        t.run("today_progress", "diary:read", json!({})).await["entries"],
        2
    );
    assert_eq!(
        t.run("intake_history", "diary:read", json!({"window": "7d"}))
            .await["entries"],
        2
    );
    assert_eq!(
        t.run("period_summary", "diary:read", json!({})).await["days"]
            .as_array()
            .unwrap()
            .len(),
        7
    );
    assert_eq!(
        t.run("period_summary", "diary:read", json!({"period": "day"}))
            .await["days"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        t.run(
            "period_summary",
            "diary:read",
            json!({"from": "today", "to": "today"})
        )
        .await["days"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    let range = json!({"metric": "energy_kcal", "from": "today", "to": "today"});
    assert_eq!(
        t.run("nutrient_trend", "diary:read", range).await["count"],
        1
    );
    let sources = t
        .run(
            "top_sources",
            "diary:read",
            json!({"nutrient": "energy_kcal", "from": "today", "to": "today"}),
        )
        .await;
    assert_eq!(sources["foods"].as_array().unwrap().len(), 2);

    let metric = t
        .run("record_body_metric", "body:write", json!({"weight": 70}))
        .await;
    assert_eq!(metric["weight_kg"], 70.0);
    assert_eq!(
        t.run("list_body_metrics", "body:read", json!({})).await["count"],
        1
    );
    assert_eq!(
        t.run(
            "nutrient_trend",
            "body:read",
            json!({"metric": "weight", "from": "today", "to": "today"})
        )
        .await["count"],
        1
    );
    assert_eq!(
        t.run("delete_body_metric", "delete", json!({"id": metric["id"]}))
            .await["deleted"],
        true
    );
    assert_eq!(
        t.run("list_body_metrics", "body:read", json!({})).await["count"],
        0
    );
    let export = t
        .run("export_data", "data:export", json!({"format": "json"}))
        .await;
    let diary = t
        .run("export_data", "data:export", json!({"format": "diary_csv"}))
        .await;
    assert!(diary.as_str().unwrap().contains("Apple"));
    let body = t
        .run("export_data", "data:export", json!({"format": "body_csv"}))
        .await;
    assert!(body.as_str().unwrap().contains("weight_kg"));
    assert_eq!(
        t.confirm(
            "import_data",
            "data:import",
            json!({"format": "json", "data": export.to_string()})
        )
        .await["applied"],
        true
    );
    let row = "date,food,energy_kcal\n2026-01-01,Imported cereal,100\n";
    assert_eq!(
        t.confirm(
            "import_data",
            "data:import",
            json!({"format": "diary_csv", "data": row})
        )
        .await["applied"],
        true
    );
    let row = "date,weight_kg\n2026-01-01,70\n";
    assert_eq!(
        t.confirm(
            "import_data",
            "data:import",
            json!({"format": "body_csv", "data": row})
        )
        .await["applied"],
        true
    );
}

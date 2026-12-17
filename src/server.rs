//! HTTP server wiring: REST API, OAuth endpoints and the MCP endpoint.

use std::{sync::Arc, time::Duration};

use axum::{
    Json, Router,
    extract::{Request, State},
    http::{HeaderValue, StatusCode, header},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::get,
};
use rmcp::{
    handler::server::skill_catalog::SkillCatalog,
    transport::streamable_http_server::{
        StreamableHttpServerConfig, StreamableHttpService, session::local::LocalSessionManager,
    },
};
use serde_json::json;
use tokio_util::sync::CancellationToken;
use tower_http::{limit::RequestBodyLimitLayer, trace::TraceLayer};

use crate::{
    Ledger, api,
    auth::oauth,
    branding::LOGO_PATH,
    error::{Error, Result},
    mcp::{self, MyNutritionPalMcp},
};

const MAX_BODY_BYTES: usize = 16 * 1024 * 1024;

/// Builds the full application router.
pub fn app(ledger: Arc<Ledger>, shutdown: CancellationToken) -> Result<Router> {
    let skills_dir = ledger
        .config()
        .database
        .parent()
        .map_or_else(|| std::path::PathBuf::from("skills"), |p| p.join("skills"));
    mcp::materialise_skills(&skills_dir)
        .map_err(|e| Error::Internal(format!("write skills to {}: {e}", skills_dir.display())))?;
    let skills = Arc::new(
        SkillCatalog::from_dir(&skills_dir)
            .map_err(|e| Error::Internal(format!("load skills: {e}")))?,
    );

    let mcp_ledger = Arc::clone(&ledger);
    let mcp_service = StreamableHttpService::new(
        move || {
            Ok(MyNutritionPalMcp::new(
                Arc::clone(&mcp_ledger),
                Arc::clone(&skills),
            ))
        },
        Arc::new(LocalSessionManager::default()),
        StreamableHttpServerConfig::default()
            .with_allowed_hosts(ledger.config().mcp_allowed_hosts())
            .with_sse_keep_alive(Some(Duration::from_secs(15)))
            .with_cancellation_token(shutdown.child_token()),
    );
    let mcp_router =
        Router::new()
            .route_service("/mcp", mcp_service)
            .layer(middleware::from_fn_with_state(
                Arc::clone(&ledger),
                require_bearer,
            ));

    Ok(Router::new()
        .route("/", get(index))
        .route("/healthz", get(healthz))
        .route(LOGO_PATH, get(logo))
        .route("/favicon.ico", get(logo))
        .nest("/api/v1", api::router())
        .merge(oauth::router())
        .with_state(Arc::clone(&ledger))
        .merge(mcp_router)
        .layer(RequestBodyLimitLayer::new(MAX_BODY_BYTES))
        .layer(TraceLayer::new_for_http()))
}

/// Authenticates MCP requests and attaches the [`crate::auth::scopes::Actor`].
async fn require_bearer(
    State(ledger): State<Arc<Ledger>>,
    mut req: Request,
    next: Next,
) -> Response {
    let token = api::bearer(req.headers()).map(str::to_owned);
    let actor = match token {
        Some(t) => ledger.authenticate(&t).await,
        None => Err(Error::Unauthorized),
    };
    match actor {
        Ok(actor) => {
            req.extensions_mut().insert(actor);
            next.run(req).await
        }
        Err(Error::Unauthorized) => {
            let mut resp = (
                StatusCode::UNAUTHORIZED,
                Json(json!({ "error": "unauthorized", "message": "a valid bearer token is required" })),
            )
                .into_response();
            if let Ok(v) = HeaderValue::from_str(&oauth::www_authenticate(&ledger)) {
                resp.headers_mut().insert(header::WWW_AUTHENTICATE, v);
            }
            resp
        }
        Err(e) => e.into_response(),
    }
}

async fn logo() -> impl IntoResponse {
    (
        [
            (header::CONTENT_TYPE, "image/png"),
            (header::CACHE_CONTROL, "public, max-age=86400"),
        ],
        include_bytes!("../assets/logo.png").as_slice(),
    )
}

async fn index(State(ledger): State<Arc<Ledger>>) -> impl IntoResponse {
    let base = ledger.config().base_url();
    Json(json!({
        "name": "MyNutritionPal",
        "version": env!("CARGO_PKG_VERSION"),
        "mcp": format!("{base}/mcp"),
        "api": format!("{base}/api/v1"),
        "oauth_metadata": format!("{base}/.well-known/oauth-authorization-server"),
        "docs": "https://github.com/ashwnn/mynutritionpal",
    }))
}

async fn healthz(State(ledger): State<Arc<Ledger>>) -> StatusCode {
    match sqlx::query_scalar::<_, i64>("SELECT 1")
        .fetch_one(ledger.pool())
        .await
    {
        Ok(_) => StatusCode::OK,
        Err(_) => StatusCode::SERVICE_UNAVAILABLE,
    }
}

/// Runs the server until Ctrl-C / SIGTERM.
pub async fn serve(ledger: Arc<Ledger>) -> Result<()> {
    let shutdown = CancellationToken::new();
    let app = app(Arc::clone(&ledger), shutdown.clone())?;
    let listener = tokio::net::TcpListener::bind(ledger.config().bind)
        .await
        .map_err(|e| Error::Internal(format!("bind {}: {e}", ledger.config().bind)))?;
    tracing::info!(
        bind = %ledger.config().bind,
        public_url = ledger.config().base_url(),
        "MyNutritionPal listening"
    );
    if crate::db::get_setting(ledger.pool(), "owner_password_hash")
        .await?
        .is_none()
    {
        tracing::warn!(
            "no owner password set: OAuth (remote MCP clients) is unavailable until MYNUTRITIONPAL_OWNER_PASSWORD is set"
        );
    }
    let signal = shutdown.clone();
    axum::serve(listener, app)
        .with_graceful_shutdown(async move {
            shutdown_signal().await;
            signal.cancel();
        })
        .await
        .map_err(|e| Error::Internal(format!("server: {e}")))
}

async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    let terminate = async {
        if let Ok(mut s) = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        {
            s.recv().await;
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();
    tokio::select! {
        () = ctrl_c => {},
        () = terminate => {},
    }
}

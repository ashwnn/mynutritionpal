//! REST API under `/api/v1`, a thin layer over the shared [`Ledger`] service.

use std::sync::Arc;

use axum::{
    Json, Router,
    body::Bytes,
    extract::{FromRequestParts, Path, Query, State},
    http::{HeaderMap, HeaderValue, StatusCode, header, request::Parts},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{
    Ledger,
    auth::{NewToken, oauth, scopes::Actor},
    error::Error,
    service::{
        CreateFood, EntryPatch, ExportDocument, FoodPatch, FoodQuery, ImportExternal, LogFood,
        LogMeal, MealInput, NewNutrient, Period, QuickAdd, RecipeInput, RecipePatch,
        RecordBodyMetric, SetGoals,
    },
};

type AppState = State<Arc<Ledger>>;
type ApiResult<T = Json<Value>> = std::result::Result<T, ApiError>;

/// Error wrapper adding `WWW-Authenticate` to 401 responses.
pub struct ApiError {
    error: Error,
    www_authenticate: Option<String>,
}

impl From<Error> for ApiError {
    fn from(error: Error) -> Self {
        Self {
            error,
            www_authenticate: None,
        }
    }
}

impl From<serde_json::Error> for ApiError {
    fn from(e: serde_json::Error) -> Self {
        Error::validation(format!("invalid JSON: {e}")).into()
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let unauthorized = matches!(self.error, Error::Unauthorized);
        let mut resp = self.error.into_response();
        if unauthorized
            && let Some(v) = self
                .www_authenticate
                .and_then(|v| HeaderValue::from_str(&v).ok())
        {
            resp.headers_mut().insert(header::WWW_AUTHENTICATE, v);
        }
        resp
    }
}

fn json<T: Serialize>(value: T) -> ApiResult {
    Ok(Json(serde_json::to_value(value)?))
}

/// The authenticated caller plus request-level options.
pub struct Ctx {
    actor: Actor,
    idempotency_key: Option<String>,
    confirmation: Option<String>,
}

pub(crate) fn bearer(headers: &HeaderMap) -> Option<&str> {
    let value = headers.get(header::AUTHORIZATION)?.to_str().ok()?;
    let (scheme, token) = value.split_once(' ')?;
    scheme
        .eq_ignore_ascii_case("bearer")
        .then_some(token.trim())
}

impl FromRequestParts<Arc<Ledger>> for Ctx {
    type Rejection = ApiError;

    async fn from_request_parts(
        parts: &mut Parts,
        ledger: &Arc<Ledger>,
    ) -> std::result::Result<Self, Self::Rejection> {
        let unauthorized = || ApiError {
            error: Error::Unauthorized,
            www_authenticate: Some(oauth::www_authenticate(ledger)),
        };
        let token = bearer(&parts.headers).ok_or_else(unauthorized)?;
        let actor = ledger.authenticate(token).await.map_err(|e| match e {
            Error::Unauthorized => unauthorized(),
            other => other.into(),
        })?;
        let header_str = |name: &str| {
            parts
                .headers
                .get(name)
                .and_then(|v| v.to_str().ok())
                .map(str::to_owned)
        };
        let query_confirm = parts.uri.query().and_then(|q| {
            url::form_urlencoded::parse(q.as_bytes())
                .find(|(k, _)| k == "confirm")
                .map(|(_, v)| v.into_owned())
        });
        Ok(Self {
            actor,
            idempotency_key: header_str("idempotency-key"),
            confirmation: header_str("x-confirmation-token").or(query_confirm),
        })
    }
}

impl Ctx {
    fn key(&self) -> Option<&str> {
        self.idempotency_key.as_deref()
    }

    fn confirm(&self) -> Option<&str> {
        self.confirmation.as_deref()
    }
}

/// Routes mounted under `/api/v1`.
pub fn router() -> Router<Arc<Ledger>> {
    Router::new()
        .route("/health", get(health))
        .route("/me", get(me))
        .route("/nutrients", get(list_nutrients).post(define_nutrient))
        .route("/foods", get(search_foods).post(create_food))
        .route("/foods/recent", get(recent_foods))
        .route("/foods/barcode/{code}", get(barcode))
        .route(
            "/foods/{id}",
            get(get_food).patch(update_food).delete(delete_food),
        )
        .route("/foods/{id}/archive", post(archive_food))
        .route("/foods/{id}/unarchive", post(unarchive_food))
        .route("/providers", get(providers))
        .route("/providers/search", get(provider_search))
        .route("/providers/import", post(provider_import))
        .route("/recipes", post(create_recipe))
        .route("/recipes/preview", post(preview_recipe))
        .route(
            "/recipes/{id}",
            get(get_recipe).patch(update_recipe).delete(delete_food),
        )
        .route("/meals", get(list_meals).post(create_meal))
        .route(
            "/meals/{id}",
            get(get_meal).put(update_meal).delete(delete_meal),
        )
        .route("/meals/{id}/log", post(log_meal))
        .route("/diary", get(list_entries).post(log_food))
        .route("/diary/quick-add", post(quick_add))
        .route("/diary/copy", post(copy_entries))
        .route("/diary/days/{date}", get(get_day).delete(clear_day))
        .route(
            "/diary/entries/{id}",
            get(get_entry).patch(update_entry).delete(delete_entry),
        )
        .route("/goals", get(get_goals).post(set_goals))
        .route("/goals/history", get(goal_history))
        .route("/progress/today", get(today_progress))
        .route("/history/{window}", get(intake_history))
        .route("/summary", get(range_summary))
        .route("/summary/{period}", get(period_summary))
        .route("/trends/{metric}", get(trend))
        .route("/analytics/top-sources", get(top_sources))
        .route("/body-metrics", get(list_body).post(record_body))
        .route("/body-metrics/{id}", axum::routing::delete(delete_body))
        .route("/export", get(export_json))
        .route("/export/{kind}", get(export_csv))
        .route("/import", post(import_json))
        .route("/import/{kind}", post(import_csv))
        .route("/admin/tokens", get(list_tokens).post(create_token))
        .route("/admin/tokens/{id}", axum::routing::delete(revoke_token))
        .route("/admin/clients", get(list_clients))
        .route("/admin/clients/{id}", axum::routing::delete(revoke_client))
        .route("/admin/backup", post(backup))
        .route("/admin/audit", get(audit_log))
}

async fn health(State(ledger): AppState) -> Response {
    let db_ok = sqlx::query_scalar::<_, i64>("SELECT 1")
        .fetch_one(ledger.pool())
        .await
        .is_ok();
    let status = if db_ok {
        StatusCode::OK
    } else {
        StatusCode::SERVICE_UNAVAILABLE
    };
    (status, Json(json!({ "status": if db_ok { "ok" } else { "degraded" }, "version": env!("CARGO_PKG_VERSION") }))).into_response()
}

async fn me(ctx: Ctx, State(ledger): AppState) -> ApiResult {
    Ok(Json(json!({
        "actor": ctx.actor.id,
        "label": ctx.actor.label,
        "scopes": ctx.actor.scopes.to_string(),
        "timezone": ledger.config().timezone.name(),
        "today": ledger.config().today(),
        "dv_reference": ledger.config().dv_reference,
    })))
}

async fn list_nutrients(ctx: Ctx, State(l): AppState) -> ApiResult {
    json(l.list_nutrients(&ctx.actor)?)
}

async fn define_nutrient(
    ctx: Ctx,
    State(l): AppState,
    Json(b): Json<NewNutrient>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    Ok((
        StatusCode::CREATED,
        json(l.define_nutrient(&ctx.actor, b).await?)?,
    ))
}

async fn search_foods(ctx: Ctx, State(l): AppState, Query(q): Query<FoodQuery>) -> ApiResult {
    json(l.search_foods(&ctx.actor, q).await?)
}

async fn create_food(
    ctx: Ctx,
    State(l): AppState,
    Json(b): Json<CreateFood>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    Ok((
        StatusCode::CREATED,
        json(l.create_food(&ctx.actor, b, ctx.key()).await?)?,
    ))
}

#[derive(Deserialize)]
struct LimitQuery {
    #[serde(default)]
    limit: Option<u32>,
}

async fn recent_foods(ctx: Ctx, State(l): AppState, Query(q): Query<LimitQuery>) -> ApiResult {
    json(l.recent_foods(&ctx.actor, q.limit.unwrap_or(20)).await?)
}

async fn barcode(ctx: Ctx, State(l): AppState, Path(code): Path<String>) -> ApiResult {
    json(l.lookup_barcode(&ctx.actor, &code).await?)
}

async fn get_food(ctx: Ctx, State(l): AppState, Path(id): Path<String>) -> ApiResult {
    json(l.get_food(&ctx.actor, &id).await?)
}

async fn update_food(
    ctx: Ctx,
    State(l): AppState,
    Path(id): Path<String>,
    Json(b): Json<FoodPatch>,
) -> ApiResult {
    json(l.update_food(&ctx.actor, &id, b).await?)
}

async fn delete_food(ctx: Ctx, State(l): AppState, Path(id): Path<String>) -> ApiResult {
    json(l.delete_food(&ctx.actor, &id, ctx.confirm()).await?)
}

async fn archive_food(ctx: Ctx, State(l): AppState, Path(id): Path<String>) -> ApiResult {
    json(l.set_food_archived(&ctx.actor, &id, true).await?)
}

async fn unarchive_food(ctx: Ctx, State(l): AppState, Path(id): Path<String>) -> ApiResult {
    json(l.set_food_archived(&ctx.actor, &id, false).await?)
}

async fn providers(ctx: Ctx, State(l): AppState) -> ApiResult {
    ctx.actor.require(crate::auth::scopes::Scope::FoodsRead)?;
    json(l.providers().info())
}

#[derive(Deserialize)]
struct ProviderSearch {
    q: String,
    #[serde(default)]
    providers: Option<String>,
    #[serde(default)]
    limit: Option<usize>,
}

async fn provider_search(
    ctx: Ctx,
    State(l): AppState,
    Query(q): Query<ProviderSearch>,
) -> ApiResult {
    let providers: Vec<String> = q
        .providers
        .as_deref()
        .map(|p| {
            p.split(',')
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty())
                .collect()
        })
        .unwrap_or_default();
    json(
        l.search_external(&ctx.actor, &q.q, &providers, q.limit.unwrap_or(5))
            .await?,
    )
}

async fn provider_import(
    ctx: Ctx,
    State(l): AppState,
    Json(b): Json<ImportExternal>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    Ok((
        StatusCode::CREATED,
        json(l.import_external(&ctx.actor, b, ctx.key()).await?)?,
    ))
}

async fn create_recipe(
    ctx: Ctx,
    State(l): AppState,
    Json(b): Json<RecipeInput>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    Ok((
        StatusCode::CREATED,
        json(l.create_recipe(&ctx.actor, b, ctx.key()).await?)?,
    ))
}

async fn preview_recipe(ctx: Ctx, State(l): AppState, Json(b): Json<RecipeInput>) -> ApiResult {
    json(l.preview_recipe(&ctx.actor, b).await?)
}

async fn get_recipe(ctx: Ctx, State(l): AppState, Path(id): Path<String>) -> ApiResult {
    json(l.get_recipe(&ctx.actor, &id).await?)
}

async fn update_recipe(
    ctx: Ctx,
    State(l): AppState,
    Path(id): Path<String>,
    Json(b): Json<RecipePatch>,
) -> ApiResult {
    json(l.update_recipe(&ctx.actor, &id, b).await?)
}

async fn list_meals(ctx: Ctx, State(l): AppState) -> ApiResult {
    json(l.list_meals(&ctx.actor).await?)
}

async fn create_meal(
    ctx: Ctx,
    State(l): AppState,
    Json(b): Json<MealInput>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    Ok((
        StatusCode::CREATED,
        json(l.create_meal(&ctx.actor, b).await?)?,
    ))
}

async fn get_meal(ctx: Ctx, State(l): AppState, Path(id): Path<String>) -> ApiResult {
    json(l.get_meal(&ctx.actor, &id).await?)
}

async fn update_meal(
    ctx: Ctx,
    State(l): AppState,
    Path(id): Path<String>,
    Json(b): Json<MealInput>,
) -> ApiResult {
    json(l.update_meal(&ctx.actor, &id, b).await?)
}

async fn delete_meal(ctx: Ctx, State(l): AppState, Path(id): Path<String>) -> ApiResult {
    json(l.delete_meal(&ctx.actor, &id).await?)
}

#[derive(Deserialize)]
struct LogMealBody {
    #[serde(default)]
    date: Option<String>,
    #[serde(default)]
    meal: Option<String>,
    #[serde(default)]
    scale: Option<f64>,
}

async fn log_meal(
    ctx: Ctx,
    State(l): AppState,
    Path(id): Path<String>,
    Json(b): Json<LogMealBody>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    let req = LogMeal {
        meal_id: id,
        date: b.date,
        meal: b.meal,
        scale: b.scale,
    };
    Ok((
        StatusCode::CREATED,
        json(l.log_meal(&ctx.actor, req, ctx.key()).await?)?,
    ))
}

#[derive(Deserialize)]
struct RangeQuery {
    #[serde(default)]
    from: Option<String>,
    #[serde(default)]
    to: Option<String>,
    #[serde(default)]
    meal: Option<String>,
}

async fn list_entries(ctx: Ctx, State(l): AppState, Query(q): Query<RangeQuery>) -> ApiResult {
    let (from, to) = l.date_range(q.from.as_deref(), q.to.as_deref(), 7)?;
    json(
        l.list_entries(&ctx.actor, from, to, q.meal.as_deref())
            .await?,
    )
}

async fn log_food(
    ctx: Ctx,
    State(l): AppState,
    Json(b): Json<LogFood>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    Ok((
        StatusCode::CREATED,
        json(l.log_food(&ctx.actor, b, ctx.key()).await?)?,
    ))
}

async fn quick_add(
    ctx: Ctx,
    State(l): AppState,
    Json(b): Json<QuickAdd>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    Ok((
        StatusCode::CREATED,
        json(l.quick_add(&ctx.actor, b, ctx.key()).await?)?,
    ))
}

#[derive(Deserialize)]
struct CopyBody {
    from_date: String,
    to_date: String,
    #[serde(default)]
    meal: Option<String>,
    #[serde(default)]
    to_meal: Option<String>,
}

async fn copy_entries(
    ctx: Ctx,
    State(l): AppState,
    Json(b): Json<CopyBody>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    let r = l
        .copy_entries(
            &ctx.actor,
            &b.from_date,
            &b.to_date,
            b.meal.as_deref(),
            b.to_meal.as_deref(),
        )
        .await?;
    Ok((StatusCode::CREATED, json(r)?))
}

async fn get_day(ctx: Ctx, State(l): AppState, Path(date): Path<String>) -> ApiResult {
    json(l.get_day(&ctx.actor, Some(&date)).await?)
}

#[derive(Deserialize)]
struct MealFilter {
    #[serde(default)]
    meal: Option<String>,
}

async fn clear_day(
    ctx: Ctx,
    State(l): AppState,
    Path(date): Path<String>,
    Query(q): Query<MealFilter>,
) -> ApiResult {
    json(
        l.clear_day(&ctx.actor, &date, q.meal.as_deref(), ctx.confirm())
            .await?,
    )
}

async fn get_entry(ctx: Ctx, State(l): AppState, Path(id): Path<String>) -> ApiResult {
    json(l.get_entry(&ctx.actor, &id).await?)
}

async fn update_entry(
    ctx: Ctx,
    State(l): AppState,
    Path(id): Path<String>,
    Json(b): Json<EntryPatch>,
) -> ApiResult {
    json(l.update_entry(&ctx.actor, &id, b).await?)
}

async fn delete_entry(ctx: Ctx, State(l): AppState, Path(id): Path<String>) -> ApiResult {
    json(l.delete_entry(&ctx.actor, &id).await?)
}

#[derive(Deserialize)]
struct DateQuery {
    #[serde(default)]
    date: Option<String>,
}

async fn get_goals(ctx: Ctx, State(l): AppState, Query(q): Query<DateQuery>) -> ApiResult {
    json(l.get_goals(&ctx.actor, q.date.as_deref()).await?)
}

async fn set_goals(
    ctx: Ctx,
    State(l): AppState,
    Json(b): Json<SetGoals>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    Ok((
        StatusCode::CREATED,
        json(l.set_goals(&ctx.actor, b).await?)?,
    ))
}

async fn goal_history(ctx: Ctx, State(l): AppState) -> ApiResult {
    json(l.goal_history(&ctx.actor).await?)
}

async fn period_summary(
    ctx: Ctx,
    State(l): AppState,
    Path(period): Path<String>,
    Query(q): Query<DateQuery>,
) -> ApiResult {
    let period: Period = serde_json::from_value(Value::String(period))
        .map_err(|_| Error::validation("period must be day, week or month"))?;
    json(l.summary(&ctx.actor, period, q.date.as_deref()).await?)
}

async fn today_progress(ctx: Ctx, State(l): AppState) -> ApiResult {
    json(l.today_progress(&ctx.actor).await?)
}

async fn intake_history(ctx: Ctx, State(l): AppState, Path(window): Path<String>) -> ApiResult {
    let window = crate::service::HistoryWindow::parse(&window)
        .ok_or_else(|| Error::validation("window must be 24h, 7d, 30d, 90d or all"))?;
    json(l.intake_history(&ctx.actor, window).await?)
}

async fn range_summary(ctx: Ctx, State(l): AppState, Query(q): Query<RangeQuery>) -> ApiResult {
    let (from, to) = l.date_range(q.from.as_deref(), q.to.as_deref(), 7)?;
    json(l.period_summary(&ctx.actor, from, to).await?)
}

async fn trend(
    ctx: Ctx,
    State(l): AppState,
    Path(metric): Path<String>,
    Query(q): Query<RangeQuery>,
) -> ApiResult {
    let (from, to) = l.date_range(q.from.as_deref(), q.to.as_deref(), 30)?;
    json(l.trend(&ctx.actor, &metric, from, to).await?)
}

#[derive(Deserialize)]
struct TopSourcesQuery {
    nutrient: String,
    #[serde(default)]
    from: Option<String>,
    #[serde(default)]
    to: Option<String>,
    #[serde(default)]
    limit: Option<usize>,
}

async fn top_sources(ctx: Ctx, State(l): AppState, Query(q): Query<TopSourcesQuery>) -> ApiResult {
    let (from, to) = l.date_range(q.from.as_deref(), q.to.as_deref(), 7)?;
    json(
        l.top_sources(&ctx.actor, &q.nutrient, from, to, q.limit.unwrap_or(10))
            .await?,
    )
}

async fn list_body(ctx: Ctx, State(l): AppState, Query(q): Query<RangeQuery>) -> ApiResult {
    let (from, to) = l.date_range(q.from.as_deref(), q.to.as_deref(), 90)?;
    json(l.list_body_metrics(&ctx.actor, from, to).await?)
}

async fn record_body(
    ctx: Ctx,
    State(l): AppState,
    Json(b): Json<RecordBodyMetric>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    Ok((
        StatusCode::CREATED,
        json(l.record_body_metric(&ctx.actor, b).await?)?,
    ))
}

async fn delete_body(ctx: Ctx, State(l): AppState, Path(id): Path<String>) -> ApiResult {
    json(l.delete_body_metric(&ctx.actor, &id).await?)
}

async fn export_json(ctx: Ctx, State(l): AppState) -> ApiResult<Response> {
    let doc = l.export_json(&ctx.actor).await?;
    let name = format!(
        "attachment; filename=\"mynutritionpal-{}.json\"",
        l.config().today()
    );
    Ok(([(header::CONTENT_DISPOSITION, name)], Json(doc)).into_response())
}

async fn export_csv(ctx: Ctx, State(l): AppState, Path(kind): Path<String>) -> ApiResult<Response> {
    let kind = kind.trim_end_matches(".csv");
    let csv = l.export_csv(&ctx.actor, kind).await?;
    let name = format!(
        "attachment; filename=\"mynutritionpal-{kind}-{}.csv\"",
        l.config().today()
    );
    Ok((
        [
            (header::CONTENT_TYPE, "text/csv; charset=utf-8".to_owned()),
            (header::CONTENT_DISPOSITION, name),
        ],
        csv,
    )
        .into_response())
}

async fn import_json(ctx: Ctx, State(l): AppState, body: Bytes) -> ApiResult {
    let doc: ExportDocument = serde_json::from_slice(&body)?;
    json(l.import_json(&ctx.actor, doc, ctx.confirm()).await?)
}

async fn import_csv(
    ctx: Ctx,
    State(l): AppState,
    Path(kind): Path<String>,
    body: Bytes,
) -> ApiResult {
    let text = std::str::from_utf8(&body).map_err(|_| Error::validation("CSV must be UTF-8"))?;
    json(l.import_csv(&ctx.actor, &kind, text, ctx.confirm()).await?)
}

#[derive(Deserialize)]
struct TokensQuery {
    #[serde(default)]
    include_revoked: bool,
}

async fn list_tokens(ctx: Ctx, State(l): AppState, Query(q): Query<TokensQuery>) -> ApiResult {
    json(l.list_tokens(&ctx.actor, q.include_revoked).await?)
}

async fn create_token(
    ctx: Ctx,
    State(l): AppState,
    Json(b): Json<NewToken>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    Ok((
        StatusCode::CREATED,
        json(l.create_token(&ctx.actor, b).await?)?,
    ))
}

async fn revoke_token(ctx: Ctx, State(l): AppState, Path(id): Path<String>) -> ApiResult {
    json(l.revoke_token(&ctx.actor, &id).await?)
}

async fn list_clients(ctx: Ctx, State(l): AppState) -> ApiResult {
    json(l.list_clients(&ctx.actor).await?)
}

async fn revoke_client(ctx: Ctx, State(l): AppState, Path(id): Path<String>) -> ApiResult {
    json(l.revoke_client(&ctx.actor, &id).await?)
}

async fn backup(ctx: Ctx, State(l): AppState) -> ApiResult {
    json(l.backup(&ctx.actor).await?)
}

#[derive(Deserialize)]
struct AuditQuery {
    #[serde(default)]
    entity: Option<String>,
    #[serde(default)]
    entity_id: Option<String>,
    #[serde(default)]
    limit: Option<u32>,
}

async fn audit_log(ctx: Ctx, State(l): AppState, Query(q): Query<AuditQuery>) -> ApiResult {
    json(
        l.audit_log(
            &ctx.actor,
            q.entity.as_deref(),
            q.entity_id.as_deref(),
            q.limit.unwrap_or(100),
        )
        .await?,
    )
}

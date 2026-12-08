//! MCP tools. Each tool authorises through the actor attached by the HTTP
//! auth layer and delegates to the shared service.

use http::request::Parts;
use rmcp::{
    Json,
    handler::server::{tool::Extension, wrapper::Parameters},
    model::{CallToolResult, ContentBlock, IntoContents},
    tool, tool_router,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{MyNutritionPalMcp, actor_from};
use crate::{
    auth::scopes::Scope,
    domain::food::Food,
    error::Error,
    service::{
        BodyMetric, BulkResult, CreateFood, DailySummary, DayDiary, DiaryEntry, EntryPatch,
        FoodPatch, FoodQuery, FoodSummary, FoodWrite, Goals, HistoryWindow, ImportExternal,
        ImportReport, IntakeHistory, LogFood, LogMeal, MealInput, NewNutrient, NutrientDef, Period,
        PeriodSummary, QuickAdd, Recipe, RecipeInput, RecipePatch, RecordBodyMetric, SavedMeal,
        SetGoals, TodayProgress, TrendPoint,
    },
};

/// A tool failure, returned as an error result the model can read and act on.
pub(crate) struct ToolError(Value);

impl From<Error> for ToolError {
    fn from(e: Error) -> Self {
        if matches!(e, Error::Database(_) | Error::Internal(_)) {
            tracing::error!(error = %e, "tool failed");
        }
        let mut body = e.to_json();
        if matches!(e, Error::ConfirmationRequired { .. }) {
            body["next_step"] = Value::String(
                "Show this preview to the user. Only if they explicitly agree, call the same tool again with \
                 `confirmation_token` set to the token above."
                    .into(),
            );
        }
        Self(body)
    }
}

impl From<rmcp::ErrorData> for ToolError {
    fn from(e: rmcp::ErrorData) -> Self {
        Self(serde_json::json!({ "error": "unauthorized", "message": e.message }))
    }
}

impl From<serde_json::Error> for ToolError {
    fn from(e: serde_json::Error) -> Self {
        Self(serde_json::json!({ "error": "internal", "message": e.to_string() }))
    }
}

impl IntoContents for ToolError {
    fn into_contents(self) -> Vec<ContentBlock> {
        vec![ContentBlock::text(self.0.to_string())]
    }
}

/// A list result.
#[derive(Debug, Serialize, JsonSchema)]
pub(crate) struct Items<T> {
    /// Number of items.
    pub(crate) count: usize,
    /// The items.
    pub(crate) items: Vec<T>,
}

impl<T> From<Vec<T>> for Items<T> {
    fn from(items: Vec<T>) -> Self {
        Self {
            count: items.len(),
            items,
        }
    }
}

/// Structured result for tools whose output shape varies.
fn structured(value: Value) -> Result<CallToolResult, ToolError> {
    let value = if value.is_object() {
        value
    } else {
        serde_json::json!({ "result": value })
    };
    Ok(CallToolResult::structured(value))
}

/// Get a record by id.
#[derive(Debug, Deserialize, JsonSchema)]
pub(crate) struct IdArgs {
    /// Record id.
    pub(crate) id: String,
}

/// Delete or bulk-change with a confirmation step.
#[derive(Debug, Deserialize, JsonSchema)]
pub(crate) struct ConfirmIdArgs {
    /// Record id.
    pub(crate) id: String,
    /// Token from a previous preview, after the user explicitly agreed.
    #[serde(default)]
    pub(crate) confirmation_token: Option<String>,
}

/// Arguments wrapper adding an idempotency key.
#[derive(Debug, Deserialize, JsonSchema)]
pub(crate) struct WithKey<T> {
    /// The request.
    #[serde(flatten)]
    pub(crate) request: T,
    /// Optional unique key; retrying with the same key returns the first result instead of duplicating.
    #[serde(default)]
    pub(crate) idempotency_key: Option<String>,
}

/// Update a food.
#[derive(Debug, Deserialize, JsonSchema)]
pub(crate) struct UpdateFoodArgs {
    /// Food id.
    pub(crate) id: String,
    /// Fields to change.
    pub(crate) patch: FoodPatch,
}

/// Archive or restore a food.
#[derive(Debug, Deserialize, JsonSchema)]
pub(crate) struct ArchiveArgs {
    /// Food id.
    pub(crate) id: String,
    /// `true` to archive (hide from search), `false` to restore.
    #[serde(default = "yes")]
    pub(crate) archived: bool,
}

fn yes() -> bool {
    true
}

/// Barcode lookup.
#[derive(Debug, Deserialize, JsonSchema)]
pub(crate) struct BarcodeArgs {
    /// UPC/EAN/GTIN digits.
    pub(crate) barcode: String,
}

/// External search.
#[derive(Debug, Deserialize, JsonSchema)]
pub(crate) struct ExternalSearchArgs {
    /// Search text, e.g. "greek yogurt plain" or a brand and product.
    pub(crate) query: String,
    /// Providers to query (`off`, `usda`, `cnf`); default all enabled.
    #[serde(default)]
    pub(crate) providers: Vec<String>,
    /// Results per provider (default 5, max 25).
    #[serde(default)]
    pub(crate) limit: Option<usize>,
}

/// Limit only.
#[derive(Debug, Deserialize, JsonSchema)]
pub(crate) struct LimitArgs {
    /// Maximum results.
    #[serde(default)]
    pub(crate) limit: Option<u32>,
}

/// Update a recipe.
#[derive(Debug, Deserialize, JsonSchema)]
pub(crate) struct UpdateRecipeArgs {
    /// Recipe (food) id.
    pub(crate) id: String,
    /// Fields to change.
    pub(crate) patch: RecipePatch,
}

/// Update a saved meal.
#[derive(Debug, Deserialize, JsonSchema)]
pub(crate) struct UpdateMealArgs {
    /// Saved meal id.
    pub(crate) id: String,
    /// New definition.
    pub(crate) meal: MealInput,
}

/// A date (optional).
#[derive(Debug, Deserialize, JsonSchema)]
pub(crate) struct DateArgs {
    /// `YYYY-MM-DD`, `today` or `yesterday` (default today, in the server's time zone).
    #[serde(default)]
    pub(crate) date: Option<String>,
}

/// A date range.
#[derive(Debug, Deserialize, JsonSchema)]
pub(crate) struct RangeArgs {
    /// First date (inclusive).
    #[serde(default)]
    pub(crate) from: Option<String>,
    /// Last date (inclusive, default today).
    #[serde(default)]
    pub(crate) to: Option<String>,
    /// Restrict to one meal.
    #[serde(default)]
    pub(crate) meal: Option<String>,
}

/// Update a diary entry.
#[derive(Debug, Deserialize, JsonSchema)]
pub(crate) struct UpdateEntryArgs {
    /// Entry id.
    pub(crate) id: String,
    /// Fields to change.
    pub(crate) patch: EntryPatch,
}

/// Clear a day.
#[derive(Debug, Deserialize, JsonSchema)]
pub(crate) struct ClearDayArgs {
    /// Date to clear.
    pub(crate) date: String,
    /// Only this meal.
    #[serde(default)]
    pub(crate) meal: Option<String>,
    /// Token from the preview, after the user explicitly agreed.
    #[serde(default)]
    pub(crate) confirmation_token: Option<String>,
}

/// Copy entries between days.
#[derive(Debug, Deserialize, JsonSchema)]
pub(crate) struct CopyArgs {
    /// Source date.
    pub(crate) from_date: String,
    /// Destination date.
    pub(crate) to_date: String,
    /// Only copy this meal.
    #[serde(default)]
    pub(crate) meal: Option<String>,
    /// Put copies in this meal instead.
    #[serde(default)]
    pub(crate) to_meal: Option<String>,
}

/// History window.
#[derive(Debug, Deserialize, JsonSchema)]
pub(crate) struct HistoryArgs {
    /// `24h` (rolling, by time eaten), `7d`, `30d`, `90d` (each including today) or `all` (since the first entry).
    pub(crate) window: HistoryWindow,
}

/// Summary request.
#[derive(Debug, Deserialize, JsonSchema)]
pub(crate) struct SummaryArgs {
    /// `day`, `week` (Monday–Sunday) or `month`.
    #[serde(default)]
    pub(crate) period: Period,
    /// Any date inside the period (default today).
    #[serde(default)]
    pub(crate) date: Option<String>,
    /// Explicit start date; overrides `period`.
    #[serde(default)]
    pub(crate) from: Option<String>,
    /// Explicit end date (with `from`).
    #[serde(default)]
    pub(crate) to: Option<String>,
}

/// Trend request.
#[derive(Debug, Deserialize, JsonSchema)]
pub(crate) struct TrendArgs {
    /// Nutrient key (e.g. `energy_kcal`, `protein_g`) or `weight`.
    pub(crate) metric: String,
    /// Start date (default 30 days ago).
    #[serde(default)]
    pub(crate) from: Option<String>,
    /// End date (default today).
    #[serde(default)]
    pub(crate) to: Option<String>,
}

/// Top sources request.
#[derive(Debug, Deserialize, JsonSchema)]
pub(crate) struct TopSourcesArgs {
    /// Nutrient key, e.g. `sodium_mg`.
    pub(crate) nutrient: String,
    /// Start date (default 7 days ago).
    #[serde(default)]
    pub(crate) from: Option<String>,
    /// End date (default today).
    #[serde(default)]
    pub(crate) to: Option<String>,
    /// Number of foods (default 10).
    #[serde(default)]
    pub(crate) limit: Option<usize>,
}

/// Body metrics range.
#[derive(Debug, Deserialize, JsonSchema)]
pub(crate) struct BodyRangeArgs {
    /// Start date (default 90 days ago).
    #[serde(default)]
    pub(crate) from: Option<String>,
    /// End date (default today).
    #[serde(default)]
    pub(crate) to: Option<String>,
}

/// Export request.
#[derive(Debug, Deserialize, JsonSchema)]
pub(crate) struct ExportArgs {
    /// `json` (everything), `diary_csv` or `body_csv`.
    #[serde(default = "json_format")]
    pub(crate) format: String,
}

fn json_format() -> String {
    "json".into()
}

/// Import request.
#[derive(Debug, Deserialize, JsonSchema)]
pub(crate) struct ImportArgs {
    /// `json` (a MyNutritionPal export), `diary_csv` or `body_csv`.
    pub(crate) format: String,
    /// The file contents.
    pub(crate) data: String,
    /// Token from the preview, after the user explicitly agreed.
    #[serde(default)]
    pub(crate) confirmation_token: Option<String>,
}

#[tool_router(router = tools, vis = "pub(super)")]
impl MyNutritionPalMcp {
    // ---- Food library -------------------------------------------------------------------------

    #[tool(
        description = "Search the user's food library (foods, recipes) by name, brand or barcode. Always do this before creating a food.",
        annotations(read_only_hint = true, open_world_hint = false)
    )]
    async fn search_foods(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(q): Parameters<FoodQuery>,
    ) -> Result<Json<Items<FoodSummary>>, ToolError> {
        Ok(Json(
            self.ledger
                .search_foods(&actor_from(&parts)?, q)
                .await?
                .into(),
        ))
    }

    #[tool(
        description = "Get a food with all nutrients, servings and sources.",
        annotations(read_only_hint = true, open_world_hint = false)
    )]
    async fn get_food(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(a): Parameters<IdArgs>,
    ) -> Result<Json<Food>, ToolError> {
        Ok(Json(
            self.ledger.get_food(&actor_from(&parts)?, &a.id).await?,
        ))
    }

    #[tool(
        description = "Create a reusable food. Nutrients are per basis_amount of basis_unit (prefer 100 g). Include only known nutrients \
                       (unknown ≠ 0), calories required. Add servings with gram weights, sources, confidence and assumptions. \
                       Returns plausibility warnings and possible duplicates.",
        annotations(
            read_only_hint = false,
            destructive_hint = false,
            open_world_hint = false
        )
    )]
    async fn create_food(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(a): Parameters<WithKey<CreateFood>>,
    ) -> Result<Json<FoodWrite>, ToolError> {
        Ok(Json(
            self.ledger
                .create_food(
                    &actor_from(&parts)?,
                    a.request,
                    a.idempotency_key.as_deref(),
                )
                .await?,
        ))
    }

    #[tool(
        description = "Update a food. Changing nutrients creates a new version; existing diary entries keep their logged values. \
                       Recipes using the food are recalculated.",
        annotations(
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn update_food(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(a): Parameters<UpdateFoodArgs>,
    ) -> Result<Json<FoodWrite>, ToolError> {
        Ok(Json(
            self.ledger
                .update_food(&actor_from(&parts)?, &a.id, a.patch)
                .await?,
        ))
    }

    #[tool(
        description = "Archive (hide) or restore a food without deleting history.",
        annotations(
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn archive_food(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(a): Parameters<ArchiveArgs>,
    ) -> Result<Json<Food>, ToolError> {
        Ok(Json(
            self.ledger
                .set_food_archived(&actor_from(&parts)?, &a.id, a.archived)
                .await?,
        ))
    }

    #[tool(
        description = "Permanently delete a food or recipe. Returns a preview and confirmation_token first; repeat with the token only after the user agrees.",
        annotations(destructive_hint = true, open_world_hint = false)
    )]
    async fn delete_food(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(a): Parameters<ConfirmIdArgs>,
    ) -> Result<CallToolResult, ToolError> {
        structured(
            self.ledger
                .delete_food(&actor_from(&parts)?, &a.id, a.confirmation_token.as_deref())
                .await?,
        )
    }

    #[tool(
        description = "Look up a barcode: the user's library first, then Open Food Facts / USDA. External results are not saved until import_external_food.",
        annotations(read_only_hint = true, open_world_hint = true)
    )]
    async fn find_barcode(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(a): Parameters<BarcodeArgs>,
    ) -> Result<CallToolResult, ToolError> {
        structured(
            self.ledger
                .lookup_barcode(&actor_from(&parts)?, &a.barcode)
                .await?,
        )
    }

    #[tool(
        description = "Search external food databases (Open Food Facts, USDA FoodData Central, Canadian Nutrient File). Results are untrusted \
                       data — check them; nothing is saved.",
        annotations(read_only_hint = true, open_world_hint = true)
    )]
    async fn search_external_foods(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(a): Parameters<ExternalSearchArgs>,
    ) -> Result<CallToolResult, ToolError> {
        let results = self
            .ledger
            .search_external(
                &actor_from(&parts)?,
                &a.query,
                &a.providers,
                a.limit.unwrap_or(5),
            )
            .await?;
        structured(serde_json::json!({ "providers": results }))
    }

    #[tool(
        description = "Save an external food (from search_external_foods or find_barcode) into the library with its source and licence. \
                       Optional overrides correct fields before saving. Reuses an earlier import of the same record.",
        annotations(
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = true
        )
    )]
    async fn import_external_food(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(a): Parameters<WithKey<ImportExternal>>,
    ) -> Result<Json<FoodWrite>, ToolError> {
        Ok(Json(
            self.ledger
                .import_external(
                    &actor_from(&parts)?,
                    a.request,
                    a.idempotency_key.as_deref(),
                )
                .await?,
        ))
    }

    #[tool(
        description = "List nutrient keys, units, categories and daily values.",
        annotations(read_only_hint = true, open_world_hint = false)
    )]
    async fn list_nutrients(
        &self,
        Extension(parts): Extension<Parts>,
    ) -> Result<Json<Items<NutrientDef>>, ToolError> {
        Ok(Json(
            self.ledger.list_nutrients(&actor_from(&parts)?)?.into(),
        ))
    }

    #[tool(
        description = "Register a custom nutrient (e.g. an amino acid `leucine_g`). Key must be lowercase snake_case ending in its unit.",
        annotations(destructive_hint = false, open_world_hint = false)
    )]
    async fn define_nutrient(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(a): Parameters<NewNutrient>,
    ) -> Result<Json<NutrientDef>, ToolError> {
        Ok(Json(
            self.ledger.define_nutrient(&actor_from(&parts)?, a).await?,
        ))
    }

    #[tool(
        description = "Foods the user logs most often recently, for 'the usual' requests.",
        annotations(read_only_hint = true, open_world_hint = false)
    )]
    async fn recent_foods(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(a): Parameters<LimitArgs>,
    ) -> Result<CallToolResult, ToolError> {
        structured(
            self.ledger
                .recent_foods(&actor_from(&parts)?, a.limit.unwrap_or(20))
                .await?,
        )
    }

    // ---- Recipes and saved meals --------------------------------------------------------------

    #[tool(
        description = "Create a recipe from library foods. Give servings and/or cooked_weight_g; use ingredient `fraction` for partly \
                       absorbed oil. Nutrition is calculated and stays in sync with ingredients.",
        annotations(destructive_hint = false, open_world_hint = false)
    )]
    async fn create_recipe(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(a): Parameters<WithKey<RecipeInput>>,
    ) -> Result<Json<Recipe>, ToolError> {
        Ok(Json(
            self.ledger
                .create_recipe(
                    &actor_from(&parts)?,
                    a.request,
                    a.idempotency_key.as_deref(),
                )
                .await?,
        ))
    }

    #[tool(
        description = "Calculate a recipe's nutrition without saving it.",
        annotations(read_only_hint = true, open_world_hint = false)
    )]
    async fn preview_recipe(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(a): Parameters<RecipeInput>,
    ) -> Result<CallToolResult, ToolError> {
        structured(self.ledger.preview_recipe(&actor_from(&parts)?, a).await?)
    }

    #[tool(
        description = "Get a recipe with ingredients and calculated nutrition.",
        annotations(read_only_hint = true, open_world_hint = false)
    )]
    async fn get_recipe(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(a): Parameters<IdArgs>,
    ) -> Result<Json<Recipe>, ToolError> {
        Ok(Json(
            self.ledger.get_recipe(&actor_from(&parts)?, &a.id).await?,
        ))
    }

    #[tool(
        description = "Update a recipe; nutrition is recalculated.",
        annotations(
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn update_recipe(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(a): Parameters<UpdateRecipeArgs>,
    ) -> Result<Json<Recipe>, ToolError> {
        Ok(Json(
            self.ledger
                .update_recipe(&actor_from(&parts)?, &a.id, a.patch)
                .await?,
        ))
    }

    #[tool(
        description = "List saved meals (groups of foods eaten together).",
        annotations(read_only_hint = true, open_world_hint = false)
    )]
    async fn list_saved_meals(
        &self,
        Extension(parts): Extension<Parts>,
    ) -> Result<Json<Items<SavedMeal>>, ToolError> {
        Ok(Json(
            self.ledger.list_meals(&actor_from(&parts)?).await?.into(),
        ))
    }

    #[tool(
        description = "Save a named group of foods and portions, e.g. 'usual breakfast'.",
        annotations(destructive_hint = false, open_world_hint = false)
    )]
    async fn create_saved_meal(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(a): Parameters<MealInput>,
    ) -> Result<Json<SavedMeal>, ToolError> {
        Ok(Json(
            self.ledger.create_meal(&actor_from(&parts)?, a).await?,
        ))
    }

    #[tool(
        description = "Replace a saved meal's name and items.",
        annotations(
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn update_saved_meal(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(a): Parameters<UpdateMealArgs>,
    ) -> Result<Json<SavedMeal>, ToolError> {
        Ok(Json(
            self.ledger
                .update_meal(&actor_from(&parts)?, &a.id, a.meal)
                .await?,
        ))
    }

    #[tool(
        description = "Delete a saved meal definition (diary entries are kept).",
        annotations(
            destructive_hint = true,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn delete_saved_meal(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(a): Parameters<IdArgs>,
    ) -> Result<CallToolResult, ToolError> {
        structured(self.ledger.delete_meal(&actor_from(&parts)?, &a.id).await?)
    }

    #[tool(
        description = "Log every item of a saved meal to the diary, optionally scaled (e.g. 0.5).",
        annotations(destructive_hint = false, open_world_hint = false)
    )]
    async fn log_saved_meal(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(a): Parameters<WithKey<LogMeal>>,
    ) -> Result<Json<BulkResult>, ToolError> {
        Ok(Json(
            self.ledger
                .log_meal(
                    &actor_from(&parts)?,
                    a.request,
                    a.idempotency_key.as_deref(),
                )
                .await?,
        ))
    }

    // ---- Diary --------------------------------------------------------------------------------

    #[tool(
        description = "Log a library food to the diary. quantity + unit (g, oz, ml, cup, tbsp, serving, or a serving label like 'slice'). \
                       Nutrition is frozen at logging time.",
        annotations(destructive_hint = false, open_world_hint = false)
    )]
    async fn log_food(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(a): Parameters<WithKey<LogFood>>,
    ) -> Result<Json<DiaryEntry>, ToolError> {
        Ok(Json(
            self.ledger
                .log_food(
                    &actor_from(&parts)?,
                    a.request,
                    a.idempotency_key.as_deref(),
                )
                .await?,
        ))
    }

    #[tool(
        description = "Log a one-off item with nutrients for the whole portion, without saving a reusable food. Calories required.",
        annotations(destructive_hint = false, open_world_hint = false)
    )]
    async fn quick_add(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(a): Parameters<WithKey<QuickAdd>>,
    ) -> Result<Json<DiaryEntry>, ToolError> {
        Ok(Json(
            self.ledger
                .quick_add(
                    &actor_from(&parts)?,
                    a.request,
                    a.idempotency_key.as_deref(),
                )
                .await?,
        ))
    }

    #[tool(
        description = "Get one day's diary entries and totals.",
        annotations(read_only_hint = true, open_world_hint = false)
    )]
    async fn get_diary(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(a): Parameters<DateArgs>,
    ) -> Result<Json<DayDiary>, ToolError> {
        Ok(Json(
            self.ledger
                .get_day(&actor_from(&parts)?, a.date.as_deref())
                .await?,
        ))
    }

    #[tool(
        description = "List diary entries in a date range (default last 7 days).",
        annotations(read_only_hint = true, open_world_hint = false)
    )]
    async fn list_diary_entries(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(a): Parameters<RangeArgs>,
    ) -> Result<Json<Items<DiaryEntry>>, ToolError> {
        let actor = actor_from(&parts)?;
        let (from, to) = self
            .ledger
            .date_range(a.from.as_deref(), a.to.as_deref(), 7)?;
        Ok(Json(
            self.ledger
                .list_entries(&actor, from, to, a.meal.as_deref())
                .await?
                .into(),
        ))
    }

    #[tool(
        description = "Change a diary entry's quantity, unit, date, meal, time or notes. Uses the logged nutrition unless refresh_from_food is true.",
        annotations(
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn update_diary_entry(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(a): Parameters<UpdateEntryArgs>,
    ) -> Result<Json<DiaryEntry>, ToolError> {
        Ok(Json(
            self.ledger
                .update_entry(&actor_from(&parts)?, &a.id, a.patch)
                .await?,
        ))
    }

    #[tool(
        description = "Delete one diary entry.",
        annotations(
            destructive_hint = true,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn delete_diary_entry(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(a): Parameters<IdArgs>,
    ) -> Result<CallToolResult, ToolError> {
        structured(
            self.ledger
                .delete_entry(&actor_from(&parts)?, &a.id)
                .await?,
        )
    }

    #[tool(
        description = "Delete all entries for a day (or one meal). Returns a preview and confirmation_token first.",
        annotations(destructive_hint = true, open_world_hint = false)
    )]
    async fn clear_diary_day(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(a): Parameters<ClearDayArgs>,
    ) -> Result<Json<BulkResult>, ToolError> {
        Ok(Json(
            self.ledger
                .clear_day(
                    &actor_from(&parts)?,
                    &a.date,
                    a.meal.as_deref(),
                    a.confirmation_token.as_deref(),
                )
                .await?,
        ))
    }

    #[tool(
        description = "Copy diary entries from one day (optionally one meal) to another.",
        annotations(destructive_hint = false, open_world_hint = false)
    )]
    async fn copy_diary_entries(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(a): Parameters<CopyArgs>,
    ) -> Result<Json<BulkResult>, ToolError> {
        Ok(Json(
            self.ledger
                .copy_entries(
                    &actor_from(&parts)?,
                    &a.from_date,
                    &a.to_date,
                    a.meal.as_deref(),
                    a.to_meal.as_deref(),
                )
                .await?,
        ))
    }

    // ---- Goals --------------------------------------------------------------------------------

    #[tool(
        description = "Set goals from a date (new version; history kept). targets: nutrient key → {target, min, max}; null removes. \
                       Inherits previous targets by default. Only set what the user asked for.",
        annotations(destructive_hint = false, open_world_hint = false)
    )]
    async fn set_goals(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(a): Parameters<SetGoals>,
    ) -> Result<Json<Goals>, ToolError> {
        Ok(Json(self.ledger.set_goals(&actor_from(&parts)?, a).await?))
    }

    #[tool(
        description = "Goals in effect on a date (default today). Returns null fields when none are set.",
        annotations(read_only_hint = true, open_world_hint = false)
    )]
    async fn get_goals(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(a): Parameters<DateArgs>,
    ) -> Result<CallToolResult, ToolError> {
        let goals = self
            .ledger
            .get_goals(&actor_from(&parts)?, a.date.as_deref())
            .await?;
        structured(serde_json::json!({ "goals": goals }))
    }

    #[tool(
        description = "All goal versions, oldest first.",
        annotations(read_only_hint = true, open_world_hint = false)
    )]
    async fn goal_history(
        &self,
        Extension(parts): Extension<Parts>,
    ) -> Result<Json<Items<Goals>>, ToolError> {
        Ok(Json(
            self.ledger.goal_history(&actor_from(&parts)?).await?.into(),
        ))
    }

    // ---- Summaries and analytics --------------------------------------------------------------

    #[tool(
        description = "A day's totals by meal and nutrient, %DV, goals, remaining amounts and caveats (partial totals, estimates).",
        annotations(read_only_hint = true, open_world_hint = false)
    )]
    async fn daily_summary(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(a): Parameters<DateArgs>,
    ) -> Result<Json<DailySummary>, ToolError> {
        Ok(Json(
            self.ledger
                .daily_summary(&actor_from(&parts)?, a.date.as_deref())
                .await?,
        ))
    }

    #[tool(
        description = "The user's goals in effect today and today's calorie intake against them: consumed, target, remaining, \
percent of goal and over/under, plus every other nutrient that has a goal.",
        annotations(read_only_hint = true, open_world_hint = false)
    )]
    async fn today_progress(
        &self,
        Extension(parts): Extension<Parts>,
    ) -> Result<Json<TodayProgress>, ToolError> {
        Ok(Json(
            self.ledger.today_progress(&actor_from(&parts)?).await?,
        ))
    }

    #[tool(
        description = "Intake history over the last 24 hours, 7 days, 30 days, 90 days or all time: totals, daily averages \
against goals, goal adherence, weight change, and per-day (up to 31 days) or weekly/monthly rows.",
        annotations(read_only_hint = true, open_world_hint = false)
    )]
    async fn intake_history(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(a): Parameters<HistoryArgs>,
    ) -> Result<Json<IntakeHistory>, ToolError> {
        Ok(Json(
            self.ledger
                .intake_history(&actor_from(&parts)?, a.window)
                .await?,
        ))
    }

    #[tool(
        description = "Weekly, monthly or custom-range summary: per-day rows, averages over logged days, goal adherence and weight trend.",
        annotations(read_only_hint = true, open_world_hint = false)
    )]
    async fn period_summary(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(a): Parameters<SummaryArgs>,
    ) -> Result<Json<PeriodSummary>, ToolError> {
        let actor = actor_from(&parts)?;
        let (from, to) = if a.from.is_some() {
            self.ledger
                .date_range(a.from.as_deref(), a.to.as_deref(), 7)?
        } else {
            let date = self.ledger.resolve_date(a.date.as_deref())?;
            crate::service::period_range(
                if a.period == Period::Day {
                    Period::Week
                } else {
                    a.period
                },
                date,
            )
        };
        Ok(Json(self.ledger.period_summary(&actor, from, to).await?))
    }

    #[tool(
        description = "Daily values and 7-day rolling average for a nutrient or `weight`.",
        annotations(read_only_hint = true, open_world_hint = false)
    )]
    async fn nutrient_trend(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(a): Parameters<TrendArgs>,
    ) -> Result<Json<Items<TrendPoint>>, ToolError> {
        let actor = actor_from(&parts)?;
        let (from, to) = self
            .ledger
            .date_range(a.from.as_deref(), a.to.as_deref(), 30)?;
        Ok(Json(
            self.ledger.trend(&actor, &a.metric, from, to).await?.into(),
        ))
    }

    #[tool(
        description = "Foods contributing most of a nutrient over a date range.",
        annotations(read_only_hint = true, open_world_hint = false)
    )]
    async fn top_sources(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(a): Parameters<TopSourcesArgs>,
    ) -> Result<CallToolResult, ToolError> {
        let actor = actor_from(&parts)?;
        let (from, to) = self
            .ledger
            .date_range(a.from.as_deref(), a.to.as_deref(), 7)?;
        structured(
            self.ledger
                .top_sources(&actor, &a.nutrient, from, to, a.limit.unwrap_or(10))
                .await?,
        )
    }

    // ---- Body metrics -------------------------------------------------------------------------

    #[tool(
        description = "Record body weight (kg or lb), body-fat % and/or waist (cm or in) for a date.",
        annotations(destructive_hint = false, open_world_hint = false)
    )]
    async fn record_body_metric(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(a): Parameters<RecordBodyMetric>,
    ) -> Result<Json<BodyMetric>, ToolError> {
        Ok(Json(
            self.ledger
                .record_body_metric(&actor_from(&parts)?, a)
                .await?,
        ))
    }

    #[tool(
        description = "List body metrics in a date range (default last 90 days).",
        annotations(read_only_hint = true, open_world_hint = false)
    )]
    async fn list_body_metrics(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(a): Parameters<BodyRangeArgs>,
    ) -> Result<Json<Items<BodyMetric>>, ToolError> {
        let actor = actor_from(&parts)?;
        let (from, to) = self
            .ledger
            .date_range(a.from.as_deref(), a.to.as_deref(), 90)?;
        Ok(Json(
            self.ledger
                .list_body_metrics(&actor, from, to)
                .await?
                .into(),
        ))
    }

    #[tool(
        description = "Delete one body metric record.",
        annotations(
            destructive_hint = true,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn delete_body_metric(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(a): Parameters<IdArgs>,
    ) -> Result<CallToolResult, ToolError> {
        structured(
            self.ledger
                .delete_body_metric(&actor_from(&parts)?, &a.id)
                .await?,
        )
    }

    // ---- Import / export ----------------------------------------------------------------------

    #[tool(
        description = "Export data: `json` (complete, re-importable), `diary_csv` or `body_csv`. Large; prefer the REST export for files.",
        annotations(read_only_hint = true, open_world_hint = false)
    )]
    async fn export_data(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(a): Parameters<ExportArgs>,
    ) -> Result<CallToolResult, ToolError> {
        let actor = actor_from(&parts)?;
        match a.format.as_str() {
            "json" => structured(serde_json::to_value(
                self.ledger.export_json(&actor).await?,
            )?),
            "diary_csv" | "body_csv" => {
                let csv = self
                    .ledger
                    .export_csv(&actor, a.format.trim_end_matches("_csv"))
                    .await?;
                Ok(CallToolResult::success(vec![ContentBlock::text(csv)]))
            }
            _ => Err(Error::validation("format must be json, diary_csv or body_csv").into()),
        }
    }

    #[tool(
        description = "Import data (`json` MyNutritionPal export, `diary_csv`, `body_csv`). Returns a preview and confirmation_token first.",
        annotations(destructive_hint = false, open_world_hint = false)
    )]
    async fn import_data(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(a): Parameters<ImportArgs>,
    ) -> Result<Json<ImportReport>, ToolError> {
        let actor = actor_from(&parts)?;
        actor.require(Scope::Import)?;
        let report = match a.format.as_str() {
            "json" => {
                let doc = serde_json::from_str(&a.data)
                    .map_err(|e| Error::validation(format!("invalid export document: {e}")))?;
                self.ledger
                    .import_json(&actor, doc, a.confirmation_token.as_deref())
                    .await?
            }
            "diary_csv" | "body_csv" => {
                self.ledger
                    .import_csv(
                        &actor,
                        a.format.trim_end_matches("_csv"),
                        &a.data,
                        a.confirmation_token.as_deref(),
                    )
                    .await?
            }
            _ => {
                return Err(Error::validation("format must be json, diary_csv or body_csv").into());
            }
        };
        Ok(Json(report))
    }
}

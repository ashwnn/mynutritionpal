//! JSON/CSV import and export, backups and the audit log.

use std::collections::{BTreeMap, BTreeSet};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::{BodyMetric, Goals, Ledger, NutrientDef, audit, diary, foods, support};
use crate::{
    auth::scopes::{Actor, Scope},
    domain::{
        food::{self, Confidence, Food, FoodInput, FoodSnapshot, NutrientDetail, NutrientInput},
        nutrients::{self, ENERGY},
        units::ResolvedPortion,
    },
    error::{Error, Result},
};

/// Export format identifier.
pub const EXPORT_FORMAT: &str = "mynutritionpal-export";
/// Export format version.
pub const EXPORT_VERSION: u32 = 1;

/// Recipe metadata in an export.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecipeRecord {
    /// Recipe food id.
    pub food_id: String,
    /// Servings.
    pub servings: Option<f64>,
    /// Cooked weight.
    pub cooked_weight_g: Option<f64>,
    /// Instructions.
    pub instructions: Option<String>,
    /// Ingredients.
    pub ingredients: Vec<super::IngredientInput>,
}

/// Saved meal in an export.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MealRecord {
    /// Id.
    pub id: String,
    /// Name.
    pub name: String,
    /// Description.
    pub description: Option<String>,
    /// Items.
    pub items: Vec<super::MealItem>,
}

/// Diary entry in an export, including its frozen snapshot.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiaryRecord {
    /// Id.
    pub id: String,
    /// Date.
    pub date: String,
    /// Meal.
    pub meal: String,
    /// Time eaten.
    pub consumed_at: Option<String>,
    /// Quantity.
    pub quantity: f64,
    /// Unit.
    pub unit: String,
    /// Serving label.
    pub serving_label: Option<String>,
    /// Multiplier applied to the snapshot's per-basis nutrients.
    pub basis_factor: f64,
    /// Frozen food data.
    pub snapshot: FoodSnapshot,
    /// Notes.
    pub notes: Option<String>,
    /// Who logged it.
    pub created_by: Option<String>,
    /// Created.
    pub created_at: String,
}

/// A complete, portable export of all user data.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExportDocument {
    /// Always `mynutritionpal-export`.
    pub format: String,
    /// Format version.
    pub version: u32,
    /// Export time.
    pub exported_at: String,
    /// Custom (non-built-in) nutrients.
    pub nutrients: Vec<NutrientDef>,
    /// Foods and recipe foods.
    pub foods: Vec<Food>,
    /// Recipe definitions.
    pub recipes: Vec<RecipeRecord>,
    /// Saved meals.
    pub saved_meals: Vec<MealRecord>,
    /// Diary.
    pub diary: Vec<DiaryRecord>,
    /// Goal history.
    pub goals: Vec<Goals>,
    /// Body metrics.
    pub body_metrics: Vec<BodyMetric>,
}

/// Counts of records in an import.
#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct ImportCounts {
    /// Custom nutrients.
    pub nutrients: usize,
    /// Foods (including recipes).
    pub foods: usize,
    /// Saved meals.
    pub saved_meals: usize,
    /// Diary entries.
    pub diary: usize,
    /// Goals.
    pub goals: usize,
    /// Body metrics.
    pub body_metrics: usize,
}

/// Result of an import.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ImportReport {
    /// Whether anything was written.
    pub applied: bool,
    /// Records that will be / were added.
    pub added: ImportCounts,
    /// Records skipped because their id already exists.
    pub skipped: ImportCounts,
    /// Problems with individual rows.
    pub errors: Vec<String>,
}

#[derive(Deserialize)]
struct CsvMetricRow {
    date: String,
    #[serde(default)]
    weight_kg: Option<f64>,
    #[serde(default)]
    weight_lb: Option<f64>,
    #[serde(default)]
    body_fat_pct: Option<f64>,
    #[serde(default)]
    waist_cm: Option<f64>,
    #[serde(default)]
    note: Option<String>,
}

fn food_to_input(f: &Food) -> FoodInput {
    FoodInput {
        name: f.name.clone(),
        brand: f.brand.clone(),
        description: f.description.clone(),
        barcode: f.barcode.clone(),
        kind: Some(f.kind),
        basis_amount: f.basis_amount,
        basis_unit: f.basis_unit,
        density_g_per_ml: f.density_g_per_ml,
        servings: f.servings.clone(),
        nutrients: f
            .nutrients
            .iter()
            .map(|(k, v)| {
                (
                    k.clone(),
                    NutrientInput::Detailed(NutrientDetail {
                        amount: v.amount,
                        unit: Some(v.unit.clone()),
                        dv_percent: v.dv_percent,
                        dv_reference: v.dv_reference.clone(),
                        status: Some(v.status),
                        note: v.note.clone(),
                    }),
                )
            })
            .collect(),
        confidence: Some(f.confidence),
        assumptions: f.assumptions.clone(),
        notes: f.notes.clone(),
        sources: f.sources.clone(),
    }
}

fn csv_escape_header(key: &str) -> String {
    key.replace(',', "_")
}

impl Ledger {
    /// Exports everything as a portable JSON document.
    pub async fn export_json(&self, actor: &Actor) -> Result<ExportDocument> {
        actor.require(Scope::Export)?;
        let mut conn = self.pool.acquire().await?;
        let food_ids: Vec<String> =
            sqlx::query_scalar("SELECT id FROM foods ORDER BY created_at, id")
                .fetch_all(&mut *conn)
                .await?;
        let mut foods_out = Vec::with_capacity(food_ids.len());
        for id in &food_ids {
            foods_out.push(foods::load_food(&mut conn, id).await?);
        }
        let recipe_rows: Vec<(String, Option<f64>, Option<f64>, Option<String>)> =
            sqlx::query_as("SELECT food_id, servings, cooked_weight_g, instructions FROM recipes")
                .fetch_all(&mut *conn)
                .await?;
        let mut recipes = Vec::with_capacity(recipe_rows.len());
        for (food_id, servings, cooked_weight_g, instructions) in recipe_rows {
            let ingredients: Vec<(String, f64, String, Option<String>, f64, Option<String>)> = sqlx::query_as(
                "SELECT ingredient_food_id, quantity, unit, serving_id, fraction, note FROM recipe_ingredients WHERE recipe_id = ? ORDER BY position",
            )
            .bind(&food_id)
            .fetch_all(&mut *conn)
            .await?;
            recipes.push(RecipeRecord {
                food_id,
                servings,
                cooked_weight_g,
                instructions,
                ingredients: ingredients
                    .into_iter()
                    .map(|(food_id, quantity, unit, serving_id, fraction, note)| {
                        super::IngredientInput {
                            food_id,
                            quantity,
                            unit,
                            serving_id,
                            fraction: Some(fraction),
                            note,
                        }
                    })
                    .collect(),
            });
        }
        let meal_rows: Vec<(String, String, Option<String>)> =
            sqlx::query_as("SELECT id, name, description FROM saved_meals ORDER BY created_at")
                .fetch_all(&mut *conn)
                .await?;
        let mut saved_meals = Vec::with_capacity(meal_rows.len());
        for (id, name, description) in meal_rows {
            let items: Vec<(String, f64, String, Option<String>)> = sqlx::query_as(
                "SELECT food_id, quantity, unit, serving_id FROM saved_meal_items WHERE meal_id = ? ORDER BY position",
            )
            .bind(&id)
            .fetch_all(&mut *conn)
            .await?;
            saved_meals.push(MealRecord {
                id,
                name,
                description,
                items: items
                    .into_iter()
                    .map(|(food_id, quantity, unit, serving_id)| super::MealItem {
                        food_id,
                        quantity,
                        unit,
                        serving_id,
                    })
                    .collect(),
            });
        }
        #[allow(clippy::type_complexity)]
        let diary_rows: Vec<(String, String, String, Option<String>, f64, String, Option<String>, f64, String, Option<String>, Option<String>, String)> =
            sqlx::query_as(
                "SELECT id, entry_date, meal, consumed_at, quantity, unit, serving_label, basis_factor, food_snapshot, notes, created_by, created_at
                 FROM diary_entries ORDER BY entry_date, created_at",
            )
            .fetch_all(&mut *conn)
            .await?;
        let mut diary_out = Vec::with_capacity(diary_rows.len());
        for (
            id,
            date,
            meal,
            consumed_at,
            quantity,
            unit,
            serving_label,
            basis_factor,
            snapshot,
            notes,
            created_by,
            created_at,
        ) in diary_rows
        {
            diary_out.push(DiaryRecord {
                id,
                date,
                meal,
                consumed_at,
                quantity,
                unit,
                serving_label,
                basis_factor,
                snapshot: serde_json::from_str(&snapshot)?,
                notes,
                created_by,
                created_at,
            });
        }
        drop(conn);
        let goal_ids: Vec<String> =
            sqlx::query_scalar("SELECT id FROM goals ORDER BY effective_from, created_at")
                .fetch_all(&self.pool)
                .await?;
        let mut goals_out = Vec::with_capacity(goal_ids.len());
        for id in goal_ids {
            goals_out.push(self.load_goals(&id).await?);
        }
        let body_metrics: Vec<BodyMetric> =
            sqlx::query_as("SELECT * FROM body_metrics ORDER BY measured_on, created_at")
                .fetch_all(&self.pool)
                .await?;
        let mut tx = self.pool.begin().await?;
        audit(
            &mut tx,
            actor,
            "export",
            "data",
            None,
            json!({ "format": "json" }),
        )
        .await?;
        tx.commit().await?;
        Ok(ExportDocument {
            format: EXPORT_FORMAT.into(),
            version: EXPORT_VERSION,
            exported_at: crate::now(),
            nutrients: self
                .nutrient_defs()
                .into_iter()
                .filter(|n| !n.builtin)
                .collect(),
            foods: foods_out,
            recipes,
            saved_meals,
            diary: diary_out,
            goals: goals_out,
            body_metrics,
        })
    }

    /// Exports the diary (one row per entry) or body metrics as CSV.
    pub async fn export_csv(&self, actor: &Actor, kind: &str) -> Result<String> {
        actor.require(Scope::Export)?;
        let mut w = csv::Writer::from_writer(Vec::new());
        let csv_err = |e: csv::Error| Error::Internal(format!("csv: {e}"));
        match kind {
            "diary" => {
                let today = self.config.today();
                let first: Option<String> =
                    sqlx::query_scalar("SELECT MIN(entry_date) FROM diary_entries")
                        .fetch_one(&self.pool)
                        .await?;
                let last: Option<String> =
                    sqlx::query_scalar("SELECT MAX(entry_date) FROM diary_entries")
                        .fetch_one(&self.pool)
                        .await?;
                let (Some(first), Some(last)) = (first, last) else {
                    w.write_record([
                        "date",
                        "meal",
                        "food",
                        "brand",
                        "quantity",
                        "unit",
                        "confidence",
                        ENERGY,
                    ])
                    .map_err(csv_err)?;
                    return String::from_utf8(
                        w.into_inner().map_err(|e| Error::Internal(e.to_string()))?,
                    )
                    .map_err(|e| Error::Internal(e.to_string()));
                };
                let entries = self
                    .entries_between(
                        support::parse_date(&first, today)?,
                        support::parse_date(&last, today)?,
                        None,
                    )
                    .await?;
                let keys: BTreeSet<&str> = entries
                    .iter()
                    .flat_map(|e| e.nutrients.keys().map(String::as_str))
                    .collect();
                let defs = self.nutrient_defs();
                let ordered: Vec<&str> = defs
                    .iter()
                    .map(|d| d.key.as_str())
                    .filter(|k| keys.contains(k))
                    .collect();
                let mut header = vec![
                    "id",
                    "date",
                    "meal",
                    "consumed_at",
                    "food",
                    "brand",
                    "quantity",
                    "unit",
                    "mass_g",
                    "confidence",
                    "notes",
                ]
                .into_iter()
                .map(str::to_owned)
                .collect::<Vec<_>>();
                header.extend(ordered.iter().map(|k| csv_escape_header(k)));
                w.write_record(&header).map_err(csv_err)?;
                for e in &entries {
                    let mut row = vec![
                        e.id.clone(),
                        e.date.clone(),
                        e.meal.clone(),
                        e.consumed_at.clone().unwrap_or_default(),
                        e.food_name.clone(),
                        e.brand.clone().unwrap_or_default(),
                        e.quantity.to_string(),
                        e.unit.clone(),
                        e.mass_g
                            .map(|m| support::round(m, 2).to_string())
                            .unwrap_or_default(),
                        e.confidence.as_str().to_owned(),
                        e.notes.clone().unwrap_or_default(),
                    ];
                    row.extend(ordered.iter().map(|k| {
                        e.nutrients
                            .get(*k)
                            .and_then(|v| v.amount)
                            .map(|a| support::round(a, 4).to_string())
                            .unwrap_or_default()
                    }));
                    w.write_record(&row).map_err(csv_err)?;
                }
            }
            "body" => {
                w.write_record([
                    "id",
                    "date",
                    "measured_at",
                    "weight_kg",
                    "body_fat_pct",
                    "waist_cm",
                    "note",
                    "source",
                ])
                .map_err(csv_err)?;
                let rows: Vec<BodyMetric> =
                    sqlx::query_as("SELECT * FROM body_metrics ORDER BY measured_on, created_at")
                        .fetch_all(&self.pool)
                        .await?;
                let opt = |v: Option<f64>| v.map(|x| x.to_string()).unwrap_or_default();
                for m in rows {
                    w.write_record([
                        m.id,
                        m.measured_on,
                        m.measured_at.unwrap_or_default(),
                        opt(m.weight_kg),
                        opt(m.body_fat_pct),
                        opt(m.waist_cm),
                        m.note.unwrap_or_default(),
                        m.source.unwrap_or_default(),
                    ])
                    .map_err(csv_err)?;
                }
            }
            other => {
                return Err(Error::validation(format!(
                    "unknown CSV export `{other}`; use diary or body"
                )));
            }
        }
        String::from_utf8(w.into_inner().map_err(|e| Error::Internal(e.to_string()))?)
            .map_err(|e| Error::Internal(e.to_string()))
    }

    /// Imports a JSON export, adding records whose ids do not exist yet.
    /// Without a confirmation token this only returns a preview.
    pub async fn import_json(
        &self,
        actor: &Actor,
        doc: ExportDocument,
        confirmation: Option<&str>,
    ) -> Result<ImportReport> {
        actor.require(Scope::Import)?;
        if doc.format != EXPORT_FORMAT || doc.version > EXPORT_VERSION {
            return Err(Error::validation(format!(
                "unsupported document: expected format `{EXPORT_FORMAT}` version ≤ {EXPORT_VERSION}"
            )));
        }
        let exists = |table: &'static str, column: &'static str| {
            let pool = self.pool.clone();
            move |id: String| {
                let pool = pool.clone();
                async move {
                    let found: Option<i64> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
                        "SELECT 1 FROM {table} WHERE {column} = ?"
                    )))
                    .bind(id)
                    .fetch_optional(&pool)
                    .await?;
                    Ok::<bool, Error>(found.is_some())
                }
            }
        };
        let mut added = ImportCounts::default();
        let mut skipped = ImportCounts::default();
        let mut new_nutrients = Vec::new();
        for n in &doc.nutrients {
            if self.nutrient_def(&n.key).is_some() {
                skipped.nutrients += 1;
            } else {
                added.nutrients += 1;
                new_nutrients.push(n);
            }
        }
        let food_exists = exists("foods", "id");
        let mut new_foods = Vec::new();
        for f in &doc.foods {
            if food_exists(f.id.clone()).await? {
                skipped.foods += 1;
            } else {
                added.foods += 1;
                new_foods.push(f);
            }
        }
        let meal_exists = exists("saved_meals", "id");
        let mut new_meals = Vec::new();
        for m in &doc.saved_meals {
            if meal_exists(m.id.clone()).await? {
                skipped.saved_meals += 1;
            } else {
                added.saved_meals += 1;
                new_meals.push(m);
            }
        }
        let entry_exists = exists("diary_entries", "id");
        let mut new_entries = Vec::new();
        for e in &doc.diary {
            if entry_exists(e.id.clone()).await? {
                skipped.diary += 1;
            } else {
                added.diary += 1;
                new_entries.push(e);
            }
        }
        let goal_exists = exists("goals", "id");
        let mut new_goals = Vec::new();
        for g in &doc.goals {
            if goal_exists(g.id.clone()).await? {
                skipped.goals += 1;
            } else {
                added.goals += 1;
                new_goals.push(g);
            }
        }
        let body_exists = exists("body_metrics", "id");
        let mut new_body = Vec::new();
        for b in &doc.body_metrics {
            if body_exists(b.id.clone()).await? {
                skipped.body_metrics += 1;
            } else {
                added.body_metrics += 1;
                new_body.push(b);
            }
        }
        let target = support::sha256_hex(
            serde_json::to_string(&json!([
                added,
                doc.exported_at,
                doc.foods.len(),
                doc.diary.len()
            ]))?
            .as_bytes(),
        );
        if confirmation.is_none() {
            return Err(Error::ConfirmationRequired {
                preview: json!({ "action": "import_json", "will_add": added, "will_skip": skipped }),
                confirmation_token: self.confirmation_token("import_json", &target),
            });
        }
        self.confirm("import_json", &target, confirmation, || json!({}))?;

        let mut tx = self.pool.begin().await?;
        for n in new_nutrients {
            sqlx::query(
                "INSERT INTO nutrients (key, name, category, unit, daily_value, dv_reference, sort_order, builtin, created_at)
                 VALUES (?, ?, ?, ?, ?, ?, 1000, 0, ?)",
            )
            .bind(&n.key)
            .bind(&n.name)
            .bind(&n.category)
            .bind(&n.unit)
            .bind(n.daily_value)
            .bind(&n.dv_reference)
            .bind(crate::now())
            .execute(&mut *tx)
            .await?;
        }
        // Validation needs the registry to know imported nutrients.
        let mut registry = self.nutrient_defs();
        registry.extend(doc.nutrients.iter().cloned());
        let catalog = super::Registry { defs: registry };
        let mut errors = Vec::new();
        for f in new_foods {
            let input = food_to_input(f);
            let confidence = input.confidence.unwrap_or(Confidence::Estimated);
            let nutrients = match food::normalise_nutrients(&input.nutrients, confidence, &catalog)
            {
                Ok(n) => n,
                Err(e) => {
                    errors.push(format!("food `{}`: {e}", f.name));
                    added.foods -= 1;
                    continue;
                }
            };
            let measures = f.measures();
            let v = foods::Validated {
                name: f.name.clone(),
                brand: f.brand.clone(),
                description: f.description.clone(),
                barcode: f.barcode.clone(),
                kind: f.kind,
                measures,
                nutrients,
                confidence,
                assumptions: f.assumptions.clone(),
                notes: f.notes.clone(),
                sources: f
                    .sources
                    .iter()
                    .cloned()
                    .map(|s| food::Source { id: None, ..s })
                    .collect(),
            };
            foods::insert_food(&mut tx, &f.id, &v).await?;
            if let Some(archived) = &f.archived_at {
                sqlx::query("UPDATE foods SET archived_at = ? WHERE id = ?")
                    .bind(archived)
                    .bind(&f.id)
                    .execute(&mut *tx)
                    .await?;
            }
        }
        for r in &doc.recipes {
            let is_new: Option<i64> = sqlx::query_scalar("SELECT 1 FROM recipes WHERE food_id = ?")
                .bind(&r.food_id)
                .fetch_optional(&mut *tx)
                .await?;
            let food_present: Option<i64> = sqlx::query_scalar("SELECT 1 FROM foods WHERE id = ?")
                .bind(&r.food_id)
                .fetch_optional(&mut *tx)
                .await?;
            if is_new.is_some() || food_present.is_none() {
                continue;
            }
            sqlx::query("INSERT INTO recipes (food_id, servings, cooked_weight_g, instructions) VALUES (?, ?, ?, ?)")
                .bind(&r.food_id)
                .bind(r.servings)
                .bind(r.cooked_weight_g)
                .bind(&r.instructions)
                .execute(&mut *tx)
                .await?;
            for (pos, i) in r.ingredients.iter().enumerate() {
                sqlx::query(
                    "INSERT INTO recipe_ingredients (id, recipe_id, ingredient_food_id, quantity, unit, serving_id, fraction, note, position)
                     VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
                )
                .bind(crate::new_id())
                .bind(&r.food_id)
                .bind(&i.food_id)
                .bind(i.quantity)
                .bind(&i.unit)
                .bind(&i.serving_id)
                .bind(i.fraction.unwrap_or(1.0))
                .bind(&i.note)
                .bind(i64::try_from(pos).unwrap_or(0))
                .execute(&mut *tx)
                .await?;
            }
        }
        for m in new_meals {
            let now = crate::now();
            sqlx::query("INSERT INTO saved_meals (id, name, description, created_at, updated_at) VALUES (?, ?, ?, ?, ?)")
                .bind(&m.id)
                .bind(&m.name)
                .bind(&m.description)
                .bind(&now)
                .bind(&now)
                .execute(&mut *tx)
                .await?;
            for (pos, i) in m.items.iter().enumerate() {
                sqlx::query(
                    "INSERT INTO saved_meal_items (id, meal_id, food_id, quantity, unit, serving_id, position) VALUES (?, ?, ?, ?, ?, ?, ?)",
                )
                .bind(crate::new_id())
                .bind(&m.id)
                .bind(&i.food_id)
                .bind(i.quantity)
                .bind(&i.unit)
                .bind(&i.serving_id)
                .bind(i64::try_from(pos).unwrap_or(0))
                .execute(&mut *tx)
                .await?;
            }
        }
        for e in new_entries {
            let food_id = match &e.snapshot.food_id {
                Some(id) => {
                    let present: Option<i64> =
                        sqlx::query_scalar("SELECT 1 FROM foods WHERE id = ?")
                            .bind(id)
                            .fetch_optional(&mut *tx)
                            .await?;
                    present.map(|_| id.clone())
                }
                None => None,
            };
            let now = crate::now();
            sqlx::query(
                "INSERT INTO diary_entries (id, entry_date, meal, consumed_at, food_id, food_version, food_name, brand, quantity, unit,
                                            serving_label, basis_factor, food_snapshot, confidence, notes, created_by, created_at, updated_at)
                 VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            )
            .bind(&e.id)
            .bind(&e.date)
            .bind(&e.meal)
            .bind(&e.consumed_at)
            .bind(food_id)
            .bind(e.snapshot.version)
            .bind(&e.snapshot.name)
            .bind(&e.snapshot.brand)
            .bind(e.quantity)
            .bind(&e.unit)
            .bind(&e.serving_label)
            .bind(e.basis_factor)
            .bind(serde_json::to_string(&e.snapshot)?)
            .bind(e.snapshot.confidence.as_str())
            .bind(&e.notes)
            .bind(&e.created_by)
            .bind(&e.created_at)
            .bind(&now)
            .execute(&mut *tx)
            .await?;
            for (key, v) in food::scale(&e.snapshot.nutrients, e.basis_factor) {
                sqlx::query("INSERT INTO diary_entry_nutrients (entry_id, nutrient_key, amount, dv_percent, status) VALUES (?, ?, ?, ?, ?)")
                    .bind(&e.id)
                    .bind(&key)
                    .bind(v.amount)
                    .bind(v.dv_percent)
                    .bind(v.status.as_str())
                    .execute(&mut *tx)
                    .await?;
            }
        }
        for g in new_goals {
            sqlx::query("INSERT INTO goals (id, effective_from, target_weight_kg, note, created_at) VALUES (?, ?, ?, ?, ?)")
                .bind(&g.id)
                .bind(&g.effective_from)
                .bind(g.target_weight_kg)
                .bind(&g.note)
                .bind(&g.created_at)
                .execute(&mut *tx)
                .await?;
            for (key, t) in &g.targets {
                sqlx::query("INSERT INTO goal_targets (goal_id, nutrient_key, target, min, max) VALUES (?, ?, ?, ?, ?)")
                    .bind(&g.id)
                    .bind(key)
                    .bind(t.target)
                    .bind(t.min)
                    .bind(t.max)
                    .execute(&mut *tx)
                    .await?;
            }
        }
        for b in new_body {
            sqlx::query(
                "INSERT INTO body_metrics (id, measured_on, measured_at, weight_kg, body_fat_pct, waist_cm, note, source, created_at)
                 VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
            )
            .bind(&b.id)
            .bind(&b.measured_on)
            .bind(&b.measured_at)
            .bind(b.weight_kg)
            .bind(b.body_fat_pct)
            .bind(b.waist_cm)
            .bind(&b.note)
            .bind(&b.source)
            .bind(&b.created_at)
            .execute(&mut *tx)
            .await?;
        }
        audit(
            &mut tx,
            actor,
            "import",
            "data",
            None,
            json!({ "format": "json", "added": added, "skipped": skipped }),
        )
        .await?;
        tx.commit().await?;
        self.reload_registry().await?;
        Ok(ImportReport {
            applied: true,
            added,
            skipped,
            errors,
        })
    }

    /// Imports CSV. `diary`: columns `date, meal, food, quantity, unit` plus nutrient columns for the portion
    /// (keys or aliases such as `calories`, `protein`); each row becomes a quick-add entry.
    /// `body`: columns `date` plus `weight_kg` or `weight_lb`, `body_fat_pct`, `waist_cm`, `note`.
    pub async fn import_csv(
        &self,
        actor: &Actor,
        kind: &str,
        data: &str,
        confirmation: Option<&str>,
    ) -> Result<ImportReport> {
        actor.require(Scope::Import)?;
        let today = self.config.today();
        let mut errors = Vec::new();
        let mut added = ImportCounts::default();
        let mut reader = csv::ReaderBuilder::new()
            .trim(csv::Trim::All)
            .flexible(true)
            .from_reader(data.as_bytes());
        let target = support::sha256_hex(data.as_bytes());
        match kind {
            "diary" => {
                let headers: Vec<String> = reader
                    .headers()
                    .map_err(|e| Error::validation(format!("invalid CSV: {e}")))?
                    .iter()
                    .map(|h| h.trim().to_lowercase())
                    .collect();
                let col = |name: &str| headers.iter().position(|h| h == name);
                let (Some(date_col), Some(food_col)) =
                    (col("date"), col("food").or_else(|| col("name")))
                else {
                    return Err(Error::validation(
                        "diary CSV needs `date` and `food` columns",
                    ));
                };
                let meal_col = col("meal");
                let quantity_col = col("quantity");
                let unit_col = col("unit");
                let notes_col = col("notes");
                let registry = self.registry();
                let nutrient_cols: Vec<(usize, String)> = headers
                    .iter()
                    .enumerate()
                    .filter_map(|(i, h)| {
                        let key = match nutrients::canonical_key(h).as_str() {
                            "energy_kj" | "kj" => ENERGY.to_owned(),
                            k => k.to_owned(),
                        };
                        food::NutrientCatalog::unit_of(&*registry, &key).map(|_| (i, h.clone()))
                    })
                    .collect();
                let mut rows = Vec::new();
                for (line, record) in reader.records().enumerate() {
                    let line = line + 2;
                    let record = match record {
                        Ok(r) => r,
                        Err(e) => {
                            errors.push(format!("line {line}: {e}"));
                            continue;
                        }
                    };
                    let get = |i: Option<usize>| {
                        i.and_then(|i| record.get(i))
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                    };
                    let parsed = (|| -> Result<_> {
                        let date = support::parse_date(get(Some(date_col)).unwrap_or(""), today)?;
                        let food_name =
                            support::require_text("food", get(Some(food_col)).unwrap_or(""), 300)?;
                        let meal = diary::normalise_meal(get(meal_col).unwrap_or("snack"))?;
                        let quantity: f64 = get(quantity_col)
                            .map_or(Ok(1.0), str::parse)
                            .map_err(|_| Error::validation("invalid quantity"))?;
                        let unit = get(unit_col).unwrap_or("serving").to_owned();
                        let mut nutrients_in = BTreeMap::new();
                        for (i, header) in &nutrient_cols {
                            if let Some(raw) = get(Some(*i)) {
                                let amount: f64 = raw.parse().map_err(|_| {
                                    Error::validation(format!("invalid number in `{header}`"))
                                })?;
                                nutrients_in.insert(header.clone(), NutrientInput::Amount(amount));
                            }
                        }
                        let nutrients = food::normalise_nutrients(
                            &nutrients_in,
                            Confidence::Estimated,
                            &*registry,
                        )
                        .map_err(Error::Validation)?;
                        Ok((
                            date,
                            meal,
                            food_name,
                            quantity,
                            unit,
                            nutrients,
                            get(notes_col).map(str::to_owned),
                        ))
                    })();
                    match parsed {
                        Ok(r) => rows.push(r),
                        Err(e) => errors.push(format!("line {line}: {e}")),
                    }
                }
                added.diary = rows.len();
                self.confirm("import_csv", &target, confirmation, || {
                    json!({ "action": "import_csv", "kind": "diary", "will_add": added.diary, "errors": errors })
                })?;
                let mut tx = self.pool.begin().await?;
                for (date, meal, name, quantity, unit, nutrients, notes) in rows {
                    let mut snapshot =
                        food::quick_snapshot(&name, nutrients, Confidence::Estimated);
                    snapshot.sources = vec!["CSV import".into()];
                    diary::insert_entry(
                        &mut tx,
                        actor,
                        diary::NewEntry {
                            date,
                            meal,
                            consumed_at: None,
                            snapshot: &snapshot,
                            quantity,
                            unit,
                            portion: ResolvedPortion {
                                basis_factor: 1.0,
                                mass_g: None,
                                volume_ml: None,
                                serving_label: None,
                            },
                            notes,
                        },
                    )
                    .await?;
                }
                audit(
                    &mut tx,
                    actor,
                    "import",
                    "data",
                    None,
                    json!({ "format": "csv", "kind": "diary", "added": added.diary }),
                )
                .await?;
                tx.commit().await?;
            }
            "body" => {
                let mut rows = Vec::new();
                for (line, record) in reader.deserialize::<CsvMetricRow>().enumerate() {
                    let line = line + 2;
                    match record
                        .map_err(|e| Error::validation(e.to_string()))
                        .and_then(|r| {
                            let date = support::parse_date(&r.date, today)?;
                            let weight = r.weight_kg.or(r.weight_lb.map(|lb| lb * 0.453_592_37));
                            if weight.is_none() && r.body_fat_pct.is_none() && r.waist_cm.is_none()
                            {
                                return Err(Error::validation("row has no measurements"));
                            }
                            Ok((date, weight, r.body_fat_pct, r.waist_cm, r.note))
                        }) {
                        Ok(r) => rows.push(r),
                        Err(e) => errors.push(format!("line {line}: {e}")),
                    }
                }
                added.body_metrics = rows.len();
                self.confirm("import_csv", &target, confirmation, || {
                    json!({ "action": "import_csv", "kind": "body", "will_add": added.body_metrics, "errors": errors })
                })?;
                let mut tx = self.pool.begin().await?;
                for (date, weight, bf, waist, note) in rows {
                    sqlx::query(
                        "INSERT INTO body_metrics (id, measured_on, weight_kg, body_fat_pct, waist_cm, note, source, created_at)
                         VALUES (?, ?, ?, ?, ?, ?, 'CSV import', ?)",
                    )
                    .bind(crate::new_id())
                    .bind(date.to_string())
                    .bind(weight)
                    .bind(bf)
                    .bind(waist)
                    .bind(note)
                    .bind(crate::now())
                    .execute(&mut *tx)
                    .await?;
                }
                audit(
                    &mut tx,
                    actor,
                    "import",
                    "data",
                    None,
                    json!({ "format": "csv", "kind": "body", "added": added.body_metrics }),
                )
                .await?;
                tx.commit().await?;
            }
            other => {
                return Err(Error::validation(format!(
                    "unknown CSV import `{other}`; use diary or body"
                )));
            }
        }
        Ok(ImportReport {
            applied: true,
            added,
            skipped: ImportCounts::default(),
            errors,
        })
    }

    /// Writes a consistent copy of the database to the backup directory.
    pub async fn backup(&self, actor: &Actor) -> Result<serde_json::Value> {
        actor.require(Scope::Admin)?;
        std::fs::create_dir_all(self.config.backup_dir())
            .map_err(|e| Error::Internal(format!("create backup dir: {e}")))?;
        let name = format!(
            "mynutritionpal-{}.db",
            chrono::Utc::now().format("%Y%m%dT%H%M%SZ")
        );
        let path = self.config.backup_dir().join(&name);
        let path_str = path
            .to_str()
            .ok_or_else(|| Error::Internal("backup path is not UTF-8".into()))?;
        sqlx::query("VACUUM INTO ?")
            .bind(path_str)
            .execute(&self.pool)
            .await?;
        let size = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
        let mut tx = self.pool.begin().await?;
        audit(
            &mut tx,
            actor,
            "backup",
            "data",
            None,
            json!({ "file": name }),
        )
        .await?;
        tx.commit().await?;
        Ok(json!({ "file": name, "path": path.display().to_string(), "bytes": size }))
    }

    /// Recent audit log entries, newest first.
    pub async fn audit_log(
        &self,
        actor: &Actor,
        entity: Option<&str>,
        entity_id: Option<&str>,
        limit: u32,
    ) -> Result<serde_json::Value> {
        actor.require(Scope::Admin)?;
        let rows: Vec<(i64, String, String, String, String, Option<String>, Option<String>)> = sqlx::query_as(
            "SELECT id, at, actor, action, entity, entity_id, details FROM audit_log
             WHERE (? IS NULL OR entity = ?) AND (? IS NULL OR entity_id = ?) ORDER BY id DESC LIMIT ?",
        )
        .bind(entity)
        .bind(entity)
        .bind(entity_id)
        .bind(entity_id)
        .bind(i64::from(limit.clamp(1, 1000)))
        .fetch_all(&self.pool)
        .await?;
        Ok(json!(rows
            .into_iter()
            .map(|(id, at, actor, action, entity, entity_id, details)| json!({
                "id": id, "at": at, "actor": actor, "action": action, "entity": entity, "entity_id": entity_id,
                "details": details.and_then(|d| serde_json::from_str::<serde_json::Value>(&d).ok()),
            }))
            .collect::<Vec<_>>()))
    }
}

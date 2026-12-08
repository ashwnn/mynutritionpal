//! Food library: create, search, update, archive and delete foods.

use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::SqliteConnection;

use super::{Ledger, NutrientDef, audit, support};
use crate::{
    auth::scopes::{Actor, Scope},
    domain::{
        food::{
            self, Confidence, Food, FoodInput, FoodKind, NutrientInput, NutrientMap, NutrientValue,
            Source, SourceKind,
        },
        nutrients::{self, ENERGY},
        units::{BasisUnit, Measures, Serving},
    },
    error::{Error, Result},
};

/// Request to create a food.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct CreateFood {
    /// The food.
    #[serde(flatten)]
    pub food: FoodInput,
    /// Create even if a food with the same barcode or name and brand exists.
    #[serde(default)]
    pub allow_duplicate: bool,
}

/// Result of creating or updating a food.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct FoodWrite {
    /// The stored food.
    pub food: Food,
    /// Plausibility warnings to review (the write still succeeded).
    pub warnings: Vec<String>,
    /// Recipes recalculated because they use this food.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub recalculated_recipes: Vec<String>,
}

/// Compact search result.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct FoodSummary {
    /// Food id.
    pub id: String,
    /// Name.
    pub name: String,
    /// Brand.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub brand: Option<String>,
    /// Kind.
    pub kind: FoodKind,
    /// Barcode.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub barcode: Option<String>,
    /// Nutrient basis, e.g. `100 g` or `1 serving`.
    pub basis: String,
    /// Calories per basis.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub energy_kcal: Option<f64>,
    /// Protein per basis.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub protein_g: Option<f64>,
    /// Default serving label.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default_serving: Option<String>,
    /// Confidence.
    pub confidence: Confidence,
    /// Number of diary entries referencing this food.
    pub times_logged: i64,
    /// Whether archived.
    pub archived: bool,
}

/// Library search parameters.
#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct FoodQuery {
    /// Words to match against name, brand and description, or a barcode.
    #[serde(default)]
    pub query: Option<String>,
    /// Restrict to a kind.
    #[serde(default)]
    pub kind: Option<FoodKind>,
    /// Include archived foods.
    #[serde(default)]
    pub include_archived: bool,
    /// Maximum results (default 20, max 200).
    #[serde(default)]
    pub limit: Option<u32>,
    /// Results to skip.
    #[serde(default)]
    pub offset: Option<u32>,
}

/// Partial update to a food. Omitted fields are unchanged.
#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct FoodPatch {
    /// New name.
    #[serde(default)]
    pub name: Option<String>,
    /// New brand (empty string clears).
    #[serde(default)]
    pub brand: Option<String>,
    /// New description (empty string clears).
    #[serde(default)]
    pub description: Option<String>,
    /// New barcode (empty string clears).
    #[serde(default)]
    pub barcode: Option<String>,
    /// New kind.
    #[serde(default)]
    pub kind: Option<FoodKind>,
    /// New basis amount (nutrients must be given in the new basis too).
    #[serde(default)]
    pub basis_amount: Option<f64>,
    /// New basis unit.
    #[serde(default)]
    pub basis_unit: Option<BasisUnit>,
    /// New density (0 clears).
    #[serde(default)]
    pub density_g_per_ml: Option<f64>,
    /// Replaces all servings.
    #[serde(default)]
    pub servings: Option<Vec<Serving>>,
    /// Nutrients to set or overwrite (per basis). Other nutrients are kept.
    #[serde(default)]
    pub nutrients: Option<BTreeMap<String, NutrientInput>>,
    /// Nutrient keys to remove (making them unknown).
    #[serde(default)]
    pub remove_nutrients: Vec<String>,
    /// Replace all nutrients instead of merging.
    #[serde(default)]
    pub replace_nutrients: bool,
    /// New confidence.
    #[serde(default)]
    pub confidence: Option<Confidence>,
    /// New assumptions (empty string clears).
    #[serde(default)]
    pub assumptions: Option<String>,
    /// New notes (empty string clears).
    #[serde(default)]
    pub notes: Option<String>,
    /// Sources to add.
    #[serde(default)]
    pub add_sources: Vec<Source>,
    /// Source ids to remove.
    #[serde(default)]
    pub remove_source_ids: Vec<String>,
}

/// A custom nutrient definition.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct NewNutrient {
    /// Key: lowercase letters, digits and underscores, ending in the unit (e.g. `leucine_mg`).
    pub key: String,
    /// Display name.
    pub name: String,
    /// Category, e.g. `amino_acid`, `fatty_acid`, `other`.
    #[serde(default)]
    pub category: Option<String>,
    /// Canonical unit: `g`, `mg`, `µg`, `kcal`, `IU` or another label.
    pub unit: String,
    /// Daily value in `unit`, when one applies.
    #[serde(default)]
    pub daily_value: Option<f64>,
    /// Reference standard for `daily_value`.
    #[serde(default)]
    pub dv_reference: Option<String>,
}

#[derive(sqlx::FromRow)]
struct FoodRow {
    id: String,
    name: String,
    brand: Option<String>,
    description: Option<String>,
    barcode: Option<String>,
    kind: String,
    basis_amount: f64,
    basis_unit: String,
    density_g_per_ml: Option<f64>,
    confidence: String,
    assumptions: Option<String>,
    notes: Option<String>,
    version: i64,
    archived_at: Option<String>,
    created_at: String,
    updated_at: String,
}

#[derive(sqlx::FromRow)]
struct NutrientRow {
    nutrient_key: String,
    amount: Option<f64>,
    dv_percent: Option<f64>,
    dv_reference: Option<String>,
    status: String,
    note: Option<String>,
}

#[derive(sqlx::FromRow)]
struct SourceRow {
    id: String,
    kind: String,
    provider: Option<String>,
    external_id: Option<String>,
    citation: Option<String>,
    url: Option<String>,
    license: Option<String>,
    retrieved_at: Option<String>,
    note: Option<String>,
}

pub(crate) struct Validated {
    pub(crate) name: String,
    pub(crate) brand: Option<String>,
    pub(crate) description: Option<String>,
    pub(crate) barcode: Option<String>,
    pub(crate) kind: FoodKind,
    pub(crate) measures: Measures,
    pub(crate) nutrients: NutrientMap,
    pub(crate) confidence: Confidence,
    pub(crate) assumptions: Option<String>,
    pub(crate) notes: Option<String>,
    pub(crate) sources: Vec<Source>,
}

fn validate_barcode(raw: Option<String>) -> Result<Option<String>> {
    let Some(code) = support::clean(raw) else {
        return Ok(None);
    };
    let digits: String = code
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '-')
        .collect();
    if !(6..=14).contains(&digits.len()) || !digits.chars().all(|c| c.is_ascii_digit()) {
        return Err(Error::validation("barcode must be 6–14 digits (UPC/EAN)"));
    }
    Ok(Some(digits))
}

pub(crate) fn normalise_servings(mut servings: Vec<Serving>) -> Vec<Serving> {
    for s in &mut servings {
        s.label = s.label.trim().to_owned();
        if s.id.as_deref().is_none_or(str::is_empty) {
            s.id = Some(crate::new_id());
        }
    }
    if !servings.is_empty() && !servings.iter().any(|s| s.is_default) {
        servings[0].is_default = true;
    }
    servings
}

fn validate_sources(sources: Vec<Source>) -> Result<Vec<Source>> {
    sources
        .into_iter()
        .map(|mut s| {
            s.id = None;
            if let Some(url) = s.url.as_deref() {
                let parsed = url::Url::parse(url)
                    .map_err(|_| Error::validation(format!("invalid source URL `{url}`")))?;
                if !matches!(parsed.scheme(), "http" | "https") {
                    return Err(Error::validation("source URLs must be http or https"));
                }
            }
            for field in [&s.citation, &s.note, &s.license] {
                if field.as_deref().is_some_and(|v| v.len() > 4000) {
                    return Err(Error::validation(
                        "source fields must be at most 4000 characters",
                    ));
                }
            }
            Ok(s)
        })
        .collect()
}

impl Ledger {
    pub(crate) fn validate_food(&self, input: FoodInput) -> Result<Validated> {
        let confidence = input.confidence.unwrap_or(Confidence::Estimated);
        let measures = Measures {
            basis_amount: input.basis_amount,
            basis_unit: input.basis_unit,
            density_g_per_ml: input.density_g_per_ml,
            servings: normalise_servings(input.servings),
        };
        measures.validate().map_err(Error::Validation)?;
        let nutrients = food::normalise_nutrients(&input.nutrients, confidence, &*self.registry())
            .map_err(Error::Validation)?;
        Ok(Validated {
            name: support::require_text("name", &input.name, 300)?,
            brand: support::clean(input.brand),
            description: support::clean(input.description),
            barcode: validate_barcode(input.barcode)?,
            kind: input.kind.unwrap_or_default(),
            measures,
            nutrients,
            confidence,
            assumptions: support::clean(input.assumptions),
            notes: support::clean(input.notes),
            sources: validate_sources(input.sources)?,
        })
    }

    /// Lists registered nutrients.
    pub fn list_nutrients(&self, actor: &Actor) -> Result<Vec<NutrientDef>> {
        actor.require(Scope::FoodsRead)?;
        Ok(self.nutrient_defs())
    }

    /// Registers a custom nutrient (e.g. an amino acid).
    pub async fn define_nutrient(&self, actor: &Actor, input: NewNutrient) -> Result<NutrientDef> {
        actor.require(Scope::FoodsWrite)?;
        let key = input.key.trim().to_lowercase();
        let valid_key = key.len() <= 64
            && key.starts_with(|c: char| c.is_ascii_lowercase())
            && key
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_');
        if !valid_key {
            return Err(Error::validation(
                "nutrient key must be lowercase letters, digits and underscores",
            ));
        }
        if self.nutrient_def(&nutrients::canonical_key(&key)).is_some() {
            return Err(Error::Conflict(format!("nutrient `{key}` already exists")));
        }
        let name = support::require_text("name", &input.name, 200)?;
        let unit = support::require_text("unit", &input.unit, 20)?;
        let category = support::clean(input.category).unwrap_or_else(|| "other".into());
        if let Some(dv) = input.daily_value {
            support::positive("daily_value", dv)?;
        }
        let mut tx = self.pool.begin().await?;
        sqlx::query(
            "INSERT INTO nutrients (key, name, category, unit, daily_value, dv_reference, sort_order, builtin, created_at)
             VALUES (?, ?, ?, ?, ?, ?, 1000, 0, ?)",
        )
        .bind(&key)
        .bind(&name)
        .bind(&category)
        .bind(&unit)
        .bind(input.daily_value)
        .bind(support::clean(input.dv_reference))
        .bind(crate::now())
        .execute(&mut *tx)
        .await?;
        audit(
            &mut tx,
            actor,
            "create",
            "nutrient",
            Some(&key),
            json!({ "name": name, "unit": unit }),
        )
        .await?;
        tx.commit().await?;
        self.reload_registry().await?;
        self.nutrient_def(&key)
            .ok_or_else(|| Error::Internal("nutrient vanished".into()))
    }

    /// Creates a food in the library.
    pub async fn create_food(
        &self,
        actor: &Actor,
        req: CreateFood,
        idempotency_key: Option<&str>,
    ) -> Result<FoodWrite> {
        actor.require(Scope::FoodsWrite)?;
        self.idempotent(actor, idempotency_key, "create_food", &req, || async {
            if req.food.kind == Some(FoodKind::Recipe) {
                return Err(Error::validation("use create_recipe to create recipes"));
            }
            let v = self.validate_food(req.food.clone())?;
            if !req.allow_duplicate {
                self.check_duplicate(&v, None).await?;
            }
            let mut tx = self.pool.begin().await?;
            let id = crate::new_id();
            insert_food(&mut tx, &id, &v).await?;
            audit(
                &mut tx,
                actor,
                "create",
                "food",
                Some(&id),
                json!({ "name": v.name }),
            )
            .await?;
            tx.commit().await?;
            let food = self.get_food_unchecked(&id).await?;
            Ok(FoodWrite {
                warnings: food::plausibility_warnings(&food.nutrients),
                food,
                recalculated_recipes: Vec::new(),
            })
        })
        .await
    }

    async fn check_duplicate(&self, v: &Validated, exclude: Option<&str>) -> Result<()> {
        let existing: Option<(String, String)> = sqlx::query_as(
            "SELECT id, name FROM foods
             WHERE archived_at IS NULL AND id IS NOT ?
               AND ((? IS NOT NULL AND barcode = ?)
                    OR (name = ? COLLATE NOCASE AND COALESCE(brand, '') = COALESCE(?, '') COLLATE NOCASE))
             LIMIT 1",
        )
        .bind(exclude)
        .bind(&v.barcode)
        .bind(&v.barcode)
        .bind(&v.name)
        .bind(&v.brand)
        .fetch_optional(&self.pool)
        .await?;
        match existing {
            Some((id, name)) => Err(Error::Conflict(format!(
                "food `{name}` ({id}) already exists with the same barcode or name and brand; reuse it, update it, or pass allow_duplicate"
            ))),
            None => Ok(()),
        }
    }

    /// Fetches a food by id.
    pub async fn get_food(&self, actor: &Actor, id: &str) -> Result<Food> {
        actor.require(Scope::FoodsRead)?;
        self.get_food_unchecked(id).await
    }

    pub(crate) async fn get_food_unchecked(&self, id: &str) -> Result<Food> {
        let mut conn = self.pool.acquire().await?;
        load_food(&mut conn, id).await
    }

    /// Finds a library food by barcode.
    pub async fn food_by_barcode(&self, actor: &Actor, barcode: &str) -> Result<Option<Food>> {
        actor.require(Scope::FoodsRead)?;
        let Some(code) = validate_barcode(Some(barcode.to_owned()))? else {
            return Ok(None);
        };
        let id: Option<String> =
            sqlx::query_scalar("SELECT id FROM foods WHERE barcode = ? AND archived_at IS NULL ORDER BY updated_at DESC LIMIT 1")
                .bind(code)
                .fetch_optional(&self.pool)
                .await?;
        match id {
            Some(id) => Ok(Some(self.get_food_unchecked(&id).await?)),
            None => Ok(None),
        }
    }

    /// Searches the personal food library, most-logged first.
    pub async fn search_foods(&self, actor: &Actor, q: FoodQuery) -> Result<Vec<FoodSummary>> {
        actor.require(Scope::FoodsRead)?;
        let limit = i64::from(q.limit.unwrap_or(20).clamp(1, 200));
        let offset = i64::from(q.offset.unwrap_or(0));
        let text = q.query.as_deref().map(str::trim).unwrap_or("");
        let words: Vec<String> = text
            .split_whitespace()
            .take(8)
            .map(|w| format!("%{}%", w.replace(['%', '_'], "")))
            .collect();
        let mut sql = String::from(
            "SELECT f.id, f.name, f.brand, f.kind, f.barcode, f.basis_amount, f.basis_unit, f.confidence, f.archived_at,
                    (SELECT amount FROM food_nutrients WHERE food_id = f.id AND nutrient_key = 'energy_kcal') AS kcal,
                    (SELECT amount FROM food_nutrients WHERE food_id = f.id AND nutrient_key = 'protein_g') AS protein,
                    (SELECT label FROM food_servings WHERE food_id = f.id ORDER BY is_default DESC, position LIMIT 1) AS serving,
                    (SELECT COUNT(*) FROM diary_entries WHERE food_id = f.id) AS uses
             FROM foods f WHERE 1 = 1",
        );
        if !q.include_archived {
            sql.push_str(" AND f.archived_at IS NULL");
        }
        if q.kind.is_some() {
            sql.push_str(" AND f.kind = ?");
        }
        let barcode_like =
            !text.is_empty() && text.chars().all(|c| c.is_ascii_digit()) && text.len() >= 6;
        if barcode_like {
            sql.push_str(" AND f.barcode = ?");
        } else {
            for _ in &words {
                sql.push_str(" AND (f.name LIKE ? OR COALESCE(f.brand, '') LIKE ? OR COALESCE(f.description, '') LIKE ?)");
            }
        }
        sql.push_str(" ORDER BY (f.name = ? COLLATE NOCASE) DESC, uses DESC, f.updated_at DESC LIMIT ? OFFSET ?");
        let mut query = sqlx::query_as::<
            _,
            (
                String,
                String,
                Option<String>,
                String,
                Option<String>,
                f64,
                String,
                String,
                Option<String>,
                Option<f64>,
                Option<f64>,
                Option<String>,
                i64,
            ),
        >(sqlx::AssertSqlSafe(sql));
        if let Some(kind) = q.kind {
            query = query.bind(kind.as_str());
        }
        if barcode_like {
            query = query.bind(text);
        } else {
            for w in &words {
                query = query.bind(w).bind(w).bind(w);
            }
        }
        let rows = query
            .bind(text)
            .bind(limit)
            .bind(offset)
            .fetch_all(&self.pool)
            .await?;
        Ok(rows
            .into_iter()
            .map(
                |(
                    id,
                    name,
                    brand,
                    kind,
                    barcode,
                    basis_amount,
                    basis_unit,
                    confidence,
                    archived,
                    kcal,
                    protein,
                    serving,
                    uses,
                )| {
                    FoodSummary {
                        id,
                        name,
                        brand,
                        kind: FoodKind::parse(&kind),
                        barcode,
                        basis: format!("{basis_amount} {basis_unit}"),
                        energy_kcal: kcal,
                        protein_g: protein,
                        default_serving: serving,
                        confidence: Confidence::parse(&confidence),
                        times_logged: uses,
                        archived: archived.is_some(),
                    }
                },
            )
            .collect())
    }

    /// Updates a food, bumping its version. Diary history keeps the old values.
    pub async fn update_food(
        &self,
        actor: &Actor,
        id: &str,
        patch: FoodPatch,
    ) -> Result<FoodWrite> {
        actor.require(Scope::FoodsWrite)?;
        let current = self.get_food_unchecked(id).await?;
        let is_recipe = current.kind == FoodKind::Recipe;
        if is_recipe
            && (patch.nutrients.is_some()
                || !patch.remove_nutrients.is_empty()
                || patch.basis_amount.is_some()
                || patch.basis_unit.is_some()
                || patch.kind.is_some())
        {
            return Err(Error::validation(
                "recipe nutrients are calculated from ingredients; use update_recipe instead",
            ));
        }
        if patch.kind == Some(FoodKind::Recipe) {
            return Err(Error::validation("use create_recipe to create recipes"));
        }
        let mut nutrients_input: BTreeMap<String, NutrientInput> = if patch.replace_nutrients {
            BTreeMap::new()
        } else {
            current
                .nutrients
                .iter()
                .map(|(k, v)| (k.clone(), stored_to_input(v)))
                .collect()
        };
        for key in &patch.remove_nutrients {
            let key = nutrients::canonical_key(key);
            if key == ENERGY {
                return Err(Error::validation("calories cannot be removed"));
            }
            nutrients_input.remove(&key);
        }
        if let Some(new) = patch.nutrients {
            for (k, v) in new {
                let canonical = match nutrients::canonical_key(&k).as_str() {
                    "energy_kj" | "kj" => ENERGY.to_owned(),
                    other => other.to_owned(),
                };
                nutrients_input.remove(&canonical);
                nutrients_input.insert(k, v);
            }
        }
        let clear = |new: Option<String>, old: Option<String>| match new {
            Some(v) => support::clean(Some(v)),
            None => old,
        };
        let mut sources: Vec<Source> = current
            .sources
            .iter()
            .filter(|s| {
                !s.id
                    .as_ref()
                    .is_some_and(|id| patch.remove_source_ids.contains(id))
            })
            .cloned()
            .collect();
        sources.extend(patch.add_sources);
        let input = FoodInput {
            name: patch.name.unwrap_or(current.name.clone()),
            brand: clear(patch.brand, current.brand.clone()),
            description: clear(patch.description, current.description.clone()),
            barcode: clear(patch.barcode, current.barcode.clone()),
            kind: Some(patch.kind.unwrap_or(current.kind)),
            basis_amount: patch.basis_amount.unwrap_or(current.basis_amount),
            basis_unit: patch.basis_unit.unwrap_or(current.basis_unit),
            density_g_per_ml: match patch.density_g_per_ml {
                Some(0.0) => None,
                Some(d) => Some(d),
                None => current.density_g_per_ml,
            },
            servings: patch.servings.unwrap_or(current.servings.clone()),
            nutrients: nutrients_input,
            confidence: Some(patch.confidence.unwrap_or(current.confidence)),
            assumptions: clear(patch.assumptions, current.assumptions.clone()),
            notes: clear(patch.notes, current.notes.clone()),
            sources,
        };
        let v = self.validate_food(input)?;
        let mut tx = self.pool.begin().await?;
        replace_food(&mut tx, id, &v).await?;
        audit(
            &mut tx,
            actor,
            "update",
            "food",
            Some(id),
            json!({ "from_version": current.version }),
        )
        .await?;
        let recalculated = if is_recipe {
            Vec::new()
        } else {
            self.recalculate_dependents(&mut tx, actor, id).await?
        };
        tx.commit().await?;
        let food = self.get_food_unchecked(id).await?;
        Ok(FoodWrite {
            warnings: food::plausibility_warnings(&food.nutrients),
            food,
            recalculated_recipes: recalculated,
        })
    }

    /// Archives (hides) or restores a food. Archived foods stay valid in history and recipes.
    pub async fn set_food_archived(&self, actor: &Actor, id: &str, archived: bool) -> Result<Food> {
        actor.require(Scope::FoodsWrite)?;
        let mut tx = self.pool.begin().await?;
        let now = crate::now();
        let changed = sqlx::query("UPDATE foods SET archived_at = ?, updated_at = ? WHERE id = ?")
            .bind(archived.then_some(&now))
            .bind(&now)
            .bind(id)
            .execute(&mut *tx)
            .await?
            .rows_affected();
        if changed == 0 {
            return Err(Error::not_found(format!("food `{id}`")));
        }
        audit(
            &mut tx,
            actor,
            if archived { "archive" } else { "unarchive" },
            "food",
            Some(id),
            json!({}),
        )
        .await?;
        tx.commit().await?;
        self.get_food_unchecked(id).await
    }

    /// Permanently deletes a food. Diary entries keep their frozen snapshot.
    pub async fn delete_food(
        &self,
        actor: &Actor,
        id: &str,
        confirmation: Option<&str>,
    ) -> Result<serde_json::Value> {
        actor.require(Scope::FoodsWrite)?;
        actor.require(Scope::Delete)?;
        let food = self.get_food_unchecked(id).await?;
        let used_in: Vec<String> = sqlx::query_scalar(
            "SELECT DISTINCT f.name FROM recipe_ingredients ri JOIN foods f ON f.id = ri.recipe_id WHERE ri.ingredient_food_id = ?
             UNION SELECT DISTINCT m.name FROM saved_meal_items mi JOIN saved_meals m ON m.id = mi.meal_id WHERE mi.food_id = ?",
        )
        .bind(id)
        .bind(id)
        .fetch_all(&self.pool)
        .await?;
        if !used_in.is_empty() {
            return Err(Error::Conflict(format!(
                "food is used by {}; archive it instead or remove it from those first",
                used_in.join(", ")
            )));
        }
        let entries: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM diary_entries WHERE food_id = ?")
                .bind(id)
                .fetch_one(&self.pool)
                .await?;
        self.confirm("delete_food", &format!("{id}:{}", food.version), confirmation, || {
            json!({
                "action": "delete_food",
                "food": { "id": food.id, "name": food.name, "brand": food.brand },
                "diary_entries_referencing": entries,
                "note": "Diary entries keep their logged nutrition but lose the link to this food. Consider archive_food instead."
            })
        })?;
        let mut tx = self.pool.begin().await?;
        sqlx::query("DELETE FROM foods WHERE id = ?")
            .bind(id)
            .execute(&mut *tx)
            .await?;
        audit(
            &mut tx,
            actor,
            "delete",
            "food",
            Some(id),
            json!({ "name": food.name, "version": food.version }),
        )
        .await?;
        tx.commit().await?;
        Ok(json!({ "deleted": true, "id": id }))
    }
}

fn stored_to_input(v: &NutrientValue) -> NutrientInput {
    NutrientInput::Detailed(food::NutrientDetail {
        amount: v.amount,
        unit: Some(v.unit.clone()),
        dv_percent: v.dv_percent,
        dv_reference: v.dv_reference.clone(),
        status: Some(v.status),
        note: v.note.clone(),
    })
}

pub(crate) async fn insert_food(
    conn: &mut SqliteConnection,
    id: &str,
    v: &Validated,
) -> Result<()> {
    let now = crate::now();
    sqlx::query(
        "INSERT INTO foods (id, name, brand, description, barcode, kind, basis_amount, basis_unit, density_g_per_ml,
                            confidence, assumptions, notes, version, created_at, updated_at)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 1, ?, ?)",
    )
    .bind(id)
    .bind(&v.name)
    .bind(&v.brand)
    .bind(&v.description)
    .bind(&v.barcode)
    .bind(v.kind.as_str())
    .bind(v.measures.basis_amount)
    .bind(v.measures.basis_unit.as_str())
    .bind(v.measures.density_g_per_ml)
    .bind(v.confidence.as_str())
    .bind(&v.assumptions)
    .bind(&v.notes)
    .bind(&now)
    .bind(&now)
    .execute(&mut *conn)
    .await?;
    write_children(conn, id, v).await
}

pub(crate) async fn replace_food(
    conn: &mut SqliteConnection,
    id: &str,
    v: &Validated,
) -> Result<()> {
    let changed = sqlx::query(
        "UPDATE foods SET name = ?, brand = ?, description = ?, barcode = ?, kind = ?, basis_amount = ?, basis_unit = ?,
                density_g_per_ml = ?, confidence = ?, assumptions = ?, notes = ?, version = version + 1, updated_at = ?
         WHERE id = ?",
    )
    .bind(&v.name)
    .bind(&v.brand)
    .bind(&v.description)
    .bind(&v.barcode)
    .bind(v.kind.as_str())
    .bind(v.measures.basis_amount)
    .bind(v.measures.basis_unit.as_str())
    .bind(v.measures.density_g_per_ml)
    .bind(v.confidence.as_str())
    .bind(&v.assumptions)
    .bind(&v.notes)
    .bind(crate::now())
    .bind(id)
    .execute(&mut *conn)
    .await?
    .rows_affected();
    if changed == 0 {
        return Err(Error::not_found(format!("food `{id}`")));
    }
    for table in ["food_servings", "food_nutrients", "food_sources"] {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "DELETE FROM {table} WHERE food_id = ?"
        )))
        .bind(id)
        .execute(&mut *conn)
        .await?;
    }
    write_children(conn, id, v).await
}

async fn write_children(conn: &mut SqliteConnection, id: &str, v: &Validated) -> Result<()> {
    for (pos, s) in v.measures.servings.iter().enumerate() {
        sqlx::query(
            "INSERT INTO food_servings (id, food_id, label, mass_g, volume_ml, is_default, position) VALUES (?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(s.id.clone().unwrap_or_else(crate::new_id))
        .bind(id)
        .bind(&s.label)
        .bind(s.mass_g)
        .bind(s.volume_ml)
        .bind(s.is_default)
        .bind(i64::try_from(pos).unwrap_or(0))
        .execute(&mut *conn)
        .await?;
    }
    for (key, n) in &v.nutrients {
        sqlx::query(
            "INSERT INTO food_nutrients (food_id, nutrient_key, amount, dv_percent, dv_reference, status, note)
             VALUES (?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(id)
        .bind(key)
        .bind(n.amount)
        .bind(n.dv_percent)
        .bind(&n.dv_reference)
        .bind(n.status.as_str())
        .bind(&n.note)
        .execute(&mut *conn)
        .await?;
    }
    for s in &v.sources {
        sqlx::query(
            "INSERT INTO food_sources (id, food_id, kind, provider, external_id, citation, url, license, retrieved_at, note)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(crate::new_id())
        .bind(id)
        .bind(s.kind.as_str())
        .bind(&s.provider)
        .bind(&s.external_id)
        .bind(&s.citation)
        .bind(&s.url)
        .bind(&s.license)
        .bind(&s.retrieved_at)
        .bind(&s.note)
        .execute(&mut *conn)
        .await?;
    }
    Ok(())
}

pub(crate) async fn load_food(conn: &mut SqliteConnection, id: &str) -> Result<Food> {
    let row: FoodRow = sqlx::query_as("SELECT * FROM foods WHERE id = ?")
        .bind(id)
        .fetch_optional(&mut *conn)
        .await?
        .ok_or_else(|| Error::not_found(format!("food `{id}`")))?;
    let servings: Vec<(String, String, Option<f64>, Option<f64>, bool)> = sqlx::query_as(
        "SELECT id, label, mass_g, volume_ml, is_default FROM food_servings WHERE food_id = ? ORDER BY position",
    )
    .bind(id)
    .fetch_all(&mut *conn)
    .await?;
    let nutrient_rows: Vec<NutrientRow> = sqlx::query_as(
        "SELECT fn.nutrient_key, fn.amount, fn.dv_percent, fn.dv_reference, fn.status, fn.note
         FROM food_nutrients fn JOIN nutrients n ON n.key = fn.nutrient_key WHERE fn.food_id = ? ORDER BY n.sort_order, n.key",
    )
    .bind(id)
    .fetch_all(&mut *conn)
    .await?;
    let units: Vec<(String, String)> = sqlx::query_as(
        "SELECT n.key, n.unit FROM food_nutrients fn JOIN nutrients n ON n.key = fn.nutrient_key WHERE fn.food_id = ?",
    )
    .bind(id)
    .fetch_all(&mut *conn)
    .await?;
    let units: BTreeMap<String, String> = units.into_iter().collect();
    let sources: Vec<SourceRow> = sqlx::query_as(
        "SELECT id, kind, provider, external_id, citation, url, license, retrieved_at, note FROM food_sources WHERE food_id = ? ORDER BY rowid",
    )
    .bind(id)
    .fetch_all(&mut *conn)
    .await?;
    Ok(Food {
        id: row.id,
        name: row.name,
        brand: row.brand,
        description: row.description,
        barcode: row.barcode,
        kind: FoodKind::parse(&row.kind),
        basis_amount: row.basis_amount,
        basis_unit: BasisUnit::parse(&row.basis_unit).unwrap_or(BasisUnit::G),
        density_g_per_ml: row.density_g_per_ml,
        servings: servings
            .into_iter()
            .map(|(id, label, mass_g, volume_ml, is_default)| Serving {
                id: Some(id),
                label,
                mass_g,
                volume_ml,
                is_default,
            })
            .collect(),
        nutrients: nutrient_rows
            .into_iter()
            .map(|n| {
                let unit = units.get(&n.nutrient_key).cloned().unwrap_or_default();
                (
                    n.nutrient_key,
                    NutrientValue {
                        amount: n.amount,
                        unit,
                        dv_percent: n.dv_percent,
                        dv_reference: n.dv_reference,
                        status: Confidence::parse(&n.status),
                        note: n.note,
                    },
                )
            })
            .collect(),
        confidence: Confidence::parse(&row.confidence),
        assumptions: row.assumptions,
        notes: row.notes,
        sources: sources
            .into_iter()
            .map(|s| Source {
                id: Some(s.id),
                kind: SourceKind::parse(&s.kind),
                provider: s.provider,
                external_id: s.external_id,
                citation: s.citation,
                url: s.url,
                license: s.license,
                retrieved_at: s.retrieved_at,
                note: s.note,
            })
            .collect(),
        version: row.version,
        archived_at: row.archived_at,
        created_at: row.created_at,
        updated_at: row.updated_at,
    })
}

//! Recipes: foods whose nutrition is calculated from ingredients.

use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::SqliteConnection;

use super::{Ledger, audit, foods, support};
use crate::{
    auth::scopes::{Actor, Scope},
    domain::{
        food::{
            self, Confidence, Food, FoodInput, FoodKind, NutrientDetail, NutrientInput,
            NutrientMap, Source, Total,
        },
        nutrients::ENERGY,
        units::{BasisUnit, Serving},
    },
    error::{Error, Result},
};

/// An ingredient line.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct IngredientInput {
    /// Library food id (search or create the food first).
    pub food_id: String,
    /// Quantity in `unit`, as weighed or measured before cooking unless the food describes a cooked state.
    pub quantity: f64,
    /// `g`, `ml`, `oz`, `cup`, `tbsp`, `tsp`, `serving`, or a serving label of the food.
    pub unit: String,
    /// Specific serving id of the ingredient food.
    #[serde(default)]
    pub serving_id: Option<String>,
    /// Share of the ingredient that ends up in the dish (0–1], e.g. 0.3 for frying oil mostly left in the pan.
    #[serde(default)]
    pub fraction: Option<f64>,
    /// Note, e.g. "weighed raw" or "about a third of the oil absorbed".
    #[serde(default)]
    pub note: Option<String>,
}

/// Recipe definition.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct RecipeInput {
    /// Recipe name.
    pub name: String,
    /// Description.
    #[serde(default)]
    pub description: Option<String>,
    /// Ingredients.
    pub ingredients: Vec<IngredientInput>,
    /// Number of servings the recipe yields (default 1 = whole recipe).
    #[serde(default)]
    pub servings: Option<f64>,
    /// Total weight of the finished dish in grams, after cooking. Enables logging by weight.
    #[serde(default)]
    pub cooked_weight_g: Option<f64>,
    /// Preparation method and instructions.
    #[serde(default)]
    pub instructions: Option<String>,
    /// Assumptions made.
    #[serde(default)]
    pub assumptions: Option<String>,
    /// Notes.
    #[serde(default)]
    pub notes: Option<String>,
    /// Sources, e.g. the URL of the recipe.
    #[serde(default)]
    pub sources: Vec<Source>,
}

/// Recipe update. Omitted fields are unchanged; `ingredients` replaces the full list.
#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct RecipePatch {
    /// New name.
    #[serde(default)]
    pub name: Option<String>,
    /// New description.
    #[serde(default)]
    pub description: Option<String>,
    /// Replacement ingredient list.
    #[serde(default)]
    pub ingredients: Option<Vec<IngredientInput>>,
    /// New number of servings.
    #[serde(default)]
    pub servings: Option<f64>,
    /// New cooked weight (0 clears).
    #[serde(default)]
    pub cooked_weight_g: Option<f64>,
    /// New instructions.
    #[serde(default)]
    pub instructions: Option<String>,
    /// New assumptions.
    #[serde(default)]
    pub assumptions: Option<String>,
    /// New notes.
    #[serde(default)]
    pub notes: Option<String>,
}

/// An ingredient with its calculated contribution.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct IngredientView {
    /// Ingredient food id.
    pub food_id: String,
    /// Ingredient food name.
    pub food_name: String,
    /// Quantity.
    pub quantity: f64,
    /// Unit.
    pub unit: String,
    /// Serving id.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub serving_id: Option<String>,
    /// Share included.
    pub fraction: f64,
    /// Note.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// Mass in grams, when derivable.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mass_g: Option<f64>,
    /// Calories contributed.
    pub energy_kcal: f64,
    /// Ingredient confidence.
    pub confidence: Confidence,
}

/// A recipe with its calculation.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct Recipe {
    /// The recipe's food record (nutrients per serving). Log it with `log_food`.
    pub food: Food,
    /// Servings yielded.
    pub servings: f64,
    /// Cooked weight in grams.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cooked_weight_g: Option<f64>,
    /// Sum of raw ingredient weights where known.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub raw_weight_g: Option<f64>,
    /// Instructions.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub instructions: Option<String>,
    /// Ingredients.
    pub ingredients: Vec<IngredientView>,
    /// Totals for the whole recipe.
    pub totals: BTreeMap<String, Total>,
    /// Calculation and plausibility warnings.
    pub warnings: Vec<String>,
}

struct Computed {
    totals: BTreeMap<String, Total>,
    confidence: Confidence,
    views: Vec<IngredientView>,
    raw_weight_g: Option<f64>,
    warnings: Vec<String>,
}

async fn compute(
    conn: &mut SqliteConnection,
    recipe_id: Option<&str>,
    items: &[IngredientInput],
) -> Result<Computed> {
    if items.is_empty() {
        return Err(Error::validation("a recipe needs at least one ingredient"));
    }
    if items.len() > 200 {
        return Err(Error::validation(
            "a recipe can have at most 200 ingredients",
        ));
    }
    let mut parts: Vec<NutrientMap> = Vec::with_capacity(items.len());
    let mut views = Vec::with_capacity(items.len());
    let mut confidence = Confidence::Calculated;
    let mut raw_weight = Some(0.0);
    let mut warnings = Vec::new();
    for item in items {
        if Some(item.food_id.as_str()) == recipe_id {
            return Err(Error::validation("a recipe cannot contain itself"));
        }
        if let Some(rid) = recipe_id
            && contains_recipe(conn, &item.food_id, rid, 0).await?
        {
            return Err(Error::validation(format!(
                "ingredient `{}` already contains this recipe (cycle)",
                item.food_id
            )));
        }
        let fraction = item.fraction.unwrap_or(1.0);
        if !(fraction > 0.0 && fraction <= 1.0) {
            return Err(Error::validation("fraction must be in (0, 1]"));
        }
        let ing = foods::load_food(conn, &item.food_id).await?;
        let portion = ing
            .measures()
            .resolve(item.quantity, &item.unit, item.serving_id.as_deref())
            .map_err(|e| Error::validation(format!("ingredient `{}`: {e}", ing.name)))?;
        let scaled = food::scale(&ing.nutrients, portion.basis_factor * fraction);
        let kcal = scaled.get(ENERGY).and_then(|v| v.amount).unwrap_or(0.0);
        raw_weight = match (raw_weight, portion.mass_g) {
            (Some(w), Some(m)) => Some(w + m * fraction),
            _ => None,
        };
        if ing.archived_at.is_some() {
            warnings.push(format!("ingredient `{}` is archived", ing.name));
        }
        confidence = confidence.max(ing.confidence);
        views.push(IngredientView {
            food_id: ing.id.clone(),
            food_name: ing.name.clone(),
            quantity: item.quantity,
            unit: item.unit.clone(),
            serving_id: item.serving_id.clone(),
            fraction,
            note: support::clean(item.note.clone()),
            mass_g: portion.mass_g.map(|m| m * fraction),
            energy_kcal: kcal,
            confidence: ing.confidence,
        });
        parts.push(scaled);
    }
    let totals = food::sum(&parts);
    for (key, t) in &totals {
        if t.is_partial() && key != ENERGY {
            warnings.push(format!(
                "`{key}` is known for only {} of {} ingredients; the total is a lower bound",
                t.known_in, t.of
            ));
        }
    }
    Ok(Computed {
        totals,
        confidence,
        views,
        raw_weight_g: raw_weight,
        warnings,
    })
}

fn contains_recipe<'a>(
    conn: &'a mut SqliteConnection,
    food_id: &'a str,
    target: &'a str,
    depth: u8,
) -> futures::future::BoxFuture<'a, Result<bool>> {
    Box::pin(async move {
        if depth > 16 {
            return Err(Error::validation("recipes are nested too deeply"));
        }
        let children: Vec<String> = sqlx::query_scalar(
            "SELECT ingredient_food_id FROM recipe_ingredients WHERE recipe_id = ?",
        )
        .bind(food_id)
        .fetch_all(&mut *conn)
        .await?;
        for child in children {
            if child == target || contains_recipe(conn, &child, target, depth + 1).await? {
                return Ok(true);
            }
        }
        Ok(false)
    })
}

fn recipe_food_input(r: &RecipeInput, c: &Computed) -> Result<FoodInput> {
    let servings = support::positive("servings", r.servings.unwrap_or(1.0))?;
    let cooked = r
        .cooked_weight_g
        .map(|w| support::positive("cooked_weight_g", w))
        .transpose()?;
    let per_serving = food::totals_to_values(&c.totals, servings);
    let mut serving_list = vec![Serving {
        id: None,
        label: "1 serving".into(),
        mass_g: cooked.map(|w| w / servings),
        volume_ml: None,
        is_default: true,
    }];
    if servings != 1.0 {
        serving_list.push(Serving {
            id: None,
            label: "whole recipe".into(),
            mass_g: cooked,
            volume_ml: None,
            is_default: false,
        });
    }
    Ok(FoodInput {
        name: r.name.clone(),
        brand: None,
        description: r.description.clone(),
        barcode: None,
        kind: Some(FoodKind::Recipe),
        basis_amount: 1.0,
        basis_unit: BasisUnit::Serving,
        density_g_per_ml: None,
        servings: serving_list,
        nutrients: per_serving
            .into_iter()
            .map(|(k, v)| {
                (
                    k,
                    NutrientInput::Detailed(NutrientDetail {
                        amount: v.amount,
                        unit: Some(v.unit),
                        dv_percent: None,
                        dv_reference: None,
                        status: Some(v.status),
                        note: v.note,
                    }),
                )
            })
            .collect(),
        confidence: Some(c.confidence.combine(Confidence::Calculated)),
        assumptions: r.assumptions.clone(),
        notes: r.notes.clone(),
        sources: r.sources.clone(),
    })
}

async fn write_recipe_rows(conn: &mut SqliteConnection, id: &str, r: &RecipeInput) -> Result<()> {
    sqlx::query(
        "INSERT INTO recipes (food_id, servings, cooked_weight_g, instructions) VALUES (?, ?, ?, ?)
         ON CONFLICT (food_id) DO UPDATE SET servings = excluded.servings, cooked_weight_g = excluded.cooked_weight_g,
             instructions = excluded.instructions",
    )
    .bind(id)
    .bind(r.servings.unwrap_or(1.0))
    .bind(r.cooked_weight_g)
    .bind(support::clean(r.instructions.clone()))
    .execute(&mut *conn)
    .await?;
    sqlx::query("DELETE FROM recipe_ingredients WHERE recipe_id = ?")
        .bind(id)
        .execute(&mut *conn)
        .await?;
    for (pos, i) in r.ingredients.iter().enumerate() {
        sqlx::query(
            "INSERT INTO recipe_ingredients (id, recipe_id, ingredient_food_id, quantity, unit, serving_id, fraction, note, position)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(crate::new_id())
        .bind(id)
        .bind(&i.food_id)
        .bind(i.quantity)
        .bind(i.unit.trim())
        .bind(&i.serving_id)
        .bind(i.fraction.unwrap_or(1.0))
        .bind(support::clean(i.note.clone()))
        .bind(i64::try_from(pos).unwrap_or(0))
        .execute(&mut *conn)
        .await?;
    }
    Ok(())
}

async fn load_recipe_input(conn: &mut SqliteConnection, id: &str) -> Result<RecipeInput> {
    let food = foods::load_food(conn, id).await?;
    let meta: Option<(Option<f64>, Option<f64>, Option<String>)> = sqlx::query_as(
        "SELECT servings, cooked_weight_g, instructions FROM recipes WHERE food_id = ?",
    )
    .bind(id)
    .fetch_optional(&mut *conn)
    .await?;
    let (servings, cooked_weight_g, instructions) =
        meta.ok_or_else(|| Error::not_found(format!("recipe `{id}`")))?;
    let rows: Vec<(String, f64, String, Option<String>, f64, Option<String>)> = sqlx::query_as(
        "SELECT ingredient_food_id, quantity, unit, serving_id, fraction, note FROM recipe_ingredients WHERE recipe_id = ? ORDER BY position",
    )
    .bind(id)
    .fetch_all(&mut *conn)
    .await?;
    Ok(RecipeInput {
        name: food.name,
        description: food.description,
        ingredients: rows
            .into_iter()
            .map(
                |(food_id, quantity, unit, serving_id, fraction, note)| IngredientInput {
                    food_id,
                    quantity,
                    unit,
                    serving_id,
                    fraction: Some(fraction),
                    note,
                },
            )
            .collect(),
        servings,
        cooked_weight_g,
        instructions,
        assumptions: food.assumptions,
        notes: food.notes,
        sources: food.sources,
    })
}

impl Ledger {
    /// Creates a recipe from library ingredients and calculates its nutrition.
    pub async fn create_recipe(
        &self,
        actor: &Actor,
        input: RecipeInput,
        idempotency_key: Option<&str>,
    ) -> Result<Recipe> {
        actor.require(Scope::FoodsWrite)?;
        self.idempotent(actor, idempotency_key, "create_recipe", &input, || async {
            let mut tx = self.pool.begin().await?;
            let computed = compute(&mut tx, None, &input.ingredients).await?;
            let v = self.validate_food(recipe_food_input(&input, &computed)?)?;
            let id = crate::new_id();
            foods::insert_food(&mut tx, &id, &v).await?;
            write_recipe_rows(&mut tx, &id, &input).await?;
            audit(
                &mut tx,
                actor,
                "create",
                "recipe",
                Some(&id),
                json!({ "name": v.name }),
            )
            .await?;
            tx.commit().await?;
            self.get_recipe_unchecked(&id).await
        })
        .await
    }

    /// Fetches a recipe with its ingredient breakdown.
    pub async fn get_recipe(&self, actor: &Actor, id: &str) -> Result<Recipe> {
        actor.require(Scope::FoodsRead)?;
        self.get_recipe_unchecked(id).await
    }

    async fn get_recipe_unchecked(&self, id: &str) -> Result<Recipe> {
        let mut conn = self.pool.acquire().await?;
        let input = load_recipe_input(&mut conn, id).await?;
        let computed = compute(&mut conn, Some(id), &input.ingredients).await?;
        let food = foods::load_food(&mut conn, id).await?;
        let mut warnings = computed.warnings;
        if input.cooked_weight_g.is_none() {
            warnings.push(
                "cooked_weight_g is not set, so the recipe can only be logged by servings".into(),
            );
        }
        warnings.extend(food::plausibility_warnings(&food.nutrients));
        Ok(Recipe {
            food,
            servings: input.servings.unwrap_or(1.0),
            cooked_weight_g: input.cooked_weight_g,
            raw_weight_g: computed.raw_weight_g,
            instructions: input.instructions,
            ingredients: computed.views,
            totals: computed.totals,
            warnings,
        })
    }

    /// Updates a recipe and recalculates it (and any recipes that use it).
    pub async fn update_recipe(
        &self,
        actor: &Actor,
        id: &str,
        patch: RecipePatch,
    ) -> Result<Recipe> {
        actor.require(Scope::FoodsWrite)?;
        let mut tx = self.pool.begin().await?;
        let mut input = load_recipe_input(&mut tx, id).await?;
        let food = foods::load_food(&mut tx, id).await?;
        if let Some(name) = patch.name {
            input.name = name;
        }
        let set = |field: &mut Option<String>, new: Option<String>| {
            if let Some(v) = new {
                *field = support::clean(Some(v));
            }
        };
        set(&mut input.description, patch.description);
        set(&mut input.instructions, patch.instructions);
        set(&mut input.assumptions, patch.assumptions);
        set(&mut input.notes, patch.notes);
        if let Some(i) = patch.ingredients {
            input.ingredients = i;
        }
        if let Some(s) = patch.servings {
            input.servings = Some(s);
        }
        match patch.cooked_weight_g {
            Some(0.0) => input.cooked_weight_g = None,
            Some(w) => input.cooked_weight_g = Some(w),
            None => {}
        }
        self.rewrite_recipe(&mut tx, id, &input).await?;
        audit(
            &mut tx,
            actor,
            "update",
            "recipe",
            Some(id),
            json!({ "from_version": food.version }),
        )
        .await?;
        self.recalculate_dependents(&mut tx, actor, id).await?;
        tx.commit().await?;
        self.get_recipe_unchecked(id).await
    }

    async fn rewrite_recipe(
        &self,
        conn: &mut SqliteConnection,
        id: &str,
        input: &RecipeInput,
    ) -> Result<()> {
        let computed = compute(conn, Some(id), &input.ingredients).await?;
        let mut v = self.validate_food(recipe_food_input(input, &computed)?)?;
        let existing = foods::load_food(conn, id).await?;
        v.sources = existing
            .sources
            .into_iter()
            .map(|s| Source { id: None, ..s })
            .collect();
        foods::replace_food(conn, id, &v).await?;
        write_recipe_rows(conn, id, input).await
    }

    /// Recalculates recipes that (transitively) use `food_id`. Returns their names.
    pub(crate) async fn recalculate_dependents(
        &self,
        conn: &mut SqliteConnection,
        actor: &Actor,
        food_id: &str,
    ) -> Result<Vec<String>> {
        let mut done = Vec::new();
        let mut queue = vec![food_id.to_owned()];
        while let Some(current) = queue.pop() {
            let parents: Vec<String> = sqlx::query_scalar(
                "SELECT DISTINCT recipe_id FROM recipe_ingredients WHERE ingredient_food_id = ?",
            )
            .bind(&current)
            .fetch_all(&mut *conn)
            .await?;
            for parent in parents {
                if done.contains(&parent) || done.len() > 500 {
                    continue;
                }
                let input = load_recipe_input(conn, &parent).await?;
                self.rewrite_recipe(conn, &parent, &input).await?;
                audit(
                    conn,
                    actor,
                    "recalculate",
                    "recipe",
                    Some(&parent),
                    json!({ "because_of": current }),
                )
                .await?;
                done.push(parent.clone());
                queue.push(parent);
            }
        }
        let mut names = Vec::with_capacity(done.len());
        for id in done {
            names.push(foods::load_food(conn, &id).await?.name);
        }
        Ok(names)
    }

    /// Calculates nutrition for ingredients without saving anything.
    pub async fn preview_recipe(
        &self,
        actor: &Actor,
        input: RecipeInput,
    ) -> Result<serde_json::Value> {
        actor.require(Scope::FoodsRead)?;
        let mut conn = self.pool.acquire().await?;
        let computed = compute(&mut conn, None, &input.ingredients).await?;
        let servings = support::positive("servings", input.servings.unwrap_or(1.0))?;
        let per_serving = food::totals_to_values(&computed.totals, servings);
        let mut warnings = computed.warnings;
        warnings.extend(food::plausibility_warnings(&per_serving));
        Ok(json!({
            "servings": servings,
            "cooked_weight_g": input.cooked_weight_g,
            "raw_weight_g": computed.raw_weight_g,
            "per_serving": per_serving,
            "totals": computed.totals,
            "ingredients": computed.views,
            "confidence": computed.confidence.combine(Confidence::Calculated),
            "warnings": warnings,
        }))
    }
}

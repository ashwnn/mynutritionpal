//! Saved meals: named groups of foods logged together.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::{BulkResult, Ledger, audit, diary, foods, support};
use crate::{
    auth::scopes::{Actor, Scope},
    domain::food::{self, Total},
    error::{Error, Result},
};

/// A food in a saved meal.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct MealItem {
    /// Library food id.
    pub food_id: String,
    /// Quantity.
    pub quantity: f64,
    /// Unit.
    pub unit: String,
    /// Serving id.
    #[serde(default)]
    pub serving_id: Option<String>,
}

/// Saved meal definition.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct MealInput {
    /// Name, e.g. "Usual breakfast".
    pub name: String,
    /// Description.
    #[serde(default)]
    pub description: Option<String>,
    /// Items.
    pub items: Vec<MealItem>,
}

/// A saved meal with current totals.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct SavedMeal {
    /// Meal id.
    pub id: String,
    /// Name.
    pub name: String,
    /// Description.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Items with food names.
    pub items: Vec<serde_json::Value>,
    /// Totals using current library values.
    pub totals: std::collections::BTreeMap<String, Total>,
    /// Created.
    pub created_at: String,
    /// Updated.
    pub updated_at: String,
}

/// Log a saved meal.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct LogMeal {
    /// Saved meal id.
    pub meal_id: String,
    /// Date. Defaults to today.
    #[serde(default)]
    pub date: Option<String>,
    /// Diary meal slot. Defaults from the local time of day.
    #[serde(default)]
    pub meal: Option<String>,
    /// Multiply every item, e.g. 0.5 for half.
    #[serde(default)]
    pub scale: Option<f64>,
}

impl Ledger {
    async fn validate_items(&self, items: &[MealItem]) -> Result<()> {
        if items.is_empty() || items.len() > 100 {
            return Err(Error::validation("a saved meal needs 1–100 items"));
        }
        let mut conn = self.pool.acquire().await?;
        for item in items {
            let f = foods::load_food(&mut conn, &item.food_id).await?;
            f.measures()
                .resolve(item.quantity, &item.unit, item.serving_id.as_deref())
                .map_err(|e| Error::validation(format!("`{}`: {e}", f.name)))?;
        }
        Ok(())
    }

    /// Creates a saved meal.
    pub async fn create_meal(&self, actor: &Actor, input: MealInput) -> Result<SavedMeal> {
        actor.require(Scope::FoodsWrite)?;
        let name = support::require_text("name", &input.name, 200)?;
        self.validate_items(&input.items).await?;
        let id = crate::new_id();
        let now = crate::now();
        let mut tx = self.pool.begin().await?;
        sqlx::query("INSERT INTO saved_meals (id, name, description, created_at, updated_at) VALUES (?, ?, ?, ?, ?)")
            .bind(&id)
            .bind(&name)
            .bind(support::clean(input.description))
            .bind(&now)
            .bind(&now)
            .execute(&mut *tx)
            .await?;
        write_items(&mut tx, &id, &input.items).await?;
        audit(
            &mut tx,
            actor,
            "create",
            "saved_meal",
            Some(&id),
            json!({ "name": name }),
        )
        .await?;
        tx.commit().await?;
        self.get_meal_unchecked(&id).await
    }

    /// Replaces a saved meal's name, description and items.
    pub async fn update_meal(
        &self,
        actor: &Actor,
        id: &str,
        input: MealInput,
    ) -> Result<SavedMeal> {
        actor.require(Scope::FoodsWrite)?;
        let name = support::require_text("name", &input.name, 200)?;
        self.validate_items(&input.items).await?;
        let mut tx = self.pool.begin().await?;
        let changed = sqlx::query(
            "UPDATE saved_meals SET name = ?, description = ?, updated_at = ? WHERE id = ?",
        )
        .bind(&name)
        .bind(support::clean(input.description))
        .bind(crate::now())
        .bind(id)
        .execute(&mut *tx)
        .await?
        .rows_affected();
        if changed == 0 {
            return Err(Error::not_found(format!("saved meal `{id}`")));
        }
        sqlx::query("DELETE FROM saved_meal_items WHERE meal_id = ?")
            .bind(id)
            .execute(&mut *tx)
            .await?;
        write_items(&mut tx, id, &input.items).await?;
        audit(
            &mut tx,
            actor,
            "update",
            "saved_meal",
            Some(id),
            json!({ "name": name }),
        )
        .await?;
        tx.commit().await?;
        self.get_meal_unchecked(id).await
    }

    /// Deletes a saved meal (diary entries logged from it are unaffected).
    pub async fn delete_meal(&self, actor: &Actor, id: &str) -> Result<serde_json::Value> {
        actor.require(Scope::FoodsWrite)?;
        actor.require(Scope::Delete)?;
        let meal = self.get_meal_unchecked(id).await?;
        let mut tx = self.pool.begin().await?;
        sqlx::query("DELETE FROM saved_meals WHERE id = ?")
            .bind(id)
            .execute(&mut *tx)
            .await?;
        audit(
            &mut tx,
            actor,
            "delete",
            "saved_meal",
            Some(id),
            serde_json::to_value(&meal)?,
        )
        .await?;
        tx.commit().await?;
        Ok(json!({ "deleted": true, "id": id }))
    }

    /// Lists saved meals.
    pub async fn list_meals(&self, actor: &Actor) -> Result<Vec<SavedMeal>> {
        actor.require(Scope::FoodsRead)?;
        let ids: Vec<String> = sqlx::query_scalar(
            "SELECT id FROM saved_meals WHERE archived_at IS NULL ORDER BY name COLLATE NOCASE",
        )
        .fetch_all(&self.pool)
        .await?;
        let mut out = Vec::with_capacity(ids.len());
        for id in ids {
            out.push(self.get_meal_unchecked(&id).await?);
        }
        Ok(out)
    }

    /// Fetches a saved meal.
    pub async fn get_meal(&self, actor: &Actor, id: &str) -> Result<SavedMeal> {
        actor.require(Scope::FoodsRead)?;
        self.get_meal_unchecked(id).await
    }

    async fn get_meal_unchecked(&self, id: &str) -> Result<SavedMeal> {
        let mut conn = self.pool.acquire().await?;
        let (name, description, created_at, updated_at): (String, Option<String>, String, String) =
            sqlx::query_as(
                "SELECT name, description, created_at, updated_at FROM saved_meals WHERE id = ?",
            )
            .bind(id)
            .fetch_optional(&mut *conn)
            .await?
            .ok_or_else(|| Error::not_found(format!("saved meal `{id}`")))?;
        let items = load_items(&mut conn, id).await?;
        let mut views = Vec::with_capacity(items.len());
        let mut parts = Vec::with_capacity(items.len());
        for item in &items {
            let f = foods::load_food(&mut conn, &item.food_id).await?;
            let portion = f
                .measures()
                .resolve(item.quantity, &item.unit, item.serving_id.as_deref())
                .ok();
            let scaled = portion.map(|p| food::scale(&f.nutrients, p.basis_factor));
            views.push(json!({
                "food_id": item.food_id, "food_name": f.name, "quantity": item.quantity, "unit": item.unit,
                "serving_id": item.serving_id,
                "energy_kcal": scaled.as_ref().and_then(|s| s.get("energy_kcal")).and_then(|v| v.amount),
            }));
            parts.extend(scaled);
        }
        Ok(SavedMeal {
            id: id.to_owned(),
            name,
            description,
            items: views,
            totals: food::sum(&parts),
            created_at,
            updated_at,
        })
    }

    /// Logs every item of a saved meal into the diary.
    pub async fn log_meal(
        &self,
        actor: &Actor,
        req: LogMeal,
        idempotency_key: Option<&str>,
    ) -> Result<BulkResult> {
        actor.require(Scope::DiaryWrite)?;
        self.idempotent(actor, idempotency_key, "log_meal", &req, || async {
            let date = self.date(req.date.as_deref())?;
            let meal = self.resolve_meal(req.meal.as_deref())?;
            let scale = support::positive("scale", req.scale.unwrap_or(1.0))?;
            let mut tx = self.pool.begin().await?;
            let items = load_items(&mut tx, &req.meal_id).await?;
            if items.is_empty() {
                return Err(Error::not_found(format!("saved meal `{}`", req.meal_id)));
            }
            let mut created = Vec::with_capacity(items.len());
            for item in items {
                let f = foods::load_food(&mut tx, &item.food_id).await?;
                let quantity = item.quantity * scale;
                let portion = f
                    .measures()
                    .resolve(quantity, &item.unit, item.serving_id.as_deref())
                    .map_err(Error::Validation)?;
                let snapshot = f.snapshot();
                let id = diary::insert_entry(
                    &mut tx,
                    actor,
                    diary::NewEntry {
                        date,
                        meal: meal.clone(),
                        consumed_at: None,
                        snapshot: &snapshot,
                        quantity,
                        unit: item.unit,
                        portion,
                        notes: None,
                    },
                )
                .await?;
                created.push(diary::load_entry(&mut tx, &id).await?);
            }
            tx.commit().await?;
            Ok(BulkResult {
                count: created.len(),
                entries: created,
            })
        })
        .await
    }
}

async fn write_items(
    conn: &mut sqlx::SqliteConnection,
    meal_id: &str,
    items: &[MealItem],
) -> Result<()> {
    for (pos, i) in items.iter().enumerate() {
        sqlx::query(
            "INSERT INTO saved_meal_items (id, meal_id, food_id, quantity, unit, serving_id, position) VALUES (?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(crate::new_id())
        .bind(meal_id)
        .bind(&i.food_id)
        .bind(i.quantity)
        .bind(i.unit.trim())
        .bind(&i.serving_id)
        .bind(i64::try_from(pos).unwrap_or(0))
        .execute(&mut *conn)
        .await?;
    }
    Ok(())
}

async fn load_items(conn: &mut sqlx::SqliteConnection, meal_id: &str) -> Result<Vec<MealItem>> {
    let rows: Vec<(String, f64, String, Option<String>)> = sqlx::query_as(
        "SELECT food_id, quantity, unit, serving_id FROM saved_meal_items WHERE meal_id = ? ORDER BY position",
    )
    .bind(meal_id)
    .fetch_all(&mut *conn)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(food_id, quantity, unit, serving_id)| MealItem {
            food_id,
            quantity,
            unit,
            serving_id,
        })
        .collect())
}

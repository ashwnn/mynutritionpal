//! Food diary: logging consumption with frozen nutrition snapshots.

use std::collections::BTreeMap;

use chrono::NaiveDate;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::SqliteConnection;

use super::{Ledger, audit, foods, support};
use crate::{
    auth::scopes::{Actor, Scope},
    domain::{
        food::{self, Confidence, FoodSnapshot, NutrientInput, NutrientMap, Total},
        units::ResolvedPortion,
    },
    error::{Error, Result},
};

/// Log a library food.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct LogFood {
    /// Library food or recipe id.
    pub food_id: String,
    /// Quantity eaten in `unit`.
    pub quantity: f64,
    /// `g`, `ml`, `oz`, `cup`, `tbsp`, `tsp`, `serving`, or one of the food's serving labels.
    pub unit: String,
    /// Specific serving id (overrides `unit` lookup).
    #[serde(default)]
    pub serving_id: Option<String>,
    /// Date (YYYY-MM-DD, `today` or `yesterday`). Defaults to today.
    #[serde(default)]
    pub date: Option<String>,
    /// Meal: `breakfast`, `lunch`, `dinner`, `snack`, or a custom name. Defaults from the local time of day.
    #[serde(default)]
    pub meal: Option<String>,
    /// Time eaten (RFC 3339 or HH:MM).
    #[serde(default)]
    pub consumed_at: Option<String>,
    /// Notes.
    #[serde(default)]
    pub notes: Option<String>,
}

/// Log nutrition directly without a library food (e.g. a one-off estimate).
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct QuickAdd {
    /// What was eaten.
    pub name: String,
    /// Nutrients for the whole portion. `energy_kcal` is required.
    pub nutrients: BTreeMap<String, NutrientInput>,
    /// Confidence (default `estimated`).
    #[serde(default)]
    pub confidence: Option<Confidence>,
    /// Date. Defaults to today.
    #[serde(default)]
    pub date: Option<String>,
    /// Meal. Defaults from the local time of day.
    #[serde(default)]
    pub meal: Option<String>,
    /// Time eaten.
    #[serde(default)]
    pub consumed_at: Option<String>,
    /// Notes, sources and assumptions.
    #[serde(default)]
    pub notes: Option<String>,
}

/// Changes to a diary entry. Nutrition is rescaled from the entry's frozen snapshot.
#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct EntryPatch {
    /// New quantity.
    #[serde(default)]
    pub quantity: Option<f64>,
    /// New unit.
    #[serde(default)]
    pub unit: Option<String>,
    /// New serving id.
    #[serde(default)]
    pub serving_id: Option<String>,
    /// Move to another date.
    #[serde(default)]
    pub date: Option<String>,
    /// Move to another meal.
    #[serde(default)]
    pub meal: Option<String>,
    /// New time eaten.
    #[serde(default)]
    pub consumed_at: Option<String>,
    /// New notes.
    #[serde(default)]
    pub notes: Option<String>,
    /// Replace the frozen snapshot with the food's current library values.
    #[serde(default)]
    pub refresh_from_food: bool,
}

/// A diary entry.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct DiaryEntry {
    /// Entry id.
    pub id: String,
    /// Date.
    pub date: String,
    /// Meal.
    pub meal: String,
    /// Time eaten.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub consumed_at: Option<String>,
    /// Library food id (absent for quick adds or deleted foods).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub food_id: Option<String>,
    /// Library food version at logging time.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub food_version: Option<i64>,
    /// Food name.
    pub food_name: String,
    /// Brand.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub brand: Option<String>,
    /// Quantity.
    pub quantity: f64,
    /// Unit.
    pub unit: String,
    /// Serving label used.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub serving_label: Option<String>,
    /// Portion mass in grams, when derivable.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mass_g: Option<f64>,
    /// Nutrients for the portion eaten.
    pub nutrients: NutrientMap,
    /// Confidence.
    pub confidence: Confidence,
    /// Notes.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
    /// Sources of the logged values.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sources: Vec<String>,
    /// Who logged it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub created_by: Option<String>,
    /// Creation time.
    pub created_at: String,
    /// Last update time.
    pub updated_at: String,
}

/// A day's diary.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct DayDiary {
    /// Date.
    pub date: String,
    /// Entries in meal order.
    pub entries: Vec<DiaryEntry>,
    /// Totals for the day.
    pub totals: BTreeMap<String, Total>,
}

/// Result of a bulk operation.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct BulkResult {
    /// Entries affected.
    pub count: usize,
    /// Created entries, when any.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub entries: Vec<DiaryEntry>,
}

#[derive(sqlx::FromRow)]
struct EntryRow {
    id: String,
    entry_date: String,
    meal: String,
    consumed_at: Option<String>,
    food_id: Option<String>,
    food_version: Option<i64>,
    food_name: String,
    brand: Option<String>,
    quantity: f64,
    unit: String,
    serving_label: Option<String>,
    basis_factor: f64,
    food_snapshot: String,
    confidence: String,
    notes: Option<String>,
    created_by: Option<String>,
    created_at: String,
    updated_at: String,
}

const MEAL_ORDER: &str = "CASE meal WHEN 'breakfast' THEN 0 WHEN 'lunch' THEN 1 WHEN 'dinner' THEN 2 WHEN 'snack' THEN 3 ELSE 4 END";

/// Meal slot implied by the local hour when none is given.
fn default_meal(hour: u32) -> &'static str {
    match hour {
        4..=10 => "breakfast",
        11..=15 => "lunch",
        16..=21 => "dinner",
        _ => "snack",
    }
}

impl Ledger {
    pub(crate) fn resolve_meal(&self, meal: Option<&str>) -> Result<String> {
        match meal {
            Some(m) => normalise_meal(m),
            None => {
                use chrono::Timelike;
                Ok(default_meal(
                    chrono::Utc::now()
                        .with_timezone(&self.config().timezone)
                        .hour(),
                )
                .to_owned())
            }
        }
    }
}

pub(crate) fn normalise_meal(raw: &str) -> Result<String> {
    let meal = raw.trim().to_lowercase();
    let meal = match meal.as_str() {
        "snacks" => "snack".to_owned(),
        "supper" => "dinner".to_owned(),
        _ => meal,
    };
    if meal.is_empty() || meal.chars().count() > 40 {
        return Err(Error::validation(
            "meal must be 1–40 characters (breakfast, lunch, dinner, snack or custom)",
        ));
    }
    Ok(meal)
}

fn normalise_time(
    raw: Option<String>,
    date: NaiveDate,
    tz: chrono_tz::Tz,
) -> Result<Option<String>> {
    let Some(raw) = support::clean(raw) else {
        return Ok(None);
    };
    if let Ok(t) = chrono::DateTime::parse_from_rfc3339(&raw) {
        return Ok(Some(
            t.with_timezone(&chrono::Utc)
                .to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
        ));
    }
    let time = chrono::NaiveTime::parse_from_str(&raw, "%H:%M")
        .or_else(|_| chrono::NaiveTime::parse_from_str(&raw, "%H:%M:%S"))
        .map_err(|_| Error::validation("consumed_at must be RFC 3339 or HH:MM"))?;
    let local = date
        .and_time(time)
        .and_local_timezone(tz)
        .earliest()
        .ok_or_else(|| {
            Error::validation("consumed_at does not exist in the configured time zone")
        })?;
    Ok(Some(
        local
            .with_timezone(&chrono::Utc)
            .to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
    ))
}

fn entry_from_row(row: EntryRow) -> Result<DiaryEntry> {
    let snapshot: FoodSnapshot = serde_json::from_str(&row.food_snapshot)?;
    let portion = snapshot
        .measures
        .resolve(row.quantity, &row.unit, None)
        .ok();
    Ok(DiaryEntry {
        id: row.id,
        date: row.entry_date,
        meal: row.meal,
        consumed_at: row.consumed_at,
        food_id: row.food_id,
        food_version: row.food_version,
        food_name: row.food_name,
        brand: row.brand,
        quantity: row.quantity,
        unit: row.unit,
        serving_label: row.serving_label,
        mass_g: portion.and_then(|p| p.mass_g),
        nutrients: food::scale(&snapshot.nutrients, row.basis_factor),
        confidence: Confidence::parse(&row.confidence),
        notes: row.notes,
        sources: snapshot.sources,
        created_by: row.created_by,
        created_at: row.created_at,
        updated_at: row.updated_at,
    })
}

pub(crate) struct NewEntry<'a> {
    pub(crate) date: NaiveDate,
    pub(crate) meal: String,
    pub(crate) consumed_at: Option<String>,
    pub(crate) snapshot: &'a FoodSnapshot,
    pub(crate) quantity: f64,
    pub(crate) unit: String,
    pub(crate) portion: ResolvedPortion,
    pub(crate) notes: Option<String>,
}

pub(crate) async fn insert_entry(
    conn: &mut SqliteConnection,
    actor: &Actor,
    e: NewEntry<'_>,
) -> Result<String> {
    let id = crate::new_id();
    let now = crate::now();
    sqlx::query(
        "INSERT INTO diary_entries (id, entry_date, meal, consumed_at, food_id, food_version, food_name, brand, quantity, unit,
                                    serving_label, basis_factor, food_snapshot, confidence, notes, created_by, created_at, updated_at)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(&id)
    .bind(e.date.to_string())
    .bind(&e.meal)
    .bind(&e.consumed_at)
    .bind(&e.snapshot.food_id)
    .bind(e.snapshot.version)
    .bind(&e.snapshot.name)
    .bind(&e.snapshot.brand)
    .bind(e.quantity)
    .bind(&e.unit)
    .bind(&e.portion.serving_label)
    .bind(e.portion.basis_factor)
    .bind(serde_json::to_string(e.snapshot)?)
    .bind(e.snapshot.confidence.as_str())
    .bind(&e.notes)
    .bind(actor.audit_name())
    .bind(&now)
    .bind(&now)
    .execute(&mut *conn)
    .await?;
    write_entry_nutrients(conn, &id, e.snapshot, e.portion.basis_factor).await?;
    audit(
        conn,
        actor,
        "create",
        "diary_entry",
        Some(&id),
        json!({ "date": e.date.to_string(), "meal": e.meal, "food": e.snapshot.name, "quantity": e.quantity, "unit": e.unit }),
    )
    .await?;
    Ok(id)
}

async fn write_entry_nutrients(
    conn: &mut SqliteConnection,
    id: &str,
    snapshot: &FoodSnapshot,
    factor: f64,
) -> Result<()> {
    sqlx::query("DELETE FROM diary_entry_nutrients WHERE entry_id = ?")
        .bind(id)
        .execute(&mut *conn)
        .await?;
    for (key, v) in food::scale(&snapshot.nutrients, factor) {
        sqlx::query("INSERT INTO diary_entry_nutrients (entry_id, nutrient_key, amount, dv_percent, status) VALUES (?, ?, ?, ?, ?)")
            .bind(id)
            .bind(&key)
            .bind(v.amount)
            .bind(v.dv_percent)
            .bind(v.status.as_str())
            .execute(&mut *conn)
            .await?;
    }
    Ok(())
}

pub(crate) async fn load_entry(conn: &mut SqliteConnection, id: &str) -> Result<DiaryEntry> {
    let row: EntryRow = sqlx::query_as("SELECT * FROM diary_entries WHERE id = ?")
        .bind(id)
        .fetch_optional(&mut *conn)
        .await?
        .ok_or_else(|| Error::not_found(format!("diary entry `{id}`")))?;
    entry_from_row(row)
}

impl Ledger {
    pub(crate) fn date(&self, raw: Option<&str>) -> Result<NaiveDate> {
        support::optional_date(raw, self.config.today())
    }

    /// Logs a portion of a library food.
    pub async fn log_food(
        &self,
        actor: &Actor,
        req: LogFood,
        idempotency_key: Option<&str>,
    ) -> Result<DiaryEntry> {
        actor.require(Scope::DiaryWrite)?;
        self.idempotent(actor, idempotency_key, "log_food", &req, || async {
            let date = self.date(req.date.as_deref())?;
            let meal = self.resolve_meal(req.meal.as_deref())?;
            let mut tx = self.pool.begin().await?;
            let food = foods::load_food(&mut tx, &req.food_id).await?;
            let portion = food
                .measures()
                .resolve(req.quantity, &req.unit, req.serving_id.as_deref())
                .map_err(Error::Validation)?;
            let snapshot = food.snapshot();
            let id = insert_entry(
                &mut tx,
                actor,
                NewEntry {
                    date,
                    meal,
                    consumed_at: normalise_time(
                        req.consumed_at.clone(),
                        date,
                        self.config.timezone,
                    )?,
                    snapshot: &snapshot,
                    quantity: req.quantity,
                    unit: portion
                        .serving_label
                        .clone()
                        .filter(|_| req.serving_id.is_some())
                        .unwrap_or(req.unit.trim().to_owned()),
                    portion,
                    notes: support::clean(req.notes.clone()),
                },
            )
            .await?;
            let entry = load_entry(&mut tx, &id).await?;
            tx.commit().await?;
            Ok(entry)
        })
        .await
    }

    /// Logs nutrition directly, without a library food.
    pub async fn quick_add(
        &self,
        actor: &Actor,
        req: QuickAdd,
        idempotency_key: Option<&str>,
    ) -> Result<DiaryEntry> {
        actor.require(Scope::DiaryWrite)?;
        self.idempotent(actor, idempotency_key, "quick_add", &req, || async {
            let date = self.date(req.date.as_deref())?;
            let meal = self.resolve_meal(req.meal.as_deref())?;
            let name = support::require_text("name", &req.name, 300)?;
            let confidence = req.confidence.unwrap_or(Confidence::Estimated);
            let nutrients =
                food::normalise_nutrients(&req.nutrients, confidence, &*self.registry())
                    .map_err(Error::Validation)?;
            let snapshot = food::quick_snapshot(&name, nutrients, confidence);
            let portion = snapshot
                .measures
                .resolve(1.0, "serving", None)
                .map_err(Error::Validation)?;
            let mut tx = self.pool.begin().await?;
            let id = insert_entry(
                &mut tx,
                actor,
                NewEntry {
                    date,
                    meal,
                    consumed_at: normalise_time(
                        req.consumed_at.clone(),
                        date,
                        self.config.timezone,
                    )?,
                    snapshot: &snapshot,
                    quantity: 1.0,
                    unit: "serving".into(),
                    portion,
                    notes: support::clean(req.notes.clone()),
                },
            )
            .await?;
            let entry = load_entry(&mut tx, &id).await?;
            tx.commit().await?;
            Ok(entry)
        })
        .await
    }

    /// Fetches one diary entry.
    pub async fn get_entry(&self, actor: &Actor, id: &str) -> Result<DiaryEntry> {
        actor.require(Scope::DiaryRead)?;
        let mut conn = self.pool.acquire().await?;
        load_entry(&mut conn, id).await
    }

    /// Lists entries between two dates (inclusive), optionally for one meal.
    pub async fn list_entries(
        &self,
        actor: &Actor,
        from: NaiveDate,
        to: NaiveDate,
        meal: Option<&str>,
    ) -> Result<Vec<DiaryEntry>> {
        actor.require(Scope::DiaryRead)?;
        self.entries_between(from, to, meal).await
    }

    pub(crate) async fn entries_between(
        &self,
        from: NaiveDate,
        to: NaiveDate,
        meal: Option<&str>,
    ) -> Result<Vec<DiaryEntry>> {
        if to < from {
            return Err(Error::validation("`to` must not be before `from`"));
        }
        if (to - from).num_days() > 3660 {
            return Err(Error::validation("date range is limited to 10 years"));
        }
        let meal = meal.map(normalise_meal).transpose()?;
        let rows: Vec<EntryRow> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "SELECT * FROM diary_entries WHERE entry_date BETWEEN ? AND ? AND (? IS NULL OR meal = ?)
             ORDER BY entry_date, {MEAL_ORDER}, COALESCE(consumed_at, created_at), created_at"
        )))
        .bind(from.to_string())
        .bind(to.to_string())
        .bind(&meal)
        .bind(&meal)
        .fetch_all(&self.pool)
        .await?;
        rows.into_iter().map(entry_from_row).collect()
    }

    /// The diary for one day with totals.
    pub async fn get_day(&self, actor: &Actor, date: Option<&str>) -> Result<DayDiary> {
        actor.require(Scope::DiaryRead)?;
        let date = self.date(date)?;
        let entries = self.entries_between(date, date, None).await?;
        Ok(DayDiary {
            date: date.to_string(),
            totals: food::sum(entries.iter().map(|e| &e.nutrients)),
            entries,
        })
    }

    /// Edits a diary entry.
    pub async fn update_entry(
        &self,
        actor: &Actor,
        id: &str,
        patch: EntryPatch,
    ) -> Result<DiaryEntry> {
        actor.require(Scope::DiaryWrite)?;
        let mut tx = self.pool.begin().await?;
        let row: EntryRow = sqlx::query_as("SELECT * FROM diary_entries WHERE id = ?")
            .bind(id)
            .fetch_optional(&mut *tx)
            .await?
            .ok_or_else(|| Error::not_found(format!("diary entry `{id}`")))?;
        let before = entry_from_row(
            sqlx::query_as("SELECT * FROM diary_entries WHERE id = ?")
                .bind(id)
                .fetch_one(&mut *tx)
                .await?,
        )?;
        let mut snapshot: FoodSnapshot = serde_json::from_str(&row.food_snapshot)?;
        if patch.refresh_from_food {
            let food_id = row
                .food_id
                .as_deref()
                .ok_or_else(|| Error::validation("this entry is not linked to a library food"))?;
            snapshot = foods::load_food(&mut tx, food_id).await?.snapshot();
        }
        let date = match patch.date.as_deref() {
            Some(d) => support::parse_date(d, self.config.today())?,
            None => support::parse_date(&row.entry_date, self.config.today())?,
        };
        let meal = patch
            .meal
            .as_deref()
            .map(normalise_meal)
            .transpose()?
            .unwrap_or(row.meal);
        let quantity = patch.quantity.unwrap_or(row.quantity);
        let unit = patch.unit.clone().unwrap_or(row.unit);
        let portion = snapshot
            .measures
            .resolve(quantity, &unit, patch.serving_id.as_deref())
            .map_err(Error::Validation)?;
        let consumed_at = match patch.consumed_at {
            Some(t) => normalise_time(Some(t), date, self.config.timezone)?,
            None => row.consumed_at,
        };
        let notes = match patch.notes {
            Some(n) => support::clean(Some(n)),
            None => row.notes,
        };
        sqlx::query(
            "UPDATE diary_entries SET entry_date = ?, meal = ?, consumed_at = ?, food_version = ?, food_name = ?, brand = ?,
                 quantity = ?, unit = ?, serving_label = ?, basis_factor = ?, food_snapshot = ?, confidence = ?, notes = ?, updated_at = ?
             WHERE id = ?",
        )
        .bind(date.to_string())
        .bind(&meal)
        .bind(&consumed_at)
        .bind(snapshot.version)
        .bind(&snapshot.name)
        .bind(&snapshot.brand)
        .bind(quantity)
        .bind(unit.trim())
        .bind(&portion.serving_label)
        .bind(portion.basis_factor)
        .bind(serde_json::to_string(&snapshot)?)
        .bind(snapshot.confidence.as_str())
        .bind(&notes)
        .bind(crate::now())
        .bind(id)
        .execute(&mut *tx)
        .await?;
        write_entry_nutrients(&mut tx, id, &snapshot, portion.basis_factor).await?;
        audit(
            &mut tx,
            actor,
            "update",
            "diary_entry",
            Some(id),
            json!({ "before": { "date": before.date, "meal": before.meal, "quantity": before.quantity, "unit": before.unit } }),
        )
        .await?;
        let entry = load_entry(&mut tx, id).await?;
        tx.commit().await?;
        Ok(entry)
    }

    /// Deletes one diary entry. Its full contents are kept in the audit log.
    pub async fn delete_entry(&self, actor: &Actor, id: &str) -> Result<serde_json::Value> {
        actor.require(Scope::DiaryWrite)?;
        actor.require(Scope::Delete)?;
        let mut tx = self.pool.begin().await?;
        let entry = load_entry(&mut tx, id).await?;
        sqlx::query("DELETE FROM diary_entries WHERE id = ?")
            .bind(id)
            .execute(&mut *tx)
            .await?;
        audit(
            &mut tx,
            actor,
            "delete",
            "diary_entry",
            Some(id),
            serde_json::to_value(&entry)?,
        )
        .await?;
        tx.commit().await?;
        Ok(json!({ "deleted": true, "id": id, "food_name": entry.food_name, "date": entry.date }))
    }

    /// Deletes every entry for a date (optionally one meal). Requires confirmation.
    pub async fn clear_day(
        &self,
        actor: &Actor,
        date: &str,
        meal: Option<&str>,
        confirmation: Option<&str>,
    ) -> Result<BulkResult> {
        actor.require(Scope::DiaryWrite)?;
        actor.require(Scope::Delete)?;
        let date = support::parse_date(date, self.config.today())?;
        let entries = self.entries_between(date, date, meal).await?;
        if entries.is_empty() {
            return Ok(BulkResult {
                count: 0,
                entries: Vec::new(),
            });
        }
        let ids: Vec<&str> = entries.iter().map(|e| e.id.as_str()).collect();
        self.confirm("clear_day", &ids.join(","), confirmation, || {
            json!({
                "action": "clear_day",
                "date": date.to_string(),
                "meal": meal,
                "entries": entries.iter().map(|e| json!({ "id": e.id, "meal": e.meal, "food": e.food_name, "quantity": e.quantity, "unit": e.unit })).collect::<Vec<_>>(),
            })
        })?;
        let mut tx = self.pool.begin().await?;
        for e in &entries {
            sqlx::query("DELETE FROM diary_entries WHERE id = ?")
                .bind(&e.id)
                .execute(&mut *tx)
                .await?;
            audit(
                &mut tx,
                actor,
                "delete",
                "diary_entry",
                Some(&e.id),
                serde_json::to_value(e)?,
            )
            .await?;
        }
        tx.commit().await?;
        Ok(BulkResult {
            count: entries.len(),
            entries: Vec::new(),
        })
    }

    /// Copies entries from one date (optionally one meal) to another, keeping their snapshots.
    pub async fn copy_entries(
        &self,
        actor: &Actor,
        from_date: &str,
        to_date: &str,
        meal: Option<&str>,
        to_meal: Option<&str>,
    ) -> Result<BulkResult> {
        actor.require(Scope::DiaryWrite)?;
        let today = self.config.today();
        let from = support::parse_date(from_date, today)?;
        let to = support::parse_date(to_date, today)?;
        let rows: Vec<EntryRow> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "SELECT * FROM diary_entries WHERE entry_date = ? AND (? IS NULL OR meal = ?) ORDER BY {MEAL_ORDER}, created_at"
        )))
        .bind(from.to_string())
        .bind(meal.map(normalise_meal).transpose()?)
        .bind(meal.map(normalise_meal).transpose()?)
        .fetch_all(&self.pool)
        .await?;
        let to_meal = to_meal.map(normalise_meal).transpose()?;
        let mut tx = self.pool.begin().await?;
        let mut created = Vec::with_capacity(rows.len());
        for row in rows {
            let snapshot: FoodSnapshot = serde_json::from_str(&row.food_snapshot)?;
            let id = insert_entry(
                &mut tx,
                actor,
                NewEntry {
                    date: to,
                    meal: to_meal.clone().unwrap_or(row.meal),
                    consumed_at: None,
                    snapshot: &snapshot,
                    quantity: row.quantity,
                    unit: row.unit,
                    portion: ResolvedPortion {
                        basis_factor: row.basis_factor,
                        mass_g: None,
                        volume_ml: None,
                        serving_label: row.serving_label,
                    },
                    notes: row.notes,
                },
            )
            .await?;
            created.push(load_entry(&mut tx, &id).await?);
        }
        tx.commit().await?;
        Ok(BulkResult {
            count: created.len(),
            entries: created,
        })
    }

    /// Frequently and recently logged foods, for quick re-logging.
    pub async fn recent_foods(&self, actor: &Actor, limit: u32) -> Result<serde_json::Value> {
        actor.require(Scope::DiaryRead)?;
        let rows: Vec<(String, String, Option<String>, i64, String, f64, String)> = sqlx::query_as(
            "SELECT de.food_id, f.name, f.brand, COUNT(*) AS uses, MAX(de.entry_date) AS last,
                    (SELECT quantity FROM diary_entries x WHERE x.food_id = de.food_id ORDER BY x.created_at DESC LIMIT 1),
                    (SELECT unit FROM diary_entries x WHERE x.food_id = de.food_id ORDER BY x.created_at DESC LIMIT 1)
             FROM diary_entries de JOIN foods f ON f.id = de.food_id
             WHERE f.archived_at IS NULL
             GROUP BY de.food_id ORDER BY last DESC, uses DESC LIMIT ?",
        )
        .bind(i64::from(limit.clamp(1, 100)))
        .fetch_all(&self.pool)
        .await?;
        Ok(json!(rows
            .into_iter()
            .map(|(id, name, brand, uses, last, quantity, unit)| json!({
                "food_id": id, "name": name, "brand": brand, "times_logged": uses, "last_logged": last,
                "last_quantity": quantity, "last_unit": unit,
            }))
            .collect::<Vec<_>>()))
    }
}

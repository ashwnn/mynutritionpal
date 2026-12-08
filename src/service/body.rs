//! Body weight and other body metrics.

use chrono::NaiveDate;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::{Ledger, audit, support};
use crate::{
    auth::scopes::{Actor, Scope},
    error::{Error, Result},
};

const LB_TO_KG: f64 = 0.453_592_37;
const IN_TO_CM: f64 = 2.54;

/// A body measurement.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct RecordBodyMetric {
    /// Date measured (default today).
    #[serde(default)]
    pub date: Option<String>,
    /// Time measured (RFC 3339).
    #[serde(default)]
    pub measured_at: Option<String>,
    /// Body weight in `weight_unit`.
    #[serde(default)]
    pub weight: Option<f64>,
    /// `kg` (default) or `lb`.
    #[serde(default)]
    pub weight_unit: Option<String>,
    /// Body fat percentage.
    #[serde(default)]
    pub body_fat_pct: Option<f64>,
    /// Waist circumference in `length_unit`.
    #[serde(default)]
    pub waist: Option<f64>,
    /// `cm` (default) or `in`.
    #[serde(default)]
    pub length_unit: Option<String>,
    /// Note.
    #[serde(default)]
    pub note: Option<String>,
    /// Source, e.g. "smart scale".
    #[serde(default)]
    pub source: Option<String>,
}

/// A stored body measurement.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, sqlx::FromRow)]
pub struct BodyMetric {
    /// Id.
    pub id: String,
    /// Date measured.
    pub measured_on: String,
    /// Time measured.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub measured_at: Option<String>,
    /// Weight in kg.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub weight_kg: Option<f64>,
    /// Body fat %.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub body_fat_pct: Option<f64>,
    /// Waist in cm.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub waist_cm: Option<f64>,
    /// Note.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// Source.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    /// Created.
    pub created_at: String,
}

impl Ledger {
    /// Records body weight and/or other metrics.
    pub async fn record_body_metric(
        &self,
        actor: &Actor,
        req: RecordBodyMetric,
    ) -> Result<BodyMetric> {
        actor.require(Scope::BodyWrite)?;
        let date = self.date(req.date.as_deref())?;
        let weight_kg = req
            .weight
            .map(|w| {
                let w = support::positive("weight", w)?;
                match req.weight_unit.as_deref().map(str::to_lowercase).as_deref() {
                    None | Some("kg") => Ok(w),
                    Some("lb" | "lbs") => Ok(w * LB_TO_KG),
                    Some(other) => Err(Error::validation(format!(
                        "unknown weight unit `{other}`; use kg or lb"
                    ))),
                }
            })
            .transpose()?;
        let waist_cm = req
            .waist
            .map(|w| {
                let w = support::positive("waist", w)?;
                match req.length_unit.as_deref().map(str::to_lowercase).as_deref() {
                    None | Some("cm") => Ok(w),
                    Some("in" | "inch" | "inches") => Ok(w * IN_TO_CM),
                    Some(other) => Err(Error::validation(format!(
                        "unknown length unit `{other}`; use cm or in"
                    ))),
                }
            })
            .transpose()?;
        if let Some(bf) = req.body_fat_pct
            && !(bf > 0.0 && bf < 100.0)
        {
            return Err(Error::validation("body_fat_pct must be between 0 and 100"));
        }
        if weight_kg.is_none() && waist_cm.is_none() && req.body_fat_pct.is_none() {
            return Err(Error::validation(
                "give at least one of weight, body_fat_pct or waist",
            ));
        }
        if weight_kg.is_some_and(|w| !(10.0..=700.0).contains(&w)) {
            return Err(Error::validation(
                "weight looks implausible; check the unit (kg or lb)",
            ));
        }
        let id = crate::new_id();
        let mut tx = self.pool.begin().await?;
        sqlx::query(
            "INSERT INTO body_metrics (id, measured_on, measured_at, weight_kg, body_fat_pct, waist_cm, note, source, created_at)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(&id)
        .bind(date.to_string())
        .bind(support::clean(req.measured_at))
        .bind(weight_kg)
        .bind(req.body_fat_pct)
        .bind(waist_cm)
        .bind(support::clean(req.note))
        .bind(support::clean(req.source))
        .bind(crate::now())
        .execute(&mut *tx)
        .await?;
        audit(
            &mut tx,
            actor,
            "create",
            "body_metric",
            Some(&id),
            json!({ "date": date.to_string(), "weight_kg": weight_kg }),
        )
        .await?;
        tx.commit().await?;
        Ok(sqlx::query_as("SELECT * FROM body_metrics WHERE id = ?")
            .bind(&id)
            .fetch_one(&self.pool)
            .await?)
    }

    /// Lists body metrics between dates (inclusive), oldest first.
    pub async fn list_body_metrics(
        &self,
        actor: &Actor,
        from: NaiveDate,
        to: NaiveDate,
    ) -> Result<Vec<BodyMetric>> {
        actor.require(Scope::BodyRead)?;
        self.body_between(from, to).await
    }

    pub(crate) async fn body_between(
        &self,
        from: NaiveDate,
        to: NaiveDate,
    ) -> Result<Vec<BodyMetric>> {
        Ok(sqlx::query_as(
            "SELECT * FROM body_metrics WHERE measured_on BETWEEN ? AND ? ORDER BY measured_on, COALESCE(measured_at, created_at)",
        )
        .bind(from.to_string())
        .bind(to.to_string())
        .fetch_all(&self.pool)
        .await?)
    }

    /// Deletes a body metric.
    pub async fn delete_body_metric(&self, actor: &Actor, id: &str) -> Result<serde_json::Value> {
        actor.require(Scope::BodyWrite)?;
        actor.require(Scope::Delete)?;
        let mut tx = self.pool.begin().await?;
        let metric: BodyMetric = sqlx::query_as("SELECT * FROM body_metrics WHERE id = ?")
            .bind(id)
            .fetch_optional(&mut *tx)
            .await?
            .ok_or_else(|| Error::not_found(format!("body metric `{id}`")))?;
        sqlx::query("DELETE FROM body_metrics WHERE id = ?")
            .bind(id)
            .execute(&mut *tx)
            .await?;
        audit(
            &mut tx,
            actor,
            "delete",
            "body_metric",
            Some(id),
            serde_json::to_value(&metric)?,
        )
        .await?;
        tx.commit().await?;
        Ok(json!({ "deleted": true, "id": id }))
    }
}

//! Historical nutrition and body-weight goals.

use std::collections::BTreeMap;

use chrono::NaiveDate;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::{Ledger, audit, support};
use crate::{
    auth::scopes::{Actor, Scope},
    domain::nutrients,
    error::{Error, Result},
};

/// A target for one nutrient. Give `target`, a `min`/`max` range, or both.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct GoalTarget {
    /// Target amount per day in the nutrient's canonical unit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<f64>,
    /// Minimum per day.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min: Option<f64>,
    /// Maximum per day.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max: Option<f64>,
}

impl GoalTarget {
    /// Whether `amount` meets the goal: within [min, max], or within ±10% of `target` when no range is set.
    pub fn met_by(&self, amount: f64) -> bool {
        if self.min.is_some() || self.max.is_some() {
            self.min.is_none_or(|m| amount >= m) && self.max.is_none_or(|m| amount <= m)
        } else {
            self.target.is_some_and(|t| (amount - t).abs() <= t * 0.1)
        }
    }
}

/// Set new goals effective from a date. Earlier goals stay in history.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct SetGoals {
    /// First day the goals apply (default today).
    #[serde(default)]
    pub effective_from: Option<String>,
    /// Daily targets keyed by nutrient (e.g. `energy_kcal`, `protein_g`). A `null` value removes an inherited target.
    #[serde(default)]
    pub targets: BTreeMap<String, Option<GoalTarget>>,
    /// Target body weight in kilograms.
    #[serde(default)]
    pub target_weight_kg: Option<f64>,
    /// Note, e.g. reason for the change.
    #[serde(default)]
    pub note: Option<String>,
    /// Keep targets from the previous goal that are not mentioned (default true).
    #[serde(default)]
    pub inherit: Option<bool>,
}

/// Goals in effect from a date.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct Goals {
    /// Goal id.
    pub id: String,
    /// First day these goals apply.
    pub effective_from: String,
    /// Daily targets.
    pub targets: BTreeMap<String, GoalTarget>,
    /// Target weight in kg.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target_weight_kg: Option<f64>,
    /// Note.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// When the goals were set.
    pub created_at: String,
}

impl Ledger {
    /// Sets goals from a date onwards.
    pub async fn set_goals(&self, actor: &Actor, req: SetGoals) -> Result<Goals> {
        actor.require(Scope::GoalsWrite)?;
        let effective = self.date(req.effective_from.as_deref())?;
        let mut targets = if req.inherit.unwrap_or(true) {
            self.goals_on(effective)
                .await?
                .map(|g| g.targets)
                .unwrap_or_default()
        } else {
            BTreeMap::new()
        };
        for (raw_key, target) in req.targets {
            let key = nutrients::canonical_key(&raw_key);
            if self.nutrient_def(&key).is_none() {
                return Err(Error::validation(format!("unknown nutrient `{raw_key}`")));
            }
            match target {
                None => {
                    targets.remove(&key);
                }
                Some(t) => {
                    for v in [t.target, t.min, t.max].into_iter().flatten() {
                        if !v.is_finite() || v < 0.0 {
                            return Err(Error::validation(format!(
                                "goal for `{key}` must be non-negative"
                            )));
                        }
                    }
                    if t.target.is_none() && t.min.is_none() && t.max.is_none() {
                        return Err(Error::validation(format!(
                            "goal for `{key}` needs target, min or max"
                        )));
                    }
                    if let (Some(lo), Some(hi)) = (t.min, t.max)
                        && lo > hi
                    {
                        return Err(Error::validation(format!(
                            "goal for `{key}` has min greater than max"
                        )));
                    }
                    targets.insert(key, t);
                }
            }
        }
        if let Some(w) = req.target_weight_kg {
            support::positive("target_weight_kg", w)?;
        }
        let id = crate::new_id();
        let mut tx = self.pool.begin().await?;
        sqlx::query("INSERT INTO goals (id, effective_from, target_weight_kg, note, created_at) VALUES (?, ?, ?, ?, ?)")
            .bind(&id)
            .bind(effective.to_string())
            .bind(req.target_weight_kg)
            .bind(support::clean(req.note))
            .bind(crate::now())
            .execute(&mut *tx)
            .await?;
        for (key, t) in &targets {
            sqlx::query("INSERT INTO goal_targets (goal_id, nutrient_key, target, min, max) VALUES (?, ?, ?, ?, ?)")
                .bind(&id)
                .bind(key)
                .bind(t.target)
                .bind(t.min)
                .bind(t.max)
                .execute(&mut *tx)
                .await?;
        }
        audit(
            &mut tx,
            actor,
            "create",
            "goals",
            Some(&id),
            json!({ "effective_from": effective.to_string(), "targets": targets }),
        )
        .await?;
        tx.commit().await?;
        self.load_goals(&id).await
    }

    /// Goals in effect on a date (default today).
    pub async fn get_goals(&self, actor: &Actor, date: Option<&str>) -> Result<Option<Goals>> {
        actor.require(Scope::GoalsRead)?;
        self.goals_on(self.date(date)?).await
    }

    /// Every goal change, newest first.
    pub async fn goal_history(&self, actor: &Actor) -> Result<Vec<Goals>> {
        actor.require(Scope::GoalsRead)?;
        let ids: Vec<String> = sqlx::query_scalar(
            "SELECT id FROM goals ORDER BY effective_from DESC, created_at DESC",
        )
        .fetch_all(&self.pool)
        .await?;
        let mut out = Vec::with_capacity(ids.len());
        for id in ids {
            out.push(self.load_goals(&id).await?);
        }
        Ok(out)
    }

    pub(crate) async fn goals_on(&self, date: NaiveDate) -> Result<Option<Goals>> {
        let id: Option<String> = sqlx::query_scalar(
            "SELECT id FROM goals WHERE effective_from <= ? ORDER BY effective_from DESC, created_at DESC LIMIT 1",
        )
        .bind(date.to_string())
        .fetch_optional(&self.pool)
        .await?;
        match id {
            Some(id) => Ok(Some(self.load_goals(&id).await?)),
            None => Ok(None),
        }
    }

    pub(crate) async fn load_goals(&self, id: &str) -> Result<Goals> {
        let (effective_from, target_weight_kg, note, created_at): (
            String,
            Option<f64>,
            Option<String>,
            String,
        ) = sqlx::query_as(
            "SELECT effective_from, target_weight_kg, note, created_at FROM goals WHERE id = ?",
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await?
        .ok_or_else(|| Error::not_found(format!("goals `{id}`")))?;
        let rows: Vec<(String, Option<f64>, Option<f64>, Option<f64>)> = sqlx::query_as(
            "SELECT nutrient_key, target, min, max FROM goal_targets WHERE goal_id = ?",
        )
        .bind(id)
        .fetch_all(&self.pool)
        .await?;
        Ok(Goals {
            id: id.to_owned(),
            effective_from,
            targets: rows
                .into_iter()
                .map(|(k, target, min, max)| (k, GoalTarget { target, min, max }))
                .collect(),
            target_weight_kg,
            note,
            created_at,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn goal_adherence() {
        let range = GoalTarget {
            target: None,
            min: Some(100.0),
            max: Some(150.0),
        };
        assert!(range.met_by(120.0));
        assert!(!range.met_by(160.0));
        let target = GoalTarget {
            target: Some(2000.0),
            ..Default::default()
        };
        assert!(target.met_by(2150.0));
        assert!(!target.met_by(2300.0));
    }
}

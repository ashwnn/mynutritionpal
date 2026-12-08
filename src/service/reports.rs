//! Nutrition summaries, goal adherence and trends.

use std::collections::BTreeMap;

use chrono::{Datelike, Duration, NaiveDate};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::{DiaryEntry, GoalTarget, Goals, Ledger, support};
use crate::{
    auth::scopes::{Actor, Scope},
    domain::{
        food::{self, Confidence, Total},
        nutrients::{self, ENERGY},
    },
    error::{Error, Result},
};

/// Summary period.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema, Default)]
#[serde(rename_all = "snake_case")]
pub enum Period {
    /// One day.
    #[default]
    Day,
    /// ISO week (Monday–Sunday) containing the date.
    Week,
    /// Calendar month containing the date.
    Month,
}

/// One nutrient in a summary.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct NutrientSummary {
    /// Nutrient key.
    pub key: String,
    /// Display name.
    pub name: String,
    /// Unit.
    pub unit: String,
    /// Amount (sum for a day, daily average for a period).
    pub amount: f64,
    /// True when some entries lack this nutrient, so `amount` is a lower bound.
    pub partial: bool,
    /// Entries where the nutrient is known / total entries.
    pub coverage: String,
    /// Least certain status of the contributing values.
    pub status: Confidence,
    /// Percent of the daily value under the configured reference.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dv_percent: Option<f64>,
    /// Goal for this nutrient.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub goal: Option<GoalTarget>,
    /// Amount left to reach the target (or the maximum). Negative when over.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub remaining: Option<f64>,
    /// Amount as a percentage of the target.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub percent_of_goal: Option<f64>,
}

/// Key totals for one meal.
#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct MealTotals {
    /// Number of entries.
    pub entries: usize,
    /// Calories.
    pub energy_kcal: f64,
    /// Protein (g).
    pub protein_g: f64,
    /// Carbohydrates (g).
    pub carbohydrate_total_g: f64,
    /// Fat (g).
    pub fat_total_g: f64,
}

/// Summary of one day.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct DailySummary {
    /// Date.
    pub date: String,
    /// Number of entries.
    pub entries: usize,
    /// Totals per meal.
    pub meals: BTreeMap<String, MealTotals>,
    /// Nutrient totals with goals and remaining amounts.
    pub nutrients: Vec<NutrientSummary>,
    /// Goals in effect.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub goals: Option<Goals>,
    /// Daily value reference used for `dv_percent`.
    pub dv_reference: String,
    /// Caveats, e.g. estimated or partial data.
    pub notes: Vec<String>,
}

/// One day in a period summary.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct DayRow {
    /// Date.
    pub date: String,
    /// Entries logged.
    pub entries: usize,
    /// Calories.
    pub energy_kcal: f64,
    /// Protein (g).
    pub protein_g: f64,
    /// Carbohydrates (g).
    pub carbohydrate_total_g: f64,
    /// Fat (g).
    pub fat_total_g: f64,
    /// Calorie target in effect that day.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub energy_target: Option<f64>,
    /// Whether the calorie goal was met that day.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub energy_goal_met: Option<bool>,
}

/// Goal adherence for one nutrient over a period.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct Adherence {
    /// Logged days that met the goal in effect that day.
    pub days_met: usize,
    /// Logged days with a goal for this nutrient.
    pub days_evaluated: usize,
    /// `days_met / days_evaluated` as a percentage.
    pub percent: f64,
}

/// Body-weight change over a period.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct WeightTrend {
    /// Measurements in the period.
    pub measurements: usize,
    /// First weight (kg).
    pub first_kg: f64,
    /// Last weight (kg).
    pub last_kg: f64,
    /// Change (kg).
    pub change_kg: f64,
    /// Average (kg).
    pub average_kg: f64,
    /// Target weight in effect at the end of the period.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target_kg: Option<f64>,
}

/// Summary of a week, month or custom range.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct PeriodSummary {
    /// First day.
    pub from: String,
    /// Last day.
    pub to: String,
    /// Days in the range.
    pub days_in_period: usize,
    /// Days with at least one entry.
    pub days_logged: usize,
    /// Daily averages over logged days, compared with the goals in effect at the end of the range.
    pub daily_average: Vec<NutrientSummary>,
    /// Per-day key totals.
    pub days: Vec<DayRow>,
    /// Goal adherence per nutrient (each day judged against the goal in effect that day).
    pub adherence: BTreeMap<String, Adherence>,
    /// Body-weight trend, when measured.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub weight: Option<WeightTrend>,
    /// Caveats.
    pub notes: Vec<String>,
}

/// A point in a trend series.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct TrendPoint {
    /// Date.
    pub date: String,
    /// Value that day (absent when nothing was logged or measured).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub value: Option<f64>,
    /// Trailing 7-day average of available values.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rolling_7d: Option<f64>,
}

/// Range of dates for a period containing `date`.
pub fn period_range(period: Period, date: NaiveDate) -> (NaiveDate, NaiveDate) {
    match period {
        Period::Day => (date, date),
        Period::Week => {
            let start = date - Duration::days(i64::from(date.weekday().num_days_from_monday()));
            (start, start + Duration::days(6))
        }
        Period::Month => {
            let start = date.with_day(1).unwrap_or(date);
            let next = if start.month() == 12 {
                NaiveDate::from_ymd_opt(start.year() + 1, 1, 1)
            } else {
                NaiveDate::from_ymd_opt(start.year(), start.month() + 1, 1)
            };
            (start, next.map_or(date, |n| n - Duration::days(1)))
        }
    }
}

pub(crate) fn days(from: NaiveDate, to: NaiveDate) -> impl Iterator<Item = NaiveDate> {
    from.iter_days().take_while(move |d| *d <= to)
}

fn key_amount(totals: &BTreeMap<String, Total>, key: &str) -> f64 {
    totals.get(key).map_or(0.0, |t| t.amount)
}

impl Ledger {
    fn daily_value(&self, key: &str) -> Option<f64> {
        nutrients::dv_reference(&self.config.dv_reference)
            .and_then(|r| r.daily_value(key))
            .or_else(|| self.nutrient_def(key).and_then(|d| d.daily_value))
    }

    pub(crate) fn summarise(
        &self,
        totals: &BTreeMap<String, Total>,
        divisor: f64,
        goals: Option<&Goals>,
    ) -> Vec<NutrientSummary> {
        let defs = self.nutrient_defs();
        let mut out = Vec::new();
        for def in &defs {
            let total = totals.get(&def.key);
            let goal = goals.and_then(|g| g.targets.get(&def.key)).cloned();
            if total.is_none() && goal.is_none() {
                continue;
            }
            let amount = total.map_or(0.0, |t| t.amount / divisor);
            let reference = goal.as_ref().and_then(|g| g.target.or(g.max));
            out.push(NutrientSummary {
                key: def.key.clone(),
                name: def.name.clone(),
                unit: def.unit.clone(),
                amount: support::round(amount, 2),
                partial: total.is_none_or(Total::is_partial),
                coverage: total
                    .map_or_else(|| "0/0".into(), |t| format!("{}/{}", t.known_in, t.of)),
                status: total.map_or(Confidence::Estimated, |t| t.status),
                dv_percent: self
                    .daily_value(&def.key)
                    .map(|dv| support::round(amount / dv * 100.0, 1)),
                remaining: reference.map(|r| support::round(r - amount, 2)),
                percent_of_goal: goal
                    .as_ref()
                    .and_then(|g| g.target)
                    .filter(|t| *t > 0.0)
                    .map(|t| support::round(amount / t * 100.0, 1)),
                goal,
            });
        }
        out
    }

    pub(crate) fn notes_for(
        entries: &[DiaryEntry],
        totals: &BTreeMap<String, Total>,
    ) -> Vec<String> {
        let mut notes = Vec::new();
        let estimated = entries
            .iter()
            .filter(|e| e.confidence == Confidence::Estimated)
            .count();
        if estimated > 0 {
            notes.push(format!(
                "{estimated} of {} entries are estimates",
                entries.len()
            ));
        }
        let partial: Vec<&str> = totals
            .iter()
            .filter(|(_, t)| t.is_partial())
            .map(|(k, _)| k.as_str())
            .collect();
        if !partial.is_empty() {
            notes.push(format!(
                "totals for {} are lower bounds because some entries lack those nutrients",
                partial.join(", ")
            ));
        }
        notes
    }

    /// Totals, goals and remaining amounts for a day.
    pub async fn daily_summary(&self, actor: &Actor, date: Option<&str>) -> Result<DailySummary> {
        actor.require(Scope::DiaryRead)?;
        let date = self.date(date)?;
        let entries = self.entries_between(date, date, None).await?;
        let totals = food::sum(entries.iter().map(|e| &e.nutrients));
        let goals = if actor.scopes.contains(Scope::GoalsRead) {
            self.goals_on(date).await?
        } else {
            None
        };
        let mut meals: BTreeMap<String, MealTotals> = BTreeMap::new();
        for e in &entries {
            let m = meals.entry(e.meal.clone()).or_default();
            let get = |k: &str| e.nutrients.get(k).and_then(|v| v.amount).unwrap_or(0.0);
            m.entries += 1;
            m.energy_kcal += get(ENERGY);
            m.protein_g += get("protein_g");
            m.carbohydrate_total_g += get("carbohydrate_total_g");
            m.fat_total_g += get("fat_total_g");
        }
        for m in meals.values_mut() {
            m.energy_kcal = support::round(m.energy_kcal, 1);
            m.protein_g = support::round(m.protein_g, 1);
            m.carbohydrate_total_g = support::round(m.carbohydrate_total_g, 1);
            m.fat_total_g = support::round(m.fat_total_g, 1);
        }
        let mut notes = Self::notes_for(&entries, &totals);
        if entries.is_empty() {
            notes.push("nothing logged for this date".into());
        }
        Ok(DailySummary {
            date: date.to_string(),
            entries: entries.len(),
            meals,
            nutrients: self.summarise(&totals, 1.0, goals.as_ref()),
            goals,
            dv_reference: self.config.dv_reference.clone(),
            notes,
        })
    }

    /// Summary of the week or month containing `date`, or of a custom range.
    pub async fn period_summary(
        &self,
        actor: &Actor,
        from: NaiveDate,
        to: NaiveDate,
    ) -> Result<PeriodSummary> {
        if (to - from).num_days() > 366 {
            return Err(Error::validation("summaries are limited to 366 days"));
        }
        Ok(self.period_report(actor, from, to).await?.0)
    }

    /// Period summary plus the summed nutrient totals over the range (no range limit).
    pub(crate) async fn period_report(
        &self,
        actor: &Actor,
        from: NaiveDate,
        to: NaiveDate,
    ) -> Result<(PeriodSummary, BTreeMap<String, Total>)> {
        actor.require(Scope::DiaryRead)?;
        if to < from {
            return Err(Error::validation("`from` must not be after `to`"));
        }
        let entries = self.entries_between(from, to, None).await?;
        let with_goals = actor.scopes.contains(Scope::GoalsRead);
        let mut by_day: BTreeMap<NaiveDate, Vec<&DiaryEntry>> = BTreeMap::new();
        for e in &entries {
            if let Ok(d) = NaiveDate::parse_from_str(&e.date, "%Y-%m-%d") {
                by_day.entry(d).or_default().push(e);
            }
        }
        let mut goal_cache: BTreeMap<NaiveDate, Option<Goals>> = BTreeMap::new();
        let mut rows = Vec::new();
        let mut adherence: BTreeMap<String, Adherence> = BTreeMap::new();
        let mut day_totals = Vec::new();
        for day in days(from, to) {
            let goals = if with_goals {
                if let std::collections::btree_map::Entry::Vacant(e) = goal_cache.entry(day) {
                    e.insert(self.goals_on(day).await?);
                }
                goal_cache.get(&day).cloned().flatten()
            } else {
                None
            };
            let day_entries = by_day.get(&day).map(Vec::as_slice).unwrap_or_default();
            let totals = food::sum(day_entries.iter().map(|e| &e.nutrients));
            let energy_goal = goals.as_ref().and_then(|g| g.targets.get(ENERGY));
            if !day_entries.is_empty()
                && let Some(g) = &goals
            {
                for (key, target) in &g.targets {
                    let a = adherence.entry(key.clone()).or_insert(Adherence {
                        days_met: 0,
                        days_evaluated: 0,
                        percent: 0.0,
                    });
                    a.days_evaluated += 1;
                    if target.met_by(key_amount(&totals, key)) {
                        a.days_met += 1;
                    }
                }
            }
            rows.push(DayRow {
                date: day.to_string(),
                entries: day_entries.len(),
                energy_kcal: support::round(key_amount(&totals, ENERGY), 1),
                protein_g: support::round(key_amount(&totals, "protein_g"), 1),
                carbohydrate_total_g: support::round(
                    key_amount(&totals, "carbohydrate_total_g"),
                    1,
                ),
                fat_total_g: support::round(key_amount(&totals, "fat_total_g"), 1),
                energy_target: energy_goal.and_then(|g| g.target.or(g.max)),
                energy_goal_met: energy_goal
                    .filter(|_| !day_entries.is_empty())
                    .map(|g| g.met_by(key_amount(&totals, ENERGY))),
            });
            if !day_entries.is_empty() {
                day_totals.push(totals);
            }
        }
        for a in adherence.values_mut() {
            a.percent = support::round(
                a.days_met as f64 / a.days_evaluated.max(1) as f64 * 100.0,
                1,
            );
        }
        let days_logged = day_totals.len();
        let mut combined: BTreeMap<String, Total> = BTreeMap::new();
        for t in &day_totals {
            for (k, v) in t {
                let c = combined.entry(k.clone()).or_insert_with(|| Total {
                    unit: v.unit.clone(),
                    ..Total::default()
                });
                c.amount += v.amount;
                c.known_in += v.known_in;
                c.of += v.of;
                c.status = c.status.max(v.status);
            }
        }
        for c in combined.values_mut() {
            c.of = c.of.max(entries.len());
        }
        let end_goals = if with_goals {
            self.goals_on(to).await?
        } else {
            None
        };
        let weight = if actor.scopes.contains(Scope::BodyRead) {
            let metrics: Vec<f64> = self
                .body_between(from, to)
                .await?
                .into_iter()
                .filter_map(|m| m.weight_kg)
                .collect();
            match (metrics.first(), metrics.last()) {
                (Some(first), Some(last)) => Some(WeightTrend {
                    measurements: metrics.len(),
                    first_kg: support::round(*first, 2),
                    last_kg: support::round(*last, 2),
                    change_kg: support::round(last - first, 2),
                    average_kg: support::round(
                        metrics.iter().sum::<f64>() / metrics.len() as f64,
                        2,
                    ),
                    target_kg: end_goals.as_ref().and_then(|g| g.target_weight_kg),
                }),
                _ => None,
            }
        } else {
            None
        };
        let mut notes = Self::notes_for(&entries, &combined);
        let days_in_period = rows.len();
        if days_logged < days_in_period {
            notes.push(format!(
                "{} of {days_in_period} days have no entries; averages use logged days only",
                days_in_period - days_logged
            ));
        }
        let summary = PeriodSummary {
            from: from.to_string(),
            to: to.to_string(),
            days_in_period,
            days_logged,
            daily_average: self.summarise(&combined, days_logged.max(1) as f64, end_goals.as_ref()),
            days: rows,
            adherence,
            weight,
            notes,
        };
        Ok((summary, combined))
    }

    /// Summary for a period containing `date`.
    pub async fn summary(
        &self,
        actor: &Actor,
        period: Period,
        date: Option<&str>,
    ) -> Result<serde_json::Value> {
        let date = self.date(date)?;
        Ok(match period {
            Period::Day => {
                serde_json::to_value(self.daily_summary(actor, Some(&date.to_string())).await?)?
            }
            _ => {
                let (from, to) = period_range(period, date);
                serde_json::to_value(self.period_summary(actor, from, to).await?)?
            }
        })
    }

    /// Daily series for a nutrient key or `weight_kg`, with a 7-day rolling average.
    pub async fn trend(
        &self,
        actor: &Actor,
        metric: &str,
        from: NaiveDate,
        to: NaiveDate,
    ) -> Result<Vec<TrendPoint>> {
        if (to - from).num_days() > 3660 || to < from {
            return Err(Error::validation("invalid date range (max 10 years)"));
        }
        let mut values: BTreeMap<NaiveDate, f64> = BTreeMap::new();
        let window_start = from - Duration::days(6);
        if matches!(metric, "weight" | "weight_kg" | "body_weight") {
            actor.require(Scope::BodyRead)?;
            let mut per_day: BTreeMap<NaiveDate, Vec<f64>> = BTreeMap::new();
            for m in self.body_between(window_start, to).await? {
                if let (Ok(d), Some(w)) = (
                    NaiveDate::parse_from_str(&m.measured_on, "%Y-%m-%d"),
                    m.weight_kg,
                ) {
                    per_day.entry(d).or_default().push(w);
                }
            }
            values.extend(
                per_day
                    .into_iter()
                    .map(|(d, ws)| (d, ws.iter().sum::<f64>() / ws.len() as f64)),
            );
        } else {
            actor.require(Scope::DiaryRead)?;
            let key = nutrients::canonical_key(metric);
            if self.nutrient_def(&key).is_none() {
                return Err(Error::validation(format!(
                    "unknown metric `{metric}`; use a nutrient key or `weight_kg`"
                )));
            }
            for e in self.entries_between(window_start, to, None).await? {
                if let (Ok(d), Some(a)) = (
                    NaiveDate::parse_from_str(&e.date, "%Y-%m-%d"),
                    e.nutrients.get(&key).and_then(|v| v.amount),
                ) {
                    *values.entry(d).or_default() += a;
                }
            }
        }
        Ok(days(from, to)
            .map(|day| {
                let window: Vec<f64> = values
                    .range(day - Duration::days(6)..=day)
                    .map(|(_, v)| *v)
                    .collect();
                TrendPoint {
                    date: day.to_string(),
                    value: values.get(&day).map(|v| support::round(*v, 2)),
                    rolling_7d: (!window.is_empty()).then(|| {
                        support::round(window.iter().sum::<f64>() / window.len() as f64, 2)
                    }),
                }
            })
            .collect())
    }

    /// Foods contributing most to a nutrient over a range.
    pub async fn top_sources(
        &self,
        actor: &Actor,
        nutrient: &str,
        from: NaiveDate,
        to: NaiveDate,
        limit: usize,
    ) -> Result<serde_json::Value> {
        actor.require(Scope::DiaryRead)?;
        let key = nutrients::canonical_key(nutrient);
        let mut by_food: BTreeMap<String, (f64, usize)> = BTreeMap::new();
        let mut total = 0.0;
        for e in self.entries_between(from, to, None).await? {
            if let Some(a) = e.nutrients.get(&key).and_then(|v| v.amount) {
                let slot = by_food.entry(e.food_name.clone()).or_default();
                slot.0 += a;
                slot.1 += 1;
                total += a;
            }
        }
        let mut ranked: Vec<_> = by_food.into_iter().collect();
        ranked.sort_by(|a, b| b.1.0.total_cmp(&a.1.0));
        Ok(serde_json::json!({
            "nutrient": key,
            "from": from.to_string(),
            "to": to.to_string(),
            "total": support::round(total, 2),
            "foods": ranked.into_iter().take(limit.clamp(1, 100)).map(|(name, (amount, n))| serde_json::json!({
                "food": name, "amount": support::round(amount, 2), "entries": n,
                "share_percent": if total > 0.0 { support::round(amount / total * 100.0, 1) } else { 0.0 },
            })).collect::<Vec<_>>(),
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranges() {
        let d = NaiveDate::from_ymd_opt(2026, 12, 9).unwrap();
        let (a, b) = period_range(Period::Week, d);
        assert_eq!(a.to_string(), "2026-12-07");
        assert_eq!(b.to_string(), "2026-12-13");
        let (a, b) = period_range(Period::Month, d);
        assert_eq!(a.to_string(), "2026-12-01");
        assert_eq!(b.to_string(), "2026-12-31");
    }
}

//! Today's progress against goals and intake history over fixed windows.

use std::collections::BTreeMap;

use chrono::{DateTime, Duration, NaiveDate, NaiveTime, Utc};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::{
    Adherence, DayRow, DiaryEntry, Goals, Ledger, NutrientSummary, Period, WeightTrend,
    period_range, support,
};
use crate::{
    auth::scopes::{Actor, Scope},
    domain::{
        food::{self, Confidence},
        nutrients::ENERGY,
    },
    error::Result,
};

/// Today's calories against the calorie goal.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct CalorieProgress {
    /// Calories logged today.
    pub consumed_kcal: f64,
    /// Daily calorie target.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target_kcal: Option<f64>,
    /// Daily minimum.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub min_kcal: Option<f64>,
    /// Daily maximum.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_kcal: Option<f64>,
    /// Calories left before the target (or maximum). Negative when over.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub remaining_kcal: Option<f64>,
    /// Consumed as a percentage of the target (or maximum).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub percent_of_goal: Option<f64>,
    /// `under`, `over` or `no_goal`.
    pub status: String,
    /// Least certain confidence among today's entries.
    pub confidence: Confidence,
}

/// Goals in effect today and what has been eaten so far.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct TodayProgress {
    /// Today's date in the server's time zone.
    pub date: String,
    /// Entries logged today.
    pub entries: usize,
    /// Calories against the calorie goal.
    pub calories: CalorieProgress,
    /// Every other nutrient with a goal, with amount, remaining and percent of goal.
    pub goal_nutrients: Vec<NutrientSummary>,
    /// Goals in effect today.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub goals: Option<Goals>,
    /// Caveats.
    pub notes: Vec<String>,
}

/// Window for [`IntakeHistory`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub enum HistoryWindow {
    /// The last 24 hours (rolling, by time eaten).
    #[serde(rename = "24h")]
    Hours24,
    /// The last 7 days including today.
    #[serde(rename = "7d")]
    Days7,
    /// The last 30 days including today.
    #[serde(rename = "30d")]
    Days30,
    /// The last 90 days including today.
    #[serde(rename = "90d")]
    Days90,
    /// Everything since the first diary entry.
    #[serde(rename = "all", alias = "all_time")]
    All,
}

impl HistoryWindow {
    /// Parses `24h`, `7d`, `30d`, `90d` or `all`.
    pub fn parse(raw: &str) -> Option<Self> {
        serde_json::from_value(serde_json::Value::String(raw.trim().to_ascii_lowercase())).ok()
    }

    fn days(self) -> Option<i64> {
        match self {
            Self::Hours24 => Some(1),
            Self::Days7 => Some(7),
            Self::Days30 => Some(30),
            Self::Days90 => Some(90),
            Self::All => None,
        }
    }
}

/// Averages for a week or month inside a long history window.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct HistoryBucket {
    /// First day of the bucket (clipped to the window).
    pub from: String,
    /// Last day of the bucket (clipped to the window).
    pub to: String,
    /// Days with entries.
    pub days_logged: usize,
    /// Average calories per logged day.
    pub energy_kcal: f64,
    /// Average protein per logged day (g).
    pub protein_g: f64,
    /// Average carbohydrates per logged day (g).
    pub carbohydrate_total_g: f64,
    /// Average fat per logged day (g).
    pub fat_total_g: f64,
    /// Logged days that met the calorie goal.
    pub energy_goal_met_days: usize,
}

/// Intake over a fixed window.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct IntakeHistory {
    /// Requested window.
    pub window: HistoryWindow,
    /// Start (RFC 3339 for `24h`, otherwise a date).
    pub from: String,
    /// End (RFC 3339 for `24h`, otherwise a date).
    pub to: String,
    /// Diary entries in the window.
    pub entries: usize,
    /// Calendar days in the window.
    pub days_in_period: usize,
    /// Days with at least one entry.
    pub days_logged: usize,
    /// Summed totals. For `24h` these are compared with today's goals.
    pub totals: Vec<NutrientSummary>,
    /// Daily averages over logged days, compared with current goals (not for `24h`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub daily_average: Vec<NutrientSummary>,
    /// Goal adherence per nutrient (each day judged against the goal in effect that day).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub adherence: BTreeMap<String, Adherence>,
    /// Body-weight change in the window.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub weight: Option<WeightTrend>,
    /// Per-day rows (windows up to 31 days).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub days: Vec<DayRow>,
    /// Weekly (`90d`) or monthly (`all`, when longer than 90 days) averages.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub buckets: Vec<HistoryBucket>,
    /// Caveats.
    pub notes: Vec<String>,
}

/// Typical local time for a meal slot, used when an entry has no `consumed_at`.
fn meal_time(meal: &str) -> Option<NaiveTime> {
    let (h, m) = match meal {
        "breakfast" => (8, 0),
        "lunch" => (12, 30),
        "snack" => (15, 0),
        "dinner" => (18, 30),
        _ => return None,
    };
    NaiveTime::from_hms_opt(h, m, 0)
}

fn buckets(rows: &[DayRow], period: Period, from: NaiveDate, to: NaiveDate) -> Vec<HistoryBucket> {
    let mut grouped: BTreeMap<NaiveDate, Vec<&DayRow>> = BTreeMap::new();
    for row in rows {
        if let Ok(d) = NaiveDate::parse_from_str(&row.date, "%Y-%m-%d") {
            grouped
                .entry(period_range(period, d).0)
                .or_default()
                .push(row);
        }
    }
    grouped
        .into_iter()
        .map(|(start, days)| {
            let end = period_range(period, start).1;
            let logged: Vec<&&DayRow> = days.iter().filter(|r| r.entries > 0).collect();
            let n = logged.len().max(1) as f64;
            let avg = |f: fn(&DayRow) -> f64| {
                support::round(logged.iter().map(|r| f(r)).sum::<f64>() / n, 1)
            };
            HistoryBucket {
                from: start.max(from).to_string(),
                to: end.min(to).to_string(),
                days_logged: logged.len(),
                energy_kcal: avg(|r| r.energy_kcal),
                protein_g: avg(|r| r.protein_g),
                carbohydrate_total_g: avg(|r| r.carbohydrate_total_g),
                fat_total_g: avg(|r| r.fat_total_g),
                energy_goal_met_days: logged
                    .iter()
                    .filter(|r| r.energy_goal_met == Some(true))
                    .count(),
            }
        })
        .collect()
}

impl Ledger {
    /// Goals in effect today and today's calorie intake against them.
    pub async fn today_progress(&self, actor: &Actor) -> Result<TodayProgress> {
        let summary = self.daily_summary(actor, None).await?;
        let energy = summary.nutrients.iter().find(|n| n.key == ENERGY);
        let goal = energy.and_then(|n| n.goal.clone()).unwrap_or_default();
        let consumed = energy.map_or(0.0, |n| n.amount);
        let reference = goal.target.or(goal.max);
        let status = match reference {
            None if goal.min.is_none() => "no_goal",
            None => {
                if consumed < goal.min.unwrap_or(0.0) {
                    "under"
                } else {
                    "within"
                }
            }
            Some(r) if consumed > r => "over",
            Some(_) => "under",
        };
        let mut notes = summary.notes.clone();
        if !actor.scopes.contains(Scope::GoalsRead) {
            notes.push("this client lacks goals:read, so goals are not shown".into());
        } else if summary.goals.is_none() {
            notes.push("no goals are set; use set_goals to add a calorie target".into());
        }
        Ok(TodayProgress {
            date: summary.date.clone(),
            entries: summary.entries,
            calories: CalorieProgress {
                consumed_kcal: consumed,
                target_kcal: goal.target,
                min_kcal: goal.min,
                max_kcal: goal.max,
                remaining_kcal: reference.map(|r| support::round(r - consumed, 1)),
                percent_of_goal: reference
                    .filter(|r| *r > 0.0)
                    .map(|r| support::round(consumed / r * 100.0, 1)),
                status: status.into(),
                confidence: energy.map_or(Confidence::Verified, |n| n.status),
            },
            goal_nutrients: summary
                .nutrients
                .into_iter()
                .filter(|n| n.key != ENERGY && n.goal.is_some())
                .collect(),
            goals: summary.goals,
            notes,
        })
    }

    /// Intake over the last 24 hours, 7, 30 or 90 days, or all time.
    pub async fn intake_history(
        &self,
        actor: &Actor,
        window: HistoryWindow,
    ) -> Result<IntakeHistory> {
        actor.require(Scope::DiaryRead)?;
        if window == HistoryWindow::Hours24 {
            return self.last_24h(actor).await;
        }
        let to = self.config.today();
        let from = match window.days() {
            Some(n) => to - Duration::days(n - 1),
            None => {
                let first: Option<String> =
                    sqlx::query_scalar("SELECT MIN(entry_date) FROM diary_entries")
                        .fetch_one(&self.pool)
                        .await?;
                first
                    .and_then(|d| NaiveDate::parse_from_str(&d, "%Y-%m-%d").ok())
                    .map_or(to, |d| d.min(to))
            }
        };
        let (summary, combined) = self.period_report(actor, from, to).await?;
        let entries = combined.get(ENERGY).map_or(0, |t| t.of);
        let span = summary.days.len();
        let bucket_period = match window {
            HistoryWindow::Days90 => Some(Period::Week),
            HistoryWindow::All if span > 90 => Some(Period::Month),
            HistoryWindow::All if span > 31 => Some(Period::Week),
            _ => None,
        };
        Ok(IntakeHistory {
            window,
            from: summary.from,
            to: summary.to,
            entries,
            days_in_period: summary.days_in_period,
            days_logged: summary.days_logged,
            totals: self.summarise(&combined, 1.0, None),
            daily_average: summary.daily_average,
            adherence: summary.adherence,
            weight: summary.weight,
            buckets: bucket_period
                .map(|p| buckets(&summary.days, p, from, to))
                .unwrap_or_default(),
            days: if span <= 31 { summary.days } else { Vec::new() },
            notes: summary.notes,
        })
    }

    async fn last_24h(&self, actor: &Actor) -> Result<IntakeHistory> {
        let now = Utc::now();
        let start = now - Duration::hours(24);
        let today = self.config.today();
        let tz = self.config.timezone;
        let mut assumed_times = 0;
        let entries: Vec<DiaryEntry> = self
            .entries_between(today - Duration::days(1), today, None)
            .await?
            .into_iter()
            .filter(|e| {
                let eaten = e
                    .consumed_at
                    .as_deref()
                    .and_then(|t| DateTime::parse_from_rfc3339(t).ok())
                    .map(|t| t.with_timezone(&Utc))
                    .or_else(|| {
                        let date = NaiveDate::parse_from_str(&e.date, "%Y-%m-%d").ok()?;
                        let local = date
                            .and_time(meal_time(&e.meal)?)
                            .and_local_timezone(tz)
                            .earliest()?;
                        assumed_times += 1;
                        Some(local.with_timezone(&Utc))
                    })
                    .or_else(|| {
                        DateTime::parse_from_rfc3339(&e.created_at)
                            .ok()
                            .map(|t| t.with_timezone(&Utc))
                    });
                eaten.is_some_and(|t| t > start && t <= now)
            })
            .collect();
        let totals = food::sum(entries.iter().map(|e| &e.nutrients));
        let goals = if actor.scopes.contains(Scope::GoalsRead) {
            self.goals_on(today).await?
        } else {
            None
        };
        let mut notes = Self::notes_for(&entries, &totals);
        if assumed_times > 0 {
            notes.push(format!(
                "{assumed_times} entries have no time eaten; typical meal times were assumed (breakfast 08:00, lunch 12:30, snack 15:00, dinner 18:30)"
            ));
        }
        let mut dates: Vec<&str> = entries.iter().map(|e| e.date.as_str()).collect();
        dates.dedup();
        Ok(IntakeHistory {
            window: HistoryWindow::Hours24,
            from: start.to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
            to: now.to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
            entries: entries.len(),
            days_in_period: 1,
            days_logged: usize::from(!entries.is_empty()),
            totals: self.summarise(&totals, 1.0, goals.as_ref()),
            daily_average: Vec::new(),
            adherence: BTreeMap::new(),
            weight: None,
            days: Vec::new(),
            buckets: Vec::new(),
            notes,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_windows() {
        assert_eq!(HistoryWindow::parse("24h"), Some(HistoryWindow::Hours24));
        assert_eq!(HistoryWindow::parse("90D"), Some(HistoryWindow::Days90));
        assert_eq!(HistoryWindow::parse("all_time"), Some(HistoryWindow::All));
        assert_eq!(HistoryWindow::parse("1y"), None);
    }
}

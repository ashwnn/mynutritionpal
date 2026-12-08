//! Shared service layer used by both the REST API and the MCP server.
//!
//! Every operation takes the calling [`Actor`], checks its scopes, validates input,
//! writes inside a transaction and records an audit entry.

mod body;
mod diary;
mod exchange;
mod external;
mod foods;
mod goals;
mod history;
mod meals;
mod recipes;
mod reports;
mod support;

pub(crate) use support::{require_text, sha256_hex, verify_confirmation};

use std::sync::{Arc, RwLock};

use serde::{Serialize, de::DeserializeOwned};
use sqlx::{SqliteConnection, SqlitePool};

pub use body::*;
pub use diary::*;
pub use exchange::*;
pub use external::*;
pub use foods::*;
pub use goals::*;
pub use history::*;
pub use meals::*;
pub use recipes::*;
pub use reports::*;

use crate::{
    Config,
    auth::scopes::Actor,
    domain::food::NutrientCatalog,
    error::{Error, Result},
    providers::Providers,
};

/// Registered nutrient metadata.
#[derive(Debug, Clone, Serialize, serde::Deserialize, schemars::JsonSchema)]
pub struct NutrientDef {
    /// Canonical key, e.g. `protein_g`.
    pub key: String,
    /// Display name.
    pub name: String,
    /// Category (`energy`, `macronutrient`, `mineral`, `vitamin`, `other`, ...).
    pub category: String,
    /// Canonical unit.
    pub unit: String,
    /// Daily value in the canonical unit, when defined.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub daily_value: Option<f64>,
    /// Reference standard for `daily_value`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dv_reference: Option<String>,
    /// Whether this nutrient ships with MyNutritionPal.
    pub builtin: bool,
}

#[derive(Debug, Default)]
pub(crate) struct Registry {
    pub(crate) defs: Vec<NutrientDef>,
}

impl NutrientCatalog for Registry {
    fn unit_of(&self, key: &str) -> Option<String> {
        self.defs
            .iter()
            .find(|d| d.key == key)
            .map(|d| d.unit.clone())
    }
}

/// The MyNutritionPal application: database, configuration and providers.
pub struct Ledger {
    pool: SqlitePool,
    config: Arc<Config>,
    providers: Providers,
    secret: Vec<u8>,
    registry: RwLock<Arc<Registry>>,
}

impl std::fmt::Debug for Ledger {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Ledger").finish_non_exhaustive()
    }
}

impl Ledger {
    /// Opens the database and prepares the service.
    pub async fn open(config: Config) -> Result<Arc<Self>> {
        let pool = crate::db::connect(&config.database).await?;
        let secret = match crate::db::get_setting(&pool, "server_secret").await? {
            Some(hex_secret) => hex::decode(hex_secret)
                .map_err(|e| Error::Internal(format!("corrupt server secret: {e}")))?,
            None => {
                let secret = crate::auth::random_bytes::<32>()?.to_vec();
                crate::db::set_setting(&pool, "server_secret", &hex::encode(&secret)).await?;
                secret
            }
        };
        if let Some(password) = config.owner_password.as_deref() {
            crate::auth::set_owner_password(&pool, password).await?;
        }
        let providers = Providers::from_config(&config)?;
        let ledger = Self {
            pool,
            config: Arc::new(config),
            providers,
            secret,
            registry: RwLock::new(Arc::default()),
        };
        ledger.reload_registry().await?;
        Ok(Arc::new(ledger))
    }

    /// Database pool.
    pub fn pool(&self) -> &SqlitePool {
        &self.pool
    }

    /// Configuration.
    pub fn config(&self) -> &Config {
        &self.config
    }

    /// External food providers.
    pub fn providers(&self) -> &Providers {
        &self.providers
    }

    pub(crate) fn secret(&self) -> &[u8] {
        &self.secret
    }

    async fn reload_registry(&self) -> Result<()> {
        let rows: Vec<(String, String, String, String, Option<f64>, Option<String>, bool)> = sqlx::query_as(
            "SELECT key, name, category, unit, daily_value, dv_reference, builtin FROM nutrients ORDER BY sort_order, key",
        )
        .fetch_all(&self.pool)
        .await?;
        let defs = rows
            .into_iter()
            .map(
                |(key, name, category, unit, daily_value, dv_reference, builtin)| NutrientDef {
                    key,
                    name,
                    category,
                    unit,
                    daily_value,
                    dv_reference,
                    builtin,
                },
            )
            .collect();
        *self
            .registry
            .write()
            .map_err(|_| Error::Internal("registry lock poisoned".into()))? =
            Arc::new(Registry { defs });
        Ok(())
    }

    fn registry(&self) -> Arc<Registry> {
        self.registry
            .read()
            .map(|r| Arc::clone(&r))
            .unwrap_or_default()
    }

    /// Parses a date (`YYYY-MM-DD`, `today`, `yesterday`, `tomorrow`) in the configured time zone.
    pub fn resolve_date(&self, raw: Option<&str>) -> Result<chrono::NaiveDate> {
        let today = self.config.today();
        raw.map_or(Ok(today), |r| support::parse_date(r, today))
    }

    /// Resolves an inclusive date range, defaulting to the `default_days` ending today.
    pub fn date_range(
        &self,
        from: Option<&str>,
        to: Option<&str>,
        default_days: i64,
    ) -> Result<(chrono::NaiveDate, chrono::NaiveDate)> {
        let to = self.resolve_date(to)?;
        let from = match from {
            Some(f) => self.resolve_date(Some(f))?,
            None => to - chrono::Duration::days(default_days - 1),
        };
        if from > to {
            return Err(Error::validation("`from` must not be after `to`"));
        }
        if (to - from).num_days() > 3660 {
            return Err(Error::validation("date ranges are limited to 10 years"));
        }
        Ok((from, to))
    }

    /// All registered nutrients.
    pub fn nutrient_defs(&self) -> Vec<NutrientDef> {
        self.registry().defs.clone()
    }

    pub(crate) fn nutrient_def(&self, key: &str) -> Option<NutrientDef> {
        self.registry().defs.iter().find(|d| d.key == key).cloned()
    }

    /// Runs `op` once per `(actor, key)`: replays the stored response for a repeated key.
    pub(crate) async fn idempotent<T, F, Fut>(
        &self,
        actor: &Actor,
        key: Option<&str>,
        operation: &str,
        request: &impl Serialize,
        op: F,
    ) -> Result<T>
    where
        T: Serialize + DeserializeOwned,
        F: FnOnce() -> Fut,
        Fut: Future<Output = Result<T>>,
    {
        let Some(key) = key.map(str::trim).filter(|k| !k.is_empty()) else {
            return op().await;
        };
        if key.len() > 200 {
            return Err(Error::validation(
                "idempotency key must be at most 200 characters",
            ));
        }
        let hash = support::sha256_hex(serde_json::to_string(request)?.as_bytes());
        let existing: Option<(String, String, String)> = sqlx::query_as(
            "SELECT operation, request_hash, response FROM idempotency_keys WHERE actor = ? AND key = ?",
        )
        .bind(&actor.id)
        .bind(key)
        .fetch_optional(&self.pool)
        .await?;
        if let Some((stored_op, stored_hash, response)) = existing {
            if stored_op != operation || stored_hash != hash {
                return Err(Error::Conflict(format!(
                    "idempotency key `{key}` was already used for a different request"
                )));
            }
            return Ok(serde_json::from_str(&response)?);
        }
        let result = op().await?;
        sqlx::query(
            "INSERT OR IGNORE INTO idempotency_keys (actor, key, operation, request_hash, response, created_at)
             VALUES (?, ?, ?, ?, ?, ?)",
        )
        .bind(&actor.id)
        .bind(key)
        .bind(operation)
        .bind(&hash)
        .bind(serde_json::to_string(&result)?)
        .bind(crate::now())
        .execute(&self.pool)
        .await?;
        Ok(result)
    }

    /// Issues a short-lived token confirming a destructive `operation` on `target`.
    pub(crate) fn confirmation_token(&self, operation: &str, target: &str) -> String {
        support::sign_confirmation(
            &self.secret,
            operation,
            target,
            chrono::Utc::now().timestamp() + 600,
        )
    }

    /// Fails with [`Error::ConfirmationRequired`] unless `token` confirms `operation` on `target`.
    pub(crate) fn confirm(
        &self,
        operation: &str,
        target: &str,
        token: Option<&str>,
        preview: impl FnOnce() -> serde_json::Value,
    ) -> Result<()> {
        match token {
            None => Err(Error::ConfirmationRequired {
                preview: preview(),
                confirmation_token: self.confirmation_token(operation, target),
            }),
            Some(t) if support::verify_confirmation(&self.secret, operation, target, t) => Ok(()),
            Some(_) => Err(Error::validation(
                "confirmation token is invalid, expired or the data changed; repeat the request without a token to get a fresh preview",
            )),
        }
    }
}

/// Records an audit entry within the caller's transaction.
pub async fn audit(
    conn: &mut SqliteConnection,
    actor: &Actor,
    action: &str,
    entity: &str,
    entity_id: Option<&str>,
    details: serde_json::Value,
) -> Result<()> {
    sqlx::query("INSERT INTO audit_log (at, actor, action, entity, entity_id, details) VALUES (?, ?, ?, ?, ?, ?)")
        .bind(crate::now())
        .bind(actor.audit_name())
        .bind(action)
        .bind(entity)
        .bind(entity_id)
        .bind(details.to_string())
        .execute(conn)
        .await?;
    Ok(())
}

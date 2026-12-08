//! Discovery through external providers, with import into the library.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::{CreateFood, FoodWrite, Ledger};
use crate::{
    auth::scopes::{Actor, Scope},
    domain::food::FoodInput,
    error::{Error, Result},
    providers::{ProviderFood, ProviderResults},
};

/// Import an external food into the library.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ImportExternal {
    /// Provider id: `off`, `usda` or `cnf`.
    pub provider: String,
    /// Identifier from `search_external_foods` or `lookup_barcode`.
    pub external_id: String,
    /// Optional corrections applied on top of the provider record (e.g. a better name or extra servings).
    #[serde(default)]
    pub overrides: Option<serde_json::Value>,
}

impl Ledger {
    /// Searches external providers without saving anything.
    pub async fn search_external(
        &self,
        actor: &Actor,
        query: &str,
        providers: &[String],
        limit: usize,
    ) -> Result<Vec<ProviderResults>> {
        actor.require(Scope::FoodsRead)?;
        self.providers.search(query, providers, limit).await
    }

    /// Looks up a barcode in the library first, then external providers.
    pub async fn lookup_barcode(&self, actor: &Actor, barcode: &str) -> Result<serde_json::Value> {
        actor.require(Scope::FoodsRead)?;
        if let Some(food) = self.food_by_barcode(actor, barcode).await? {
            return Ok(serde_json::json!({ "in_library": true, "food": food }));
        }
        let external = self.providers.barcode(barcode).await?;
        Ok(serde_json::json!({ "in_library": false, "external": external }))
    }

    /// Fetches an external food and saves it, reusing an earlier import of the same record.
    pub async fn import_external(
        &self,
        actor: &Actor,
        req: ImportExternal,
        idempotency_key: Option<&str>,
    ) -> Result<FoodWrite> {
        actor.require(Scope::FoodsWrite)?;
        let existing: Option<String> = sqlx::query_scalar(
            "SELECT s.food_id FROM food_sources s JOIN foods f ON f.id = s.food_id
             WHERE s.provider = ? AND s.external_id = ? AND f.archived_at IS NULL LIMIT 1",
        )
        .bind(&req.provider)
        .bind(&req.external_id)
        .fetch_optional(&self.pool)
        .await?;
        if let Some(id) = existing {
            let food = self.get_food_unchecked(&id).await?;
            return Ok(FoodWrite {
                warnings: vec!["already in your library; returning the existing food".into()],
                food,
                recalculated_recipes: Vec::new(),
            });
        }
        let ProviderFood { food, warnings, .. } = self
            .providers
            .fetch(&req.provider, &req.external_id)
            .await?;
        let food = match &req.overrides {
            Some(patch) => merge(food, patch)?,
            None => food,
        };
        let mut result = self
            .create_food(
                actor,
                CreateFood {
                    food,
                    allow_duplicate: true,
                },
                idempotency_key,
            )
            .await?;
        result.warnings.extend(warnings);
        Ok(result)
    }
}

fn merge(food: FoodInput, patch: &serde_json::Value) -> Result<FoodInput> {
    let mut base = serde_json::to_value(food)?;
    let Some(obj) = patch.as_object() else {
        return Err(Error::validation(
            "overrides must be an object of FoodInput fields",
        ));
    };
    for (k, v) in obj {
        if k == "nutrients"
            && let (Some(target), Some(src)) = (
                base.get_mut("nutrients").and_then(|n| n.as_object_mut()),
                v.as_object(),
            )
        {
            for (nk, nv) in src {
                target.insert(nk.clone(), nv.clone());
            }
            continue;
        }
        base[k] = v.clone();
    }
    serde_json::from_value(base).map_err(|e| Error::validation(format!("invalid overrides: {e}")))
}

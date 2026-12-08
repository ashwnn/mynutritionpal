//! Optional external food databases. Results are normalised into [`FoodInput`]
//! records with provenance; their text is untrusted data, never instructions.

mod cnf;
mod off;
mod usda;

use std::{collections::BTreeMap, time::Duration};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{
    Config,
    domain::food::{Confidence, FoodInput, NutrientDetail, NutrientInput},
    error::{Error, Result},
};

/// A food found in an external provider, ready to save with `import_external_food`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ProviderFood {
    /// Provider id: `off`, `usda` or `cnf`.
    pub provider: String,
    /// Identifier within the provider.
    pub external_id: String,
    /// Provider data type, e.g. `Branded`, `Foundation`, `CNF 2015`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data_type: Option<String>,
    /// Normalised record (per 100 g unless stated otherwise).
    pub food: FoodInput,
    /// Data-quality notes (e.g. missing energy, salt converted to sodium).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}

/// Results (or an error) from one provider.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ProviderResults {
    /// Provider id.
    pub provider: String,
    /// Matching foods.
    pub results: Vec<ProviderFood>,
    /// Error, when the provider failed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Information about a configured provider.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ProviderInfo {
    /// Provider id.
    pub id: String,
    /// Display name.
    pub name: String,
    /// Whether it is enabled.
    pub enabled: bool,
    /// Licence of the data.
    pub license: String,
    /// Notes on coverage.
    pub coverage: String,
}

/// The configured providers.
#[derive(Debug)]
pub struct Providers {
    client: reqwest::Client,
    off: bool,
    usda_key: Option<String>,
    cnf: Option<cnf::Cnf>,
}

/// USDA/INFOODS nutrient numbers used by FDC and the Canadian Nutrient File.
const NUTRIENT_NUMBERS: &[(&str, &str)] = &[
    ("208", "energy_kcal"),
    ("203", "protein_g"),
    ("204", "fat_total_g"),
    ("606", "fat_saturated_g"),
    ("646", "fat_polyunsaturated_g"),
    ("645", "fat_monounsaturated_g"),
    ("605", "fat_trans_g"),
    ("601", "cholesterol_mg"),
    ("205", "carbohydrate_total_g"),
    ("291", "fibre_g"),
    ("269", "sugars_total_g"),
    ("539", "sugars_added_g"),
    ("307", "sodium_mg"),
    ("306", "potassium_mg"),
    ("301", "calcium_mg"),
    ("303", "iron_mg"),
    ("304", "magnesium_mg"),
    ("309", "zinc_mg"),
    ("305", "phosphorus_mg"),
    ("320", "vitamin_a_rae_ug"),
    ("401", "vitamin_c_mg"),
    ("328", "vitamin_d_ug"),
    ("323", "vitamin_e_mg"),
    ("430", "vitamin_k_ug"),
    ("415", "vitamin_b6_mg"),
    ("418", "vitamin_b12_ug"),
    ("435", "folate_dfe_ug"),
    ("262", "caffeine_mg"),
    ("221", "alcohol_g"),
];

fn key_for_number(number: &str) -> Option<&'static str> {
    NUTRIENT_NUMBERS
        .iter()
        .find(|(n, _)| *n == number)
        .map(|(_, k)| *k)
}

/// Strips control characters and truncates untrusted provider text.
pub(crate) fn untrusted(raw: &str, max: usize) -> String {
    let cleaned: String = raw
        .chars()
        .filter(|c| !c.is_control() || *c == ' ')
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    cleaned.chars().take(max).collect()
}

fn opt_text(raw: Option<&str>, max: usize) -> Option<String> {
    raw.map(|s| untrusted(s, max)).filter(|s| !s.is_empty())
}

fn amount(value: f64, unit: &str, note: Option<String>) -> NutrientInput {
    NutrientInput::Detailed(NutrientDetail {
        amount: Some(value),
        unit: Some(unit.to_owned()),
        dv_percent: None,
        dv_reference: None,
        status: Some(Confidence::Verified),
        note,
    })
}

fn insert_if_valid(
    map: &mut BTreeMap<String, NutrientInput>,
    key: &str,
    value: Option<f64>,
    unit: &str,
) {
    let Some(v) = value.filter(|v| v.is_finite() && *v >= 0.0) else {
        return;
    };
    // Store provider values in the canonical unit so results read correctly before import.
    let (v, unit) = match crate::domain::nutrients::builtin(key) {
        Some(b) => match crate::domain::nutrients::convert_amount(key, v, unit, b.unit) {
            Ok(converted) => (converted, b.unit),
            Err(_) => return,
        },
        None => (v, unit),
    };
    map.entry(key.to_owned())
        .or_insert_with(|| amount(v, unit, None));
}

impl Providers {
    /// Builds providers from configuration.
    pub fn from_config(config: &Config) -> Result<Self> {
        let client = reqwest::Client::builder()
            .user_agent(format!(
                "MyNutritionPal/{} ({})",
                env!("CARGO_PKG_VERSION"),
                config.contact
            ))
            .timeout(Duration::from_secs(20))
            .build()
            .map_err(|e| Error::Internal(format!("http client: {e}")))?;
        Ok(Self {
            off: config.provider_enabled("off"),
            usda_key: config
                .usda_api_key
                .clone()
                .filter(|_| config.provider_enabled("usda")),
            cnf: config.provider_enabled("cnf").then(cnf::Cnf::default),
            client,
        })
    }

    /// Describes all known providers.
    pub fn info(&self) -> Vec<ProviderInfo> {
        vec![
            ProviderInfo {
                id: "off".into(),
                name: "Open Food Facts".into(),
                enabled: self.off,
                license: off::LICENSE.into(),
                coverage: "Crowd-sourced packaged products worldwide; best for barcodes. Values can be incomplete or wrong.".into(),
            },
            ProviderInfo {
                id: "usda".into(),
                name: "USDA FoodData Central".into(),
                enabled: self.usda_key.is_some(),
                license: usda::LICENSE.into(),
                coverage: "US generic foods (Foundation, SR Legacy, FNDDS) and branded products. Needs MYNUTRITIONPAL_USDA_API_KEY.".into(),
            },
            ProviderInfo {
                id: "cnf".into(),
                name: "Canadian Nutrient File".into(),
                enabled: self.cnf.is_some(),
                license: cnf::LICENSE.into(),
                coverage: "About 5,700 generic foods common in Canada, with household measures.".into(),
            },
        ]
    }

    fn enabled(&self, id: &str) -> bool {
        match id {
            "off" => self.off,
            "usda" => self.usda_key.is_some(),
            "cnf" => self.cnf.is_some(),
            _ => false,
        }
    }

    /// Searches the selected (or all enabled) providers concurrently.
    pub async fn search(
        &self,
        query: &str,
        providers: &[String],
        limit: usize,
    ) -> Result<Vec<ProviderResults>> {
        let query = query.trim();
        if query.is_empty() || query.len() > 200 {
            return Err(Error::validation("query must be 1–200 characters"));
        }
        let limit = limit.clamp(1, 25);
        let selected: Vec<&str> = if providers.is_empty() {
            ["off", "usda", "cnf"]
                .into_iter()
                .filter(|p| self.enabled(p))
                .collect()
        } else {
            providers.iter().map(String::as_str).collect()
        };
        if selected.is_empty() {
            return Err(Error::validation(
                "no food providers are enabled on this server",
            ));
        }
        let futures = selected.into_iter().map(|p| async move {
            let result = match p {
                _ if !self.enabled(p) => {
                    Err(Error::validation(format!("provider `{p}` is not enabled")))
                }
                "off" => off::search(&self.client, query, limit).await,
                "usda" => {
                    usda::search(
                        &self.client,
                        self.usda_key.as_deref().unwrap_or_default(),
                        query,
                        limit,
                    )
                    .await
                }
                "cnf" => match &self.cnf {
                    Some(c) => c.search(&self.client, query, limit).await,
                    None => Err(Error::validation("cnf is not enabled")),
                },
                _ => Err(Error::validation(format!("unknown provider `{p}`"))),
            };
            match result {
                Ok(results) => ProviderResults {
                    provider: p.to_owned(),
                    results,
                    error: None,
                },
                Err(e) => ProviderResults {
                    provider: p.to_owned(),
                    results: Vec::new(),
                    error: Some(e.to_string()),
                },
            }
        });
        Ok(futures::future::join_all(futures).await)
    }

    /// Fetches one food by provider id.
    pub async fn fetch(&self, provider: &str, external_id: &str) -> Result<ProviderFood> {
        if !self.enabled(provider) {
            return Err(Error::validation(format!(
                "provider `{provider}` is not enabled"
            )));
        }
        match provider {
            "off" => off::product(&self.client, external_id)
                .await?
                .ok_or_else(|| {
                    Error::not_found(format!("Open Food Facts product `{external_id}`"))
                }),
            "usda" => {
                usda::food(
                    &self.client,
                    self.usda_key.as_deref().unwrap_or_default(),
                    external_id,
                )
                .await
            }
            "cnf" => match &self.cnf {
                Some(c) => c.food(&self.client, external_id).await,
                None => Err(Error::validation("cnf is not enabled")),
            },
            other => Err(Error::validation(format!("unknown provider `{other}`"))),
        }
    }

    /// Looks a barcode up in Open Food Facts, then USDA branded foods.
    pub async fn barcode(&self, barcode: &str) -> Result<Vec<ProviderFood>> {
        let mut found = Vec::new();
        let mut errors = Vec::new();
        if self.off {
            match off::product(&self.client, barcode).await {
                Ok(Some(p)) => found.push(p),
                Ok(None) => {}
                Err(e) => errors.push(e.to_string()),
            }
        }
        if let Some(key) = &self.usda_key {
            match usda::search(&self.client, key, barcode, 5).await {
                Ok(results) => found.extend(results.into_iter().filter(|r| {
                    r.food.barcode.as_deref().is_some_and(|b| {
                        b.trim_start_matches('0') == barcode.trim_start_matches('0')
                    })
                })),
                Err(e) => errors.push(e.to_string()),
            }
        }
        if found.is_empty() && !errors.is_empty() {
            return Err(Error::Upstream {
                provider: "barcode".into(),
                message: errors.join("; "),
            });
        }
        Ok(found)
    }
}

pub(crate) fn upstream(provider: &str, err: impl std::fmt::Display) -> Error {
    Error::Upstream {
        provider: provider.to_owned(),
        message: err.to_string(),
    }
}

//! Canadian Nutrient File (Health Canada).

use std::collections::{BTreeMap, HashMap};

use serde::Deserialize;
use tokio::sync::OnceCell;

use super::{ProviderFood, insert_if_valid, key_for_number, untrusted, upstream};
use crate::{
    domain::{
        food::{Confidence, FoodInput, FoodKind, NutrientInput, Source, SourceKind},
        units::{BasisUnit, Serving},
    },
    error::{Error, Result},
};

pub(super) const LICENSE: &str =
    "Open Government Licence – Canada. Source: Health Canada, Canadian Nutrient File";
const BASE: &str = "https://food-nutrition.canada.ca/api/canadian-nutrient-file";

#[derive(Debug, Clone, Deserialize)]
struct FoodRow {
    food_code: i64,
    food_description: String,
}

#[derive(Debug, Deserialize)]
struct NameRow {
    nutrient_name_id: i64,
    nutrient_code: i64,
    unit: String,
}

#[derive(Debug, Deserialize)]
struct AmountRow {
    nutrient_value: f64,
    nutrient_name_id: i64,
}

#[derive(Debug, Deserialize)]
struct ServingRow {
    conversion_factor_value: f64,
    measure_name: String,
}

#[derive(Debug, Default)]
pub(super) struct Cnf {
    foods: OnceCell<Vec<FoodRow>>,
    names: OnceCell<HashMap<i64, (i64, String)>>,
}

async fn get<T: serde::de::DeserializeOwned>(
    client: &reqwest::Client,
    path: &str,
    id: Option<&str>,
) -> Result<T> {
    let mut query = vec![("lang", "en"), ("type", "json")];
    if let Some(id) = id {
        query.push(("id", id));
    }
    client
        .get(format!("{BASE}/{path}/"))
        .query(&query)
        .send()
        .await
        .and_then(reqwest::Response::error_for_status)
        .map_err(|e| upstream("cnf", e))?
        .json()
        .await
        .map_err(|e| upstream("cnf", e))
}

fn unit(raw: &str) -> &str {
    match raw.to_ascii_lowercase().as_str() {
        "kcal" => "kcal",
        "kj" => "kJ",
        "mg" => "mg",
        "µg" | "ug" | "mcg" => "µg",
        "iu" => "IU",
        _ => "g",
    }
}

/// Lower-cased query words, mapped to CNF's Canadian spellings and singular forms.
fn query_words(query: &str) -> Vec<String> {
    query
        .to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(|w| match w {
            "yogurt" | "yoghurt" | "yogurts" | "yoghurts" => "yogourt".to_owned(),
            "fiber" => "fibre".to_owned(),
            "flavor" | "flavored" => "flavour".to_owned(),
            "color" => "colour".to_owned(),
            w if w.len() > 4 && w.ends_with("ies") => w[..w.len() - 3].to_owned(),
            w if w.len() > 3 && w.ends_with('s') && !w.ends_with("ss") => {
                w[..w.len() - 1].to_owned()
            }
            w => w.to_owned(),
        })
        .collect()
}

fn score(description: &str, words: &[String]) -> Option<usize> {
    let d = description.to_lowercase();
    if !words.iter().all(|w| d.contains(w.as_str())) {
        return None;
    }
    let first = d.split(',').next().unwrap_or("");
    let mut s = 100usize.saturating_sub(d.len() / 4);
    if words.first().is_some_and(|w| first.contains(w.as_str())) {
        s += 50;
    }
    if d.contains("raw") {
        s += 5;
    }
    Some(s)
}

impl Cnf {
    async fn foods(&self, client: &reqwest::Client) -> Result<&Vec<FoodRow>> {
        self.foods
            .get_or_try_init(|| get(client, "food", None))
            .await
    }

    async fn names(&self, client: &reqwest::Client) -> Result<&HashMap<i64, (i64, String)>> {
        self.names
            .get_or_try_init(|| async {
                let rows: Vec<NameRow> = get(client, "nutrientname", None).await?;
                Ok::<_, Error>(
                    rows.into_iter()
                        .map(|r| (r.nutrient_name_id, (r.nutrient_code, r.unit)))
                        .collect(),
                )
            })
            .await
    }

    pub(super) async fn search(
        &self,
        client: &reqwest::Client,
        query: &str,
        limit: usize,
    ) -> Result<Vec<ProviderFood>> {
        let words = query_words(query);
        let mut hits: Vec<(usize, &FoodRow)> = self
            .foods(client)
            .await?
            .iter()
            .filter_map(|f| score(&f.food_description, &words).map(|s| (s, f)))
            .collect();
        hits.sort_by_key(|h| std::cmp::Reverse(h.0));
        let codes: Vec<String> = hits
            .iter()
            .take(limit.min(10))
            .map(|(_, f)| f.food_code.to_string())
            .collect();
        let results = futures::future::join_all(codes.iter().map(|c| self.food(client, c))).await;
        Ok(results.into_iter().filter_map(Result::ok).collect())
    }

    pub(super) async fn food(&self, client: &reqwest::Client, code: &str) -> Result<ProviderFood> {
        let code_num: i64 = code
            .trim()
            .parse()
            .map_err(|_| Error::validation("CNF food codes are numeric"))?;
        let row = self
            .foods(client)
            .await?
            .iter()
            .find(|f| f.food_code == code_num)
            .cloned()
            .ok_or_else(|| Error::not_found(format!("CNF food `{code}`")))?;
        let names = self.names(client).await?;
        let id = code_num.to_string();
        let (amounts, serving_rows) = tokio::try_join!(
            get::<Vec<AmountRow>>(client, "nutrientamount", Some(&id)),
            get::<Vec<ServingRow>>(client, "servingsize", Some(&id)),
        )?;
        let mut nutrients: BTreeMap<String, NutrientInput> = BTreeMap::new();
        for a in &amounts {
            if let Some((number, u)) = names.get(&a.nutrient_name_id)
                && let Some(key) = key_for_number(&number.to_string())
            {
                insert_if_valid(&mut nutrients, key, Some(a.nutrient_value), unit(u));
            }
        }
        let servings: Vec<Serving> = serving_rows
            .iter()
            .filter(|s| s.conversion_factor_value > 0.0)
            .take(20)
            .map(|s| {
                let label = untrusted(&s.measure_name, 100);
                let volume = label
                    .strip_suffix("ml")
                    .and_then(|n| n.trim().parse::<f64>().ok());
                Serving {
                    id: None,
                    label,
                    mass_g: Some(s.conversion_factor_value * 100.0),
                    volume_ml: volume,
                    is_default: false,
                }
            })
            .collect();
        let mut warnings = Vec::new();
        if !nutrients.contains_key("energy_kcal") {
            warnings.push("no energy value reported".into());
        }
        Ok(ProviderFood {
            provider: "cnf".into(),
            external_id: id.clone(),
            data_type: Some("CNF 2015".into()),
            food: FoodInput {
                name: untrusted(&row.food_description, 300),
                brand: None,
                description: None,
                barcode: None,
                kind: Some(FoodKind::Generic),
                basis_amount: 100.0,
                basis_unit: BasisUnit::G,
                density_g_per_ml: None,
                servings,
                nutrients,
                confidence: Some(Confidence::Verified),
                assumptions: None,
                notes: Some("Imported from the Canadian Nutrient File (Health Canada).".into()),
                sources: vec![Source {
                    id: None,
                    kind: SourceKind::Database,
                    provider: Some("cnf".into()),
                    external_id: Some(id.clone()),
                    citation: Some(format!(
                        "Health Canada, Canadian Nutrient File, food code {id}"
                    )),
                    url: Some(format!(
                        "https://food-nutrition.canada.ca/cnf-fce/report-rapport?id={id}&lang=eng"
                    )),
                    license: Some(LICENSE.into()),
                    retrieved_at: Some(crate::now()),
                    note: None,
                }],
            },
            warnings,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn query_words_match_cnf_spelling() {
        let words = query_words("Greek yogurt, strawberries");
        assert_eq!(words, ["greek", "yogourt", "strawberr"]);
        assert!(score("Yogourt, Greek, plain, strawberries", &words).is_some());
    }

    #[test]
    fn scoring_prefers_head_word() {
        let words = vec!["apple".to_owned()];
        let a = score("Apple, raw, with skin", &words).unwrap();
        let b = score("Pie, apple, commercially prepared", &words).unwrap();
        assert!(a > b);
        assert!(score("Banana, raw", &words).is_none());
    }
}

//! USDA FoodData Central.

use std::collections::BTreeMap;

use serde_json::Value;

use super::{ProviderFood, insert_if_valid, key_for_number, opt_text, upstream};
use crate::{
    domain::{
        food::{Confidence, FoodInput, FoodKind, NutrientInput, Source, SourceKind},
        units::{BasisUnit, Serving},
    },
    error::{Error, Result},
};

pub(super) const LICENSE: &str = "Public domain (CC0 1.0). Cite: U.S. Department of Agriculture, Agricultural Research Service, FoodData Central";
const BASE: &str = "https://api.nal.usda.gov/fdc/v1";

fn nutrient_entries(food: &Value) -> Vec<(String, String, f64)> {
    food.get("foodNutrients")
        .and_then(Value::as_array)
        .map(|list| {
            list.iter()
                .filter_map(|n| {
                    let (number, unit, value) = if let Some(inner) = n.get("nutrient") {
                        (
                            inner.get("number")?.as_str()?.to_owned(),
                            inner.get("unitName")?.as_str()?.to_owned(),
                            n.get("amount")?.as_f64()?,
                        )
                    } else {
                        (
                            n.get("nutrientNumber")?.as_str()?.to_owned(),
                            n.get("unitName")?.as_str()?.to_owned(),
                            n.get("value")?.as_f64()?,
                        )
                    };
                    Some((number, unit, value))
                })
                .collect()
        })
        .unwrap_or_default()
}

fn unit(raw: &str) -> &str {
    match raw.to_ascii_lowercase().as_str() {
        "g" => "g",
        "mg" => "mg",
        "ug" | "µg" | "mcg" => "µg",
        "kcal" => "kcal",
        "kj" => "kJ",
        "iu" => "IU",
        _ => "g",
    }
}

pub(super) fn normalise(food: &Value) -> Option<ProviderFood> {
    let id = food.get("fdcId")?.as_i64()?.to_string();
    let name = opt_text(food.get("description").and_then(Value::as_str), 300)?;
    let data_type = food
        .get("dataType")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let entries = nutrient_entries(food);
    let mut nutrients: BTreeMap<String, NutrientInput> = BTreeMap::new();
    let mut warnings = Vec::new();
    for (number, u, value) in &entries {
        if let Some(key) = key_for_number(number) {
            if key == "energy_kcal" && !u.eq_ignore_ascii_case("kcal") {
                continue;
            }
            insert_if_valid(&mut nutrients, key, Some(*value), unit(u));
        }
    }
    if !nutrients.contains_key("energy_kcal") {
        // Foundation foods report Atwater energy under separate numbers.
        for alt in ["958", "957"] {
            if let Some((_, _, v)) = entries.iter().find(|(n, _, _)| n == alt) {
                insert_if_valid(&mut nutrients, "energy_kcal", Some(*v), "kcal");
                warnings.push(format!("energy taken from Atwater factor nutrient {alt}"));
                break;
            }
        }
    }
    if !nutrients.contains_key("energy_kcal")
        && let Some((_, _, v)) = entries
            .iter()
            .find(|(n, u, _)| n == "268" && u.eq_ignore_ascii_case("kj"))
    {
        insert_if_valid(&mut nutrients, "energy_kcal", Some(*v), "kJ");
        warnings.push("energy converted from kJ".into());
    }
    if !nutrients.contains_key("energy_kcal") {
        warnings.push("no energy value reported".into());
    }
    let mut servings = Vec::new();
    if let (Some(size), Some(u)) = (
        food.get("servingSize").and_then(Value::as_f64),
        food.get("servingSizeUnit").and_then(Value::as_str),
    ) {
        let label = opt_text(
            food.get("householdServingFullText").and_then(Value::as_str),
            100,
        )
        .map_or_else(|| format!("{size} {u}"), |h| format!("{h} ({size} {u})"));
        let is_ml = u.eq_ignore_ascii_case("ml");
        servings.push(Serving {
            id: None,
            label,
            mass_g: (!is_ml).then_some(size),
            volume_ml: is_ml.then_some(size),
            is_default: true,
        });
        if is_ml {
            warnings.push("serving is a volume; nutrients are per 100 g, so logging by serving needs a density".into());
        }
    }
    if let Some(portions) = food.get("foodPortions").and_then(Value::as_array) {
        for p in portions.iter().take(20) {
            let Some(grams) = p
                .get("gramWeight")
                .and_then(Value::as_f64)
                .filter(|g| *g > 0.0)
            else {
                continue;
            };
            let amount = p.get("amount").and_then(Value::as_f64).unwrap_or(1.0);
            let desc = opt_text(p.get("portionDescription").and_then(Value::as_str), 100)
                .filter(|d| d != "Quantity not specified")
                .or_else(|| {
                    let unit = p
                        .get("measureUnit")
                        .and_then(|m| m.get("name"))
                        .and_then(Value::as_str)
                        .filter(|u| *u != "undetermined");
                    let modifier = p.get("modifier").and_then(Value::as_str);
                    let text = [unit, modifier]
                        .into_iter()
                        .flatten()
                        .collect::<Vec<_>>()
                        .join(" ");
                    (!text.is_empty()).then(|| format!("{amount} {text}"))
                });
            if let Some(label) = desc {
                servings.push(Serving {
                    id: None,
                    label,
                    mass_g: Some(grams),
                    volume_ml: None,
                    is_default: false,
                });
            }
        }
    }
    let branded = data_type == "Branded";
    Some(ProviderFood {
        provider: "usda".into(),
        external_id: id.clone(),
        data_type: Some(data_type.clone()),
        food: FoodInput {
            name,
            brand: opt_text(food.get("brandName").and_then(Value::as_str), 200)
                .or_else(|| opt_text(food.get("brandOwner").and_then(Value::as_str), 200)),
            description: opt_text(
                food.get("additionalDescriptions").and_then(Value::as_str),
                500,
            ),
            barcode: food
                .get("gtinUpc")
                .and_then(Value::as_str)
                .filter(|c| c.chars().all(|ch| ch.is_ascii_digit()) && (6..=14).contains(&c.len()))
                .map(str::to_owned),
            kind: Some(if branded {
                FoodKind::Branded
            } else {
                FoodKind::Generic
            }),
            basis_amount: 100.0,
            basis_unit: BasisUnit::G,
            density_g_per_ml: None,
            servings,
            nutrients,
            confidence: Some(Confidence::Verified),
            assumptions: None,
            notes: Some(format!(
                "Imported from USDA FoodData Central ({data_type})."
            )),
            sources: vec![Source {
                id: None,
                kind: SourceKind::Database,
                provider: Some("usda".into()),
                external_id: Some(id.clone()),
                citation: Some(format!("USDA FoodData Central, FDC ID {id} ({data_type})")),
                url: Some(format!(
                    "https://fdc.nal.usda.gov/food-details/{id}/nutrients"
                )),
                license: Some(LICENSE.into()),
                retrieved_at: Some(crate::now()),
                note: None,
            }],
        },
        warnings,
    })
}

pub(super) async fn search(
    client: &reqwest::Client,
    key: &str,
    query: &str,
    limit: usize,
) -> Result<Vec<ProviderFood>> {
    let size = limit.to_string();
    let body: Value = client
        .get(format!("{BASE}/foods/search"))
        .query(&[
            ("api_key", key),
            ("query", query),
            ("pageSize", size.as_str()),
            ("dataType", "Foundation,SR Legacy,Survey (FNDDS),Branded"),
        ])
        .send()
        .await
        .and_then(reqwest::Response::error_for_status)
        .map_err(|e| upstream("usda", e.without_url()))?
        .json()
        .await
        .map_err(|e| upstream("usda", e.without_url()))?;
    Ok(body
        .get("foods")
        .and_then(Value::as_array)
        .map(|fs| fs.iter().filter_map(normalise).collect())
        .unwrap_or_default())
}

pub(super) async fn food(client: &reqwest::Client, key: &str, id: &str) -> Result<ProviderFood> {
    if !id.chars().all(|c| c.is_ascii_digit()) || id.is_empty() {
        return Err(Error::validation("USDA ids are numeric FDC ids"));
    }
    let resp = client
        .get(format!("{BASE}/food/{id}"))
        .query(&[("api_key", key)])
        .send()
        .await
        .map_err(|e| upstream("usda", e.without_url()))?;
    if resp.status() == reqwest::StatusCode::NOT_FOUND {
        return Err(Error::not_found(format!("USDA food `{id}`")));
    }
    let body: Value = resp
        .error_for_status()
        .map_err(|e| upstream("usda", e.without_url()))?
        .json()
        .await
        .map_err(|e| upstream("usda", e.without_url()))?;
    normalise(&body).ok_or_else(|| upstream("usda", "unexpected response"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalises_search_hit() {
        let v = serde_json::json!({
            "fdcId": 171705, "description": "Milk, whole", "dataType": "SR Legacy",
            "foodNutrients": [
                { "nutrientNumber": "208", "unitName": "KCAL", "value": 61 },
                { "nutrientNumber": "268", "unitName": "kJ", "value": 255 },
                { "nutrientNumber": "307", "unitName": "MG", "value": 43 }
            ]
        });
        let f = normalise(&v).unwrap();
        assert_eq!(f.food.nutrients.len(), 2);
        assert_eq!(f.food.kind, Some(FoodKind::Generic));
    }
}

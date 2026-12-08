//! Open Food Facts.

use std::collections::BTreeMap;

use serde_json::Value;

use super::{ProviderFood, insert_if_valid, opt_text, untrusted, upstream};
use crate::{
    domain::{
        food::{Confidence, FoodInput, FoodKind, NutrientInput, Source, SourceKind},
        units::{BasisUnit, Serving},
    },
    error::Result,
};

pub(super) const LICENSE: &str = "Open Database License (ODbL) 1.0; contents under Database Contents License. Attribution: Open Food Facts contributors";
const BASE: &str = "https://world.openfoodfacts.org";
const SEARCH: &str = "https://search.openfoodfacts.org/search";
const FIELDS: &str = "code,product_name,product_name_en,generic_name,brands,nutriments,serving_size,serving_quantity,quantity,nutrition_data_per,url,last_modified_t,completeness";

/// (OFF nutriment, our key, unit OFF uses in `_100g` fields)
const MAP: &[(&str, &str, &str)] = &[
    ("energy-kcal", "energy_kcal", "kcal"),
    ("proteins", "protein_g", "g"),
    ("fat", "fat_total_g", "g"),
    ("saturated-fat", "fat_saturated_g", "g"),
    ("polyunsaturated-fat", "fat_polyunsaturated_g", "g"),
    ("monounsaturated-fat", "fat_monounsaturated_g", "g"),
    ("trans-fat", "fat_trans_g", "g"),
    ("cholesterol", "cholesterol_mg", "g"),
    ("carbohydrates", "carbohydrate_total_g", "g"),
    ("fiber", "fibre_g", "g"),
    ("sugars", "sugars_total_g", "g"),
    ("added-sugars", "sugars_added_g", "g"),
    ("polyols", "sugar_alcohols_g", "g"),
    ("sodium", "sodium_mg", "g"),
    ("potassium", "potassium_mg", "g"),
    ("calcium", "calcium_mg", "g"),
    ("iron", "iron_mg", "g"),
    ("magnesium", "magnesium_mg", "g"),
    ("zinc", "zinc_mg", "g"),
    ("phosphorus", "phosphorus_mg", "g"),
    ("vitamin-a", "vitamin_a_rae_ug", "g"),
    ("vitamin-c", "vitamin_c_mg", "g"),
    ("vitamin-d", "vitamin_d_ug", "g"),
    ("vitamin-e", "vitamin_e_mg", "g"),
    ("vitamin-k", "vitamin_k_ug", "g"),
    ("vitamin-b6", "vitamin_b6_mg", "g"),
    ("vitamin-b12", "vitamin_b12_ug", "g"),
    ("folates", "folate_dfe_ug", "g"),
    ("caffeine", "caffeine_mg", "g"),
];

fn num(v: Option<&Value>) -> Option<f64> {
    match v? {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
}

/// `brands` is a comma-separated string (product API) or a list of tags like `xx:Chobani` (search API).
fn brands(v: Option<&Value>) -> Option<String> {
    match v? {
        Value::String(s) => opt_text(Some(s), 200),
        Value::Array(items) => {
            let names: Vec<&str> = items
                .iter()
                .filter_map(Value::as_str)
                .map(|b| {
                    b.split_once(':')
                        .filter(|(lang, _)| lang.len() == 2)
                        .map_or(b, |(_, name)| name)
                })
                .collect();
            opt_text(Some(&names.join(", ")), 200)
        }
        _ => None,
    }
}

pub(super) fn normalise(p: &Value) -> Option<ProviderFood> {
    let code = p.get("code").and_then(Value::as_str)?.to_owned();
    let name = opt_text(p.get("product_name").and_then(Value::as_str), 300)
        .or_else(|| opt_text(p.get("product_name_en").and_then(Value::as_str), 300))
        .or_else(|| opt_text(p.get("generic_name").and_then(Value::as_str), 300))?;
    let n = p.get("nutriments").cloned().unwrap_or(Value::Null);
    let mut warnings = Vec::new();
    let mut nutrients: BTreeMap<String, NutrientInput> = BTreeMap::new();
    let per_ml = p.get("nutrition_data_per").and_then(Value::as_str) == Some("100ml");
    for (off_key, key, unit) in MAP {
        insert_if_valid(
            &mut nutrients,
            key,
            num(n.get(format!("{off_key}_100g"))),
            unit,
        );
    }
    if !nutrients.contains_key("energy_kcal")
        && let Some(kj) = num(n.get("energy-kj_100g")).or_else(|| num(n.get("energy_100g")))
    {
        insert_if_valid(&mut nutrients, "energy_kcal", Some(kj), "kJ");
        warnings.push("energy converted from kJ".into());
    }
    if !nutrients.contains_key("sodium_mg")
        && let Some(salt) = num(n.get("salt_100g"))
    {
        insert_if_valid(&mut nutrients, "sodium_mg", Some(salt / 2.5), "g");
        warnings.push("sodium derived from salt (salt ÷ 2.5)".into());
    }
    if !nutrients.contains_key("energy_kcal") {
        warnings.push(
            "no energy value; this product cannot be imported without adding calories".into(),
        );
    }
    let serving_qty = num(p.get("serving_quantity")).filter(|q| *q > 0.0);
    let serving_label = opt_text(p.get("serving_size").and_then(Value::as_str), 100);
    let servings = match (serving_qty, serving_label) {
        (Some(q), label) => vec![Serving {
            id: None,
            label: label.unwrap_or_else(|| format!("{q} {}", if per_ml { "ml" } else { "g" })),
            mass_g: (!per_ml).then_some(q),
            volume_ml: per_ml.then_some(q),
            is_default: true,
        }],
        _ => Vec::new(),
    };
    let url = format!("{BASE}/product/{code}");
    Some(ProviderFood {
        provider: "off".into(),
        external_id: code.clone(),
        data_type: Some("crowd-sourced".into()),
        food: FoodInput {
            name,
            brand: brands(p.get("brands")),
            description: opt_text(p.get("quantity").and_then(Value::as_str), 100)
                .map(|q| format!("Package: {q}")),
            barcode: Some(code.clone())
                .filter(|c| c.chars().all(|ch| ch.is_ascii_digit()) && (6..=14).contains(&c.len())),
            kind: Some(FoodKind::Branded),
            basis_amount: 100.0,
            basis_unit: if per_ml { BasisUnit::Ml } else { BasisUnit::G },
            density_g_per_ml: None,
            servings,
            nutrients,
            confidence: Some(Confidence::Verified),
            assumptions: None,
            notes: Some(
                "Imported from Open Food Facts (crowd-sourced); verify against the package label."
                    .into(),
            ),
            sources: vec![Source {
                id: None,
                kind: SourceKind::Provider,
                provider: Some("off".into()),
                external_id: Some(code),
                citation: Some("Open Food Facts".into()),
                url: Some(url),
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
    query: &str,
    limit: usize,
) -> Result<Vec<ProviderFood>> {
    let limit = limit.to_string();
    // The search service is faster and more reliable than the legacy CGI search; fall back if it is down.
    let primary = client
        .get(SEARCH)
        .query(&[
            ("q", query),
            ("page_size", limit.as_str()),
            ("fields", FIELDS),
        ])
        .send()
        .await
        .and_then(reqwest::Response::error_for_status);
    let (body, key): (Value, &str) = match primary {
        Ok(resp) => (resp.json().await.map_err(|e| upstream("off", e))?, "hits"),
        Err(e) => {
            tracing::debug!(error = %e, "OFF search service failed; using legacy search");
            let body = client
                .get(format!("{BASE}/cgi/search.pl"))
                .query(&[
                    ("search_terms", query),
                    ("search_simple", "1"),
                    ("action", "process"),
                    ("json", "1"),
                    ("page_size", limit.as_str()),
                    ("fields", FIELDS),
                ])
                .send()
                .await
                .and_then(reqwest::Response::error_for_status)
                .map_err(|e| upstream("off", e))?
                .json()
                .await
                .map_err(|e| upstream("off", e))?;
            (body, "products")
        }
    };
    Ok(body
        .get(key)
        .and_then(Value::as_array)
        .map(|ps| ps.iter().filter_map(normalise).collect())
        .unwrap_or_default())
}

pub(super) async fn product(
    client: &reqwest::Client,
    barcode: &str,
) -> Result<Option<ProviderFood>> {
    let code: String = barcode.chars().filter(char::is_ascii_digit).collect();
    if code.is_empty() {
        return Ok(None);
    }
    let resp = client
        .get(format!("{BASE}/api/v2/product/{code}"))
        .query(&[("fields", FIELDS)])
        .send()
        .await
        .map_err(|e| upstream("off", e))?;
    if resp.status() == reqwest::StatusCode::NOT_FOUND {
        return Ok(None);
    }
    let body: Value = resp
        .error_for_status()
        .map_err(|e| upstream("off", e))?
        .json()
        .await
        .map_err(|e| upstream("off", e))?;
    if body.get("status").and_then(Value::as_i64) != Some(1) {
        return Ok(None);
    }
    Ok(body.get("product").and_then(|p| {
        let mut p = p.clone();
        if p.get("code").is_none() {
            p["code"] = Value::String(untrusted(&code, 20));
        }
        normalise(&p)
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn brands_from_search_tags() {
        assert_eq!(
            brands(Some(&serde_json::json!(["xx:Chobani", "en:Danone"]))).as_deref(),
            Some("Chobani, Danone")
        );
        assert_eq!(
            brands(Some(&serde_json::json!("Kellogg's"))).as_deref(),
            Some("Kellogg's")
        );
    }

    #[test]
    fn normalises_product() {
        let p = serde_json::json!({
            "code": "0064100238220",
            "product_name": "Rice Krispies\u{0007}",
            "brands": "Kellogg's",
            "serving_size": "1 cup (27 g)",
            "serving_quantity": 27,
            "nutriments": { "energy-kcal_100g": 389, "proteins_100g": 7.4, "salt_100g": 1.5, "fiber_100g": 0 }
        });
        let f = normalise(&p).unwrap();
        assert_eq!(f.food.name, "Rice Krispies");
        assert_eq!(f.food.servings[0].mass_g, Some(27.0));
        assert!(f.food.nutrients.contains_key("fibre_g"));
        let NutrientInput::Detailed(sodium) = &f.food.nutrients["sodium_mg"] else {
            panic!("detailed value expected")
        };
        assert!(
            (sodium.amount.unwrap() - 600.0).abs() < 1e-9,
            "1.5 g salt is 600 mg sodium"
        );
        assert_eq!(sodium.unit.as_deref(), Some("mg"));
        assert!(!f.food.nutrients.contains_key("sugars_total_g"));
    }
}

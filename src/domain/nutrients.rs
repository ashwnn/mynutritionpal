//! Built-in nutrient registry, daily value references and nutrient unit conversion.

use serde::{Deserialize, Serialize};

/// Key of the energy nutrient, which every food must provide.
pub const ENERGY: &str = "energy_kcal";

/// Default daily value reference used when a %DV has no explicit reference.
pub const DEFAULT_DV_REFERENCE: &str = "us-fda-2016";

/// A built-in nutrient definition.
#[derive(Debug, Clone, Copy)]
pub struct BuiltinNutrient {
    /// Stable key, e.g. `protein_g`.
    pub key: &'static str,
    /// Display name.
    pub name: &'static str,
    /// Category used for grouping.
    pub category: &'static str,
    /// Canonical unit amounts are stored in.
    pub unit: &'static str,
}

const fn n(
    key: &'static str,
    name: &'static str,
    category: &'static str,
    unit: &'static str,
) -> BuiltinNutrient {
    BuiltinNutrient {
        key,
        name,
        category,
        unit,
    }
}

/// Built-in nutrients, in display order.
pub const BUILTIN: &[BuiltinNutrient] = &[
    n(ENERGY, "Calories", "energy", "kcal"),
    n("protein_g", "Protein", "protein", "g"),
    n("fat_total_g", "Total fat", "fat", "g"),
    n("fat_saturated_g", "Saturated fat", "fat", "g"),
    n("fat_polyunsaturated_g", "Polyunsaturated fat", "fat", "g"),
    n("fat_monounsaturated_g", "Monounsaturated fat", "fat", "g"),
    n("fat_trans_g", "Trans fat", "fat", "g"),
    n("cholesterol_mg", "Cholesterol", "fat", "mg"),
    n(
        "carbohydrate_total_g",
        "Total carbohydrates",
        "carbohydrates",
        "g",
    ),
    n("fibre_g", "Dietary fibre", "carbohydrates", "g"),
    n("sugars_total_g", "Total sugars", "carbohydrates", "g"),
    n("sugars_added_g", "Added sugars", "carbohydrates", "g"),
    n("sugar_alcohols_g", "Sugar alcohols", "carbohydrates", "g"),
    n("sodium_mg", "Sodium", "minerals", "mg"),
    n("potassium_mg", "Potassium", "minerals", "mg"),
    n("calcium_mg", "Calcium", "minerals", "mg"),
    n("iron_mg", "Iron", "minerals", "mg"),
    n("magnesium_mg", "Magnesium", "minerals", "mg"),
    n("zinc_mg", "Zinc", "minerals", "mg"),
    n("phosphorus_mg", "Phosphorus", "minerals", "mg"),
    n("vitamin_a_rae_ug", "Vitamin A (RAE)", "vitamins", "µg"),
    n("vitamin_c_mg", "Vitamin C", "vitamins", "mg"),
    n("vitamin_d_ug", "Vitamin D", "vitamins", "µg"),
    n("vitamin_e_mg", "Vitamin E", "vitamins", "mg"),
    n("vitamin_k_ug", "Vitamin K", "vitamins", "µg"),
    n("vitamin_b6_mg", "Vitamin B6", "vitamins", "mg"),
    n("vitamin_b12_ug", "Vitamin B12", "vitamins", "µg"),
    n("folate_dfe_ug", "Folate (DFE)", "vitamins", "µg"),
    n("caffeine_mg", "Caffeine", "other", "mg"),
    n("alcohol_g", "Alcohol", "other", "g"),
];

/// Accepted aliases for nutrient keys.
const ALIASES: &[(&str, &str)] = &[
    ("calories", ENERGY),
    ("kcal", ENERGY),
    ("energy", ENERGY),
    ("protein", "protein_g"),
    ("fat", "fat_total_g"),
    ("fat_g", "fat_total_g"),
    ("total_fat_g", "fat_total_g"),
    ("saturated_fat_g", "fat_saturated_g"),
    ("trans_fat_g", "fat_trans_g"),
    ("total_fat", "fat_total_g"),
    ("saturated_fat", "fat_saturated_g"),
    ("polyunsaturated_fat", "fat_polyunsaturated_g"),
    ("monounsaturated_fat", "fat_monounsaturated_g"),
    ("trans_fat", "fat_trans_g"),
    ("cholesterol", "cholesterol_mg"),
    ("carbs", "carbohydrate_total_g"),
    ("carbs_g", "carbohydrate_total_g"),
    ("carbohydrate_g", "carbohydrate_total_g"),
    ("carbohydrates_g", "carbohydrate_total_g"),
    ("carbohydrates", "carbohydrate_total_g"),
    ("total_carbohydrates", "carbohydrate_total_g"),
    ("fiber", "fibre_g"),
    ("fibre", "fibre_g"),
    ("fiber_g", "fibre_g"),
    ("dietary_fiber", "fibre_g"),
    ("dietary_fibre", "fibre_g"),
    ("sugar", "sugars_total_g"),
    ("sugars", "sugars_total_g"),
    ("sugar_g", "sugars_total_g"),
    ("sugars_g", "sugars_total_g"),
    ("added_sugars_g", "sugars_added_g"),
    ("added_sugars", "sugars_added_g"),
    ("sugar_alcohols", "sugar_alcohols_g"),
    ("sodium", "sodium_mg"),
    ("potassium", "potassium_mg"),
    ("calcium", "calcium_mg"),
    ("iron", "iron_mg"),
    ("magnesium", "magnesium_mg"),
    ("zinc", "zinc_mg"),
    ("phosphorus", "phosphorus_mg"),
    ("vitamin_a", "vitamin_a_rae_ug"),
    ("vitamin_c", "vitamin_c_mg"),
    ("vitamin_d", "vitamin_d_ug"),
    ("vitamin_e", "vitamin_e_mg"),
    ("vitamin_k", "vitamin_k_ug"),
    ("vitamin_b6", "vitamin_b6_mg"),
    ("vitamin_b12", "vitamin_b12_ug"),
    ("folate", "folate_dfe_ug"),
    ("caffeine", "caffeine_mg"),
    ("alcohol", "alcohol_g"),
];

/// Resolves an alias such as `carbs` to its canonical key; unknown keys pass through lowercased.
pub fn canonical_key(key: &str) -> String {
    let lowered = key.trim().to_ascii_lowercase().replace([' ', '-'], "_");
    ALIASES
        .iter()
        .find(|(alias, _)| *alias == lowered)
        .map_or(lowered, |(_, canonical)| (*canonical).to_owned())
}

/// Returns the built-in definition for `key`, if any.
pub fn builtin(key: &str) -> Option<&'static BuiltinNutrient> {
    BUILTIN.iter().find(|n| n.key == key)
}

/// A daily value reference standard.
#[derive(Debug, Clone, Copy, Serialize)]
pub struct DvReference {
    /// Reference id, e.g. `us-fda-2016`.
    pub id: &'static str,
    /// Description of the standard.
    pub description: &'static str,
    /// Daily values keyed by nutrient, in the nutrient's canonical unit.
    #[serde(skip)]
    pub values: &'static [(&'static str, f64)],
}

impl DvReference {
    /// Daily value for a nutrient under this reference.
    pub fn daily_value(&self, key: &str) -> Option<f64> {
        self.values.iter().find(|(k, _)| *k == key).map(|(_, v)| *v)
    }
}

/// Known daily value references.
pub const DV_REFERENCES: &[DvReference] = &[
    DvReference {
        id: "us-fda-2016",
        description: "US FDA daily values (21 CFR 101.9, 2016 rule), adults and children 4+",
        values: &[
            ("fat_total_g", 78.0),
            ("fat_saturated_g", 20.0),
            ("cholesterol_mg", 300.0),
            ("carbohydrate_total_g", 275.0),
            ("fibre_g", 28.0),
            ("sugars_added_g", 50.0),
            ("protein_g", 50.0),
            ("sodium_mg", 2300.0),
            ("potassium_mg", 4700.0),
            ("calcium_mg", 1300.0),
            ("iron_mg", 18.0),
            ("magnesium_mg", 420.0),
            ("zinc_mg", 11.0),
            ("phosphorus_mg", 1250.0),
            ("vitamin_a_rae_ug", 900.0),
            ("vitamin_c_mg", 90.0),
            ("vitamin_d_ug", 20.0),
            ("vitamin_e_mg", 15.0),
            ("vitamin_k_ug", 120.0),
            ("vitamin_b6_mg", 1.7),
            ("vitamin_b12_ug", 2.4),
            ("folate_dfe_ug", 400.0),
        ],
    },
    DvReference {
        id: "ca-hc-2016",
        description: "Health Canada daily values (Food and Drug Regulations, 2016 amendments), people 4+. The saturated fat DV applies to saturated plus trans fat.",
        values: &[
            ("fat_total_g", 75.0),
            ("fat_saturated_g", 20.0),
            ("cholesterol_mg", 300.0),
            ("fibre_g", 28.0),
            ("sugars_total_g", 100.0),
            ("sodium_mg", 2300.0),
            ("potassium_mg", 3400.0),
            ("calcium_mg", 1300.0),
            ("iron_mg", 18.0),
            ("magnesium_mg", 420.0),
            ("zinc_mg", 11.0),
            ("phosphorus_mg", 1250.0),
            ("vitamin_a_rae_ug", 900.0),
            ("vitamin_c_mg", 90.0),
            ("vitamin_d_ug", 20.0),
            ("vitamin_e_mg", 15.0),
            ("vitamin_k_ug", 120.0),
            ("vitamin_b6_mg", 1.7),
            ("vitamin_b12_ug", 2.4),
            ("folate_dfe_ug", 400.0),
        ],
    },
];

/// Looks up a daily value reference by id.
pub fn dv_reference(id: &str) -> Option<&'static DvReference> {
    DV_REFERENCES.iter().find(|r| r.id == id)
}

/// Units a nutrient amount may be submitted in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
enum NutrientUnit {
    Kcal,
    Kj,
    G,
    Mg,
    Ug,
    Iu,
}

fn parse_nutrient_unit(unit: &str) -> Option<NutrientUnit> {
    match unit.trim().to_ascii_lowercase().as_str() {
        "kcal" | "cal" | "calories" | "kilocalories" => Some(NutrientUnit::Kcal),
        "kj" | "kilojoules" => Some(NutrientUnit::Kj),
        "g" | "gram" | "grams" => Some(NutrientUnit::G),
        "mg" | "milligram" | "milligrams" => Some(NutrientUnit::Mg),
        "µg" | "ug" | "mcg" | "μg" | "microgram" | "micrograms" => Some(NutrientUnit::Ug),
        "iu" => Some(NutrientUnit::Iu),
        _ => None,
    }
}

fn mass_in_grams(unit: NutrientUnit) -> Option<f64> {
    match unit {
        NutrientUnit::G => Some(1.0),
        NutrientUnit::Mg => Some(1e-3),
        NutrientUnit::Ug => Some(1e-6),
        _ => None,
    }
}

/// Converts `amount` in `from` to the canonical unit `to` for nutrient `key`.
///
/// Supports mass units, kJ to kcal, and IU for vitamin D only (vitamin A IU depends on
/// the source compound, so it is rejected rather than guessed).
pub fn convert_amount(key: &str, amount: f64, from: &str, to: &str) -> Result<f64, String> {
    let (Some(src), Some(dst)) = (parse_nutrient_unit(from), parse_nutrient_unit(to)) else {
        if from.trim().eq_ignore_ascii_case(to.trim()) {
            return Ok(amount);
        }
        return Err(format!("cannot convert {key} from `{from}` to `{to}`"));
    };
    if src == dst {
        return Ok(amount);
    }
    match (src, dst) {
        (NutrientUnit::Kj, NutrientUnit::Kcal) => Ok(amount / 4.184),
        (NutrientUnit::Kcal, NutrientUnit::Kj) => Ok(amount * 4.184),
        (NutrientUnit::Iu, _) if key == "vitamin_d_ug" => {
            Ok(amount * 0.025 / mass_in_grams(dst).map_or(1.0, |g| g / 1e-6))
        }
        _ => match (mass_in_grams(src), mass_in_grams(dst)) {
            (Some(a), Some(b)) => Ok(amount * a / b),
            _ => Err(format!("cannot convert {key} from `{from}` to `{to}`")),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aliases_resolve() {
        assert_eq!(canonical_key("Carbs"), "carbohydrate_total_g");
        assert_eq!(canonical_key("fiber"), "fibre_g");
        assert_eq!(canonical_key("custom_thing"), "custom_thing");
    }

    #[test]
    fn converts_units() {
        assert!((convert_amount("sodium_mg", 0.5, "g", "mg").unwrap() - 500.0).abs() < 1e-9);
        assert!((convert_amount(ENERGY, 418.4, "kJ", "kcal").unwrap() - 100.0).abs() < 1e-9);
        assert!((convert_amount("vitamin_d_ug", 400.0, "IU", "µg").unwrap() - 10.0).abs() < 1e-9);
        assert!(convert_amount("vitamin_a_rae_ug", 1.0, "IU", "µg").is_err());
    }

    #[test]
    fn builtins_have_unique_keys() {
        let mut keys: Vec<_> = BUILTIN.iter().map(|n| n.key).collect();
        keys.sort_unstable();
        keys.dedup();
        assert_eq!(keys.len(), BUILTIN.len());
    }
}

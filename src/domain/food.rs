//! Food records, nutrient values and deterministic scaling.

use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::{
    nutrients::{self, ENERGY},
    units::{BasisUnit, Measures, Serving},
};

/// How a value was obtained.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
#[derive(Default)]
pub enum Confidence {
    /// Taken from a label, manufacturer or authoritative database.
    #[default]
    Verified,
    /// Derived deterministically from verified inputs (recipes, conversions).
    Calculated,
    /// An informed estimate with stated assumptions.
    Estimated,
}

impl Confidence {
    /// Database representation.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Verified => "verified",
            Self::Calculated => "calculated",
            Self::Estimated => "estimated",
        }
    }

    /// Parses the database representation, defaulting to `estimated`.
    pub fn parse(raw: &str) -> Self {
        match raw {
            "verified" => Self::Verified,
            "calculated" => Self::Calculated,
            _ => Self::Estimated,
        }
    }

    /// The less certain of two confidences; `verified` inputs combine to `calculated`.
    pub fn combine(self, other: Self) -> Self {
        self.max(other).max(Self::Calculated)
    }
}

/// Kind of food record.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema, Default)]
#[serde(rename_all = "snake_case")]
pub enum FoodKind {
    /// Generic ingredient (e.g. "banana, raw").
    #[default]
    Generic,
    /// Packaged branded product.
    Branded,
    /// Restaurant menu item.
    Restaurant,
    /// Homemade dish described as a single food.
    Homemade,
    /// Recipe computed from ingredients.
    Recipe,
    /// Anything else.
    Other,
}

impl FoodKind {
    /// Database representation.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Generic => "generic",
            Self::Branded => "branded",
            Self::Restaurant => "restaurant",
            Self::Homemade => "homemade",
            Self::Recipe => "recipe",
            Self::Other => "other",
        }
    }

    /// Parses the database representation.
    pub fn parse(raw: &str) -> Self {
        match raw {
            "branded" => Self::Branded,
            "restaurant" => Self::Restaurant,
            "homemade" => Self::Homemade,
            "recipe" => Self::Recipe,
            "other" => Self::Other,
            _ => Self::Generic,
        }
    }
}

/// A stored nutrient value. Absent nutrients are unknown, never zero.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct NutrientValue {
    /// Absolute amount in the nutrient's canonical unit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub amount: Option<f64>,
    /// Canonical unit of `amount`.
    #[serde(default)]
    pub unit: String,
    /// Percent daily value, when given.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dv_percent: Option<f64>,
    /// Daily value reference standard for `dv_percent`, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dv_reference: Option<String>,
    /// How the value was obtained.
    pub status: Confidence,
    /// Free-text note (e.g. assumption or source detail).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// Nutrient values keyed by canonical nutrient key.
pub type NutrientMap = BTreeMap<String, NutrientValue>;

/// A nutrient value as submitted by a client: a bare number or a detailed object.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum NutrientInput {
    /// Amount in the nutrient's canonical unit.
    Amount(f64),
    /// Detailed value.
    Detailed(NutrientDetail),
}

/// Detailed nutrient input.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema, Default)]
pub struct NutrientDetail {
    /// Absolute amount. Omit when unknown; use 0 only when known to be zero.
    #[serde(default)]
    pub amount: Option<f64>,
    /// Unit of `amount` (converted to the canonical unit). Defaults to the canonical unit.
    #[serde(default)]
    pub unit: Option<String>,
    /// Percent daily value from a label.
    #[serde(default)]
    pub dv_percent: Option<f64>,
    /// Daily value reference (`us-fda-2016`, `ca-hc-2016`, or free text).
    #[serde(default)]
    pub dv_reference: Option<String>,
    /// Defaults to the food's overall confidence.
    #[serde(default)]
    pub status: Option<Confidence>,
    /// Note about this value.
    #[serde(default)]
    pub note: Option<String>,
}

/// Kind of provenance record.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SourceKind {
    /// Nutrition facts label (photo or transcription).
    Label,
    /// Manufacturer website or documentation.
    Manufacturer,
    /// Restaurant menu or nutrition guide.
    Restaurant,
    /// Official food composition database.
    Database,
    /// Imported from a configured provider.
    Provider,
    /// Computed from a recipe.
    Recipe,
    /// Arithmetic or conversion performed by the assistant.
    Calculation,
    /// Estimate with assumptions.
    Estimate,
    /// Entered by the user.
    User,
    /// Anything else.
    Other,
}

impl SourceKind {
    /// Database representation.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Label => "label",
            Self::Manufacturer => "manufacturer",
            Self::Restaurant => "restaurant",
            Self::Database => "database",
            Self::Provider => "provider",
            Self::Recipe => "recipe",
            Self::Calculation => "calculation",
            Self::Estimate => "estimate",
            Self::User => "user",
            Self::Other => "other",
        }
    }

    /// Parses the database representation.
    pub fn parse(raw: &str) -> Self {
        match raw {
            "label" => Self::Label,
            "manufacturer" => Self::Manufacturer,
            "restaurant" => Self::Restaurant,
            "database" => Self::Database,
            "provider" => Self::Provider,
            "recipe" => Self::Recipe,
            "calculation" => Self::Calculation,
            "estimate" => Self::Estimate,
            "user" => Self::User,
            _ => Self::Other,
        }
    }
}

/// Provenance for a food record.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Source {
    /// Source id (assigned by the server).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// Kind of source.
    pub kind: SourceKind,
    /// Provider id (`off`, `usda`, `cnf`) for provider imports.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    /// Identifier within the provider or database.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub external_id: Option<String>,
    /// Human-readable citation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub citation: Option<String>,
    /// URL of the source.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// Licence of the source data.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub license: Option<String>,
    /// When the data was retrieved (RFC 3339).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retrieved_at: Option<String>,
    /// Note about the source.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// A food submitted for creation, from any discovery method.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct FoodInput {
    /// Food name, e.g. `Greek yogurt, plain, 2%`.
    pub name: String,
    /// Brand or restaurant.
    #[serde(default)]
    pub brand: Option<String>,
    /// Longer description.
    #[serde(default)]
    pub description: Option<String>,
    /// UPC/EAN barcode.
    #[serde(default)]
    pub barcode: Option<String>,
    /// Kind of food. Defaults to `generic`.
    #[serde(default)]
    pub kind: Option<FoodKind>,
    /// Nutrients are per this amount of `basis_unit` (default 100).
    #[serde(default = "default_basis_amount")]
    pub basis_amount: f64,
    /// `g` (default), `ml` or `serving` (the default serving).
    #[serde(default)]
    pub basis_unit: BasisUnit,
    /// Density for converting between mass and volume.
    #[serde(default)]
    pub density_g_per_ml: Option<f64>,
    /// Household servings. Mark one `is_default` when `basis_unit` is `serving`.
    #[serde(default)]
    pub servings: Vec<Serving>,
    /// Nutrients per basis keyed by nutrient key (see `list_nutrients`). `energy_kcal` is required.
    pub nutrients: BTreeMap<String, NutrientInput>,
    /// Overall confidence. Defaults to `estimated`.
    #[serde(default)]
    pub confidence: Option<Confidence>,
    /// Assumptions made (preparation, yields, substitutions).
    #[serde(default)]
    pub assumptions: Option<String>,
    /// Free-text notes.
    #[serde(default)]
    pub notes: Option<String>,
    /// Provenance records.
    #[serde(default)]
    pub sources: Vec<Source>,
}

/// A food in the library.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Food {
    /// Food id.
    pub id: String,
    /// Name.
    pub name: String,
    /// Brand or restaurant.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub brand: Option<String>,
    /// Description.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Barcode.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub barcode: Option<String>,
    /// Kind.
    pub kind: FoodKind,
    /// Basis amount.
    pub basis_amount: f64,
    /// Basis unit.
    pub basis_unit: BasisUnit,
    /// Density in g/ml.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub density_g_per_ml: Option<f64>,
    /// Servings.
    pub servings: Vec<Serving>,
    /// Nutrients per basis.
    pub nutrients: NutrientMap,
    /// Overall confidence.
    pub confidence: Confidence,
    /// Assumptions.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub assumptions: Option<String>,
    /// Notes.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
    /// Provenance.
    pub sources: Vec<Source>,
    /// Increments on every change.
    pub version: i64,
    /// Set when archived.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub archived_at: Option<String>,
    /// Creation time.
    pub created_at: String,
    /// Last update time.
    pub updated_at: String,
}

impl Food {
    /// Unit conversion data for this food.
    pub fn measures(&self) -> Measures {
        Measures {
            basis_amount: self.basis_amount,
            basis_unit: self.basis_unit,
            density_g_per_ml: self.density_g_per_ml,
            servings: self.servings.clone(),
        }
    }

    /// Frozen copy stored with diary entries.
    pub fn snapshot(&self) -> FoodSnapshot {
        FoodSnapshot {
            food_id: Some(self.id.clone()),
            version: Some(self.version),
            name: self.name.clone(),
            brand: self.brand.clone(),
            measures: self.measures(),
            nutrients: self.nutrients.clone(),
            confidence: self.confidence,
            sources: self
                .sources
                .iter()
                .map(|s| {
                    s.citation
                        .clone()
                        .or_else(|| s.url.clone())
                        .unwrap_or_else(|| s.kind.as_str().to_owned())
                })
                .collect(),
        }
    }
}

/// Food data frozen at logging time so later library edits never alter history.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FoodSnapshot {
    /// Library food id, if any.
    pub food_id: Option<String>,
    /// Library version at logging time.
    pub version: Option<i64>,
    /// Name.
    pub name: String,
    /// Brand.
    pub brand: Option<String>,
    /// Measures.
    pub measures: Measures,
    /// Per-basis nutrients.
    pub nutrients: NutrientMap,
    /// Overall confidence.
    pub confidence: Confidence,
    /// Short source descriptions.
    pub sources: Vec<String>,
}

/// Metadata needed to normalise nutrient input.
pub trait NutrientCatalog {
    /// Canonical unit for a registered nutrient key, or `None` if unregistered.
    fn unit_of(&self, key: &str) -> Option<String>;
}

/// Validates and converts submitted nutrients into canonical stored values.
pub fn normalise_nutrients(
    input: &BTreeMap<String, NutrientInput>,
    default_status: Confidence,
    catalog: &impl NutrientCatalog,
) -> Result<NutrientMap, String> {
    let mut out = NutrientMap::new();
    for (raw_key, value) in input {
        let (key, implied_unit) = match nutrients::canonical_key(raw_key).as_str() {
            "energy_kj" | "kj" => (ENERGY.to_owned(), Some("kJ")),
            other => (other.to_owned(), None),
        };
        let unit = catalog.unit_of(&key).ok_or_else(|| {
            format!("unknown nutrient `{raw_key}`; call list_nutrients or define_nutrient first")
        })?;
        let detail = match value {
            NutrientInput::Amount(a) => NutrientDetail {
                amount: Some(*a),
                ..NutrientDetail::default()
            },
            NutrientInput::Detailed(d) => d.clone(),
        };
        let amount = detail
            .amount
            .map(|a| {
                check_non_negative(&key, a)?;
                let from = detail.unit.as_deref().or(implied_unit).unwrap_or(&unit);
                nutrients::convert_amount(&key, a, from, &unit)
            })
            .transpose()?;
        if let Some(dv) = detail.dv_percent {
            check_non_negative(&key, dv)?;
        }
        if amount.is_none() && detail.dv_percent.is_none() {
            return Err(format!(
                "nutrient `{raw_key}` has neither amount nor dv_percent; omit unknown nutrients instead"
            ));
        }
        if out.contains_key(&key) {
            return Err(format!("nutrient `{key}` was given more than once"));
        }
        out.insert(
            key,
            NutrientValue {
                amount,
                unit,
                dv_percent: detail.dv_percent,
                dv_reference: detail.dv_reference.clone(),
                status: detail.status.unwrap_or(default_status),
                note: detail.note.clone(),
            },
        );
    }
    match out.get(ENERGY) {
        Some(v) if v.amount.is_some() => Ok(out),
        _ => Err("calories (`energy_kcal` amount) are required".into()),
    }
}

fn check_non_negative(key: &str, v: f64) -> Result<(), String> {
    if v.is_finite() && v >= 0.0 {
        Ok(())
    } else {
        Err(format!("nutrient `{key}` must be a non-negative number"))
    }
}

/// Effective amount of a value, deriving it from %DV when only a %DV is known.
pub fn effective_amount(key: &str, v: &NutrientValue) -> Option<(f64, bool)> {
    if let Some(a) = v.amount {
        return Some((a, false));
    }
    let dv = v.dv_percent?;
    let reference = v
        .dv_reference
        .as_deref()
        .and_then(nutrients::dv_reference)
        .or_else(|| nutrients::dv_reference(nutrients::DEFAULT_DV_REFERENCE))?;
    reference
        .daily_value(key)
        .map(|daily| (dv / 100.0 * daily, true))
}

/// Scales per-basis nutrients by `factor`, keeping unknowns unknown.
pub fn scale(nutrients: &NutrientMap, factor: f64) -> NutrientMap {
    nutrients
        .iter()
        .map(|(key, v)| {
            let derived = effective_amount(key, v);
            let mut scaled = v.clone();
            scaled.amount = derived.map(|(a, _)| a * factor);
            scaled.dv_percent = v.dv_percent.map(|d| d * factor);
            if derived.is_some_and(|(_, from_dv)| from_dv) {
                scaled.status = v.status.combine(Confidence::Calculated);
                let reference = v
                    .dv_reference
                    .as_deref()
                    .unwrap_or(nutrients::DEFAULT_DV_REFERENCE);
                scaled.note = Some(format!("amount derived from %DV ({reference})"));
            }
            (key.clone(), scaled)
        })
        .collect()
}

/// Plausibility warnings for a set of nutrients. These never block a write.
pub fn plausibility_warnings(n: &NutrientMap) -> Vec<String> {
    let get = |k: &str| n.get(k).and_then(|v| v.amount);
    let mut warnings = Vec::new();
    if let (Some(kcal), Some(p), Some(c), Some(f)) = (
        get(ENERGY),
        get("protein_g"),
        get("carbohydrate_total_g"),
        get("fat_total_g"),
    ) {
        let alcohol = get("alcohol_g").unwrap_or(0.0);
        let atwater = 4.0 * p + 4.0 * c + 9.0 * f + 7.0 * alcohol;
        if kcal.max(atwater) > 20.0 && (kcal - atwater).abs() / kcal.max(atwater) > 0.35 {
            warnings.push(format!(
                "reported energy {kcal:.0} kcal differs from the macro estimate {atwater:.0} kcal by more than 35%; double-check the values (fibre, sugar alcohols and label rounding explain small gaps)"
            ));
        }
    }
    if let Some(fat) = get("fat_total_g") {
        let parts: f64 = [
            "fat_saturated_g",
            "fat_trans_g",
            "fat_monounsaturated_g",
            "fat_polyunsaturated_g",
        ]
        .iter()
        .filter_map(|k| get(k))
        .sum();
        if parts > fat * 1.1 + 0.5 {
            warnings.push(format!(
                "fat subtypes sum to {parts:.1} g, more than total fat {fat:.1} g"
            ));
        }
    }
    if let (Some(sugar), Some(carbs)) = (get("sugars_total_g"), get("carbohydrate_total_g"))
        && sugar > carbs * 1.1 + 0.5
    {
        warnings.push(format!(
            "sugars {sugar:.1} g exceed total carbohydrates {carbs:.1} g"
        ));
    }
    if let (Some(added), Some(sugar)) = (get("sugars_added_g"), get("sugars_total_g"))
        && added > sugar * 1.1 + 0.5
    {
        warnings.push(format!(
            "added sugars {added:.1} g exceed total sugars {sugar:.1} g"
        ));
    }
    warnings
}

/// Running totals of nutrients across several parts (ingredients or diary entries).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Total {
    /// Sum of known amounts.
    pub amount: f64,
    /// Canonical unit.
    pub unit: String,
    /// Number of parts where this nutrient is known.
    pub known_in: usize,
    /// Total number of parts.
    pub of: usize,
    /// Least certain status among the contributing values.
    pub status: Confidence,
}

impl Total {
    /// Whether some parts lack this nutrient, making `amount` a lower bound.
    pub fn is_partial(&self) -> bool {
        self.known_in < self.of
    }
}

/// Sums nutrient maps. Nutrients missing from some parts are reported as partial, not as zero.
pub fn sum<'a>(parts: impl IntoIterator<Item = &'a NutrientMap>) -> BTreeMap<String, Total> {
    let mut totals: BTreeMap<String, Total> = BTreeMap::new();
    let mut count = 0;
    for part in parts {
        count += 1;
        for (key, v) in part {
            let Some((amount, from_dv)) = effective_amount(key, v) else {
                continue;
            };
            let t = totals.entry(key.clone()).or_insert_with(|| Total {
                unit: v.unit.clone(),
                ..Total::default()
            });
            t.amount += amount;
            t.known_in += 1;
            let status = if from_dv {
                v.status.combine(Confidence::Calculated)
            } else {
                v.status
            };
            t.status = t.status.max(status);
        }
    }
    for t in totals.values_mut() {
        t.of = count;
    }
    totals
}

/// Converts totals back to stored values, dividing by `divisor` (e.g. recipe servings).
pub fn totals_to_values(totals: &BTreeMap<String, Total>, divisor: f64) -> NutrientMap {
    totals
        .iter()
        .map(|(key, t)| {
            let partial = t.is_partial();
            (
                key.clone(),
                NutrientValue {
                    amount: Some(t.amount / divisor),
                    unit: t.unit.clone(),
                    dv_percent: None,
                    dv_reference: None,
                    status: if partial {
                        Confidence::Estimated
                    } else {
                        t.status.combine(Confidence::Calculated)
                    },
                    note: partial.then(|| {
                        format!(
                            "lower bound: known for {} of {} ingredients",
                            t.known_in, t.of
                        )
                    }),
                },
            )
        })
        .collect()
}

/// Builds a quick-add snapshot for an entry without a library food.
pub fn quick_snapshot(name: &str, nutrients: NutrientMap, confidence: Confidence) -> FoodSnapshot {
    FoodSnapshot {
        food_id: None,
        version: None,
        name: name.to_owned(),
        brand: None,
        measures: Measures {
            basis_amount: 1.0,
            basis_unit: BasisUnit::Serving,
            density_g_per_ml: None,
            servings: vec![Serving {
                id: None,
                label: "1 serving".into(),
                mass_g: None,
                volume_ml: None,
                is_default: true,
            }],
        },
        nutrients,
        confidence,
        sources: Vec::new(),
    }
}

fn default_basis_amount() -> f64 {
    100.0
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Builtins;
    impl NutrientCatalog for Builtins {
        fn unit_of(&self, key: &str) -> Option<String> {
            nutrients::builtin(key).map(|n| n.unit.to_owned())
        }
    }

    fn input(pairs: &[(&str, NutrientInput)]) -> BTreeMap<String, NutrientInput> {
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), v.clone()))
            .collect()
    }

    #[test]
    fn requires_energy() {
        let err = normalise_nutrients(
            &input(&[("protein", NutrientInput::Amount(3.0))]),
            Confidence::Verified,
            &Builtins,
        );
        assert!(err.is_err());
    }

    #[test]
    fn unknown_stays_distinct_from_zero() {
        let map = normalise_nutrients(
            &input(&[
                ("calories", NutrientInput::Amount(100.0)),
                ("sugars", NutrientInput::Amount(0.0)),
            ]),
            Confidence::Verified,
            &Builtins,
        )
        .unwrap();
        assert_eq!(map["sugars_total_g"].amount, Some(0.0));
        assert!(!map.contains_key("fibre_g"));
        let scaled = scale(&map, 2.0);
        assert_eq!(scaled["sugars_total_g"].amount, Some(0.0));
        assert!(!scaled.contains_key("fibre_g"));
    }

    #[test]
    fn converts_input_units_and_dv() {
        let map = normalise_nutrients(
            &input(&[
                ("energy_kj", NutrientInput::Amount(418.4)),
                (
                    "sodium",
                    NutrientInput::Detailed(NutrientDetail {
                        amount: Some(0.2),
                        unit: Some("g".into()),
                        ..Default::default()
                    }),
                ),
                (
                    "calcium",
                    NutrientInput::Detailed(NutrientDetail {
                        dv_percent: Some(10.0),
                        dv_reference: Some("ca-hc-2016".into()),
                        ..Default::default()
                    }),
                ),
            ]),
            Confidence::Verified,
            &Builtins,
        )
        .unwrap();
        assert!((map[ENERGY].amount.unwrap() - 100.0).abs() < 1e-9);
        assert!((map["sodium_mg"].amount.unwrap() - 200.0).abs() < 1e-9);
        let scaled = scale(&map, 1.0);
        assert!((scaled["calcium_mg"].amount.unwrap() - 130.0).abs() < 1e-9);
        assert_eq!(scaled["calcium_mg"].status, Confidence::Calculated);
    }

    #[test]
    fn sum_marks_partial_nutrients() {
        let a = normalise_nutrients(
            &input(&[
                ("calories", NutrientInput::Amount(100.0)),
                ("fibre", NutrientInput::Amount(2.0)),
            ]),
            Confidence::Verified,
            &Builtins,
        )
        .unwrap();
        let b = normalise_nutrients(
            &input(&[("calories", NutrientInput::Amount(50.0))]),
            Confidence::Verified,
            &Builtins,
        )
        .unwrap();
        let totals = sum([&a, &b]);
        assert_eq!(totals[ENERGY].amount, 150.0);
        assert!(!totals[ENERGY].is_partial());
        assert!(totals["fibre_g"].is_partial());
        let per = totals_to_values(&totals, 2.0);
        assert_eq!(per[ENERGY].amount, Some(75.0));
        assert_eq!(per[ENERGY].status, Confidence::Calculated);
        assert_eq!(per["fibre_g"].status, Confidence::Estimated);
    }

    #[test]
    fn plausibility_flags_bad_energy() {
        let map = normalise_nutrients(
            &input(&[
                ("calories", NutrientInput::Amount(900.0)),
                ("protein", NutrientInput::Amount(10.0)),
                ("carbs", NutrientInput::Amount(10.0)),
                ("fat", NutrientInput::Amount(5.0)),
            ]),
            Confidence::Verified,
            &Builtins,
        )
        .unwrap();
        assert_eq!(plausibility_warnings(&map).len(), 1);
    }
}

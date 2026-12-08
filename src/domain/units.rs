//! Portion units and conversion between mass, volume and servings.

use serde::{Deserialize, Serialize};

/// The dimension a quantity is measured in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dimension {
    /// Grams.
    Mass,
    /// Millilitres.
    Volume,
}

/// A recognised physical unit with its size in grams or millilitres.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PhysicalUnit {
    /// Canonical spelling.
    pub symbol: &'static str,
    /// Dimension of the unit.
    pub dimension: Dimension,
    /// Size of one unit in grams (mass) or millilitres (volume).
    pub factor: f64,
}

const fn unit(symbol: &'static str, dimension: Dimension, factor: f64) -> PhysicalUnit {
    PhysicalUnit {
        symbol,
        dimension,
        factor,
    }
}

const UNITS: &[(&[&str], PhysicalUnit)] = &[
    (
        &["g", "gram", "grams", "gr"],
        unit("g", Dimension::Mass, 1.0),
    ),
    (
        &["kg", "kilogram", "kilograms"],
        unit("kg", Dimension::Mass, 1000.0),
    ),
    (
        &["mg", "milligram", "milligrams"],
        unit("mg", Dimension::Mass, 0.001),
    ),
    (
        &["oz", "ounce", "ounces"],
        unit("oz", Dimension::Mass, 28.349_523_125),
    ),
    (
        &["lb", "lbs", "pound", "pounds"],
        unit("lb", Dimension::Mass, 453.592_37),
    ),
    (
        &[
            "ml",
            "millilitre",
            "milliliter",
            "millilitres",
            "milliliters",
            "cc",
        ],
        unit("ml", Dimension::Volume, 1.0),
    ),
    (
        &["l", "litre", "liter", "litres", "liters"],
        unit("l", Dimension::Volume, 1000.0),
    ),
    (
        &["dl", "decilitre", "deciliter"],
        unit("dl", Dimension::Volume, 100.0),
    ),
    (
        &["tsp", "teaspoon", "teaspoons"],
        unit("tsp", Dimension::Volume, 4.928_921_593_75),
    ),
    (
        &["tbsp", "tablespoon", "tablespoons", "tbs"],
        unit("tbsp", Dimension::Volume, 14.786_764_781_25),
    ),
    (
        &["cup", "cups", "us_cup"],
        unit("cup", Dimension::Volume, 236.588_236_5),
    ),
    (
        &["metric_cup", "cup_metric"],
        unit("metric_cup", Dimension::Volume, 250.0),
    ),
    (
        &["fl_oz", "floz", "fluid_ounce", "fluid_ounces"],
        unit("fl_oz", Dimension::Volume, 29.573_529_562_5),
    ),
    (
        &["pint", "pints", "pt"],
        unit("pint", Dimension::Volume, 473.176_473),
    ),
];

/// Parses a physical unit such as `g`, `tbsp` or `cup`.
pub fn parse_physical(raw: &str) -> Option<PhysicalUnit> {
    let key = normalise(raw);
    UNITS
        .iter()
        .find(|(names, _)| names.contains(&key.as_str()))
        .map(|(_, u)| *u)
}

/// Whether `raw` means "the food's default serving".
pub fn is_serving_word(raw: &str) -> bool {
    matches!(
        normalise(raw).as_str(),
        "serving" | "servings" | "portion" | "portions"
    )
}

fn normalise(raw: &str) -> String {
    raw.trim()
        .to_lowercase()
        .replace([' ', '-'], "_")
        .trim_end_matches('.')
        .to_owned()
}

/// A named household measure for a food, e.g. `1 slice` = 28 g.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Serving {
    /// Serving id (assigned by the server).
    #[serde(default)]
    pub id: Option<String>,
    /// Label such as `1 slice` or `1 cup (240 ml)`.
    pub label: String,
    /// Mass of one serving in grams, when known.
    #[serde(default)]
    pub mass_g: Option<f64>,
    /// Volume of one serving in millilitres, when known.
    #[serde(default)]
    pub volume_ml: Option<f64>,
    /// Whether this is the default serving used when `unit` is `serving`.
    #[serde(default)]
    pub is_default: bool,
}

/// How a food's nutrient values are expressed: per `amount` of `unit`.
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum BasisUnit {
    /// Nutrients are per `amount` grams (e.g. per 100 g).
    #[default]
    G,
    /// Nutrients are per `amount` millilitres.
    Ml,
    /// Nutrients are per `amount` default servings.
    Serving,
}

impl BasisUnit {
    /// Database representation.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::G => "g",
            Self::Ml => "ml",
            Self::Serving => "serving",
        }
    }

    /// Parses the database representation.
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "g" => Some(Self::G),
            "ml" => Some(Self::Ml),
            "serving" => Some(Self::Serving),
            _ => None,
        }
    }
}

/// Everything needed to convert a portion of a food to its nutrient basis.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Measures {
    /// Basis amount.
    pub basis_amount: f64,
    /// Basis unit.
    pub basis_unit: BasisUnit,
    /// Density in g/ml, when known.
    pub density_g_per_ml: Option<f64>,
    /// Household servings.
    pub servings: Vec<Serving>,
}

/// A portion resolved against a food.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ResolvedPortion {
    /// Multiplier applied to the per-basis nutrient values.
    pub basis_factor: f64,
    /// Portion mass in grams, when derivable.
    pub mass_g: Option<f64>,
    /// Portion volume in millilitres, when derivable.
    pub volume_ml: Option<f64>,
    /// Serving label used, if the portion was given in servings.
    pub serving_label: Option<String>,
}

#[derive(Debug, Clone, Copy, Default)]
struct Amounts {
    g: Option<f64>,
    ml: Option<f64>,
    servings: Option<f64>,
}

impl Measures {
    fn default_serving(&self) -> Option<&Serving> {
        self.servings
            .iter()
            .find(|s| s.is_default)
            .or_else(|| self.servings.first())
    }

    fn serving_density(&self) -> Option<f64> {
        self.density_g_per_ml.or_else(|| {
            self.servings
                .iter()
                .find_map(|s| match (s.mass_g, s.volume_ml) {
                    (Some(g), Some(ml)) if ml > 0.0 => Some(g / ml),
                    _ => None,
                })
        })
    }

    fn find_serving(&self, unit: &str, serving_id: Option<&str>) -> Option<&Serving> {
        if let Some(id) = serving_id {
            return self.servings.iter().find(|s| s.id.as_deref() == Some(id));
        }
        if is_serving_word(unit) {
            return self.default_serving();
        }
        let wanted = normalise(unit);
        self.servings.iter().find(|s| {
            let label = normalise(&s.label);
            label == wanted || label.strip_prefix("1_") == Some(wanted.as_str())
        })
    }

    /// Converts `quantity` of `unit` (or of serving `serving_id`) into a basis multiplier.
    pub fn resolve(
        &self,
        quantity: f64,
        unit: &str,
        serving_id: Option<&str>,
    ) -> Result<ResolvedPortion, String> {
        if !quantity.is_finite() || quantity <= 0.0 {
            return Err("quantity must be a positive number".into());
        }
        let mut amounts = Amounts::default();
        let mut serving_label = None;
        // A serving the user named exactly like the unit (e.g. "cup" = 81 g) beats generic unit maths.
        let labelled = if serving_id.is_none() && !is_serving_word(unit) {
            self.find_serving(unit, None)
                .filter(|s| s.mass_g.is_some() || s.volume_ml.is_some())
        } else {
            None
        };
        let physical = if serving_id.is_none() && labelled.is_none() {
            parse_physical(unit)
        } else {
            None
        };
        if let Some(phys) = physical {
            match phys.dimension {
                Dimension::Mass => amounts.g = Some(quantity * phys.factor),
                Dimension::Volume => amounts.ml = Some(quantity * phys.factor),
            }
        } else if let Some(serving) = labelled.or_else(|| self.find_serving(unit, serving_id)) {
            serving_label = Some(serving.label.clone());
            amounts.g = serving.mass_g.map(|g| g * quantity);
            amounts.ml = serving.volume_ml.map(|ml| ml * quantity);
            if self.default_serving().map(|d| &d.label) == Some(&serving.label) {
                amounts.servings = Some(quantity);
            }
        } else if is_serving_word(unit) && self.basis_unit == BasisUnit::Serving {
            amounts.servings = Some(quantity);
        } else {
            return Err(format!(
                "unknown unit `{unit}`; use g, ml, oz, cup, tbsp, tsp, serving or one of the food's servings"
            ));
        }
        self.fill(&mut amounts);
        let factor = match self.basis_unit {
            BasisUnit::G => amounts.g.map(|g| g / self.basis_amount),
            BasisUnit::Ml => amounts.ml.map(|ml| ml / self.basis_amount),
            BasisUnit::Serving => amounts.servings.map(|s| s / self.basis_amount),
        }
        .ok_or_else(|| self.conversion_hint(unit))?;
        Ok(ResolvedPortion {
            basis_factor: factor,
            mass_g: amounts.g,
            volume_ml: amounts.ml,
            serving_label,
        })
    }

    fn fill(&self, a: &mut Amounts) {
        let density = self.serving_density();
        let default = self.default_serving();
        for _ in 0..2 {
            if let (None, Some(ml), Some(d)) = (a.g, a.ml, density) {
                a.g = Some(ml * d);
            }
            if let (None, Some(g), Some(d)) = (a.ml, a.g, density) {
                a.ml = Some(g / d);
            }
            if let Some(def) = default {
                if a.servings.is_none() {
                    a.servings = match (a.g, def.mass_g, a.ml, def.volume_ml) {
                        (Some(g), Some(dg), _, _) if dg > 0.0 => Some(g / dg),
                        (_, _, Some(ml), Some(dml)) if dml > 0.0 => Some(ml / dml),
                        _ => None,
                    };
                }
                if let Some(s) = a.servings {
                    a.g = a.g.or(def.mass_g.map(|g| g * s));
                    a.ml = a.ml.or(def.volume_ml.map(|ml| ml * s));
                }
            }
        }
    }

    fn conversion_hint(&self, unit: &str) -> String {
        let basis = self.basis_unit.as_str();
        format!(
            "cannot convert `{unit}` to this food's basis ({} {basis}); add a serving with a mass/volume or a density so the conversion is defined",
            self.basis_amount
        )
    }

    /// Validates basis and servings.
    pub fn validate(&self) -> Result<(), String> {
        if !self.basis_amount.is_finite() || self.basis_amount <= 0.0 {
            return Err("basis_amount must be positive".into());
        }
        if self.basis_unit == BasisUnit::Serving && self.servings.is_empty() {
            return Err("a food with a per-serving basis needs at least one serving".into());
        }
        if let Some(d) = self.density_g_per_ml
            && (!d.is_finite() || d <= 0.0)
        {
            return Err("density_g_per_ml must be positive".into());
        }
        for s in &self.servings {
            if s.label.trim().is_empty() {
                return Err("serving labels cannot be empty".into());
            }
            for v in [s.mass_g, s.volume_ml].into_iter().flatten() {
                if !v.is_finite() || v <= 0.0 {
                    return Err(format!("serving `{}` has a non-positive size", s.label));
                }
            }
        }
        if self.servings.iter().filter(|s| s.is_default).count() > 1 {
            return Err("only one serving can be the default".into());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cereal() -> Measures {
        Measures {
            basis_amount: 1.0,
            basis_unit: BasisUnit::Serving,
            density_g_per_ml: None,
            servings: vec![Serving {
                id: Some("s1".into()),
                label: "2/3 cup".into(),
                mass_g: Some(55.0),
                volume_ml: Some(158.0),
                is_default: true,
            }],
        }
    }

    #[test]
    fn serving_named_like_a_unit_wins() {
        let oats = Measures {
            basis_amount: 100.0,
            basis_unit: BasisUnit::G,
            density_g_per_ml: None,
            servings: vec![Serving {
                id: None,
                label: "cup".into(),
                mass_g: Some(81.0),
                volume_ml: None,
                is_default: false,
            }],
        };
        let r = oats.resolve(0.5, "cup", None).unwrap();
        assert!((r.basis_factor - 0.405).abs() < 1e-9);
        assert!(oats.resolve(1.0, "tbsp", None).is_err());
    }

    #[test]
    fn grams_to_serving_basis() {
        let r = cereal().resolve(110.0, "g", None).unwrap();
        assert!((r.basis_factor - 2.0).abs() < 1e-9);
    }

    #[test]
    fn volume_via_serving_density() {
        let per100 = Measures {
            basis_amount: 100.0,
            basis_unit: BasisUnit::G,
            density_g_per_ml: Some(1.03),
            servings: vec![],
        };
        let r = per100.resolve(1.0, "cup", None).unwrap();
        assert!((r.basis_factor - 236.588_236_5 * 1.03 / 100.0).abs() < 1e-9);
    }

    #[test]
    fn named_serving_lookup() {
        let mut m = cereal();
        m.servings.push(Serving {
            id: Some("s2".into()),
            label: "1 bowl".into(),
            mass_g: Some(82.5),
            volume_ml: None,
            is_default: false,
        });
        let r = m.resolve(2.0, "bowl", None).unwrap();
        assert!((r.basis_factor - 3.0).abs() < 1e-9);
        assert_eq!(r.serving_label.as_deref(), Some("1 bowl"));
    }

    #[test]
    fn missing_conversion_is_an_error() {
        let per100 = Measures {
            basis_amount: 100.0,
            basis_unit: BasisUnit::G,
            density_g_per_ml: None,
            servings: vec![],
        };
        assert!(per100.resolve(1.0, "cup", None).is_err());
        assert!(per100.resolve(-1.0, "g", None).is_err());
    }
}

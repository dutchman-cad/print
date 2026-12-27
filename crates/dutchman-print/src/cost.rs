//! Pure, checked cost calculations. Monetary amounts are currency millionths.
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Fixed point, nonnegative configuration value, with six decimal places.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Price(pub u64);
impl<'de> Deserialize<'de> for Price {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let value = f64::deserialize(d)?;
        if !value.is_finite() || !(0.0..=1_000_000_000.0).contains(&value) {
            return Err(serde::de::Error::custom(
                "Use a finite nonnegative cost value no greater than one billion.",
            ));
        }
        let scaled = value * 1_000_000.0;
        // The nearest millionth must read back as the same number, at any size.
        if scaled.round() / 1_000_000.0 != value {
            return Err(serde::de::Error::custom(
                "Use at most six decimal places for a cost value.",
            ));
        }
        Ok(Self(scaled.round() as u64))
    }
}

#[derive(Clone, Default, Deserialize)]
pub struct Prices {
    pub currency: Option<String>,
    pub filament_per_kg: Option<Price>,
    #[serde(default)]
    pub materials: BTreeMap<String, Price>,
    #[serde(default)]
    pub profiles: BTreeMap<String, Price>,
    pub power_per_kwh: Option<Price>,
    pub failed_share: Option<Price>,
}

#[derive(Clone, Default, Deserialize)]
pub struct Machine {
    pub average_watts: Option<Price>,
    pub per_hour: Option<Price>,
}

/// Separate material weights, when the input actually provides them.
pub struct Filament<'a> {
    pub profile: Option<&'a str>,
    pub material: Option<&'a str>,
    pub milligrams: u64,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
pub struct Cost {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub materials: Vec<MaterialCost>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub estimated: bool,
    pub currency: Option<String>,
    pub filament: Option<u64>,
    pub power: Option<u64>,
    pub machine_hours: Option<u64>,
    pub failed_prints: Option<u64>,
    pub total: u64,
    pub missing: Vec<String>,
    pub notes: Vec<String>,
}
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
pub struct MaterialCost {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub material: Option<String>,
    pub milligrams: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub amount: Option<u64>,
}

/// Measurements supplied by a local slicer, never an inferred equal split.
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct Measurement {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub material: Option<String>,
    pub milligrams: u64,
}

#[derive(Clone, Default)]
pub struct Settings {
    pub prices: Prices,
    pub machine: Machine,
    pub profile: Option<String>,
}
impl Settings {
    pub fn from_config(config: &crate::config::Config, printer: &str) -> Option<Self> {
        let p = config.printers.iter().find(|p| p.id == printer)?;
        Some(Self {
            prices: config.cost.clone()?,
            machine: Machine {
                average_watts: p.average_watts,
                per_hour: p.per_hour,
            },
            profile: p.filament_profile.clone(),
        })
    }
    pub fn estimate(&self, value: &crate::backend::Estimate) -> Result<Cost, &'static str> {
        let mut value = value.clone();
        if value.cost_filaments.len() == 1 {
            if let Some(f) = value.cost_filaments.first_mut() {
                if f.profile.is_none() {
                    f.profile.clone_from(&self.profile);
                }
            }
        }
        estimate(&value, &self.prices, &self.machine)
    }
}

const OVERFLOW: &str =
    "Cost exceeds the supported range. Reduce the quantity or configured prices.";
fn ratio(a: u64, b: u64, denominator: u128) -> Result<u64, &'static str> {
    let result = u128::from(a)
        .checked_mul(u128::from(b))
        .and_then(|n| n.checked_div(denominator))
        .ok_or(OVERFLOW)?;
    u64::try_from(result).map_err(|_| OVERFLOW)
}
impl Cost {
    /// All parts and the total use the same integer unit, so their sum is exact.
    fn sum(&mut self) -> Result<(), &'static str> {
        self.total = [
            self.filament,
            self.power,
            self.machine_hours,
            self.failed_prints,
        ]
        .into_iter()
        .flatten()
        .try_fold(0u64, |sum, part| sum.checked_add(part).ok_or(OVERFLOW))?;
        Ok(())
    }
}

pub fn calculate(
    seconds: Option<u64>,
    cost_filaments: Option<&[Filament<'_>]>,
    prices: &Prices,
    machine: &Machine,
) -> Result<Cost, &'static str> {
    if filaments.is_some_and(|f| f.len() > 64) {
        return Err("Too many filaments. Use at most 64 materials.");
    }
    let mut cost = Cost {
        currency: prices.currency.clone(),
        ..Cost::default()
    };
    if cost.currency.is_none() {
        cost.missing.push("currency".into());
    }
    if let Some(filaments) = filaments.filter(|f| !f.is_empty()) {
        let mut sum = None::<u64>;
        for filament in filaments {
            let price = filament
                .profile
                .and_then(|p| prices.profiles.get(p))
                .copied()
                .or_else(|| {
                    filament
                        .material
                        .and_then(|m| prices.materials.get(m))
                        .copied()
                        .or(prices.filament_per_kg)
                });
            let amount = price
                .map(|p| ratio(filament.milligrams, p.0, 1_000_000))
                .transpose()?;
            cost.materials.push(MaterialCost {
                profile: filament.profile.map(str::to_owned),
                material: filament.material.map(str::to_owned),
                milligrams: filament.milligrams,
                amount,
            });
            if let Some(price) = price {
                let part = ratio(filament.milligrams, price.0, 1_000_000)?;
                sum = Some(sum.unwrap_or(0).checked_add(part).ok_or(OVERFLOW)?);
            } else {
                cost.missing.push(format!(
                    "filament price: {}",
                    filament
                        .profile
                        .or(filament.material)
                        .unwrap_or("unknown material")
                ));
            }
        }
        cost.filament = sum;
    } else {
        cost.missing.push("filament weight".into());
    }
    if let (Some(seconds), Some(watts), Some(price)) =
        (seconds, machine.average_watts, prices.power_per_kwh)
    {
        let numerator = u128::from(seconds)
            .checked_mul(u128::from(watts.0))
            .and_then(|v| v.checked_mul(u128::from(price.0)))
            .ok_or(OVERFLOW)?;
        cost.power = Some(u64::try_from(numerator / 3_600_000_000_000u128).map_err(|_| OVERFLOW)?);
    } else {
        if seconds.is_none() {
            cost.missing.push("print time".into());
        }
        if machine.average_watts.is_none() {
            cost.missing.push("average_watts".into());
        }
        if prices.power_per_kwh.is_none() {
            cost.missing.push("power_per_kwh".into());
        }
    }
    if let (Some(seconds), Some(price)) = (seconds, machine.per_hour) {
        cost.machine_hours = Some(ratio(seconds, price.0, 3600)?);
    } else if machine.per_hour.is_none() {
        cost.missing.push("per_hour".into());
    }
    cost.sum()?;
    if let Some(share) = prices.failed_share {
        if share.0 > 1_000_000 {
            return Err("failed_share exceeds one. Choose a share from zero to one.");
        }
        cost.failed_prints = Some(ratio(cost.total, share.0, 1_000_000)?);
    } else {
        cost.missing.push("failed_share".into());
    }
    cost.sum()?;
    Ok(cost)
}

pub fn estimate(
    estimate: &crate::backend::Estimate,
    prices: &Prices,
    machine: &Machine,
) -> Result<Cost, &'static str> {
    let mut filaments = Vec::new();
    if !estimate.cost_filaments.is_empty() {
        if estimate.cost_filaments.len() > 64
            || estimate
                .cost_filaments
                .iter()
                .any(|f| f.milligrams > 1_000_000_000)
        {
            return Err(
                "Filament measurements exceed the supported range. Check the slicer estimate.",
            );
        }
        filaments.extend(estimate.cost_filaments.iter().map(|f| Filament {
            profile: f.profile.as_deref(),
            material: f.material.as_deref(),
            milligrams: f.milligrams,
        }));
    } else if let Some(g) = estimate
        .filament_g
        .filter(|g| g.is_finite() && (0.0..=1_000_000.0).contains(g))
    {
        filaments.push(Filament {
            profile: None,
            material: None,
            milligrams: (g * 1000.0).round() as u64,
        });
    }
    let mut cost = calculate(estimate.seconds, Some(&filaments), prices, machine)?;
    if estimate.cost_filaments.is_empty() {
        cost.notes.push("The material split is unknown. Only the general filament price applies to the total weight.".into());
    }
    Ok(cost)
}

impl Cost {
    pub fn text(&self) -> String {
        let money = |v: u64| format!("{}.{:06}", v / 1_000_000, v % 1_000_000);
        let mut out = format!(
            "Cost: {} {}{}",
            self.currency.as_deref().unwrap_or("currency unknown"),
            money(self.total),
            if self.estimated { " (estimate)" } else { "" }
        );
        for (label, value) in [
            ("Filament", self.filament),
            ("Power", self.power),
            ("Machine hours", self.machine_hours),
            ("Failed prints", self.failed_prints),
        ] {
            out.push_str(&format!(
                "\n{label}: {}",
                value.map(money).unwrap_or_else(|| "unknown".into())
            ));
        }
        for part in &self.materials {
            out.push_str(&format!(
                "\n{} ({} mg): {}",
                part.profile
                    .as_deref()
                    .or(part.material.as_deref())
                    .unwrap_or("unknown material"),
                part.milligrams,
                part.amount.map(money).unwrap_or_else(|| "unknown".into())
            ));
        }
        if !self.missing.is_empty() {
            out.push_str(&format!("\nMissing: {}", self.missing.join(", ")));
        }
        for note in &self.notes {
            out.push_str(&format!("\n{note}"));
        }
        out
    }
    pub fn scale(&mut self, numerator: u64, denominator: u128) -> Result<(), &'static str> {
        for part in [
            &mut self.filament,
            &mut self.power,
            &mut self.machine_hours,
            &mut self.failed_prints,
        ] {
            *part = part.map(|p| ratio(p, numerator, denominator)).transpose()?;
        }
        for part in &mut self.materials {
            part.amount = part
                .amount
                .map(|p| ratio(p, numerator, denominator))
                .transpose()?;
            part.milligrams = ratio(part.milligrams, numerator, denominator)?;
        }
        // Keep material grouping equal to the filament part after fixed-point truncation.
        if !self.materials.is_empty() && self.materials.iter().all(|p| p.amount.is_some()) {
            self.filament = Some(self.materials.iter().try_fold(0u64, |s, p| {
                s.checked_add(p.amount.unwrap_or(0)).ok_or(OVERFLOW)
            })?);
        }
        self.sum()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn p(value: u64) -> Option<Price> {
        Some(Price(value * 1_000_000))
    }
    #[test]
    fn cost_hand_calculated_parts_and_missing() {
        let prices = Prices {
            currency: Some("USD".into()),
            filament_per_kg: p(22),
            power_per_kwh: p(1),
            failed_share: Some(Price(50_000)),
            ..Prices::default()
        };
        let machine = Machine {
            average_watts: p(100),
            per_hour: p(2),
        };
        let c = calculate(
            Some(3600),
            Some(&[Filament {
                profile: None,
                material: None,
                milligrams: 100_000,
            }]),
            &prices,
            &machine,
        )
        .unwrap();
        assert_eq!(
            (
                c.filament,
                c.power,
                c.machine_hours,
                c.failed_prints,
                c.total
            ),
            (
                Some(2_200_000),
                Some(100_000),
                Some(2_000_000),
                Some(215_000),
                4_515_000
            )
        );
        assert!(c.missing.is_empty());
        let c = calculate(None, None, &Prices::default(), &Machine::default()).unwrap();
        assert_eq!(c.total, 0);
        assert!(c.filament.is_none() && c.power.is_none() && c.machine_hours.is_none());
        assert!(c.missing.contains(&"print time".into()));
    }
    #[test]
    fn cost_materials_and_checked_limits() {
        let prices = Prices {
            materials: BTreeMap::from([
                ("PETG".into(), Price(26_000_000)),
                ("PLA".into(), Price(22_000_000)),
            ]),
            ..Prices::default()
        };
        let c = calculate(
            None,
            Some(&[
                Filament {
                    profile: None,
                    material: Some("PETG"),
                    milligrams: 100_000,
                },
                Filament {
                    profile: None,
                    material: Some("PLA"),
                    milligrams: 50_000,
                },
            ]),
            &prices,
            &Machine::default(),
        )
        .unwrap();
        assert_eq!(c.filament, Some(3_700_000));
        assert_eq!(c.total, 3_700_000);
        assert!(calculate(
            Some(u64::MAX),
            None,
            &prices,
            &Machine {
                per_hour: Some(Price(u64::MAX)),
                ..Machine::default()
            }
        )
        .is_err());
    }
    #[test]
    fn cost_large_prices_keep_their_decimals() {
        for (value, expected) in [
            ("22.99", 22_990_000),
            ("123456.78", 123_456_780_000),
            ("98765432.1", 98_765_432_100_000),
        ] {
            let prices: Prices = toml::from_str(&format!("filament_per_kg = {value}")).unwrap();
            assert_eq!(prices.filament_per_kg, Some(Price(expected)));
        }
    }
    #[test]
    fn cost_invalid_prices() {
        for value in ["-1", "nan", "inf", "1.0000001"] {
            assert!(toml::from_str::<Prices>(&format!("filament_per_kg = {value}")).is_err());
        }
    }
}

/// Validate with locations before the config parser redacts private diagnostics.
pub(crate) fn diagnose(text: &str) -> Result<(), String> {
    let Ok(table) = text.parse::<toml::Table>() else {
        return Ok(());
    };
    let check = |field: &str, value: &toml::Value, share: bool| -> Result<(), String> {
        let valid = value
            .clone()
            .try_into::<Price>()
            .ok()
            .is_some_and(|p| !share || p.0 <= 1_000_000);
        if valid {
            return Ok(());
        }
        let line = text
            .lines()
            .position(|line| {
                line.split_once('=')
                    .is_some_and(|(key, _)| key.trim().trim_matches('"') == field)
            })
            .map(|n| n + 1)
            .unwrap_or(1);
        let field = if matches!(
            field,
            "filament_per_kg" | "power_per_kwh" | "failed_share" | "average_watts" | "per_hour"
        ) {
            field
        } else {
            "materials price"
        };
        Err(format!("Cost field {field} at line {line} is invalid. Use a finite nonnegative number with at most six decimal places; failed_share must be at most one."))
    };
    if let Some(cost) = table.get("cost").and_then(toml::Value::as_table) {
        for key in cost.keys() {
            if !matches!(
                key.as_str(),
                "currency"
                    | "filament_per_kg"
                    | "power_per_kwh"
                    | "failed_share"
                    | "materials"
                    | "profiles"
            ) {
                #[derive(Deserialize)]
                struct Location {
                    cost: BTreeMap<String, toml::Spanned<toml::Value>>,
                }
                let located = toml::from_str::<Location>(text).ok();
                let start = located
                    .as_ref()
                    .and_then(|t| t.cost.get(key))
                    .map_or(0, |v| v.span().start);
                let line = text
                    .get(..start)
                    .map_or(1, |s| s.bytes().filter(|b| *b == b'\n').count() + 1);
                return Err(format!("Unknown cost field {} at line {line}. Remove it or use a supported cost setting.", crate::terminal_line(key)));
            }
        }
        for key in ["filament_per_kg", "power_per_kwh", "failed_share"] {
            if let Some(value) = cost.get(key) {
                check(key, value, key == "failed_share")?;
            }
        }
        for group in ["materials", "profiles"] {
            if let Some(materials) = cost.get(group).and_then(toml::Value::as_table) {
                if materials.len() > 64 {
                    return Err("Too many cost materials. Use at most 64 materials.".into());
                }
                for (key, value) in materials {
                    check(key, value, false)?;
                }
            }
        }
        if let Some(currency) = cost.get("currency") {
            if !currency
                .as_str()
                .is_some_and(|s| s.len() == 3 && s.bytes().all(|c| c.is_ascii_uppercase()))
            {
                return Err(
                    "Cost currency is invalid. Use three uppercase letters such as USD.".into(),
                );
            }
        }
    }
    if let Some(printers) = table.get("printers").and_then(toml::Value::as_array) {
        for printer in printers {
            for key in ["average_watts", "per_hour"] {
                if let Some(value) = printer.get(key) {
                    check(key, value, false)?;
                }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod configuration_tests {
    #[test]
    fn cost_config_locations_and_unknown_fields() {
        for (text, field, line) in [
            ("[cost]\nfilament_per_kg = -1", "filament_per_kg", "2"),
            ("[cost]\npower_per_kwh = nan", "power_per_kwh", "2"),
            ("[cost]\nfailed_share = 1.1", "failed_share", "2"),
            ("[[printers]]\naverage_watts = -1", "average_watts", "2"),
        ] {
            let message = super::diagnose(text).unwrap_err();
            assert!(message.contains(field));
            assert!(message.contains(&format!("line {line}")));
        }
        let prices: super::Prices =
            toml::from_str("currency = 'USD'\nfuture_field = true").unwrap();
        assert_eq!(prices.currency.as_deref(), Some("USD"));
    }
    #[test]
    fn cost_parts_alone_and_fractional_sum() {
        use super::*;
        let weight = [Filament {
            profile: None,
            material: None,
            milligrams: 1,
        }];
        let prices = Prices {
            filament_per_kg: Some(Price(1_234_567)),
            ..Prices::default()
        };
        let c = calculate(None, Some(&weight), &prices, &Machine::default()).unwrap();
        assert_eq!(c.filament, Some(1));
        assert_eq!(c.total, 1);
        let c = calculate(
            Some(3600),
            None,
            &Prices {
                power_per_kwh: Some(Price(200_000)),
                ..Prices::default()
            },
            &Machine {
                average_watts: Some(Price(100_000_000)),
                ..Machine::default()
            },
        )
        .unwrap();
        assert_eq!(c.power, Some(20_000));
        assert_eq!(c.total, 20_000);
        let c = calculate(
            Some(1),
            None,
            &Prices::default(),
            &Machine {
                per_hour: Some(Price(1_000_000)),
                ..Machine::default()
            },
        )
        .unwrap();
        assert_eq!(c.machine_hours, Some(277));
        assert_eq!(c.total, 277);
    }
}

#[cfg(test)]
mod completion_tests {
    use super::*;

    #[test]
    fn cost_profile_material_general_precedence_and_partial_prices() {
        let prices = Prices {
            profiles: BTreeMap::from([("Premium".into(), Price(40_000_000))]),
            materials: BTreeMap::from([("PLA".into(), Price(20_000_000))]),
            filament_per_kg: Some(Price(10_000_000)),
            ..Prices::default()
        };
        let mut estimate = crate::backend::Estimate {
            cost_filaments: vec![
                Measurement {
                    profile: Some("Premium".into()),
                    material: Some("PLA".into()),
                    milligrams: 100_000,
                },
                Measurement {
                    material: Some("PLA".into()),
                    milligrams: 50_000,
                    ..Measurement::default()
                },
                Measurement {
                    material: Some("PETG".into()),
                    milligrams: 20_000,
                    ..Measurement::default()
                },
            ],
            ..crate::backend::Estimate::default()
        };
        let cost = super::estimate(&estimate, &prices, &Machine::default()).unwrap();
        assert_eq!(cost.filament, Some(5_200_000));
        assert_eq!(cost.materials.len(), 3);
        let cost = super::estimate(
            &estimate,
            &Prices {
                filament_per_kg: None,
                ..prices.clone()
            },
            &Machine::default(),
        )
        .unwrap();
        assert_eq!(cost.filament, Some(5_000_000));
        assert!(cost.missing.iter().any(|m| m.contains("PETG")));
        estimate.cost_filaments.clear();
        estimate.filament_g = Some(170.0);
        let cost = super::estimate(&estimate, &prices, &Machine::default()).unwrap();
        assert_eq!(cost.filament, Some(1_700_000));
        assert!(cost.notes.iter().any(|m| m.contains("split is unknown")));
    }

    #[test]
    fn cost_unknown_key_is_named_at_its_line() {
        let message =
            diagnose("[backend]\nkind = 'simulated'\n[cost]\nfilamnet_per_kg = 20\n").unwrap_err();
        assert!(message.contains("filamnet_per_kg"));
        assert!(message.contains("line 4"));
        assert!(diagnose("[cost]\n[ cost.profiles ]\n'Premium PLA' = 20").is_ok());
    }
}

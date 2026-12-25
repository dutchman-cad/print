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
    pub material: Option<&'a str>,
    pub milligrams: u64,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
pub struct Cost {
    pub currency: Option<String>,
    pub filament: Option<u64>,
    pub power: Option<u64>,
    pub machine_hours: Option<u64>,
    pub failed_prints: Option<u64>,
    pub total: u64,
    pub missing: Vec<String>,
    pub notes: Vec<String>,
}
const OVERFLOW: &str =
    "Cost exceeds the supported range. Reduce the quantity or configured prices.";
fn ratio(a: u64, b: u64, denominator: u128) -> Result<u64, &'static str> {
    let result = u128::from(a).checked_mul(u128::from(b)).ok_or(OVERFLOW)? / denominator;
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
    filaments: Option<&[Filament<'_>]>,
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
        let mut sum = Some(0u64);
        for filament in filaments {
            let price = filament
                .material
                .and_then(|m| prices.materials.get(m))
                .copied()
                .or(prices.filament_per_kg);
            if let Some(price) = price {
                let part = ratio(filament.milligrams, price.0, 1_000_000)?;
                sum = sum
                    .map(|s| s.checked_add(part).ok_or(OVERFLOW))
                    .transpose()?;
            } else {
                sum = None;
                cost.missing.push(format!(
                    "filament price: {}",
                    filament.material.unwrap_or("unknown material")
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
    let weight = estimate
        .filament_g
        .filter(|g| g.is_finite() && (0.0..=1_000_000.0).contains(g))
        .map(|g| Filament {
            material: None,
            milligrams: (g * 1000.0).round() as u64,
        });
    let filaments: Vec<_> = weight.into_iter().collect();
    let mut cost = calculate(estimate.seconds, Some(&filaments), prices, machine)?;
    cost.notes.push("Separate material weights are not supported yet by this estimate. Configure filament_per_kg for the total weight.".into());
    Ok(cost)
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
                    material: Some("PETG"),
                    milligrams: 100_000,
                },
                Filament {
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
        for key in ["filament_per_kg", "power_per_kwh", "failed_share"] {
            if let Some(value) = cost.get(key) {
                check(key, value, key == "failed_share")?;
            }
        }
        if let Some(materials) = cost.get("materials").and_then(toml::Value::as_table) {
            if materials.len() > 64 {
                return Err("Too many cost materials. Use at most 64 materials.".into());
            }
            for (key, value) in materials {
                check(key, value, false)?;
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

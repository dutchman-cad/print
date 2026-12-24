//! Which of Klipper's settings must be the same on two printers for the same G-code to do the
//! same. All of them count unless they are named here, so a section that Print has never seen
//! keeps two printers apart instead of passing unnoticed.

use std::collections::BTreeMap;

use serde_json::{Map, Value};

/// Sections that only measure, or that hold how one machine is wired or was calibrated.
const SECTIONS: [&str; 24] = [
    "adc_scaled",
    "adc_temperature",
    "adxl345",
    "angle",
    "axis_twist_compensation",
    "bed_screws",
    "bed_tilt",
    "board_pins",
    "delta_calibrate",
    "duplicate_pin_override",
    "heater_bed",
    "input_shaper",
    "lis2dw",
    "lis3dh",
    "mcu",
    "mpu9250",
    "resonance_tester",
    "screws_tilt_adjust",
    "temperature_sensor",
    "thermistor",
    "verify_heater",
    "virtual_sdcard",
    "save_variables",
    "skew_correction",
];

/// Settings of any section for wiring, temperatures, and calibration.
const NAMES: [&str; 33] = [
    "address",
    "angle",
    "arm_length",
    "baud",
    "canbus_interface",
    "canbus_uuid",
    "control",
    "delta_radius",
    "driver_sg4_thrs",
    "driver_sgt",
    "driver_sgthrs",
    "i2c_address",
    "i2c_bus",
    "i2c_mcu",
    "i2c_speed",
    "inline_resistor",
    "max_temp",
    "min_extrude_temp",
    "min_temp",
    "pin",
    "pressure_advance",
    "pressure_advance_smooth_time",
    "pullup_resistor",
    "sensor_mcu",
    "sensor_type",
    "serial",
    "smooth_time",
    "spi_bus",
    "spi_speed",
    "uart_address",
    "x_offset",
    "y_offset",
    "z_offset",
];

fn counts(section: &str, name: &str) -> bool {
    let kind = section.split_whitespace().next().unwrap_or_default();
    if NAMES.contains(&name) || name.ends_with("_pin") || name.starts_with("pid_") {
        return false;
    }
    match name {
        // Steps per millimetre of filament, measured on each extruder.
        "rotation_distance" => !kind.starts_with("extruder"),
        // Where the switch sits. The other axes print somewhere else with another value.
        "position_endstop" => {
            !matches!(kind, "stepper_z" | "stepper_a" | "stepper_b" | "stepper_c")
        }
        _ => true,
    }
}

/// The settings that count, by the name a person finds them by. A section without any is there
/// or not, and that counts too.
pub(crate) fn that_count(settings: &Map<String, Value>) -> BTreeMap<String, Value> {
    let mut found = BTreeMap::new();
    for (section, values) in settings {
        let mut words = section.split_whitespace();
        let kind = words.next().unwrap_or_default();
        // `bed_mesh NAME` is a measured mesh, and `bed_mesh` how it is used.
        if SECTIONS.contains(&kind) || (kind == "bed_mesh" && words.next().is_some()) {
            continue;
        }
        let Some(values) = values.as_object() else {
            found.insert(format!("Klipper [{section}]"), values.clone());
            continue;
        };
        found.insert(format!("Klipper section [{section}]"), Value::Bool(true));
        for (name, value) in values.iter().filter(|(name, _)| counts(section, name)) {
            found.insert(format!("Klipper [{section}] {name}"), value.clone());
        }
    }
    found
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use serde_json::json;

    fn printer() -> Value {
        json!({
            "printer": {"kinematics": "corexy", "max_velocity": 300.0, "max_accel": 5000.0},
            "stepper_x": {"position_endstop": 0.0, "position_max": 250.0, "step_pin": "PA1"},
            "stepper_z": {"position_endstop": 0.5, "rotation_distance": 8.0},
            "extruder": {
                "nozzle_diameter": 0.4, "max_extrude_only_distance": 50.0,
                "max_extrude_cross_section": 0.64, "rotation_distance": 22.6,
                "pressure_advance": 0.04, "pid_kp": 20.0, "max_temp": 300.0
            },
            "bed_mesh": {"fade_end": 10.0},
            "bed_mesh default": {"points": [[0.1]]},
            "mcu": {"serial": "/dev/a"},
            "exclude_object": {},
            "probe": {"z_offset": 1.2, "speed": 5.0}
        })
    }

    fn same(change: impl FnOnce(&mut Value)) -> bool {
        let (one, mut two) = (printer(), printer());
        change(&mut two);
        that_count(one.as_object().unwrap()) == that_count(two.as_object().unwrap())
    }

    #[test]
    fn calibration_ports_and_temperatures_do_not_keep_printers_apart() {
        assert!(same(|p| {
            p["stepper_x"]["step_pin"] = json!("PB2");
            p["stepper_z"]["position_endstop"] = json!(0.7);
            p["extruder"]["rotation_distance"] = json!(22.9);
            p["extruder"]["pressure_advance"] = json!(0.05);
            p["extruder"]["pid_kp"] = json!(21.0);
            p["extruder"]["max_temp"] = json!(280.0);
            p["bed_mesh default"]["points"] = json!([[0.3]]);
            p["bed_mesh other"] = json!({"points": [[0.3]]});
            p["mcu"]["serial"] = json!("/dev/b");
            p["probe"]["z_offset"] = json!(1.4);
            p["input_shaper"] = json!({"shaper_freq_x": 50.0});
            p["temperature_sensor chamber"] = json!({"sensor_type": "x"});
        }));
    }

    #[test]
    fn everything_else_does_and_so_does_a_section_print_has_never_seen() {
        for (section, name, value) in [
            ("printer", "max_accel", json!(4000.0)),
            ("stepper_x", "position_endstop", json!(5.0)),
            ("stepper_z", "rotation_distance", json!(4.0)),
            ("extruder", "nozzle_diameter", json!(0.6)),
            ("extruder", "max_extrude_only_distance", json!(100.0)),
            ("extruder", "max_extrude_cross_section", json!(5.0)),
            ("bed_mesh", "fade_end", json!(0.0)),
            ("probe", "speed", json!(10.0)),
        ] {
            assert!(!same(|p| p[section][name] = value), "{section} {name}");
        }
        for section in [
            "homing_override",
            "safe_z_home",
            "firmware_retraction",
            "gcode_macro PRINT_START",
            "delayed_gcode later",
            "something_new",
        ] {
            assert!(!same(|p| p[section] = json!({"gcode": "G28"})), "{section}");
            assert!(!same(|p| p[section] = json!({})), "{section}");
        }
        assert!(!same(|p| {
            p.as_object_mut().unwrap().remove("exclude_object");
        }));
    }
}

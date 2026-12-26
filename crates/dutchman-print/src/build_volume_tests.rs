#![allow(clippy::unwrap_used)]
use super::*;

const FITS: &str = " Its extruding moves fit this printer's build volume of 200 x 200 x 100 mm. Travel moves and the printer's own macros were not compared.";
/// Homed, absolute, relative extrusion, and above the height at which purge lines are allowed.
const START: &str = "G28\nG21\nG90\nM83\nG1 X10 Y10 Z5 F3000\n";

fn printer(size: &[f64], origin: Option<&[f64]>) -> Printer {
    Printer {
        id: "p".into(),
        build_volume: Some(size.into()),
        build_volume_origin: origin.map(<[f64]>::to_vec),
        ..Default::default()
    }
}

fn read(printer: &Printer, text: &str) -> Result<String, String> {
    let mut track = Track::new(printer).unwrap().unwrap();
    for (line, number) in text.lines().zip(1..) {
        track.line(line.as_bytes(), number, false)?;
    }
    Ok(track.sentence())
}

/// What is said about these lines after `START`, for 200 x 200 x 100 mm.
fn after(lines: &str) -> Result<String, String> {
    read(
        &printer(&[200.0, 200.0, 100.0], None),
        &format!("{START}{lines}"),
    )
}

fn fits(lines: &str) {
    assert_eq!(after(lines).as_deref(), Ok(FITS), "{lines}");
}

/// Refused on this line after `START`, for this axis and position.
fn refused(lines: &str, line: usize, place: &str, limit: &str) {
    let error = after(lines).unwrap_err();
    let begin = format!(
        "Line {} of the G-code extrudes at {place} mm, but this printer's build volume {limit} mm, so",
        line + START.lines().count()
    );
    assert!(error.starts_with(&begin), "{lines}: {error}");
}

/// Neither refused nor said to fit.
fn uncertain(lines: &str, line: usize, why: &str) {
    let expected = format!(
        " The file could not be compared with this printer's build volume: line {} {why}.",
        line + START.lines().count()
    );
    assert_eq!(after(lines), Ok(expected), "{lines}");
}

#[test]
fn a_refusal_names_line_axis_position_limit_and_the_way_out() {
    let error = after("G1 X250.5 E1\n").unwrap_err();
    assert_eq!(error, "Line 6 of the G-code extrudes at X 250.5 mm, but this printer's build volume ends at X 200 mm, so the file was not prepared. Slice it with a profile for this printer. If the printer can print there, correct build_volume or build_volume_origin for printer p in the configuration file, restart Print, and add the file again.");
    refused("G1 Y-20 E1\n", 1, "Y -20", "starts at Y 0");
    refused("G1 Z100.6\nG1 X20 E1\n", 2, "Z 100.6", "ends at Z 100");
    refused("G1 Z-0.6\nG1 X20 E1\n", 2, "Z -0.6", "starts at Z 0");
}

#[test]
fn only_extruding_moves_count() {
    fits("G1 X20 E1\nG1 X400 Y-30\nG0 X10 Y10\nG1 X30 E1\n");
    fits("G1 X20 E1\nG1 X400 E-2\nG1 X10\nG1 X30 E1\n");
    // Priming over a waste chute, and the way back.
    fits("G1 X-48 Y5\nG1 E40 F200\nG1 X-48 E5\nG1 X10\nG1 X20 E1\n");
    // An extruding move that starts outside extrudes there.
    refused("G1 X-48\nG1 X20 E1\n", 2, "X -48", "starts at X 0");
    let none = after("G1 X400\nG1 E5\n").unwrap();
    assert!(
        none.ends_with("Print sees no extruding moves in it."),
        "{none}"
    );
}

#[test]
fn moves_with_some_axes_keep_the_others() {
    refused("G1 X400\nG1 Y20\nG1 Y30 E1\n", 3, "X 400", "ends at X 200");
    fits("G1 X20 E1\nG1 Y30 E1\nG1 Z6 E0.1\n");
}

#[test]
fn a_purge_line_may_pass_the_edge_only_near_the_bed() {
    let near = after("G1 X0 Y-3 Z0.2\nG1 X60 E9\nG1 X100 E12.5\nG1 Y10\nG1 X20 E1\n").unwrap();
    assert!(near.contains("up to 10 mm past its edge"), "{near}");
    assert!(near.contains("fit this printer's build volume"), "{near}");
    refused("G1 X0 Y-11 Z0.2\nG1 X60 E9\n", 2, "Y -11", "starts at Y 0");
    refused("G1 Y-3 Z1.2\nG1 X60 E9\n", 2, "Y -3", "starts at Y 0");
    // Rounding and line widths.
    fits("G1 X200.4 E1\nG1 Z100.4 E1\n");
}

#[test]
fn relative_moves_add_up() {
    refused(
        "G91\nG1 X100\nG1 X100 E1\nG90\n",
        3,
        "X 210",
        "ends at X 200",
    );
    fits("G91\nG1 X100 E1\nG1 X-100 E1\nG90\nG1 X150 E1\n");
}

#[test]
fn absolute_and_relative_extrusion_are_told_apart() {
    // The number falls: relative extrudes, absolute retracts.
    refused("M83\nG1 E5\nG1 X400 E3\n", 3, "X 400", "ends at X 200");
    fits("M82\nG92 E0\nG1 X20 E5\nG1 X400 E3\nG1 X10\nG1 X20 E6\n");
    refused(
        "M82\nG92 E0\nG1 X20 E5\nG1 X400 E5.1\n",
        4,
        "X 400",
        "ends at X 200",
    );
    // After `G92 E0` a small number extrudes again.
    refused(
        "M82\nG92 E9\nG92 E0\nG1 X400 E1\n",
        4,
        "X 400",
        "ends at X 200",
    );
    // Some firmware makes E absolute with G90, and some does not.
    uncertain("G92 E5\nM83\nG90\nG92 E5\nG1 X400 E3\n", 5, UNSURE);
    refused(
        "M83\nG90\nG92 E5\nG1 X400 E6\n",
        4,
        "X 400",
        "ends at X 200",
    );
    // Inside the volume it does not matter which.
    fits("M83\nG90\nG1 X20 E3\nG1 X30 E2\n");
}

#[test]
fn renamed_positions_are_followed() {
    // At X 10, called 100: X 250 is at 160.
    fits("G92 X100\nG1 X250 E1\n");
    refused("G92 X0\nG1 X195 E1\n", 2, "X 205", "ends at X 200");
    refused("G92 Z0\nG1 Z98 E1\n", 2, "Z 103", "ends at Z 100");
    refused("G92 Y0\nG1 Y195 E1\n", 2, "Y 205", "ends at Y 200");
    // The place after homing is the printer's to know.
    uncertain("G28 X\nG92 X0\nG1 X400 E1\n", 3, UNKNOWN);
    // Homing starts over.
    fits("G92 X100\nG28 X\nG1 X20\nG1 X30 E1\n");
    uncertain("G92.1\nG1 X400 E1\n", 1, COORDINATES);
    uncertain("G92\nG1 X400 E1\n", 1, UNREAD);
}

#[test]
fn inches_are_converted() {
    refused("G20\nG1 X8 E1\n", 2, "X 203.2", "ends at X 200");
    fits("G20\nG1 X7 E1\nG21\nG1 X150 E1\n");
    // An arc's center and radius too: a circle of 15.24 mm radius from Y 190.
    refused(
        "G1 X10 Y190\nG20\nG2 I0.6 J0 E1\n",
        3,
        "Y 205.24",
        "ends at Y 200",
    );
}

#[test]
fn homing_forgets_only_the_homed_axes() {
    uncertain("G28\nG1 X20 E1\n", 2, UNKNOWN);
    fits("G28 Z\nG1 Z1\nG1 X20 E1\n");
    fits("G28 W\nG1 X5 Y5 Z1\nG1 X20 E1\n");
    uncertain("G28 X Y\nG1 X20 E1\n", 2, UNKNOWN);
}

#[test]
fn the_box_of_an_arc() {
    let arc = |clockwise, i: f64, j: f64, turns| Arc {
        clockwise,
        center: (Some(i), Some(j)),
        radius: None,
        turns,
    };
    let radius = |clockwise, radius| Arc {
        clockwise,
        center: (None, None),
        radius: Some(radius),
        turns: false,
    };
    let near = |found: Result<(Range, Range), Unread>, want: [f64; 4]| {
        let Ok((x, y)) = found else {
            panic!("no box for {want:?}");
        };
        for (found, want) in [x.0, x.1, y.0, y.1].into_iter().zip(want) {
            assert!((found - want).abs() < 1e-6, "{x:?} {y:?}, not {want}");
        }
    };
    let (east, north) = ((10.0, 0.0), (0.0, 10.0));
    // The quarter from east to north, and the other three.
    let quarter = [0.0, 10.0, 0.0, 10.0];
    let rest = [-10.0, 10.0, -10.0, 10.0];
    near(arc(false, -10.0, 0.0, false).covers(east, north), quarter);
    near(arc(true, -10.0, 0.0, false).covers(east, north), rest);
    near(arc(true, 0.0, -10.0, false).covers(north, east), quarter);
    near(radius(false, 10.0).covers(east, north), quarter);
    near(radius(true, 10.0).covers(north, east), quarter);
    near(radius(true, -10.0).covers(east, north), rest);
    // A full circle, and a quarter after a full turn.
    near(arc(false, -10.0, 0.0, false).covers(east, east), rest);
    near(arc(false, -10.0, 0.0, true).covers(east, north), rest);
    // Half circles.
    let west = (-10.0, 0.0);
    near(
        arc(false, -10.0, 0.0, false).covers(east, west),
        [-10.0, 10.0, 0.0, 10.0],
    );
    near(
        arc(true, -10.0, 0.0, false).covers(east, west),
        [-10.0, 10.0, -10.0, 0.0],
    );
    assert!(radius(true, 3.0).covers(east, west).is_err());
    assert!(radius(true, 3.0).covers(east, east).is_err());
    assert!(arc(true, 0.0, 0.0, false).covers(east, east).is_err());
}

#[test]
fn arcs_are_refused_by_their_bulge_and_not_by_their_circle() {
    refused(
        "G1 X195 Y50\nG3 X195 Y70 I0 J10 E1\n",
        2,
        "X 205",
        "ends at X 200",
    );
    // The same ends the other way around stay inside, though the circle does not.
    fits("G1 X195 Y50\nG2 X195 Y70 I0 J10 E1\n");
    refused(
        "G1 X195 Y50\nG3 X195 Y70 R10 E1\n",
        2,
        "X 205",
        "ends at X 200",
    );
    refused("G1 X10 Y195\nG2 I10 E1\n", 2, "Y 205", "ends at Y 200");
    // Without extruding it is travel.
    fits("G1 X195 Y50\nG3 X195 Y70 I0 J10\nG1 X100 Y100\nG1 X90 E1\n");
    uncertain("G2 X20 E1\n", 1, UNREAD);
    uncertain("G18\nG2 X20 I5 E1\n", 1, COORDINATES);
}

#[test]
fn macros_and_tool_changes_are_not_guessed() {
    // The next full position is certain again.
    refused(
        "START_PRINT BED=60\nG1 X20 Y20 Z5\nG1 X400 E1\nG1 X20 E1\nG1 X400 E1\n",
        3,
        "X 400",
        "ends at X 200",
    );
    for command in ["PARK_HEAD", "T1", "M600", "G29", "M98 P\"wipe.g\""] {
        fits(&format!("G1 X20 E1\n{command}\nG1 X30 Y30 Z5\nG1 X40 E1\n"));
        uncertain(
            &format!("G1 X400 Y20\n{command}\nM83\nG1 Y30 E1\n"),
            4,
            UNSURE,
        );
    }
    // These are known to move nothing.
    refused(
        "G1 X400\nSET_PRESSURE_ADVANCE ADVANCE=0.04\nEXCLUDE_OBJECT_START NAME=a\nM117 G1 X5\nG1 Y30 E1\n",
        5,
        "X 400",
        "ends at X 200",
    );
    // A later move that is certain is still refused.
    refused(
        "G1 Z120\nLAYER\nG1 X20 E1\nG1 Z121\nG1 X30 E1\n",
        5,
        "Z 121",
        "ends at Z 100",
    );
}

#[test]
fn unknown_coordinates_are_said_and_never_refused() {
    for command in [
        "G54",
        "G10 L2 P1 X100",
        "G10 P0 X5",
        "G53 G1 X5",
        "G52 X5",
        "G68 R45",
        "G19",
        "G90.1",
        "G5 X1 Y1 I1 J1 P1 Q1 E1",
        "M206 X5",
        "M92 X80",
        "G91 G1 X5",
        "M83 G1 X5 E1",
        "SET_GCODE_OFFSET X=5",
        "set_kinematic_position x=1",
        "RESTORE_GCODE_STATE NAME=a",
    ] {
        uncertain(&format!("{command}\nG1 X400 E1\n"), 1, COORDINATES);
    }
    for command in [
        "G1 X{move.x} E1",
        "G1 X1:2 E1",
        "G1 X10 X20 E1",
        "G1 X Y10 E1",
        "G1 X1.2.3 E1",
        "G1 X- E1",
        "G1 X99999999999 E1",
        "G1 X10 G1 Y400 E1",
        "G 1 X10",
        "X400 E1",
        "G1 X10 (a comment without its end",
        "(a comment without its end",
    ] {
        uncertain(&format!("{command}\nG1 X400 E1\n"), 1, UNREAD);
    }
    // These change nothing about where the nozzle is.
    fits("G10\nG11\nG10 P0 S210 R140\nM92 E400\nG17\nG4 P5\nM204 S500\nG1 X20 E1\n");
}

#[test]
fn a_cut_command_line_is_not_guessed() {
    let mut track = Track::new(&printer(&[200.0, 200.0, 100.0], None))
        .unwrap()
        .unwrap();
    track.line(b"; a comment", 1, true).unwrap();
    assert_eq!(track.doubt, None);
    // The outline of a round part, which moves nothing.
    let outline = b"EXCLUDE_OBJECT_DEFINE NAME=a POLYGON=[[1,2],";
    track.line(outline, 1, true).unwrap();
    assert_eq!(track.doubt, None);
    track.line(b"G1 X10", 2, true).unwrap();
    assert_eq!(track.doubt, Some((2, UNREAD)));
}

#[test]
fn numbers_and_layouts_that_printers_read() {
    for line in [
        "G1X20.5Y+30E.5",
        "g01 x 20 y30 e1",
        "N12 G1 X20 E1*45",
        "(a) G1 X20 (X400) E1 ; X400",
        "G1 X020.000000000001 E1",
    ] {
        fits(&format!("{line}\n"));
    }
    refused("G1 X10 Y-.5E1\nG1Y-20.5E1\n", 2, "Y -20.5", "starts at Y 0");
}

#[test]
fn modes_that_a_duet_brings_back_are_not_guessed() {
    // A Duet is absolute again after M121, and other firmware still relative.
    uncertain(
        "M120\nG91\nG1 Z5\nM121\nG1 X100 Y100 E1\nG1 X150 Y150 E1\n",
        4,
        COORDINATES,
    );
    uncertain("M120\nM120\nM82\nM121\nG1 X400 E1\n", 4, COORDINATES);
    // Nothing to bring back, or nothing that changed.
    fits("M121\nM120\nG91\nG1 Z5\nG90\nM83\nM121\nG1 X100 E1\n");
    let many = format!("{}G1 X400 E1\n", "M120\n".repeat(SAVED + 1));
    uncertain(&many, SAVED + 1, COORDINATES);
}

#[test]
fn lines_that_run_more_than_once_or_not_at_all_are_not_guessed() {
    for command in [
        "while iterations < 10",
        "while(iterations < 10)",
        "if {move.axes[0].homed}",
        "else",
        "M808 L10",
    ] {
        uncertain(&format!("G91\n{command}\n  G1 X50 E1\n"), 2, BRANCHES);
    }
    fits("var width = 5\nset var.width = 6\necho \"start\"\nG1 X20 E1\n");
}

#[test]
fn a_second_print_head_is_not_followed() {
    for command in ["SET_DUAL_CARRIAGE CARRIAGE=1 MODE=COPY", "M605 S2 X100"] {
        uncertain(&format!("{command}\nG1 X400 E1\n"), 1, SECOND_HEAD);
    }
}

#[test]
fn a_nozzle_below_the_bed_is_refused() {
    fits("G1 Z-0.1\nG1 X20 E1\n");
    refused("G1 Z-0.2\nG1 X20 E1\n", 2, "Z -0.2", "starts at Z 0");
}

#[test]
fn a_centered_origin_moves_the_limits() {
    let delta = printer(&[250.0, 250.0, 300.0], Some(&[-125.0, -125.0]));
    let text = |x: &str| format!("G28\nG90\nM83\nG1 X{x} Y-120 Z5\nG1 Y120 E1\n");
    let note = read(&delta, &text("-124")).unwrap();
    assert!(
        note.contains("250 x 250 x 300 mm from X -125, Y -125."),
        "{note}"
    );
    let error = read(&delta, &text("126")).unwrap_err();
    assert!(error.contains("ends at X 125 mm"), "{error}");
    // A corner of the box, which a round bed does not have.
    assert!(note.contains("on a round bed"), "{note}");
}

#[test]
fn settings_that_make_no_volume_are_refused() {
    let refusal = |printer: &Printer| Volume::of(printer).unwrap_err();
    for size in [
        &[][..],
        &[1.0, 2.0],
        &[1.0, 2.0, 3.0, 4.0],
        &[0.0, 1.0, 1.0],
        &[1.0, -1.0, 1.0],
        &[1.0, 1.0, f64::NAN],
        &[1.0, 1.0, f64::INFINITY],
        &[1.0, 1.0, 10_000.5],
    ] {
        let error = refusal(&printer(size, None));
        assert!(error.contains("three numbers in build_volume:"), "{error}");
    }
    for origin in [&[][..], &[0.0], &[0.0, f64::NAN], &[-20_000.0, 0.0]] {
        let error = refusal(&printer(&[1.0; 3], Some(origin)));
        assert!(error.contains("two numbers in build_volume_origin"));
    }
    let mut lone = printer(&[1.0; 3], Some(&[0.0, 0.0]));
    lone.build_volume = None;
    assert!(refusal(&lone).contains("without build_volume"));
    assert_eq!(Volume::of(&Printer::default()), Ok(None));
}

#[test]
fn a_whole_start_as_slicers_write_it_is_accepted() {
    // An invented file with the usual parts: heat, home, level, purge outside the bed, print.
    let text = "M201 X1000\nM140 S60\nG90\nM83\nG28 W\nG80\nG1 Y-3 F1000\nG92 E0\nG1 X60 Z0.2 E9\nG1 X100 E12.5\nG92 E0\nM221 S95\nG21\nG90\nM83\nM107\nG1 E-0.8\nG1 Z.6\nG1 X90 Y90\nG1 Z.2\nG1 E.8\nG1 X110 E1.2\nG2 X110 Y110 I0 J10 E.7\nG1 E-.8\nG1 X-4 Y210 F1000\nM84\n";
    let mini = printer(&[180.0, 180.0, 180.0], None);
    let note = read(&mini, text).unwrap();
    assert!(note.starts_with(" Its extruding moves fit"), "{note}");
}

#[test]
fn arguments_that_are_not_numbers_end_and_change_nothing() {
    for line in [
        "M1002 judge_flag g29_before_print_flag",
        "M1002 gcode_claim_action : 14",
        "M104 S{temperature}",
        "M862.3 P \"MINI G1\"",
        "M92 {x}",
        "G4 P{wait}",
        "M400 ; G91 G1 X5",
    ] {
        fits(&format!("{line}\nG1 X20 E1\n"));
    }
    uncertain("G28 {x}\nG1 X400 E1\n", 1, UNREAD);
    uncertain("G92 \"\nG1 X400 E1\n", 1, UNREAD);
    uncertain("G10 P{tool} X5\nG1 X400 E1\n", 1, COORDINATES);
}

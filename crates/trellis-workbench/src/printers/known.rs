//! The commands a print file may have, and those it never may.
//!
//! [`takes`] has what slicers write for a Klipper printer, each with its arguments and the values
//! they may have: a known command with a wild value can do harm too, such as an acceleration that
//! makes a printer lose its place. [`NEVER`] is a second net: it also stops a macro of the printer
//! that has such a name.
//!
//! ## Research notes (AGENTS.md Rule #5)
//! * **Klipper** documentation (GPL-3.0), *G-Codes*: what each command does.

/// What a value may be.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Value {
    /// A plain number from one to the other.
    Number(f64, f64),
    /// Nothing, or 0: only the name counts.
    Flag,
    /// A name.
    Word,
    /// Coordinates.
    Points,
}

/// How a command takes its arguments.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Takes {
    /// `X10 Y20`
    Letters(&'static [(&'static str, Value)]),
    /// `NAME=value`
    Pairs(&'static [(&'static str, Value)]),
}

const FAR: Value = Value::Number(-2000.0, 2000.0);
const FEED: Value = Value::Number(0.0, 100_000.0);
const HOT: Value = Value::Number(0.0, 1000.0);
const ACCELERATION: Value = Value::Number(1.0, 50_000.0);

/// What the known command `name` takes; `None` if it is not a known one.
#[must_use]
pub fn takes(name: &str) -> Option<Takes> {
    use Takes::{Letters, Pairs};
    use Value::{Flag, Number, Points, Word};
    Some(match name {
        "G0" | "G1" => Letters(&[("X", FAR), ("Y", FAR), ("Z", FAR), ("E", FAR), ("F", FEED)]),
        "G2" | "G3" => Letters(&[
            ("X", FAR),
            ("Y", FAR),
            ("Z", FAR),
            ("E", FAR),
            ("F", FEED),
            ("I", FAR),
            ("J", FAR),
        ]),
        "G4" => Letters(&[("P", Number(0.0, 600_000.0)), ("S", Number(0.0, 600.0))]),
        "G28" => Letters(&[("X", Flag), ("Y", Flag), ("Z", Flag)]),
        // Only the plastic: with X, Y or Z the printer would take a wrong place for the right one.
        "G92" => Letters(&[("E", FAR)]),
        "G10" | "G11" | "G17" | "G21" | "G90" | "G91" | "M18" | "M82" | "M83" | "M84" | "M105"
        | "M107" | "M114" | "M115" | "M400" | "T0" | "PAUSE" | "BED_MESH_CLEAR"
        | "QUAD_GANTRY_LEVEL" | "Z_TILT_ADJUST" | "TURN_OFF_HEATERS" => Letters(&[]),
        "M73" => Letters(&[("P", Number(0.0, 100.0)), ("R", FEED)]),
        // The limits for temperatures are checked apart.
        "M104" | "M109" => Letters(&[("S", HOT), ("T", Number(0.0, 0.0))]),
        "M140" | "M190" => Letters(&[("S", HOT)]),
        "M106" => Letters(&[("S", Number(0.0, 255.0))]),
        "M204" => Letters(&[
            ("S", ACCELERATION),
            ("P", ACCELERATION),
            ("T", ACCELERATION),
        ]),
        "M220" => Letters(&[("S", Number(10.0, 200.0))]),
        "M221" => Letters(&[("S", Number(50.0, 150.0))]),
        "EXCLUDE_OBJECT_DEFINE" => {
            Pairs(&[("NAME", Word), ("CENTER", Points), ("POLYGON", Points)])
        }
        "EXCLUDE_OBJECT_START" | "EXCLUDE_OBJECT_END" | "SAVE_GCODE_STATE" => {
            Pairs(&[("NAME", Word)])
        }
        "RESTORE_GCODE_STATE" => Pairs(&[
            ("NAME", Word),
            ("MOVE", Number(0.0, 1.0)),
            ("MOVE_SPEED", Number(1.0, 500.0)),
        ]),
        "SET_PRESSURE_ADVANCE" => Pairs(&[
            ("ADVANCE", Number(0.0, 2.0)),
            ("SMOOTH_TIME", Number(0.0, 0.2)),
            ("EXTRUDER", Word),
        ]),
        "SET_VELOCITY_LIMIT" => Pairs(&[
            ("VELOCITY", Number(1.0, 1000.0)),
            ("ACCEL", ACCELERATION),
            ("ACCEL_TO_DECEL", ACCELERATION),
            ("MINIMUM_CRUISE_RATIO", Number(0.0, 0.99)),
            ("SQUARE_CORNER_VELOCITY", Number(0.0, 50.0)),
        ]),
        "SET_PRINT_STATS_INFO" => Pairs(&[("TOTAL_LAYER", FEED), ("CURRENT_LAYER", FEED)]),
        "SET_FAN_SPEED" => Pairs(&[("FAN", Word), ("SPEED", Number(0.0, 1.0))]),
        "SET_HEATER_TEMPERATURE" => Pairs(&[("HEATER", Word), ("TARGET", HOT)]),
        "BED_MESH_CALIBRATE" => Pairs(&[
            ("ADAPTIVE", Number(0.0, 1.0)),
            ("ADAPTIVE_MARGIN", Number(0.0, 100.0)),
            ("MESH_MIN", Points),
            ("MESH_MAX", Points),
        ]),
        "SKEW_PROFILE" => Pairs(&[("LOAD", Word)]),
        "SET_SKEW" => Pairs(&[("CLEAR", Number(1.0, 1.0))]),
        _ => return None,
    })
}

/// Whether the known command `name` leaves the nozzle at the height it has.
#[must_use]
pub fn keeps_height(name: &str) -> bool {
    takes(name).is_some()
        && !matches!(
            name,
            "G28"
                | "RESTORE_GCODE_STATE"
                | "PAUSE"
                | "T0"
                | "QUAD_GANTRY_LEVEL"
                | "Z_TILT_ADJUST"
                | "BED_MESH_CALIBRATE"
        )
}

/// Commands that never are in a file the AI may store or print.
pub const NEVER: &[&str] = &[
    // Programs, files, settings, and what the web page shows
    "RUN_SHELL_COMMAND",
    "SAVE_CONFIG",
    "SAVE_VARIABLE",
    "SET_GCODE_VARIABLE",
    "UPDATE_DELAYED_GCODE",
    "RESTART",
    "FIRMWARE_RESTART",
    "HOST_RESTART",
    "SDCARD_PRINT_FILE",
    "SDCARD_RESET_FILE",
    "RESPOND",
    "M118",
    "M20",
    "M21",
    "M23",
    "M24",
    "M25",
    "M26",
    "M27",
    "M28",
    "M29",
    "M30",
    "M32",
    "M112",
    "M500",
    "M501",
    "M502",
    "M997",
    "M999",
    "RESUME",
    "CANCEL_PRINT",
    "CLEAR_PAUSE",
    "UPDATE_MOONRAKER",
    "HELP",
    // Pins, sensors and other parts
    "SET_PIN",
    "SET_SERVO",
    "SET_LED",
    "SET_LED_TEMPLATE",
    "SET_DISPLAY_GROUP",
    "SET_DISPLAY_TEXT",
    "SET_FILAMENT_SENSOR",
    "QUERY_FILAMENT_SENSOR",
    "SET_TEMPERATURE_FAN_TARGET",
    "SET_DIGIPOT",
    "SET_DAC",
    "SET_IDLE_TIMEOUT",
    "PALETTE_CONNECT",
    // Movement without the usual checks, offsets, and motors
    "FORCE_MOVE",
    "STEPPER_BUZZ",
    "MANUAL_STEPPER",
    "SET_KINEMATIC_POSITION",
    "SET_STEPPER_ENABLE",
    "SET_TMC_CURRENT",
    "SET_TMC_FIELD",
    "INIT_TMC",
    "DUMP_TMC",
    "SET_GCODE_OFFSET",
    "SET_EXTRUDER_ROTATION_DISTANCE",
    "SET_EXTRUDER_STEP_DISTANCE",
    "SYNC_EXTRUDER_MOTION",
    "SET_STEPPER_PHASE",
    "SET_DUAL_CARRIAGE",
    "ACTIVATE_EXTRUDER",
    "SET_INPUT_SHAPER",
    "SET_RETRACTION",
    "SET_Z_THERMAL_ADJUST",
    "SET_BED_MESH",
    "BED_MESH_OFFSET",
    "BED_MESH_PROFILE",
    "BED_MESH_OUTPUT",
    "BED_MESH_MAP",
    "M206",
    "M211",
    "M851",
    "M906",
    // Probing and calibration
    "PROBE",
    "PROBE_ACCURACY",
    "PROBE_CALIBRATE",
    "QUERY_PROBE",
    "QUERY_ENDSTOPS",
    "MANUAL_PROBE",
    "ACCEPT",
    "ABORT",
    "TESTZ",
    "Z_OFFSET_APPLY_PROBE",
    "Z_OFFSET_APPLY_ENDSTOP",
    "Z_ENDSTOP_CALIBRATE",
    "BED_SCREWS_ADJUST",
    "ADJUSTED",
    "SCREWS_TILT_CALCULATE",
    "BED_TILT_CALIBRATE",
    "DELTA_CALIBRATE",
    "DELTA_ANALYZE",
    "AXIS_TWIST_COMPENSATION_CALIBRATE",
    "ENDSTOP_PHASE_CALIBRATE",
    "CALC_MEASURED_SKEW",
    "TUNING_TOWER",
    "TEST_RESONANCES",
    "MEASURE_AXES_NOISE",
    "SHAPER_CALIBRATE",
    "ACCELEROMETER_MEASURE",
    "ACCELEROMETER_QUERY",
    "ACCELEROMETER_DEBUG_READ",
    "ACCELEROMETER_DEBUG_WRITE",
    "ANGLE_CALIBRATE",
    "PID_CALIBRATE",
    "MPC_CALIBRATE",
    "SET_HEATER_PID",
    "BLTOUCH_DEBUG",
    "BLTOUCH_STORE",
    "GET_POSITION",
    "G5",
    "G20",
    "M301",
    "M302",
    "M303",
    "M304",
];

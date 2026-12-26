//! The printer tools: a closed list. None takes an address, a key, G-code or a macro.

use serde::Deserialize;
use serde_json::{Value, json};

use super::Printers;

/// Tools that only look.
pub const LOOKING: &[&str] = &[
    "printer_list",
    "printer_status",
    "printer_files",
    "printer_file_info",
    "printer_history",
];

/// The one tool that can act without a card: once for each printer and question.
pub const STOP: &str = "printer_emergency_stop";

/// Tools that need a card, every time.
pub const ACTING: &[&str] = &[
    "printer_upload",
    "printer_print",
    "printer_pause",
    "printer_resume",
    "printer_cancel",
    "printer_heat",
    "printer_move",
    "printer_home",
    "printer_restart",
];

/// Every printer tool.
pub fn all() -> impl Iterator<Item = &'static str> {
    LOOKING.iter().chain([&STOP]).chain(ACTING).copied()
}

/// The arguments of `name` as a `T`; others than those are refused.
pub(super) fn arguments<T: serde::de::DeserializeOwned>(value: Value) -> Result<T, String> {
    serde_json::from_value(value).map_err(|e| format!("Invalid arguments: {e}"))
}

/// No arguments.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Nothing {}

/// Only the printer.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Which {
    pub printer: String,
}

/// The printer and a file on it.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct WhichFile {
    pub printer: String,
    pub file: String,
}

const fn describe(tool: &str) -> &'static str {
    match tool.as_bytes() {
        b"printer_list" => "The user's 3D printers and the limits that hold for them.",
        b"printer_status" => {
            "How a printer is: what it prints and how far it is, temperatures, position."
        }
        b"printer_files" => "The newest print files on a printer.",
        b"printer_file_info" => "What a printer knows about a print file on it.",
        b"printer_history" => "A printer's last prints and how they ended.",
        b"printer_emergency_stop" => {
            "Stops a printer at once: motors and heaters go off and the print is lost. Only for \
             danger or if the user says so. The first time nobody is asked, and Trellis tells the \
             user; again in the same answer needs their approval. To go on, printer_restart is \
             needed. To end a print normally use printer_cancel."
        }
        b"printer_upload" => {
            "Copies a sliced .gcode file from the project folder to a printer, as \
             trellis/NAME. Prints nothing. The user has to approve it."
        }
        b"printer_print" => {
            "Prints a file that is on the printer. It is read and checked first, which can take a \
             minute. Only commands that slicers write and macros the printer has may be in it. The \
             user has to approve it."
        }
        b"printer_pause" => "Pauses the print. The user has to approve it.",
        b"printer_resume" => "Goes on with a paused print. The user has to approve it.",
        b"printer_cancel" => "Ends the print for good. The user has to approve it.",
        b"printer_heat" => {
            "Sets the temperature of the nozzle or the bed while nothing is printed; 0 turns it \
             off. The user has to approve it."
        }
        b"printer_move" => {
            "Moves the print head by a distance from where it is, while nothing is printed. A \
             negative z brings nozzle and bed closer together. The user has to approve it."
        }
        b"printer_home" => {
            "Moves axes to their ends so that the printer knows where they are. The user has to \
             approve it."
        }
        _ => {
            "Restarts a printer's firmware, for example after an emergency stop. The user has to \
             approve it."
        }
    }
}

impl Printers {
    /// Whether `name` is one of the tools.
    #[must_use]
    pub fn offers(&self, name: &str) -> bool {
        !self.list.is_empty() && all().any(|tool| tool == name)
    }

    /// The tools, as `tools/list` shows them.
    #[must_use]
    pub fn definitions(&self) -> Vec<Value> {
        if self.list.is_empty() {
            return Vec::new();
        }
        let names = self.names();
        let distance = json!({ "type": "number", "description": "Millimetres, in steps of 0.1." });
        let file = json!({ "type": "string", "description": "Its name as printer_files has it." });
        all()
            .map(|tool| {
                let (more, needed) = match tool {
                    "printer_file_info" | "printer_print" => {
                        (json!({ "file": file }), vec!["file"])
                    }
                    "printer_upload" => (
                        json!({ "path": {
                            "type": "string",
                            "description": "Path of the .gcode file inside the project folder."
                        } }),
                        vec!["path"],
                    ),
                    "printer_heat" => (
                        json!({
                            "heater": { "type": "string", "enum": ["nozzle", "bed"] },
                            "celsius": { "type": "integer", "minimum": 0 }
                        }),
                        vec!["heater", "celsius"],
                    ),
                    "printer_move" => (
                        json!({ "x": distance, "y": distance, "z": distance }),
                        Vec::new(),
                    ),
                    "printer_home" => (
                        json!({ "axes": {
                            "type": "array",
                            "items": { "type": "string", "enum": ["x", "y", "z"] },
                            "description": "Leave out for all."
                        } }),
                        Vec::new(),
                    ),
                    _ => (json!({}), Vec::new()),
                };
                define(tool, &names, more, needed)
            })
            .collect()
    }
}

fn define(tool: &str, names: &[&str], mut properties: Value, mut needed: Vec<&str>) -> Value {
    if tool != "printer_list" {
        needed.push("printer");
        if let Some(fields) = properties.as_object_mut() {
            fields.insert(
                "printer".to_owned(),
                json!({ "type": "string", "enum": names }),
            );
        }
    }
    let looks = LOOKING.contains(&tool);
    json!({
        "name": tool,
        "description": describe(tool),
        "inputSchema": {
            "type": "object",
            "properties": properties,
            "required": needed,
            "additionalProperties": false
        },
        "annotations": {
            "readOnlyHint": looks, "destructiveHint": !looks, "openWorldHint": false
        },
    })
}

//! The file tools of a workshop chat: list, read, write and delete inside the project folder.
//!
//! [`crate::confined`] keeps every access inside the folder and [`crate::names`] keeps secrets
//! out. This module joins the two, so no tool reaches a file without both, and says which calls
//! need approval: writing over a file and deleting one.

use std::fmt::Write as _;

use serde::Deserialize;
use serde_json::{Value, json};

use crate::approval::Action;
use crate::confined::{Confined, EntryKind, FolderError, RelPath};
use crate::names::{holds_private_key, instructs_ai, off_limits};
use crate::project::Project;

/// Names of the file tools, always offered.
pub const TOOLS: &[&str] = &["list_files", "read_file", "write_file", "delete_file"];

/// Most entries one listing shows.
const MAX_LISTED: usize = 500;

/// Largest text file read, in bytes.
const MAX_TEXT_FILE: u64 = 8 * 1024 * 1024;

/// Most text one call returns, in bytes.
const MAX_TEXT_SHOWN: usize = 64 * 1024;

/// Largest text file written, in bytes.
const MAX_WRITTEN: usize = 1024 * 1024;

/// Largest design or model file carried to or from `SolidCraft`, in bytes.
pub const MAX_MODEL_FILE: u64 = 64 * 1024 * 1024;

const SECRET: &str = "That name is off limits: hidden files and files that usually hold secrets \
are kept from the AI. The user can handle it themselves.";

const INSTRUCTIONS: &str = "Files that instruct AI tools can be read here but not written.";

/// What a tool call leads to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Step {
    /// It is done; this is for the model.
    Done(String),
    /// It needs the user's approval first.
    Ask(Action),
}

/// The files of one project, as far as the AI may use them.
#[derive(Debug)]
pub struct ProjectFiles {
    folder: Confined,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ListArgs {
    #[serde(default)]
    folder: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ReadArgs {
    path: String,
    #[serde(default)]
    first_line: usize,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct WriteArgs {
    path: String,
    content: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct PathArgs {
    path: String,
}

fn args<T: serde::de::DeserializeOwned>(value: Value) -> Result<T, String> {
    serde_json::from_value(value).map_err(|e| format!("Invalid arguments: {e}"))
}

/// The one `path` argument of a tool that carries a file.
///
/// # Errors
/// A sentence for the model.
pub fn path_argument(arguments: Value) -> Result<String, String> {
    args::<PathArgs>(arguments).map(|args| args.path)
}

/// `text` as a path the AI may name.
fn allowed(text: &str) -> Result<RelPath, String> {
    let path = RelPath::parse(text).map_err(|e| e.to_string())?;
    if path.parts().iter().any(|part| off_limits(part)) {
        return Err(SECRET.to_owned());
    }
    Ok(path)
}

/// `text` as a path the AI may write to.
fn writable(text: &str) -> Result<RelPath, String> {
    let path = allowed(text)?;
    if path.name().is_some_and(instructs_ai) {
        return Err(INSTRUCTIONS.to_owned());
    }
    Ok(path)
}

fn say(error: &FolderError) -> String {
    error.to_string()
}

impl ProjectFiles {
    /// Opens the folder of `project`.
    ///
    /// # Errors
    /// A sentence if it is gone or can no longer be opened without following links.
    pub fn open(project: &Project) -> Result<Self, String> {
        let folder = Confined::open(project.path())
            .map_err(|e| format!("cannot open {}: {e}", project.path().display()))?;
        Ok(Self { folder })
    }

    /// Carries out the file tool `name`, or says what the user has to approve.
    ///
    /// # Errors
    /// A sentence for the model.
    pub fn call(&self, name: &str, arguments: Value) -> Result<Step, String> {
        match name {
            "list_files" => self.list(&args::<ListArgs>(arguments)?).map(Step::Done),
            "read_file" => self.read(&args::<ReadArgs>(arguments)?).map(Step::Done),
            "write_file" => self.write(args(arguments)?),
            "delete_file" => {
                let path = writable(&args::<PathArgs>(arguments)?.path)?;
                let old = self.existing(&path)?;
                old.map(|old| Step::Ask(Action::Delete { path, old }))
                    .ok_or_else(|| say(&FolderError::Missing))
            }
            other => Err(format!("There is no file tool {other}.")),
        }
    }

    fn existing(&self, path: &RelPath) -> Result<Option<crate::confined::FileId>, String> {
        self.folder.identify(path).map_err(|e| say(&e))
    }

    fn list(&self, args: &ListArgs) -> Result<String, String> {
        let path = allowed(&args.folder)?;
        // Hidden names are left out before counting, so read generously.
        let (entries, more) = self
            .folder
            .list(&path, MAX_LISTED.saturating_mul(4))
            .map_err(|e| say(&e))?;
        let total = entries.len();
        let shown: Vec<_> = entries
            .into_iter()
            .filter(|entry| !off_limits(&entry.name))
            .collect();
        let kept_back = total.saturating_sub(shown.len());
        let more = more || shown.len() > MAX_LISTED;
        let files: Vec<Value> = shown
            .into_iter()
            .take(MAX_LISTED)
            .map(|entry| match entry.kind {
                EntryKind::File(bytes) => json!({ "name": entry.name, "bytes": bytes }),
                EntryKind::Folder => json!({ "name": entry.name, "folder": true }),
                EntryKind::Other => json!({ "name": entry.name, "usable": false }),
            })
            .collect();
        Ok(json!({
            "folder": path.to_string(),
            "entries": files,
            "kept_back": kept_back,
            "more": more,
        })
        .to_string())
    }

    fn read(&self, args: &ReadArgs) -> Result<String, String> {
        let path = allowed(&args.path)?;
        let bytes = self
            .folder
            .read(&path, MAX_TEXT_FILE)
            .map_err(|e| say(&e))?;
        if holds_private_key(&bytes) {
            return Err(SECRET.to_owned());
        }
        let text = String::from_utf8(bytes)
            .map_err(|e| format!("Not a text file ({} bytes).", e.as_bytes().len()))?;
        let skipped = args.first_line.saturating_sub(1);
        let mut shown = String::new();
        let mut lines = 0_usize;
        let mut cut = false;
        for line in text.split_inclusive('\n').skip(skipped) {
            if shown.len().saturating_add(line.len()) > MAX_TEXT_SHOWN {
                cut = true;
                if shown.is_empty() {
                    let end = line.floor_char_boundary(MAX_TEXT_SHOWN);
                    shown.push_str(line.get(..end).unwrap_or_default());
                    lines = 1;
                }
                break;
            }
            shown.push_str(line);
            lines = lines.saturating_add(1);
        }
        if cut {
            let next = skipped.saturating_add(lines).saturating_add(1);
            let _ = write!(shown, "\n[cut here; go on with first_line {next}]");
        }
        Ok(shown)
    }

    fn write(&self, args: WriteArgs) -> Result<Step, String> {
        let path = writable(&args.path)?;
        if args.content.len() > MAX_WRITTEN {
            return Err(say(&FolderError::TooLarge(
                u64::try_from(MAX_WRITTEN).unwrap_or(u64::MAX),
            )));
        }
        let bytes = args.content.into_bytes();
        match self.folder.create(&path, &bytes) {
            Ok(()) => Ok(Step::Done(format!(
                "Created {path} ({} bytes).",
                bytes.len()
            ))),
            Err(FolderError::Exists) => self
                .existing(&path)?
                .map(|old| Step::Ask(Action::Overwrite { path, bytes, old }))
                .ok_or_else(|| say(&FolderError::Changed)),
            Err(other) => Err(say(&other)),
        }
    }

    /// Reads a design or model file whole, for `SolidCraft`.
    ///
    /// # Errors
    /// A sentence for the model.
    pub fn model_file(&self, text: &str) -> Result<(RelPath, Vec<u8>), String> {
        let path = allowed(text)?;
        crate::solidcraft::check_opens(&path)?;
        let bytes = self
            .folder
            .read(&path, MAX_MODEL_FILE)
            .map_err(|e| say(&e))?;
        if holds_private_key(&bytes) {
            return Err(SECRET.to_owned());
        }
        Ok((path, bytes))
    }

    /// Where an export may go, and the file that is there now.
    ///
    /// # Errors
    /// A sentence for the model.
    pub fn export_target(
        &self,
        text: &str,
    ) -> Result<(RelPath, Option<crate::confined::FileId>), String> {
        let path = writable(text)?;
        let old = self.existing(&path)?;
        Ok((path, old))
    }

    /// Carries out the part of an approved `action` that touches the project folder.
    ///
    /// # Errors
    /// A sentence for the model; then nothing was changed.
    pub fn carry_out(&self, action: &Action) -> Result<String, String> {
        match action {
            Action::Overwrite { path, bytes, old } => self
                .folder
                .replace(path, bytes, old)
                .map(|()| format!("Replaced {path} ({} bytes).", bytes.len())),
            Action::Delete { path, old } => self
                .folder
                .delete(path, old)
                .map(|()| format!("Deleted {path}.")),
            Action::ExportFromCad { path, bytes, old } => old
                .as_ref()
                .map_or_else(
                    || self.folder.create(path, bytes),
                    |old| self.folder.replace(path, bytes, old),
                )
                .map(|()| format!("Exported to {path} ({} bytes).", bytes.len())),
            Action::OpenInCad { path, .. } => Ok(format!("Took {path}.")),
        }
        .map_err(|e| say(&e))
    }
}

/// The definitions of [`TOOLS`] for the model.
#[must_use]
pub fn definitions() -> Vec<Value> {
    let path = |what: &str| json!({ "type": "string", "description": what });
    let tool = |name: &str,
                description: &str,
                properties: Value,
                required: &[&str],
                reads: bool| {
        json!({
            "name": name,
            "description": description,
            "inputSchema": {
                "type": "object",
                "properties": properties,
                "required": required,
                "additionalProperties": false
            },
            "annotations": { "readOnlyHint": reads, "destructiveHint": !reads, "openWorldHint": false },
        })
    };
    vec![
        tool(
            "list_files",
            "The files and folders directly in the project folder or one of its folders. \
             kept_back counts names that are off limits.",
            json!({ "folder": path("Folder inside the project; leave out for the project itself.") }),
            &[],
            true,
        ),
        tool(
            "read_file",
            "The text of a file in the project folder. Long files come in parts.",
            json!({
                "path": path("Path inside the project folder, like docs/notes.md."),
                "first_line": { "type": "integer", "minimum": 1, "description": "Line to start at." }
            }),
            &["path"],
            true,
        ),
        tool(
            "write_file",
            "Creates a text file in the project folder, with the folders it needs. If the file \
             exists, the user has to approve replacing it.",
            json!({
                "path": path("Path inside the project folder."),
                "content": { "type": "string", "description": "The whole content." }
            }),
            &["path", "content"],
            false,
        ),
        tool(
            "delete_file",
            "Deletes a file in the project folder, if the user approves.",
            json!({ "path": path("Path inside the project folder.") }),
            &["path"],
            false,
        ),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_tool_has_a_definition() {
        let defined = definitions();
        let names: Vec<&str> = defined
            .iter()
            .filter_map(|tool| tool.get("name").and_then(Value::as_str))
            .collect();
        assert_eq!(names, TOOLS);
    }
}

//! `trellis-scene add`: writes files, folders and web pages into the file of a scene. Everything
//! else in it, comments included, stays as the user wrote it.
//!
//! The command does this by itself, without the compositor: nothing is started.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use toml_edit::{Array, ArrayOfTables, DocumentMut, InlineTable, Item, Table, Value};
use trellis_proto::runtime_paths::{read_capped, write_private_atomic};
use trellis_proto::scene::{self, MAX_FILE_BYTES, Scene, SceneItem};

use super::save::text_in;

/// What to add, and where.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Add {
    /// The name of the scene's file.
    pub id: String,
    /// The workspace; the one the scene shows if not given.
    pub workspace: Option<u8>,
    /// The application that opens it, by its desktop-file id.
    pub with: Option<String>,
    /// Files and folders, seen from where the command runs, and addresses.
    pub what: Vec<String>,
}

impl Add {
    /// What the words after `add` ask for.
    pub(super) fn asked(mut words: &[&str]) -> Option<Self> {
        let mut asked = Self::default();
        loop {
            words = match words {
                ["--workspace", number, rest @ ..] => {
                    asked.workspace = Some(number.parse().ok()?);
                    rest
                }
                ["--with", app, rest @ ..] => {
                    asked.with = Some((*app).to_owned());
                    rest
                }
                // A file whose name begins like an option can be written as `./-name`.
                [id, what @ ..]
                    if !what.is_empty() && !words.iter().any(|word| word.starts_with("--")) =>
                {
                    (*id).clone_into(&mut asked.id);
                    asked.what = what.iter().map(|&text| text.to_owned()).collect();
                    return Some(asked);
                }
                _ => return None,
            };
        }
    }
}

/// Adds what is `asked` to a scene in `dir`, and says so.
///
/// # Errors
/// Why nothing was added, in words for the user.
pub(super) fn add(dir: &Path, home: &Path, asked: &Add) -> Result<String, String> {
    let words = |err: &dyn std::fmt::Display| err.to_string();
    let scene = scene::load(dir, &asked.id).map_err(|err| words(&err))?;
    let path = dir.join(format!("{}.toml", asked.id));
    // The user may keep the real file elsewhere.
    let path = path.canonicalize().map_err(|err| words(&err))?;
    let text = read_capped(&path, MAX_FILE_BYTES).map_err(|err| words(&err))?;
    let mut doc: DocumentMut = text.parse().map_err(|err| words(&err))?;
    let first = scene.workspaces.first().map_or(1, |place| place.number);
    let number = asked.workspace.or(scene.show).unwrap_or(first);
    let place = scene.workspaces.iter().find(|one| one.number == number);
    let mut told = String::new();
    let mut new = false;
    for what in &asked.what {
        let item = item_for(what, &scene, home, asked.with.as_ref())?;
        let same = |other: &SceneItem| (&other.path, &other.page) == (&item.path, &item.page);
        if place.is_some_and(|place| place.open.iter().any(same)) {
            let _ = writeln!(told, "{} is there already.", item.text());
            continue;
        }
        put(&mut doc, number, &item)?;
        new = true;
        let _ = writeln!(told, "{} opens on workspace {number}.", item.text());
    }
    if new {
        let text = doc.to_string();
        Scene::parse(&text).map_err(|err| words(&err))?;
        write_private_atomic(&path, text.as_bytes()).map_err(|err| words(&err))?;
    }
    Ok(told)
}

/// The entry for `what`: an address, or a file or folder that is there.
fn item_for(
    what: &str,
    scene: &Scene,
    home: &Path,
    with: Option<&String>,
) -> Result<SceneItem, String> {
    let mut item = SceneItem {
        path: None,
        page: None,
        with: with.cloned(),
    };
    if what.contains("://") {
        item.page = Some(what.to_owned());
        return Ok(item);
    }
    let path = Path::new(what)
        .canonicalize()
        .map_err(|err| format!("{what}: {err}"))?;
    let home = home.canonicalize().unwrap_or_else(|_| home.to_path_buf());
    let project = scene.project.as_deref();
    let project: Option<PathBuf> =
        project.and_then(|text| scene::folder_path(text, &home).canonicalize().ok());
    let text = text_in(project.as_deref(), &home, &path);
    item.path = Some(text.ok_or_else(|| format!("{what}: its name cannot be written down"))?);
    Ok(item)
}

/// Writes `item` into `open` of workspace `number`, which is made if it is not there.
fn put(doc: &mut DocumentMut, number: u8, item: &SceneItem) -> Result<(), String> {
    let unusual = || "This file is written in an unusual way; add it there by hand.".to_owned();
    let places = doc
        .get_mut("workspace")
        .and_then(Item::as_array_of_tables_mut)
        .ok_or_else(unusual)?;
    let is_it =
        |table: &Table| table.get("number").and_then(Item::as_integer) == Some(i64::from(number));
    let known = places.iter().position(is_it);
    let at = known.unwrap_or_else(|| {
        let mut table = Table::new();
        table.insert("number", toml_edit::value(i64::from(number)));
        places.push(table);
        places.len().saturating_sub(1)
    });
    let place = places.get_mut(at).ok_or_else(unusual)?;
    let fields = [
        ("path", &item.path),
        ("page", &item.page),
        ("with", &item.with),
    ];
    let fields = fields
        .into_iter()
        .filter_map(|(name, text)| Some((name, text.as_deref()?)));
    match place
        .entry("open")
        .or_insert_with(|| toml_edit::value(Array::new()))
    {
        Item::ArrayOfTables(tables) => push_table(tables, fields),
        Item::Value(Value::Array(items)) => {
            let entry: InlineTable = fields
                .map(|(name, text)| (name, Value::from(text)))
                .collect();
            push_entry(items, Value::from(entry));
        }
        _ => return Err(unusual()),
    }
    Ok(())
}

/// Adds `entry` at the end: in a line of its own if the others are. What is written behind the last
/// one, such as a comment, stays behind that one.
fn push_entry(items: &mut Array, mut entry: Value) {
    let text = |raw: Option<&toml_edit::RawString>| {
        raw.and_then(toml_edit::RawString::as_str)
            .unwrap_or_default()
            .to_owned()
    };
    let end = text(Some(items.trailing()));
    let Some(last) = items.len().checked_sub(1).and_then(|at| items.get_mut(at)) else {
        items.push_formatted(entry.decorated("", ""));
        return;
    };
    let above = text(last.decor().prefix());
    let behind = text(last.decor().suffix());
    last.decor_mut().set_suffix("");
    if let Some((_, indent)) = above.rsplit_once('\n') {
        let end = format!("{behind}{end}");
        let (kept, closing) = end.rsplit_once('\n').unwrap_or((&end, ""));
        entry.decor_mut().set_prefix(format!("{kept}\n{indent}"));
        items.set_trailing(format!("\n{closing}"));
        items.set_trailing_comma(true);
    } else {
        entry.decor_mut().set_prefix(" ");
    }
    items.push_formatted(entry);
}

fn push_table<'a>(tables: &mut ArrayOfTables, fields: impl Iterator<Item = (&'a str, &'a str)>) {
    let mut table = Table::new();
    for (name, text) in fields {
        table.insert(name, toml_edit::value(text));
    }
    tables.push(table);
}

#[cfg(test)]
mod tests {
    use trellis_test_support::scratch::ScratchDir;

    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn asked(text: &str) -> Option<Add> {
        Add::asked(&text.split(' ').collect::<Vec<_>>())
    }

    #[test]
    fn the_words_say_what_and_where() {
        let add = asked("--workspace 2 --with org.kde.kate lamp a.txt b.txt");
        let wanted = Add {
            id: "lamp".to_owned(),
            workspace: Some(2),
            with: Some("org.kde.kate".to_owned()),
            what: vec!["a.txt".to_owned(), "b.txt".to_owned()],
        };
        assert_eq!(add, Some(wanted));
        for wrong in ["", "lamp", "--workspace x lamp a", "lamp a --with b"] {
            assert_eq!(asked(wrong), None, "{wrong}");
        }
    }

    const LAMP: &str = "\
# Mine.
name = \"Lamp\"
project = \"~/lamp\"

[[workspace]]
number = 1   # the large one
open = [
    { path = \"lamp.3mf\" },  # the model
    { path = \".\" },
]

[[workspace]]
number = 2
apps = [\"org.kde.kate\"]
";

    #[test]
    fn it_is_written_into_the_file_and_nothing_else_changes() -> TestResult {
        let scratch = ScratchDir::new("scene-add")?;
        let home: &Path = &scratch;
        let dir = home.join("scenes");
        std::fs::create_dir_all(home.join("lamp/parts"))?;
        std::fs::create_dir_all(&dir)?;
        std::fs::write(home.join("lamp/notes.txt"), "")?;
        std::fs::write(home.join("other.txt"), "")?;
        std::fs::write(dir.join("lamp.toml"), LAMP)?;
        let run = |words: String| {
            let asked = asked(&words).ok_or("not understood")?;
            add(&dir, home, &asked)
        };
        let at = |name: &str| home.join(name).to_string_lossy().into_owned();
        let notes = at("lamp/notes.txt");
        assert_eq!(
            run(format!("lamp {notes} {}", at("other.txt")))?,
            "notes.txt opens on workspace 1.\n~/other.txt opens on workspace 1.\n"
        );
        assert!(run(format!("lamp {notes}"))?.contains("already"));
        run("--workspace 2 --with brave-browser lamp https://example.org/a".to_owned())?;
        run(format!("--workspace 5 lamp {}", at("lamp/parts")))?;
        let text = std::fs::read_to_string(dir.join("lamp.toml"))?;
        let wanted = LAMP
            .replace(
                "    { path = \".\" },\n",
                "    { path = \".\" },\n    { path = \"notes.txt\" },\n    { path = \"~/other.txt\" },\n",
            )
            .replace(
                "apps = [\"org.kde.kate\"]\n",
                "apps = [\"org.kde.kate\"]\n\
                 open = [{ page = \"https://example.org/a\", with = \"brave-browser\" }]\n\n\
                 [[workspace]]\nnumber = 5\nopen = [{ path = \"parts\" }]\n",
            );
        assert_eq!(text, wanted);

        // Without a comma at the end, and with a comment there.
        let plain =
            "name = \"One\"\n[[workspace]]\nnumber = 1\nopen = [\n  { path = \"~\" } # home\n]\n";
        std::fs::write(dir.join("one.toml"), plain)?;
        run(format!("one {}", at("other.txt")))?;
        assert_eq!(
            std::fs::read_to_string(dir.join("one.toml"))?,
            plain.replace("} # home\n", "}, # home\n  { path = \"~/other.txt\" },\n")
        );

        for wrong in [
            format!("lamp {}", at("none.txt")),
            format!("nonesuch {notes}"),
            "lamp ftp://example.org/a".to_owned(),
            format!("--workspace 12 lamp {notes}"),
        ] {
            assert!(run(wrong.clone()).is_err(), "{wrong}");
        }
        assert_eq!(std::fs::read_to_string(dir.join("lamp.toml"))?, text);
        Ok(())
    }
}

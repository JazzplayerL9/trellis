//! `trellis-shell --widget-tool`: carries out one widget request of the desktop's AI.
//!
//! `trellis-desktop-mcp` starts this process for each call, writes one JSON [`WidgetRequest`] to its
//! stdin and reads one JSON [`WidgetReply`](Reply) from its stdout. The MCP server itself therefore links
//! neither the script engine nor the drawing code, and a script that found a way around the
//! sandbox's limits would take down only this process, which its caller also gives a deadline.
//!
//! The caller passes the desktop state it got from the supervisor, so a script is tried out
//! against the real thing, and nothing runs during Privacy Blackout, when it gets none.
//!
//! # What a script goes through before it is stored
//! It compiles, it draws, every button and checkbox in it works, and the result fits on a card.
//! Whatever fails is the reply, with its line, and the desktop stays as it was. What worked
//! comes back as a picture, so the model judges what the user sees.

use std::collections::BTreeSet;
use std::io::{Read, Write};
use std::path::Path;
use std::time::{Duration, Instant};

use base64::Engine as _;
use chrono::Utc;
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use trellis_proto::config::BarEdge;
use trellis_proto::widget_tool::{WidgetReply as Reply, WidgetRequest};
use trellis_proto::{OutputState, Rect, StateSnapshot};
use trellis_rhai_host::widgets::{StoredWidget, brief};
use trellis_rhai_host::{
    NewWidget, Origin, RhaiHost, RhaiHostError, Widget, WidgetInput, WidgetStorage, WidgetStore,
};

use super::app::{hidden_in, hidden_path, is_running, lock_path};
use super::card::{Card, Contents, MAX_CONTENT_HEIGHT};
use super::place::{Covered, PLACE_NAMES, Size, covered, keep_inside, named};
use super::scene::Look;
use super::system::Sampler;
use super::{WidgetsError, preview};
use crate::text::TextRenderer;
use crate::theme::ResolvedTheme;

/// Largest request read, in bytes: a script, a snapshot and room to spare.
const MAX_REQUEST: u64 = 4 * 1024 * 1024;

/// Stored widgets listed.
const LISTED_STORED: u32 = 20;

/// How long the widget process gets to choose the place of a new widget. It is told of a change
/// at once, so this is only for a busy machine.
const PLACE_PATIENCE: Duration = Duration::from_secs(1);

/// Why a call failed, in a sentence for the model.
type Refusal = String;

/// Most memory this process may use for its data: a script runs into the sandbox's limits long
/// before, but one that found a way around them must not take the desktop's memory.
pub const MAX_MEMORY: u64 = 256 * 1024 * 1024;

/// Limits this whole process to [`MAX_MEMORY`], and leaves no core dump, which would hold the
/// desktop's state. Only for `trellis-shell --widget-tool`, before it reads anything.
///
/// # Errors
/// The I/O error (as [`WidgetsError::Lock`]) if the kernel refuses.
pub fn limit_process() -> Result<(), WidgetsError> {
    use rustix::process::{Resource, Rlimit, setrlimit};
    for (what, most) in [(Resource::Data, MAX_MEMORY), (Resource::Core, 0)] {
        let limit = Rlimit {
            current: Some(most),
            maximum: Some(most),
        };
        setrlimit(what, limit).map_err(std::io::Error::from)?;
    }
    Ok(())
}

/// Carries out the request on `input` and writes the reply to `output`.
///
/// # Errors
/// [`WidgetsError`] when the request cannot be read or the archive cannot be opened. A call that
/// fails is a [`Reply`].
pub fn run_widget_tool(input: impl Read, mut output: impl Write) -> Result<(), WidgetsError> {
    let mut text = String::new();
    input.take(MAX_REQUEST).read_to_string(&mut text)?;
    let request: WidgetRequest = serde_json::from_str(&text).map_err(RhaiHostError::from)?;
    let (Some(db), Some(folder)) = (
        WidgetStore::default_db_path(),
        WidgetStore::default_folder(),
    ) else {
        return Err(WidgetsError::NoHome);
    };
    let config = &request.snapshot.config.theme;
    let tools = Tools {
        store: WidgetStore::open(&db, &folder)?.with_lifetime(chrono::TimeDelta::hours(i64::from(
            request.snapshot.config.conjure.temporary_hours,
        ))),
        host: RhaiHost::default(),
        look: preview::look(
            TextRenderer::system(&config.font_family),
            ResolvedTheme::current(config),
        ),
        showing: is_showing(),
        hidden: hidden_now(),
        patience: PLACE_PATIENCE,
        snapshot: *request.snapshot,
    };
    let reply = tools.call(&request.tool, &request.args);
    let line = serde_json::to_string(&reply).map_err(RhaiHostError::from)?;
    output.write_all(line.as_bytes())?;
    Ok(output.flush()?)
}

/// Whether this display's widget process is there to show anything.
fn is_showing() -> bool {
    let display = std::env::var("WAYLAND_DISPLAY").unwrap_or_default();
    trellis_proto::runtime_paths::runtime_base_dir()
        .is_ok_and(|dir| is_running(&lock_path(&dir, &display)))
}

/// The widgets the user has hidden for now.
fn hidden_now() -> BTreeSet<i64> {
    let display = std::env::var("WAYLAND_DISPLAY").unwrap_or_default();
    trellis_proto::runtime_paths::runtime_base_dir()
        .map(|dir| hidden_in(&hidden_path(&dir, &display)))
        .unwrap_or_default()
}

/// Everything a call needs.
pub struct Tools {
    /// The archive.
    pub store: WidgetStore,
    /// The sandbox.
    pub host: RhaiHost,
    /// How pictures are drawn.
    pub look: Look,
    /// Whether the desktop's widget process is running.
    pub showing: bool,
    /// The widgets the user has hidden for now.
    pub hidden: BTreeSet<i64>,
    /// How long to wait for the widget process to choose a new widget's place.
    pub patience: Duration,
    /// The desktop.
    pub snapshot: StateSnapshot,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CreateArgs {
    name: String,
    script: String,
    description: Option<String>,
    place: Option<String>,
    #[serde(default)]
    tools_only: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct UpdateArgs {
    name: String,
    script: Option<String>,
    title: Option<String>,
    place: Option<String>,
    on_top: Option<bool>,
    #[serde(default)]
    keep: bool,
    #[serde(default)]
    undo: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NameArgs {
    name: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RestoreArgs {
    name: String,
    /// It may float above windows again if the user had floated it.
    #[serde(default)]
    on_top: bool,
}

fn no_args(args: &Value) -> Result<(), Refusal> {
    if args.as_object().is_some_and(serde_json::Map::is_empty) {
        Ok(())
    } else {
        Err("This tool takes no arguments.".to_owned())
    }
}

fn parse<T: DeserializeOwned>(args: &Value) -> Result<T, Refusal> {
    T::deserialize(args).map_err(|e| format!("Those arguments do not fit the tool: {e}."))
}

fn sentence(err: &RhaiHostError) -> Refusal {
    match err {
        RhaiHostError::ToolNotFound(name) => {
            format!("There is no widget called {name}. list_widgets shows their names.")
        }
        RhaiHostError::ActiveSlugCollision { slug: name } => format!(
            "There is already a widget called {name}. Change it with update_widget, or pick \
             another name."
        ),
        other => brief(&other.to_string()),
    }
}

impl Tools {
    /// Carries out `tool`.
    #[must_use]
    pub fn call(&self, tool: &str, args: &Value) -> Reply {
        let result = if self.snapshot.privacy.active {
            Err("Privacy Blackout is on, so no widget runs.".to_owned())
        } else if self.snapshot.privacy.hides_content() {
            Err(
                "The screen is locked. Widgets can be made and changed once the user is back."
                    .to_owned(),
            )
        } else {
            match tool {
                "widget_reference" => no_args(args).map(|()| Reply {
                    text: trellis_rhai_host::reference(),
                    ..Reply::default()
                }),
                "create_widget" => parse(args).and_then(|args| self.create(&args)),
                "update_widget" => parse(args).and_then(|args| self.update(&args)),
                "list_widgets" => no_args(args).and_then(|()| self.list()),
                "read_widget" => parse(args).and_then(|args| self.read(&args)),
                "remove_widget" => parse(args).and_then(|args| self.remove(&args)),
                "restore_widget" => parse(args).and_then(|args| self.restore(&args)),
                other => Err(format!("There is no widget tool called {other}.")),
            }
        };
        result.unwrap_or_else(|text| Reply {
            text,
            png: None,
            is_error: true,
        })
    }

    /// Tries `script` with `storage`; the card it makes, or what is wrong with it.
    fn try_out(&self, title: &str, script: &str, storage: WidgetStorage) -> Result<Card, Refusal> {
        let script = self.host.compile(script).map_err(|e| sentence(&e))?;
        let mut sampler = Sampler::default();
        if script.reads_system() {
            sampler.sample(false);
        }
        // The picture goes to the AI, which is not to learn what the user runs.
        let readings = sampler.readings().clone().with_example_programs();
        let input = WidgetInput {
            storage,
            ..WidgetInput::new(&self.snapshot, &readings)
        };
        let output = self.host.check(&script, &input).map_err(|e| sentence(&e))?;
        let card = Card::at_rest(title, Contents::Tree(output.tree), output.width);
        if let Some(height) = card.too_tall(&self.look) {
            return Err(format!(
                "It is at least {height} pixels tall, and a widget shows at most {MAX_CONTENT_HEIGHT}. \
                 Show less, or use rows and a larger widget_width."
            ));
        }
        Ok(card)
    }

    fn pictured(&self, text: String, card: &Card) -> Result<Reply, Refusal> {
        let png = preview::png(card, &self.look)?;
        Ok(Reply {
            text,
            png: Some(base64::engine::general_purpose::STANDARD.encode(png)),
            is_error: false,
        })
    }

    fn create(&self, args: &CreateArgs) -> Result<Reply, Refusal> {
        let place = args.place.as_deref();
        check_place(place)?;
        let card = self.try_out(&args.name, &args.script, WidgetStorage::default())?;
        let new = NewWidget {
            title: &args.name,
            description: args.description.as_deref().unwrap_or_default(),
            script: &args.script,
        };
        let store = &self.store;
        let made = if args.tools_only {
            store.create_off_screen(new, Utc::now())
        } else {
            store.create(new, Utc::now())
        };
        let widget = made.map_err(|e| sentence(&e))?;
        self.put(&widget, place, &card)?;
        let text = format!(
            "The widget \"{}\" is {} (name for the other tools: {}). It is \
             temporary: it closes {} h after its last change unless the user keeps it in \
             their tools, with its menu. Look at the picture and fix what does not look right.{}{}",
            widget.title,
            if args.tools_only {
                "in the user's drawer (Super+Shift+D), where they can use it, not on the screen"
            } else {
                "on the screen"
            },
            widget.slug,
            self.snapshot.config.conjure.temporary_hours,
            histories(&args.script),
            if args.tools_only {
                String::new()
            } else {
                self.visibility(&widget, Some(&card))
            }
        );
        self.pictured(text, &card)
    }

    fn update(&self, args: &UpdateArgs) -> Result<Reply, Refusal> {
        let store = &self.store;
        let place = args.place.as_deref();
        check_place(place)?;
        if args.undo && args.script.is_some() {
            return Err("Give either a script or undo, not both.".to_owned());
        }
        let widget = store.find(&args.name).map_err(|e| sentence(&e))?;
        // Everything that can be wrong with the call comes before the first change.
        if let Some(script) = &args.script {
            self.try_out(&widget.title, script, widget.storage.clone())?;
        }
        let slug = &widget.slug;
        let change = || -> trellis_rhai_host::Result<Widget> {
            if let Some(title) = &args.title {
                store.set_title(slug, title)?;
            }
            if let Some(script) = &args.script {
                store.set_script(slug, script, Utc::now())?;
            }
            if args.undo {
                store.undo(slug, Utc::now())?;
            }
            if let Some(on_top) = args.on_top {
                store.set_on_top(widget.id, on_top)?;
            }
            if args.keep {
                store.keep(slug)?;
            }
            store.find(slug)
        };
        let widget = change().map_err(|e| sentence(&e))?;
        let state = if widget.kept {
            "It is in the user's tools, as a file in ~/.config/trellis/sprouts; its menu shows that you \
             changed it and lets them undo that."
        } else {
            "It is temporary."
        };
        let text = |card: Option<&Card>| {
            format!(
                "\"{}\" is changed. {state} update_widget with undo goes back to the script \
                 before.{}",
                widget.title,
                self.visibility(&widget, card)
            )
        };
        match self.try_out(&widget.title, &widget.script, widget.storage.clone()) {
            Ok(card) => {
                self.put(&widget, place, &card)?;
                self.pictured(text(Some(&card)), &card)
            }
            // An older script may not work any more.
            Err(why) => Ok(Reply {
                text: format!("{} Its script does not work, though: {why}", text(None)),
                ..Reply::default()
            }),
        }
    }

    fn list(&self) -> Result<Reply, Refusal> {
        let list = || -> trellis_rhai_host::Result<Value> {
            let (shown, saved): (Vec<Widget>, _) =
                self.store.active()?.into_iter().partition(|w| w.on_screen);
            let listed =
                |widgets: &[Widget]| -> Vec<Value> { widgets.iter().map(described).collect() };
            let stored: Vec<Value> = self
                .store
                .stored(LISTED_STORED)?
                .into_iter()
                .map(|w: StoredWidget| {
                    json!({ "name": w.slug, "title": w.title, "description": w.description,
                            "closed_at": w.stored_at })
                })
                .collect();
            Ok(
                json!({ "on_the_screen": listed(&shown), "in_the_users_tools_off_screen": listed(&saved),
                       "recently_closed": stored }),
            )
        };
        let list = list().map_err(|e| sentence(&e))?;
        Ok(Reply {
            text: serde_json::to_string_pretty(&list).unwrap_or_default(),
            ..Reply::default()
        })
    }

    fn read(&self, args: &NameArgs) -> Result<Reply, Refusal> {
        let widget = self.store.find(&args.name).map_err(|e| sentence(&e))?;
        let details = serde_json::to_string_pretty(&described(&widget)).unwrap_or_default();
        let stored = serde_json::to_string(&widget.storage).unwrap_or_default();
        let text = format!(
            "{details}\n\nStored values: {stored}\n\nScript:\n```\n{}\n```",
            widget.script
        );
        match self.try_out(&widget.title, &widget.script, widget.storage) {
            Ok(card) => self.pictured(text, &card),
            Err(why) => Ok(Reply {
                text: format!("{text}\n\nIt does not work: {why}"),
                ..Reply::default()
            }),
        }
    }

    fn remove(&self, args: &NameArgs) -> Result<Reply, Refusal> {
        let was = self.store.close(&args.name).map_err(|e| sentence(&e))?;
        let what = if !was.on_screen {
            "was not on the screen. It is in the user's tools."
        } else if was.kept {
            "is off the screen. It stays in the user's tools."
        } else {
            "is closed."
        };
        Ok(Reply {
            text: format!(
                "\"{}\" {what} restore_widget with the name {} brings it back.",
                was.title, was.slug
            ),
            ..Reply::default()
        })
    }

    fn restore(&self, args: &RestoreArgs) -> Result<Reply, Refusal> {
        let name = args.name.trim();
        let active = self.store.active().map_err(|e| sentence(&e))?;
        let known = active
            .iter()
            .find(|w| w.slug == name)
            .or_else(|| active.iter().find(|w| w.title.eq_ignore_ascii_case(name)));
        let id = match known {
            Some(widget) if self.hidden.contains(&widget.id) => {
                return Err(format!(
                    "\"{}\" is on the screen, but the user has hidden their widgets for now. \
                     Super+Shift+W brings them back: tell them that.",
                    widget.title
                ));
            }
            Some(widget) if widget.on_screen => {
                return Err(format!("\"{}\" is on the screen already.", widget.title));
            }
            Some(widget) if widget.on_top && !args.on_top => {
                return Err(format!(
                    "The user floats \"{}\" above their windows, so only they can put it back: \
                     in the drawer (Super+Shift+D), or with trellis-conjure restore {}. Tell \
                     them that.",
                    widget.title, widget.slug
                ));
            }
            Some(widget) => widget.id,
            None => self.store.find_stored(name).map_err(|e| sentence(&e))?.id,
        };
        let widget = self.store.show(id, Utc::now()).map_err(|e| sentence(&e))?;
        let card = self.try_out(&widget.title, &widget.script, widget.storage.clone());
        let state = if widget.kept {
            "from the user's tools"
        } else {
            "temporary until the user keeps it"
        };
        Ok(Reply {
            text: format!(
                "\"{}\" is back on the screen as {}, {state}.{}",
                widget.title,
                widget.slug,
                self.visibility(&widget, card.as_ref().ok())
            ),
            ..Reply::default()
        })
    }

    /// The output widgets are on, and its size without the bar.
    fn output(&self) -> Option<(&OutputState, Size)> {
        let wm = &self.snapshot.wm;
        // The widget process uses the first output it is told about.
        let output = wm.outputs.first()?;
        let bar = &self.snapshot.config.bar;
        let bar = if bar.enabled {
            u32::from(bar.height_px)
        } else {
            0
        };
        let height = output.geometry.height.saturating_sub(bar);
        Some((output, (output.geometry.width, height)))
    }

    /// How large `card` is on the screen.
    fn size(&self, card: &Card) -> Size {
        let size = card.compose(&self.look).size;
        (size.0 / self.look.scale, size.1 / self.look.scale)
    }

    /// Where `widget`, which looks like `card`, is in the layout space windows are in. `None` if
    /// no place has been chosen for it.
    fn on_the_desktop(&self, widget: &Widget, card: &Card) -> Option<Rect> {
        let (output, area) = self.output()?;
        let until = Instant::now() + self.patience;
        let place = loop {
            if let Some(place) = self.store.place(widget.id, &output.name).ok()? {
                break place;
            }
            if Instant::now() >= until {
                return None;
            }
            std::thread::sleep(Duration::from_millis(20));
        };
        let size = self.size(card);
        let at = keep_inside(place, size, area);
        // Places are measured from below a bar at the top.
        let top = match self.snapshot.config.bar.edge {
            BarEdge::Top => output.geometry.height.saturating_sub(area.1),
            BarEdge::Bottom => 0,
        };
        Some(Rect {
            x: output.geometry.x.saturating_add(at.x),
            y: output
                .geometry
                .y
                .saturating_add_unsigned(top)
                .saturating_add(at.y),
            width: size.0,
            height: size.1,
        })
    }

    /// How much of `widget`, which looks like `card`, windows hide now. Nothing as far as is
    /// known, if its place is not.
    fn covered(&self, widget: &Widget, card: &Card) -> Covered {
        let wm = &self.snapshot.wm;
        let Some((output, _)) = self.output() else {
            return Covered::Not;
        };
        let above: Vec<Rect> = wm
            .windows
            .iter()
            .filter(|w| w.output == output.name && w.tag_mask & output.window_tags() != 0)
            .map(|w| w.geometry)
            .collect();
        if above.is_empty() || widget.on_top {
            return Covered::Not;
        }
        self.on_the_desktop(widget, card)
            .map_or(Covered::Not, |rect| covered(rect, above))
    }

    /// Moves `widget` to the place called `place`.
    fn put(&self, widget: &Widget, place: Option<&str>, card: &Card) -> Result<(), Refusal> {
        let (Some(place), Some((output, area))) = (place, self.output()) else {
            return Ok(());
        };
        let size = self.size(card);
        named(place, size, area).map_or(Ok(()), |place| {
            self.store
                .set_place(widget.id, &output.name, place)
                .map_err(|e| sentence(&e))
        })
    }

    /// What keeps the user from seeing `widget` right now, for the model to pass on.
    /// Silent if nothing does. `card` is what it looks like, if that is known.
    fn visibility(&self, widget: &Widget, card: Option<&Card>) -> String {
        if !self.snapshot.config.conjure.enabled {
            return " Widgets are turned off (enabled under [conjure] in trellis.toml), so it is \
                    not visible."
                .to_owned();
        }
        if !self.showing {
            return " The desktop's widget process is not running, so it is not visible yet; \
                    trellis-reload starts it."
                .to_owned();
        }
        if !widget.on_screen {
            return " It is in the user's tools but not on the screen; restore_widget puts it there."
                .to_owned();
        }
        if self.hidden.contains(&widget.id) {
            return " The user has hidden their widgets for now, this one too; Super+Shift+W brings \
                    them back. Tell them that."
                .to_owned();
        }
        match card.map_or(Covered::Not, |card| self.covered(widget, card)) {
            Covered::Not => String::new(),
            Covered::Partly => " Windows cover part of it: tell the user that, and that its menu \
                 (right-click) can float it above windows."
                .to_owned(),
            Covered::Fully => " Windows cover all of it, so the user does not see it: tell them \
                 it is there, and that the drawer (Super+Shift+D) can float it above windows."
                .to_owned(),
        }
    }
}

fn check_place(place: Option<&str>) -> Result<(), Refusal> {
    match place {
        Some(name) if !PLACE_NAMES.contains(&name) => {
            Err(format!("place is one of {}.", PLACE_NAMES.join(", ")))
        }
        _ => Ok(()),
    }
}

/// A remark for scripts whose picture cannot show what the desktop will.
fn histories(script: &str) -> &'static str {
    if script.contains("_history") {
        " Its history chart has one point in the picture and fills up while the widget runs."
    } else {
        ""
    }
}

fn described(widget: &Widget) -> Value {
    let mut entry = json!({
        "name": widget.slug,
        "title": widget.title,
        "description": widget.description,
        "kept": widget.kept,
        "on_top": widget.on_top,
        "made_by": match widget.origin { Origin::Ai => "you", Origin::User => "the user" },
    });
    if let Some(fields) = entry.as_object_mut() {
        if let Some(at) = widget.expires_at {
            fields.insert("goes_away_at".to_owned(), json!(at.to_rfc3339()));
        }
        if let Some(error) = &widget.error {
            fields.insert("error".to_owned(), json!(error));
        }
    }
    entry
}

/// A tool set on its own archive below `dir`, for tests.
///
/// # Errors
/// The archive could not be created.
pub fn tools_in(dir: &Path, look: Look) -> trellis_rhai_host::Result<Tools> {
    Ok(Tools {
        store: WidgetStore::open(&dir.join("tools.db"), &dir.join("sprouts"))?,
        host: RhaiHost::default(),
        look,
        showing: true,
        hidden: BTreeSet::new(),
        patience: Duration::ZERO,
        snapshot: StateSnapshot::default(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::sync::Arc;
    use trellis_proto::WindowSummary;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    struct Fixture {
        dir: PathBuf,
        tools: Tools,
    }

    impl Fixture {
        fn new(label: &str) -> Result<Self, Box<dyn std::error::Error>> {
            let dir =
                std::env::temp_dir().join(format!("trellis-tool-{label}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            let theme = ResolvedTheme::from_config(&trellis_proto::config::ThemeConfig::default());
            let look = preview::look(Arc::new(TextRenderer::pixel_fallback()), theme);
            let mut tools = tools_in(&dir, look)?;
            tools.snapshot.wm.outputs = vec![OutputState::default()];
            Ok(Self { dir, tools })
        }

        fn ok(&self, tool: &str, args: &Value) -> Result<Reply, String> {
            let reply = self.tools.call(tool, args);
            if reply.is_error {
                Err(format!("{tool}: {}", reply.text))
            } else {
                Ok(reply)
            }
        }

        fn refused(&self, tool: &str, args: &Value) -> String {
            let reply = self.tools.call(tool, args);
            assert!(reply.is_error, "{tool} {args}: {}", reply.text);
            reply.text
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    #[test]
    fn a_widget_is_made_changed_kept_removed_and_brought_back() -> TestResult {
        let f = Fixture::new("life")?;
        let made = f.ok(
            "create_widget",
            &json!({ "name": "Tea Timer", "script": "ui_big(\"3:00\")", "place": "top-left" }),
        )?;
        assert!(made.text.contains("tea-timer"), "{}", made.text);
        let png =
            base64::engine::general_purpose::STANDARD.decode(made.png.ok_or("no picture")?)?;
        assert!(png.starts_with(b"\x89PNG"));
        let id = f.tools.store.find("tea-timer")?.id;
        let place = f.tools.store.place(id, "default")?.ok_or("no place")?;
        assert_eq!((place.x, place.y), (24, 24));

        f.ok(
            "update_widget",
            &json!({ "name": "tea-timer", "script": "ui_big(\"4:00\")", "keep": true,
                     "title": "Tea", "on_top": true }),
        )?;
        let widget = f.tools.store.find("tea-timer")?;
        assert!(widget.kept && widget.on_top);
        assert_eq!(widget.title, "Tea");
        let file = std::fs::read_to_string(f.dir.join("sprouts/tea-timer.rhai"))?;
        assert_eq!(file, "ui_big(\"4:00\")");
        f.ok(
            "update_widget",
            &json!({ "name": "tea-timer", "undo": true }),
        )?;
        assert_eq!(f.tools.store.find("tea-timer")?.script, "ui_big(\"3:00\")");

        let read = f.ok("read_widget", &json!({ "name": "tea-timer" }))?;
        assert!(read.text.contains("ui_big(\"3:00\")") && read.png.is_some());
        Ok(())
    }

    /// What the AI calls removing never takes one of the user's tools away.
    #[test]
    fn removing_a_kept_widget_only_takes_it_off_the_screen() -> TestResult {
        let f = Fixture::new("remove")?;
        let store = &f.tools.store;
        for name in ["Tea", "Memo"] {
            let args = json!({ "name": name, "script": "ui_label(1)" });
            f.ok("create_widget", &args)?;
        }
        store.keep("tea")?;
        let named = |name: &str| json!({ "name": name });
        for _ in 0..3 {
            let removed = f.ok("remove_widget", &named("tea"))?;
            assert!(
                removed.text.contains("the user's tools"),
                "{}",
                removed.text
            );
        }
        let tea = store.find("tea")?;
        assert!(tea.kept && !tea.on_screen);
        assert!(f.dir.join("sprouts/tea.rhai").exists());
        assert!(
            f.ok("remove_widget", &named("memo"))?
                .text
                .contains("closed")
        );
        let list: Value = serde_json::from_str(&f.ok("list_widgets", &json!({}))?.text)?;
        let title = |group: &str| list.pointer(&format!("/{group}/0/title")).cloned();
        assert_eq!(title("on_the_screen"), None);
        assert_eq!(title("in_the_users_tools_off_screen"), Some(json!("Tea")));
        assert_eq!(title("recently_closed"), Some(json!("Memo")));

        f.ok("restore_widget", &named("Memo"))?;
        f.ok("restore_widget", &named("Tea"))?;
        assert!(
            f.refused("restore_widget", &named("tea"))
                .contains("already")
        );
        assert!(store.active()?.iter().all(|w| w.on_screen));

        // One the user floats covers windows, so the AI cannot put it there.
        store.set_on_top(tea.id, true)?;
        f.ok("remove_widget", &named("tea"))?;
        assert!(
            f.refused("restore_widget", &named("tea"))
                .contains("only they")
        );
        assert!(!store.find("tea")?.on_screen);
        f.ok("restore_widget", &json!({ "name": "tea", "on_top": true }))?;
        let back = store.find("tea")?;
        assert!(back.on_screen && back.on_top);
        Ok(())
    }

    #[test]
    fn a_script_that_does_not_work_changes_nothing_and_says_where() -> TestResult {
        let f = Fixture::new("bad")?;
        let create =
            |script: &str| f.refused("create_widget", &json!({ "name": "Bad", "script": script }));
        assert!(create("let x = 1;\nlet y = ;").contains("line 2"));
        assert!(create("let x = 1;\n\nnope()").contains("line 3"));
        assert!(create("loop { }").contains("operation"));
        assert!(create("let x = 42;").contains("semicolon"));
        let broken_button = "fn act() { nope() }\nui_button(\"Go\", \"act\")";
        assert!(create(broken_button).contains("\"Go\""));
        let tall = "let r = []; for i in 0..60 { r.push(ui_label(\"x\")); } ui_column(r)";
        assert!(create(tall).contains("pixels tall"));
        assert_eq!(f.tools.store.active()?.len(), 0);

        let good = json!({ "name": "Good", "script": "ui_label(\"a\")" });
        f.ok("create_widget", &good)?;
        assert!(f.refused("create_widget", &good).contains("update_widget"));
        let bad = json!({ "name": "good", "script": "nope()", "title": "New" });
        f.refused("update_widget", &bad);
        let widget = f.tools.store.find("good")?;
        assert_eq!(
            (widget.script.as_str(), widget.title.as_str()),
            ("ui_label(\"a\")", "Good")
        );
        Ok(())
    }

    #[test]
    fn a_script_cannot_flood_the_model_with_an_error() -> TestResult {
        let f = Fixture::new("long")?;
        let script = "let s = \"ab\"; s.pad(9000, \"b\"); throw s";
        let why = f.refused("create_widget", &json!({ "name": "L", "script": script }));
        assert!(
            why.contains("abbb") && why.len() < 400,
            "{} bytes",
            why.len()
        );
        Ok(())
    }

    #[test]
    fn arguments_that_do_not_belong_are_refused() -> TestResult {
        let f = Fixture::new("args")?;
        for (tool, args) in [
            ("create_widget", json!({ "name": "A" })),
            (
                "create_widget",
                json!({ "name": "A", "script": "ui_label(1)", "path": "/etc" }),
            ),
            (
                "create_widget",
                json!({ "name": "A", "script": "ui_label(1)", "place": "moon" }),
            ),
            (
                "create_widget",
                json!({ "name": "", "script": "ui_label(1)" }),
            ),
            ("update_widget", json!({ "name": "../../x", "keep": true })),
            (
                "update_widget",
                json!({ "name": "a", "undo": true, "script": "1" }),
            ),
            ("restore_widget", json!({ "name": "a" })),
            ("remove_widget", json!({ "name": "a" })),
            ("list_widgets", json!({ "all": true })),
            ("forget_widget", json!({ "name": "a" })),
        ] {
            f.refused(tool, &args);
        }
        assert_eq!(f.tools.store.active()?.len(), 0);
        Ok(())
    }

    #[test]
    fn the_model_hears_why_the_user_may_not_see_it() -> TestResult {
        let mut f = Fixture::new("seen")?;
        let make = |f: &Fixture, name: &str| {
            f.ok(
                "create_widget",
                &json!({ "name": name, "script": "ui_label(1)" }),
            )
            .map(|r| r.text)
        };
        assert!(!make(&f, "One")?.contains("cover"));
        make(&f, "Two")?;
        // Hidden ones are not to be put on the screen again behind the user's back.
        f.tools.hidden = f.tools.store.active()?.iter().map(|w| w.id).collect();
        let again = f.refused("restore_widget", &json!({ "name": "Two" }));
        assert!(again.contains("Super+Shift+W"), "{again}");
        f.tools.showing = false;
        assert!(make(&f, "Three")?.contains("not running"));
        f.tools.snapshot.privacy.active = true;
        assert!(f.refused("list_widgets", &json!({})).contains("Blackout"));
        // A lock need not be a blackout.
        f.tools.snapshot.privacy.active = false;
        f.tools.snapshot.privacy.session_locked = true;
        for (tool, args) in [
            (
                "create_widget",
                json!({ "name": "Four", "script": "ui_label(1)" }),
            ),
            ("remove_widget", json!({ "name": "One" })),
        ] {
            assert!(f.refused(tool, &args).contains("locked"));
        }
        assert_eq!(f.tools.store.active()?.len(), 3);
        Ok(())
    }

    #[test]
    fn the_model_hears_of_windows_only_where_they_cover_the_widget() -> TestResult {
        let mut f = Fixture::new("covered")?;
        let window = |x: i32, y: i32, width: u32, height: u32| -> Result<_, serde_json::Error> {
            serde_json::from_value::<WindowSummary>(json!({
                "id": 1, "app_id": "foot", "title": "", "output": "default", "tag_mask": 1,
                "floating": false, "fullscreen": false, "urgent": false,
                "geometry": { "x": x, "y": y, "width": width, "height": height }, "pid": null
            }))
        };
        // The second output from the left, with a bar on top: the widget is at its top left.
        f.tools.snapshot.config.bar.enabled = true;
        f.tools.snapshot.config.bar.edge = BarEdge::Top;
        f.tools.snapshot.config.bar.height_px = 30;
        f.tools.snapshot.wm.outputs = vec![OutputState {
            geometry: Rect {
                x: 1000,
                y: 0,
                width: 1000,
                height: 600,
            },
            ..OutputState::default()
        }];
        let script = "ui_label(1)";
        f.ok(
            "create_widget",
            &json!({ "name": "A", "script": script, "place": "top-left" }),
        )?;
        let widget = f.tools.store.find("a")?;
        let card = f.tools.try_out("A", script, widget.storage.clone())?;
        let size = f.tools.size(&card);
        let place = f
            .tools
            .store
            .place(widget.id, "default")?
            .ok_or("no place")?;
        let (x, y) = (1000 + place.x, 30 + place.y);
        let (right, bottom) = (
            x.saturating_add_unsigned(size.0),
            y.saturating_add_unsigned(size.1),
        );
        let change = |f: &Fixture| {
            f.ok("update_widget", &json!({ "name": "a", "script": script }))
                .map(|r| r.text)
        };
        for (windows, part) in [
            (vec![], None),
            // Next to it, on every side.
            (vec![window(right, 30, 500, 570)?], None),
            (vec![window(1000, bottom, 1000, 200)?], None),
            (vec![window(0, 0, 1000, 600)?], None),
            (vec![window(1000, 0, 1000, y.unsigned_abs())?], None),
            // One pixel over it, and all but one pixel.
            (vec![window(right - 1, 30, 500, 570)?], Some("part")),
            (vec![window(1000, bottom - 1, 1000, 200)?], Some("part")),
            (vec![window(x + 1, 30, 900, 570)?], Some("part")),
            (vec![window(x, y, size.0, size.1)?], Some("all")),
            (
                vec![window(1000, 0, 60, 600)?, window(1060, 0, 940, 600)?],
                Some("all"),
            ),
        ] {
            f.tools.snapshot.wm.windows = windows;
            let text = change(&f)?;
            let windows = &f.tools.snapshot.wm.windows;
            match part {
                None => assert!(!text.contains("cover"), "{windows:?}: {text}"),
                Some(part) => assert!(
                    text.contains(&format!("Windows cover {part} of it")),
                    "{windows:?}: {text}"
                ),
            }
        }
        // The place asked for counts, not the one before.
        f.tools.snapshot.wm.windows = vec![window(x, y, size.0, size.1)?];
        let moved = json!({ "name": "a", "place": "bottom-right" });
        assert!(!f.ok("update_widget", &moved)?.text.contains("cover"));
        f.tools.store.set_place(widget.id, "default", place)?;
        assert!(change(&f)?.contains("all of it"));
        f.ok("remove_widget", &json!({ "name": "a" }))?;
        let back = f.ok("restore_widget", &json!({ "name": "a" }))?.text;
        assert!(back.contains("all of it"), "{back}");
        // Windows elsewhere, and widgets above them.
        let elsewhere = |change: &dyn Fn(&mut WindowSummary)| -> Result<_, serde_json::Error> {
            let mut window = window(x, y, size.0, size.1)?;
            change(&mut window);
            Ok(vec![window])
        };
        f.tools.snapshot.wm.windows = elsewhere(&|w| w.tag_mask = 2)?;
        assert!(!change(&f)?.contains("cover"));
        f.tools.snapshot.wm.windows = elsewhere(&|w| w.output = "DP-2".to_owned())?;
        assert!(!change(&f)?.contains("cover"));
        f.tools.snapshot.wm.windows = elsewhere(&|_| {})?;
        f.tools.store.set_on_top(widget.id, true)?;
        assert!(!change(&f)?.contains("cover"));
        Ok(())
    }

    #[test]
    fn a_place_the_widget_process_chooses_is_waited_for() -> TestResult {
        let mut f = Fixture::new("waits")?;
        let make = |f: &Fixture, name: &str| {
            let args = json!({ "name": name, "script": "ui_label(1)" });
            f.ok("create_widget", &args).map(|r| r.text)
        };
        f.tools.snapshot.wm.windows = vec![serde_json::from_value::<WindowSummary>(json!({
            "id": 1, "app_id": "foot", "title": "", "output": "default", "tag_mask": 1,
            "floating": false, "fullscreen": false, "urgent": false,
            "geometry": { "x": 0, "y": 0, "width": 1920, "height": 1080 }, "pid": null
        }))?];
        assert!(!make(&f, "Nowhere")?.contains("cover"), "nothing is known");
        f.tools.patience = Duration::from_secs(20);
        let (db, folder) = (f.dir.join("tools.db"), f.dir.join("sprouts"));
        let text = std::thread::scope(|scope| {
            let process = scope.spawn(move || -> trellis_rhai_host::Result<()> {
                let store = WidgetStore::open(&db, &folder)?;
                let id = loop {
                    match store.find("later") {
                        Ok(widget) => break widget.id,
                        Err(_) => std::thread::sleep(Duration::from_millis(10)),
                    }
                };
                std::thread::sleep(Duration::from_millis(100));
                store.set_place(
                    id,
                    "default",
                    trellis_rhai_host::widgets::Place { x: 5, y: 5 },
                )
            });
            let text = make(&f, "Later");
            drop(process.join());
            text
        })?;
        assert!(text.contains("all of it"), "{text}");
        Ok(())
    }

    #[test]
    fn a_widget_can_be_made_for_the_drawer_only() -> TestResult {
        let f = Fixture::new("toolsonly")?;
        let args = json!({ "name": "Tea", "script": "ui_label(1)", "tools_only": true });
        let reply = f.ok("create_widget", &args)?;
        assert!(reply.text.contains("drawer") && reply.png.is_some());
        let tea = f.tools.store.find("tea")?;
        assert!(!tea.on_screen && !tea.kept, "keeping is the user's");
        Ok(())
    }

    #[test]
    fn the_ai_cannot_fill_the_desktop() -> TestResult {
        let f = Fixture::new("many")?;
        let args = |n: usize| json!({ "name": format!("W{n}"), "script": "ui_label(1)" });
        for n in 0..trellis_rhai_host::widgets::MAX_AI_TEMPORARY {
            f.ok("create_widget", &args(n))?;
        }
        assert!(f.refused("create_widget", &args(99)).contains("temporary"));
        Ok(())
    }
}

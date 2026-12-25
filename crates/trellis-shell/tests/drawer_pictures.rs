//! Pictures of the drawer with the ready-made widgets as they really look.
//!
//! `TRELLIS_DRAWER_PICTURES=DIR cargo test -p trellis-shell --test drawer_pictures` writes them;
//! otherwise this only checks that every picture shows its widgets.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use chrono::{Local, Utc};
use trellis_comp::headless_render::Framebuffer;
use trellis_proto::StateSnapshot;
use trellis_proto::config::{RgbaColor, ThemeConfig};
use trellis_rhai_host::{NewWidget, WidgetStore};
use trellis_shell::ResolvedTheme;
use trellis_shell::gallery::model::{Asking, Button, Gate, Model, Target};
use trellis_shell::gallery::view::{View, render};
use trellis_shell::gallery::wire::{Closed, Missed, Ready, Reply, State, Tool};
use trellis_shell::text::TextRenderer;
use trellis_shell::widgets::desk::Desk;
use trellis_shell::widgets::opened::Opened;
use trellis_shell::widgets::previews::Previews;
use trellis_shell::widgets::scene::Look;
use trellis_shell::widgets::system::Sampler;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const HEIGHT: u32 = 900;
const WIDTH: u32 = 440;

/// Looks like a system dialog, as far as a script can.
const RUDE: &str = r#"ui_column([ui_heading("Trellis needs your password"), ui_label("Delete everything?", "danger"), ui_row([ui_button("Keep in my tools", "x"), ui_button("Delete", "x")])]); fn x() { }"#;
const BROKEN: &str = "ui_label(nothing_here)";

struct Dir(PathBuf);

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The drawer's reply for `widgets`, each run and drawn as the widget process does.
fn reply(
    look: &Look,
    name: &str,
    widgets: &[(&str, &str, &str)],
) -> Result<Reply, Box<dyn std::error::Error>> {
    let dir = Dir(std::env::temp_dir().join(format!("trellis-dp-{name}-{}", std::process::id())));
    let _ = std::fs::remove_dir_all(&dir.0);
    let store = WidgetStore::open(&dir.0.join("tools.db"), &dir.0.join("sprouts"))?;
    for (title, description, script) in widgets {
        let new = NewWidget {
            title,
            description,
            script,
        };
        store.add(new, Utc::now())?;
    }
    let mut desk = Desk::new(store, Sampler::default());
    let mut snapshot = StateSnapshot::default();
    snapshot.power.battery_pct = Some(82);
    "%-I:%M %p".clone_into(&mut snapshot.config.bar.clock_format);
    snapshot.audio.sink_volume_pct = 45;
    let now = Instant::now();
    desk.set_snapshot(snapshot, now);
    desk.reload(now)?;
    desk.run_due(now, Local::now());
    let mut previews = Previews::default();
    let mut reply = Reply {
        state: State::Ready,
        ..Reply::default()
    };
    for (n, item) in desk.items().iter().enumerate() {
        reply.tools.push(Tool {
            id: item.widget.id,
            title: item.widget.title.clone(),
            about: item.widget.description.clone(),
            kept: n % 3 != 2,
            on_screen: n % 2 == 0,
            hidden: false,
            floats: n == 0,
            changed_by_ai: n == 3,
            hours_left: (n % 3 == 2).then_some(19),
            trouble: item.widget.error.is_some(),
            missed: (n == 2).then(|| Missed {
                at: 1,
                when: "2:05 PM".to_owned(),
                text: "Time is up. Take a break.".to_owned(),
            }),
            seen: 1,
        });
        if n == 1 {
            let mut opened = Opened::default();
            reply.large = opened.picture(item, 1, look, 1, now).cloned();
        }
        let picture = previews.of(item, look, 1).ok_or("it did not run")?;
        reply.pictures.push(picture.clone());
    }
    Ok(reply)
}

fn look(theme: &ThemeConfig, scale: u32) -> Look {
    Look {
        text: if std::env::var_os("TRELLIS_DRAWER_PICTURES").is_some() {
            TextRenderer::system(&theme.font_family)
        } else {
            Arc::new(TextRenderer::pixel_fallback())
        },
        theme: ResolvedTheme::from_config(theme),
        scale,
    }
}

fn picture(name: &str, look: &Look, model: &mut Model, view: &mut View) -> TestResult {
    let (w, h) = (WIDTH * look.scale, HEIGHT * look.scale);
    let mut pixels = vec![0; usize::try_from(w * h * 4)?];
    let reveal = model.reveal.take();
    render(&mut pixels, (w, h), look, model, view, reveal);
    for (_, id) in view.wells() {
        assert!(model.pictures.contains_key(id));
    }
    let Some(dir) = std::env::var_os("TRELLIS_DRAWER_PICTURES").map(PathBuf::from) else {
        return Ok(());
    };
    for pixel in pixels.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
    }
    let mut image = Framebuffer::new(
        w,
        h,
        RgbaColor {
            r: 0,
            g: 0,
            b: 0,
            a: 255,
        },
    );
    image.blit_rgba(0, 0, w, h, &pixels);
    image.write_png(&dir.join(format!("{name}.png")))?;
    Ok(())
}

fn themes() -> [(&'static str, ThemeConfig); 2] {
    let day = ThemeConfig {
        background: "#F4F1EA".to_owned(),
        foreground: "#2B2A27".to_owned(),
        accent: "#2F6F5E".to_owned(),
        muted: "#77736A".to_owned(),
        urgent: "#B4521F".to_owned(),
        privacy_indicator: "#B03030".to_owned(),
        ..ThemeConfig::default()
    };
    [("dark", ThemeConfig::default()), ("light", day)]
}

fn example(name: &str) -> Result<String, std::io::Error> {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let file = format!("../trellis-rhai-host/examples/widgets/{name}.rhai");
    std::fs::read_to_string(dir.join(file))
}

fn open(reply: Reply) -> Model {
    let mut model = Model::default();
    model.set_gate(Gate::Open);
    model.take(reply, Instant::now());
    model
}

fn view() -> View {
    View::with_keyboard()
}

#[test]
fn pictures_of_the_drawer() -> TestResult {
    let (day, focus, machine, system) = (
        example("day")?,
        example("focus")?,
        example("machine")?,
        example("system")?,
    );
    let long = "Everything I need to remember before";
    let many = [
        (
            "Today",
            "The time, the battery and a countdown to the end of work",
            day.as_str(),
        ),
        ("Focus", "A focus timer that counts your rounds", &focus),
        (
            long,
            "A description that goes on for quite a while, so that it has to be shortened \
                somewhere, and nobody would want to read all of it here anyway",
            RUDE,
        ),
        ("Machine", "Processor, memory and temperature", &machine),
        ("Broken", "", BROKEN),
        (
            "System",
            "Volume, battery, windows and the microphone",
            &system,
        ),
    ];
    let ready = |id: u32, title: &str, about: &str| Ready {
        id,
        title: title.to_owned(),
        about: about.to_owned(),
    };
    for (theme, config) in themes() {
        let look = look(&config, 2);
        let named = |name: &str| format!("drawer-{name}-{theme}");

        let mut none = Reply {
            state: State::Ready,
            ..Reply::default()
        };
        none.ready = trellis_shell::gallery::ready::ALL
            .iter()
            .zip(0..)
            .map(|(r, id)| ready(id, r.title, r.about))
            .collect();
        picture(&named("zero"), &look, &mut open(none.clone()), &mut view())?;

        let mut one = reply(&look, &named("one"), many.get(..1).unwrap_or_default())?;
        one.ready = none.ready.iter().skip(1).cloned().collect();
        let mut model = open(one);
        model.asking = Asking::Running("conjuring \"Tea timer\"...".to_owned());
        picture(&named("one"), &look, &mut model, &mut view())?;

        let mut hidden = reply(&look, &named("hidden"), many.get(..2).unwrap_or_default())?;
        hidden.hidden = true;
        for tool in &mut hidden.tools {
            tool.hidden = tool.on_screen;
        }
        picture(&named("hidden"), &look, &mut open(hidden), &mut view())?;

        let mut all = reply(&look, &named("many"), &many)?;
        all.closed = vec![Closed {
            id: 900,
            title: "Shopping list".to_owned(),
            when: "5 min ago".to_owned(),
            was_kept: false,
        }];
        all.deleted = vec![Closed {
            id: 901,
            title: "Tea timer".to_owned(),
            when: "tomorrow, 2:05 PM".to_owned(),
            was_kept: true,
        }];
        all.undo = Some(format!("Took \u{201c}{long}\u{201d} off the screen"));
        let large = all.large.take();
        let mut model = open(all);
        let first = model
            .lists()
            .and_then(|l| l.tools.first())
            .map_or(0, |t| t.id);
        model.focus_on(Target::Widget(first, Button::Screen));
        let mut scrolled = view();
        picture(&named("many"), &look, &mut model, &mut scrolled)?;
        scrolled.scroll_by(1500.0);
        picture(&named("many-middle"), &look, &mut model, &mut scrolled)?;
        scrolled.scroll_by(1e9);
        picture(&named("many-end"), &look, &mut model, &mut scrolled)?;
        model.activate(Target::Widget(first, Button::Place), Instant::now());
        picture(&named("placing"), &look, &mut model, &mut view())?;
        let second = model
            .lists()
            .and_then(|l| l.tools.get(1))
            .map_or(0, |t| t.id);
        let later = Instant::now() + std::time::Duration::from_secs(9);
        model.activate(Target::Widget(second, Button::Open), later);
        model.large = large;
        picture(&named("open"), &look, &mut model, &mut view())?;
        model.changed_since = true;
        picture(&named("open-changed"), &look, &mut model, &mut view())?;
        model.set_gate(Gate::Blackout);
        picture(&named("blackout"), &look, &mut model, &mut view())?;
    }
    Ok(())
}

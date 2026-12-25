//! The example widgets in `trellis-rhai-host/examples/widgets` work, and their pictures.
//!
//! `TRELLIS_WIDGET_PICTURES=DIR cargo test -p trellis-shell --test widget_examples` writes
//! them at twice the size, as shown in `docs/screenshots`.

use std::path::PathBuf;

use chrono::{Local, TimeZone as _};
use serde_json::json;
use trellis_proto::{StateSnapshot, TrellisConfig};
use trellis_rhai_host::api::state::state_map;
use trellis_rhai_host::{RhaiHost, SystemReadings, WidgetInput, WidgetStorage};
use trellis_shell::ResolvedTheme;
use trellis_shell::text::TextRenderer;
use trellis_shell::widgets::card::{Card, Contents, Menu};
use trellis_shell::widgets::preview;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const DAY: &str = include_str!("../../trellis-rhai-host/examples/widgets/day.rhai");
const FOCUS: &str = include_str!("../../trellis-rhai-host/examples/widgets/focus.rhai");
const MACHINE: &str = include_str!("../../trellis-rhai-host/examples/widgets/machine.rhai");

/// 14:05 on a working day, on a laptop doing something.
fn input() -> Result<WidgetInput, Box<dyn std::error::Error>> {
    let mut snapshot = StateSnapshot::default();
    snapshot.power.battery_pct = Some(82);
    let history: Vec<f64> = (0..60_u8)
        .map(|n| f64::from(12 + n % 13 * 2 + n / 9 % 3 * 14))
        .collect();
    let readings = SystemReadings {
        cpu_pct: Some(34.0),
        memory_pct: Some(61.0),
        temperature_c: Some(78.0),
        uptime_secs: Some(97_200),
        cpu_history: history,
        ..SystemReadings::default()
    };
    Ok(WidgetInput {
        blackout: false,
        state: state_map(&snapshot, &readings),
        now: Local
            .with_ymd_and_hms(2026, 12, 23, 14, 5, 0)
            .earliest()
            .ok_or("no such time")?,
        twelve_hour: true,
        storage: WidgetStorage::default(),
    })
}

fn card(title: &str, script: &str, input: &WidgetInput) -> Result<Card, String> {
    let host = RhaiHost::default();
    let checked = host
        .compile(script)
        .and_then(|script| host.check(&script, input))
        .map_err(|e| format!("{title}: {e}"))?;
    Ok(Card::at_rest(
        title,
        Contents::Tree(checked.tree),
        checked.width,
    ))
}

#[test]
fn the_examples_work_and_can_be_drawn() -> TestResult {
    let config = TrellisConfig::default().theme;
    let look = preview::look(
        TextRenderer::system(&config.font_family),
        ResolvedTheme::from_config(&config),
    );
    let idle = input()?;
    let mut running = input()?;
    running.storage = serde_json::from_value(json!({
        "ends": running.now.timestamp() + 1099, "length": 1500, "rounds": 3
    }))?;
    let mut over = input()?;
    over.storage = serde_json::from_value(json!({ "ends": over.now.timestamp() - 5 }))?;

    let day = card("Today", DAY, &idle)?;
    let machine = card("Machine", MACHINE, &idle)?;
    let ready = card("Focus", FOCUS, &idle)?;
    let done = card("Focus", FOCUS, &over)?;
    let mut focus = card("Focus", FOCUS, &running)?;
    let trouble = card("Broken", "let a = 1;\nnope(a)", &idle);
    assert!(trouble.is_err_and(|e| e.contains("line 2")));
    for shown in [&day, &focus, &machine, &ready, &done] {
        assert_eq!(shown.too_tall(&look), None, "{}", shown.title);
    }

    // As with the pointer on it and its menu open.
    let resting = focus.clone();
    focus.hovered = true;
    focus.menu = Menu::Open;
    let mut problem = ready.clone();
    problem.contents = Contents::Problem(
        "Rhai runtime error: Function not found: nope (i64) (line 2, position 1)".to_owned(),
    );
    let pictures = [
        ("trellis-widgets.png", vec![&day, &resting, &machine]),
        (
            "trellis-widget-menu.png",
            vec![&focus, &ready, &done, &problem],
        ),
    ];
    let dir = std::env::var_os("TRELLIS_WIDGET_PICTURES").map(PathBuf::from);
    for (name, cards) in pictures {
        let png = preview::picture(&cards, &look)?;
        if let Some(dir) = &dir {
            std::fs::write(dir.join(name), png)?;
        }
    }
    Ok(())
}

//! Adversarial tests for `trellis-rhai-host`: Rhai sandboxing, Privacy Blackout refusal,
//! UI tree bounds, and the full SQLite Quiet Tool Archive lifecycle (Cold Storage, Forget /
//! Compost `ConceptCard`, and graduation into *Rusty Window*).

use std::error::Error;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use trellis_proto::tool_lifecycle::{ConceptCard, ToolStage, ToolSurfaceMode};
use trellis_proto::{
    AudioState, BatteryStatus, PowerProfile, PowerState, PrivacyState, StateSnapshot,
};
use trellis_rhai_host::{
    BadgeTone, DEFAULT_GRADUATION_THRESHOLD, MAX_SPARKLINE_POINTS, MAX_UI_NODES, MAX_UI_TREE_TEXT,
    RhaiHost, RhaiHostError, SandboxLimits, ToolArchiveStore, UiNode, normalize_package_name,
};

type TestResult = Result<(), Box<dyn Error>>;

static NEXT_TMP_ID: AtomicU64 = AtomicU64::new(1);

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(prefix: &str) -> Result<Self, std::io::Error> {
        let id = NEXT_TMP_ID.fetch_add(1, Ordering::Relaxed);
        let pid = std::process::id();
        let path = std::env::temp_dir().join(format!("trellis-rhai-{prefix}-{pid}-{id}"));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path)?;
        Ok(Self { path })
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

const STATUS_MONITOR_SCRIPT: &str = r#"
    let vol = state.audio.sink_volume_pct;
    let bat = if state.power.battery_pct == () { 100 } else { state.power.battery_pct };
    ui_column([
        ui_heading("System Status Monitor"),
        ui_row([
            ui_metric("Volume", `${vol}`, "%"),
            ui_metric("Battery", `${bat}`, "%"),
            ui_badge(state.power.profile, "accent")
        ]),
        ui_progress("Battery Level", bat / 100.0),
        ui_sparkline("Load", [0.2, 0.35, 0.5, 0.4]),
        ui_separator(),
        ui_label("Slide-out ephemeral sprout")
    ])
"#;

#[test]
fn rhai_host_renders_status_monitor_sprout_from_live_state_snapshot() -> TestResult {
    let host = RhaiHost::default();
    let snapshot = StateSnapshot {
        audio: AudioState {
            default_sink_name: Some("Studio Monitors".to_owned()),
            sink_volume_pct: 64,
            sink_muted: false,
            ..AudioState::default()
        },
        power: PowerState {
            battery_pct: Some(82),
            battery_status: BatteryStatus::Discharging,
            on_ac_power: false,
            lid_closed: false,
            profile: PowerProfile::Balanced,
        },
        ..StateSnapshot::default()
    };

    let tree = host.render_sprout(STATUS_MONITOR_SCRIPT, &snapshot)?;
    let count = tree.validate_and_count()?;
    assert_eq!(count, 10);

    let UiNode::Column { children } = tree else {
        return Err("expected root Column".into());
    };
    assert_eq!(
        children.first(),
        Some(&UiNode::Heading {
            text: "System Status Monitor".to_owned()
        })
    );
    assert_eq!(
        children.get(1),
        Some(&UiNode::Row {
            children: vec![
                UiNode::Metric {
                    label: "Volume".to_owned(),
                    value: "64".to_owned(),
                    unit: "%".to_owned(),
                },
                UiNode::Metric {
                    label: "Battery".to_owned(),
                    value: "82".to_owned(),
                    unit: "%".to_owned(),
                },
                UiNode::Badge {
                    label: "Balanced".to_owned(),
                    tone: BadgeTone::Accent,
                },
            ]
        })
    );
    Ok(())
}

#[test]
fn rhai_sandbox_stops_infinite_loops_blocks_eval_and_enforces_privacy_blackout() {
    let host = RhaiHost::new(SandboxLimits {
        max_operations: 500,
        ..SandboxLimits::default()
    });
    assert_eq!(host.limits().max_operations, 500);

    let snap = StateSnapshot::default();

    // 1. Infinite loop halts cleanly with OperationLimitExceeded.
    assert!(matches!(
        host.render_sprout("loop { let x = 1 + 1; }", &snap),
        Err(RhaiHostError::OperationLimitExceeded { limit: 500 })
    ));

    // 2. Dynamic `eval` is disabled.
    assert!(matches!(
        host.render_sprout(r#"eval("ui_separator()")"#, &snap),
        Err(RhaiHostError::ScriptCompile(_) | RhaiHostError::ScriptRuntime(_))
    ));

    // 3. Privacy Blackout refuses sprout evaluation outright.
    let private_snap = StateSnapshot {
        privacy: PrivacyState {
            active: true,
            ..PrivacyState::default()
        },
        ..StateSnapshot::default()
    };
    assert!(matches!(
        host.render_sprout(STATUS_MONITOR_SCRIPT, &private_snap),
        Err(RhaiHostError::BlockedByPrivacyBlackout)
    ));
}

#[test]
fn rhai_sandbox_cannot_import_script_files_from_disk() -> TestResult {
    let dir = std::env::temp_dir().join(format!("trellis-rhai-import-{}", std::process::id()));
    std::fs::create_dir_all(&dir)?;
    let module = dir.join("planted.rhai");
    // If imports worked, this module would happily render a valid UI node.
    std::fs::write(&module, "fn node() { ui_separator() }")?;
    let script = format!(
        "import {:?} as m; m::node()",
        module.with_extension("").display().to_string()
    );
    let result = RhaiHost::default().render_sprout(&script, &StateSnapshot::default());
    let _ = std::fs::remove_dir_all(&dir);
    assert!(
        result.is_err(),
        "sprouts must have no filesystem module access, got {result:?}"
    );
    Ok(())
}

#[test]
fn ui_tree_validation_rejects_oversized_trees_bad_progress_and_non_finite_sparklines() {
    let too_many = UiNode::Column {
        children: vec![UiNode::Separator; MAX_UI_NODES],
    };
    assert!(matches!(
        too_many.validate_and_count(),
        Err(RhaiHostError::InvalidUiTree(_))
    ));

    // Each text is allowed, all of them together are not.
    let texts = |count| UiNode::Column {
        children: vec![
            UiNode::Heading {
                text: "x".repeat(MAX_UI_TREE_TEXT / 8)
            };
            count
        ],
    };
    assert!(texts(8).validate_and_count().is_ok());
    assert!(matches!(
        texts(9).validate_and_count(),
        Err(RhaiHostError::TextLimitExceeded { .. })
    ));

    let bad_progress = UiNode::ProgressBar {
        label: "CPU".to_owned(),
        fraction: 1.5,
        tone: trellis_rhai_host::BadgeTone::Accent,
    };
    assert!(matches!(
        bad_progress.validate_and_count(),
        Err(RhaiHostError::InvalidUiTree(_))
    ));

    let nan_spark = UiNode::Sparkline {
        label: "Net".to_owned(),
        values: vec![1.0, f64::NAN],
    };
    assert!(matches!(
        nan_spark.validate_and_count(),
        Err(RhaiHostError::InvalidUiTree(_))
    ));

    let huge_spark = UiNode::Sparkline {
        label: "Net".to_owned(),
        values: vec![0.5; MAX_SPARKLINE_POINTS + 1],
    };
    assert!(matches!(
        huge_spark.validate_and_count(),
        Err(RhaiHostError::InvalidUiTree(_))
    ));
}

#[test]
fn quiet_tool_archive_full_cold_storage_forget_and_rusty_window_graduation() -> TestResult {
    let tmp = TempDir::new("archive")?;
    let db_path = tmp.path.join("archive/tools.db");
    let store = ToolArchiveStore::open(&db_path)?;

    // 1. User: "Make me a status monitor for my system."
    let monitor = store.create_ephemeral(
        "status-monitor",
        "System Status Monitor",
        "Slide-out CPU, audio, and battery monitor",
        ToolSurfaceMode::SlideOut,
        STATUS_MONITOR_SCRIPT,
    )?;
    assert_eq!(
        monitor.stage,
        ToolStage::Ephemeral {
            surface: ToolSurfaceMode::SlideOut
        }
    );
    assert_eq!(monitor.surface_mode, ToolSurfaceMode::SlideOut);
    assert!(!monitor.should_suggest_graduation());

    // Duplicate active slug MUST collide.
    assert!(matches!(
        store.create_ephemeral(
            "status-monitor",
            "Duplicate",
            "Should fail",
            ToolSurfaceMode::SlideOut,
            "ui_separator()"
        ),
        Err(RhaiHostError::ActiveSlugCollision { .. })
    ));

    // 2. Three weeks later: summon & adapt into network monitor too -> suggests graduation!
    let summoned = store.summon_active("status-monitor")?;
    assert_eq!(summoned.recall_count, 1);
    let _ = store.summon_active("status-monitor")?;
    let adapted = store.adapt_active(
        "status-monitor",
        "Slide-out system + network throughput monitor",
        STATUS_MONITOR_SCRIPT,
    )?;
    assert_eq!(
        adapted.tool.recall_count + adapted.tool.adaptation_count,
        DEFAULT_GRADUATION_THRESHOLD
    );
    assert!(adapted.suggest_graduation);

    // 3. User: "Put that in cold storage until I decide I want that app again."
    let cold = store.move_to_cold_storage("status-monitor")?;
    assert!(matches!(cold.stage, ToolStage::ColdStorage { .. }));
    assert_eq!(store.find_active_by_slug("status-monitor")?, None);

    // Now a brand-new active `"status-monitor"` can be created with ZERO confusion!
    let monitor_v2 = store.create_ephemeral(
        "status-monitor",
        "Minimal Thermal Monitor",
        "Quick GPU temp check",
        ToolSurfaceMode::SlideOut,
        "ui_label(\"GPU: 54C\")",
    )?;
    assert_ne!(monitor_v2.id, cold.id);

    // 4. User: "Forget that second app" -> deletes code, retains ConceptCard!
    let card = ConceptCard {
        summary: "Quick slide-out GPU temperature monitor".to_owned(),
        useful_feeds: vec!["sys.hwmon.gpu_temp".to_owned()],
        lessons: vec!["prefers compact slide-out single metric".to_owned()],
    };
    let _ = store.forget_and_compost("status-monitor", card.clone())?;
    assert_eq!(store.find_active_by_slug("status-monitor")?, None);
    assert_eq!(store.get_by_id(monitor_v2.id)?, None);

    // Reference DB search finds BOTH the Cold Storage original AND the composted ConceptCard!
    let found = store.search_reference_db("monitor", false)?;
    assert_eq!(found.cold_storage_tools.len(), 1);
    assert_eq!(found.concept_cards, vec![card]);

    // Privacy Blackout blocks reference DB queries outright.
    assert!(matches!(
        store.search_reference_db("monitor", true),
        Err(RhaiHostError::BlockedByPrivacyBlackout)
    ));

    // 5. Restore the original from Cold Storage and graduate it into "Rusty Window"!
    let restored = store.restore_from_cold_storage(cold.id, None)?;
    assert_eq!(
        restored.stage,
        ToolStage::Ephemeral {
            surface: ToolSurfaceMode::SlideOut
        }
    );
    assert_eq!(normalize_package_name("Rusty Window")?, "rusty-window");

    let repo_dir = tmp.path.join("projects/rusty-window");
    let graduated = store.graduate_to_project("status-monitor", "Rusty Window", &repo_dir)?;
    assert_eq!(graduated.package_name, "rusty-window");
    assert!(matches!(
        graduated.tool.stage,
        ToolStage::GraduatedProject { .. }
    ));
    assert_eq!(
        graduated.tool.graduation_repo_name.as_deref(),
        Some("rusty-window")
    );
    assert_eq!(graduated.generated_files.len(), 4);
    for path in &graduated.generated_files {
        assert!(
            path.is_file(),
            "expected scaffolded file {}",
            path.display()
        );
    }
    let cargo_contents = fs::read_to_string(repo_dir.join("Cargo.toml"))?;
    assert!(cargo_contents.contains("name = \"rusty-window\""));
    Ok(())
}

#[test]
fn graduation_scaffold_neutralizes_code_injection_in_names_and_descriptions() -> TestResult {
    let tmp = TempDir::new("inject")?;
    let store = ToolArchiveStore::open(&tmp.path.join("tools.db"))?;
    let description = "Monitor\"\nfn injected_desc() {}\n// \\ trailing \u{202e}bidi\r\n[dependencies]\nevil = \"1\"";
    let _ = store.create_ephemeral(
        "inject-me",
        "Inject Me",
        description,
        ToolSurfaceMode::SlideOut,
        STATUS_MONITOR_SCRIPT,
    )?;
    let repo_dir = tmp.path.join("projects/evil");
    let _ = store.graduate_to_project("inject-me", "Evil\nfn injected_name() {}\n//", &repo_dir)?;

    // Cargo.toml parses and round-trips the description byte-for-byte, with no smuggled
    // dependency table entries.
    let cargo: toml::Table = fs::read_to_string(repo_dir.join("Cargo.toml"))?.parse()?;
    let package = cargo
        .get("package")
        .and_then(toml::Value::as_table)
        .ok_or("missing [package]")?;
    assert_eq!(
        package.get("description").and_then(toml::Value::as_str),
        Some(description)
    );
    let deps = cargo
        .get("dependencies")
        .and_then(toml::Value::as_table)
        .ok_or("missing [dependencies]")?;
    let mut dep_names: Vec<&str> = deps.keys().map(String::as_str).collect();
    dep_names.sort_unstable();
    assert_eq!(dep_names, vec!["eframe", "egui"]);

    // main.rs: no injected item ever starts a line; the description survives as a literal.
    let main_rs = fs::read_to_string(repo_dir.join("src/main.rs"))?;
    for line in main_rs.lines() {
        let trimmed = line.trim_start();
        assert!(
            !trimmed.starts_with("fn injected") && !trimmed.starts_with("[dependencies]"),
            "injected code escaped a comment: {line:?}"
        );
    }
    assert!(!main_rs.contains('\r'));
    assert!(!main_rs.contains('\u{202e}'));
    assert!(main_rs.contains(&format!(
        "const ORIGINAL_DESCRIPTION: &str = {description:?};"
    )));
    assert_eq!(
        main_rs.lines().next(),
        Some(
            "//! Evil fn injected_name() {} // — graduated from Trellis Desktop ephemeral sprout `inject-me`."
        )
    );
    Ok(())
}

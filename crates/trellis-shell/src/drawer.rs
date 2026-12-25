//! Rhai `UiNode` slide-out drawer (`trellis-shell --drawer`) for ephemeral sprouts and
//! quick desktop controls.
//!
//! Evaluates sandboxed Rhai scripts through [`trellis_rhai_host::RhaiHost`] against the live
//! [`trellis_proto::StateSnapshot`] streamed from `trellis-supervisor` and renders the
//! resulting [`trellis_rhai_host::UiNode`] AST directly in `egui` using [`ResolvedTheme`].
//! During Privacy Blackout, Rhai evaluation is refused by the sandbox and suspended cleanly.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use egui::{Align2, Color32, CornerRadius, Frame, Margin, Pos2, Rect, RichText, Stroke, Ui, Vec2};
use trellis_proto::{PowerProfile, StateSnapshot};
use trellis_rhai_host::{BadgeTone, RhaiHost, RhaiHostError, SandboxLimits, UiNode};

use crate::theme::ResolvedTheme;

/// Maximum user `.rhai` sprout script size loaded from `~/.config/trellis/sprouts/`.
const MAX_SPROUT_SCRIPT_BYTES: u64 = 64 * 1024;
/// Maximum number of user `.rhai` sprouts loaded into the drawer switcher.
const MAX_USER_SPROUTS: usize = 32;

/// Built-in live System Sprout rendered through [`RhaiHost`] when no custom sprout is active
/// (or always available as the first tab in the drawer).
pub const BUILTIN_SYSTEM_SPROUT_SCRIPT: &str = r#"
let vol = state.audio.sink_volume_pct;
let vol_str = if state.audio.sink_muted { "Muted" } else { `${vol}` };
let vol_unit = if state.audio.sink_muted { "" } else { "%" };
let vol_frac = if vol > 100 { 1.0 } else if vol < 0 { 0.0 } else { vol / 100.0 };

let bat = state.power.battery_pct;
let bat_str = if bat == () { "AC" } else { `${bat}` };
let bat_unit = if bat == () { "" } else { "%" };
let bat_frac = if bat == () { 1.0 } else if bat > 100 { 1.0 } else if bat < 0 { 0.0 } else { bat / 100.0 };

let mic_badge = if state.audio.mic_hot {
    ui_badge("MIC HOT", "danger")
} else {
    ui_badge("MIC IDLE", "success")
};

let power_badge = if state.power.on_ac_power {
    ui_badge("AC POWER", "accent")
} else {
    ui_badge("BATTERY", "neutral")
};

ui_column([
    ui_heading("System Sprout"),
    ui_row([mic_badge, power_badge, ui_badge(state.power.profile, "neutral")]),
    ui_separator(),
    ui_row([
        ui_metric("Volume", vol_str, vol_unit),
        ui_metric("Battery", bat_str, bat_unit),
        ui_metric("Windows", `${state.wm.window_count}`, "")
    ]),
    ui_progress("Audio Output", vol_frac),
    ui_progress("Battery Charge", bat_frac),
    ui_separator(),
    ui_label(`Workspace ${state.wm.workspace}`)
])
"#;

/// A named Rhai sprout available in the slide-out drawer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DrawerSprout {
    /// Short display title shown in the tab strip.
    pub name: String,
    /// Rhai script source evaluated via [`RhaiHost::render_sprout`].
    pub script: String,
    /// `true` for the built-in system sprout; `false` for user-authored `.rhai` scripts.
    pub builtin: bool,
}

/// Interactive state for the `trellis-shell --drawer` slide-out panel.
pub struct DrawerState {
    host: RhaiHost,
    sprouts: Vec<DrawerSprout>,
    selected: usize,
    volume_history: VecDeque<f64>,
    sprouts_dir: Option<PathBuf>,
}

impl Default for DrawerState {
    fn default() -> Self {
        Self::new(default_sprouts_dir())
    }
}

impl DrawerState {
    /// Creates a new [`DrawerState`], loading the built-in System Sprout plus any `.rhai`
    /// scripts found in `sprouts_dir`.
    #[must_use]
    pub fn new(sprouts_dir: Option<PathBuf>) -> Self {
        let mut state = Self {
            host: RhaiHost::new(SandboxLimits::default()),
            sprouts: Vec::new(),
            selected: 0,
            volume_history: VecDeque::with_capacity(32),
            sprouts_dir,
        };
        state.reload_sprouts();
        state
    }

    /// Reloads the built-in sprout and any `.rhai` files in the configured sprouts directory.
    pub fn reload_sprouts(&mut self) {
        let mut list = vec![DrawerSprout {
            name: "System".to_owned(),
            script: BUILTIN_SYSTEM_SPROUT_SCRIPT.to_owned(),
            builtin: true,
        }];
        if let Some(ref dir) = self.sprouts_dir {
            list.extend(load_user_sprouts_from_dir(dir));
        }
        self.sprouts = list;
        if self.selected >= self.sprouts.len() {
            self.selected = 0;
        }
    }

    /// Records a live audio volume sample so the drawer can display an activity sparkline.
    pub fn record_telemetry(&mut self, snapshot: &StateSnapshot) {
        if self.volume_history.len() >= 32 {
            let _ = self.volume_history.pop_front();
        }
        self.volume_history
            .push_back(f64::from(snapshot.audio.sink_volume_pct));
    }

    /// Evaluates the currently selected sprout against `snapshot` inside the Rhai sandbox.
    ///
    /// # Errors
    /// Propagates [`RhaiHostError`] (including [`RhaiHostError::BlockedByPrivacyBlackout`]).
    pub fn evaluate_selected(&self, snapshot: &StateSnapshot) -> trellis_rhai_host::Result<UiNode> {
        let script = self
            .sprouts
            .get(self.selected)
            .map_or(BUILTIN_SYSTEM_SPROUT_SCRIPT, |s| s.script.as_str());
        self.host.render_sprout(script, snapshot)
    }

    /// Returns the list of loaded sprouts.
    #[must_use]
    pub fn sprouts(&self) -> &[DrawerSprout] {
        &self.sprouts
    }
}

/// Default directory for user-authored Rhai drawer sprouts (`~/.config/trellis/sprouts`).
#[must_use]
pub fn default_sprouts_dir() -> Option<PathBuf> {
    trellis_proto::xdg::trellis_path(trellis_proto::xdg::BaseDir::Config, "sprouts")
}

/// Loads sorted, bounded `.rhai` sprout scripts from `dir` (silently skipping missing dirs,
/// non-`.rhai` files, and oversized scripts).
#[must_use]
pub fn load_user_sprouts_from_dir(dir: &Path) -> Vec<DrawerSprout> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut paths: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| p.extension().and_then(|e| e.to_str()) == Some("rhai"))
        .collect();
    paths.sort();

    let mut out = Vec::new();
    for path in paths.into_iter().take(MAX_USER_SPROUTS) {
        let Ok(meta) = std::fs::metadata(&path) else {
            continue;
        };
        if !meta.is_file() || meta.len() > MAX_SPROUT_SCRIPT_BYTES {
            continue;
        }
        let Ok(script) = std::fs::read_to_string(&path) else {
            continue;
        };
        let name = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("sprout")
            .to_owned();
        out.push(DrawerSprout {
            name,
            script,
            builtin: false,
        });
    }
    out
}

/// Stack of the thread that waits for one command ([`spawn_detached`]); it only waits.
const REAPER_STACK_BYTES: usize = 64 * 1024;

/// Returns the next `powerprofilesctl` profile name in the cycle
/// (`balanced` -> `performance` -> `power-saver` -> `balanced`).
#[must_use]
pub const fn next_power_profile_name(current: PowerProfile) -> &'static str {
    match current {
        PowerProfile::Balanced => "performance",
        PowerProfile::Performance => "power-saver",
        PowerProfile::PowerSaver => "balanced",
    }
}

/// Spawns a detached control command (`wpctl`, `busctl`, `trellis-shell`) without blocking the
/// UI thread.
///
/// A small thread waits for the command to end. Without that, every finished one would stay in
/// the process table as a zombie for as long as the bar runs. Failures are logged.
pub fn spawn_detached(program: &str, args: &[&str]) {
    let spawned = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
    let mut child = match spawned {
        Ok(child) => child,
        Err(err) => {
            tracing::warn!(%program, error = %err, "could not start a command");
            return;
        }
    };
    let waiter = std::thread::Builder::new()
        .name("trellis-reap".to_owned())
        .stack_size(REAPER_STACK_BYTES)
        .spawn(move || {
            let _ = child.wait();
        });
    if let Err(err) = waiter {
        tracing::warn!(%program, error = %err, "nothing waits for this command to end");
    }
}

/// Requests a system power-profile change via `busctl` (`org.freedesktop.UPower.PowerProfiles`
/// with fallback to `net.hadess.PowerProfiles` and `powerprofilesctl`) in a detached shell.
pub fn set_power_profile_detached(profile: &'static str) {
    let cmd = format!(
        "busctl set-property org.freedesktop.UPower.PowerProfiles \
         /org/freedesktop/UPower/PowerProfiles org.freedesktop.UPower.PowerProfiles \
         ActiveProfile s {profile} 2>/dev/null \
         || busctl set-property net.hadess.PowerProfiles \
         /net/hadess/PowerProfiles net.hadess.PowerProfiles \
         ActiveProfile s {profile} 2>/dev/null \
         || powerprofilesctl set {profile} 2>/dev/null || true"
    );
    spawn_detached("sh", &["-c", &cmd]);
}

/// Renders the complete Rhai slide-out drawer UI in `egui`.
///
/// Returns `true` if the user clicked the drawer's Close (`X`) button.
pub fn render_drawer_ui(
    ui: &mut Ui,
    drawer: &mut DrawerState,
    snapshot: &StateSnapshot,
    theme: &ResolvedTheme,
    connected: bool,
) -> bool {
    drawer.record_telemetry(snapshot);
    let mut close_requested = false;

    ui.horizontal(|ui| {
        ui.label(
            RichText::new("TRELLIS DRAWER")
                .strong()
                .color(theme.accent)
                .size(15.0),
        );
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui.small_button("Close").clicked() {
                close_requested = true;
            }
            if ui.small_button("Reload").clicked() {
                drawer.reload_sprouts();
            }
            let status_txt = if connected { "LIVE" } else { "OFFLINE" };
            let status_col = if connected { theme.accent } else { theme.muted };
            ui.label(RichText::new(status_txt).small().color(status_col));
        });
    });

    ui.separator();

    // Quick interactive Audio & Power controls.
    ui.horizontal(|ui| {
        if ui.small_button("Mute").clicked() {
            spawn_detached("wpctl", &["set-mute", "@DEFAULT_AUDIO_SINK@", "toggle"]);
        }
        if ui.small_button("Vol -").clicked() {
            spawn_detached("wpctl", &["set-volume", "@DEFAULT_AUDIO_SINK@", "5%-"]);
        }
        if ui.small_button("Vol +").clicked() {
            spawn_detached(
                "wpctl",
                &["set-volume", "-l", "1.5", "@DEFAULT_AUDIO_SINK@", "5%+"],
            );
        }
        let next_prof = next_power_profile_name(snapshot.power.profile);
        if ui
            .small_button(format!("Power: {:?}", snapshot.power.profile))
            .clicked()
        {
            set_power_profile_detached(next_prof);
        }
    });

    // Sprout tab bar.
    if drawer.sprouts.len() > 1 {
        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| {
            for (idx, sprout) in drawer.sprouts.iter().enumerate() {
                let selected = idx == drawer.selected;
                let label = if selected {
                    RichText::new(&sprout.name).strong().color(theme.accent)
                } else {
                    RichText::new(&sprout.name).color(theme.foreground)
                };
                if ui.selectable_label(selected, label).clicked() {
                    drawer.selected = idx;
                }
            }
        });
    }

    ui.separator();

    egui::ScrollArea::vertical().show(ui, |ui| match drawer.evaluate_selected(snapshot) {
        Ok(tree) => {
            render_ui_node(ui, &tree, theme);
            if drawer.volume_history.len() >= 2 {
                ui.add_space(8.0);
                let spark = UiNode::Sparkline {
                    label: "Volume Trend".to_owned(),
                    values: drawer.volume_history.iter().copied().collect(),
                };
                render_ui_node(ui, &spark, theme);
            }
        }
        Err(RhaiHostError::BlockedByPrivacyBlackout) => {
            Frame::new()
                .fill(theme.privacy_indicator)
                .corner_radius(CornerRadius::same(6))
                .inner_margin(Margin::same(10))
                .show(ui, |ui| {
                    ui.label(
                        RichText::new("PRIVACY BLACKOUT ACTIVE")
                            .strong()
                            .color(theme.background),
                    );
                    ui.label(
                        RichText::new("Sandboxed Rhai sprouts are suspended until blackout ends.")
                            .color(theme.background),
                    );
                });
        }
        Err(err) => {
            ui.label(
                RichText::new(format!("Sprout error: {err}"))
                    .color(theme.urgent)
                    .small(),
            );
        }
    });
    close_requested
}

/// Recursively renders a validated [`UiNode`] AST inside `ui` using `theme`.
pub fn render_ui_node(ui: &mut Ui, node: &UiNode, theme: &ResolvedTheme) {
    match node {
        UiNode::Column { children } => {
            ui.vertical(|ui| {
                for child in children {
                    render_ui_node(ui, child, theme);
                    ui.add_space(4.0);
                }
            });
        }
        UiNode::Row { children } => {
            ui.horizontal_wrapped(|ui| {
                for child in children {
                    render_ui_node(ui, child, theme);
                }
            });
        }
        UiNode::Heading { text } => {
            ui.label(RichText::new(text).strong().size(16.0).color(theme.accent));
        }
        UiNode::Label { text, tone } => {
            ui.label(RichText::new(text).color(text_color(*tone, theme)));
        }
        UiNode::Big { text, tone } => {
            let text = RichText::new(text).size(32.0);
            ui.label(text.color(text_color(*tone, theme)));
        }
        UiNode::Ring {
            fraction,
            text,
            label,
            ..
        } => {
            // The drawer has no ring; a bar says the same.
            ui.label(RichText::new(label).small().color(theme.muted));
            #[allow(clippy::cast_possible_truncation)]
            let fraction = fraction.clamp(0.0, 1.0) as f32;
            ui.add(
                egui::ProgressBar::new(fraction)
                    .fill(theme.accent)
                    .text(text),
            );
        }
        // Controls work on the desktop widget, which is where the script keeps its state.
        UiNode::Button { label, .. } => {
            ui.add_enabled(false, egui::Button::new(label));
        }
        UiNode::Checkbox { label, checked, .. } => {
            let mut ticked = *checked;
            ui.add_enabled(false, egui::Checkbox::new(&mut ticked, label));
        }
        UiNode::Metric { label, value, unit } => {
            Frame::new()
                .fill(theme.panel_surface())
                .stroke(Stroke::new(1.0, theme.muted))
                .corner_radius(CornerRadius::same(4))
                .inner_margin(Margin::symmetric(8, 6))
                .show(ui, |ui| {
                    ui.vertical(|ui| {
                        ui.label(RichText::new(label).small().color(theme.muted));
                        ui.label(
                            RichText::new(format!("{value}{unit}"))
                                .strong()
                                .size(15.0)
                                .color(theme.foreground),
                        );
                    });
                });
        }
        UiNode::ProgressBar {
            label, fraction, ..
        } => {
            #[allow(clippy::cast_possible_truncation)]
            let frac = fraction.clamp(0.0, 1.0) as f32;
            ui.label(RichText::new(label).small().color(theme.muted));
            ui.add(
                egui::ProgressBar::new(frac)
                    .fill(theme.accent)
                    .desired_height(14.0)
                    .show_percentage(),
            );
        }
        UiNode::Sparkline { label, values } => {
            render_sparkline(ui, label, values, theme);
        }
        UiNode::Badge { label, tone } => {
            let (bg, fg) = badge_colors(*tone, theme);
            Frame::new()
                .fill(bg)
                .corner_radius(CornerRadius::same(4))
                .inner_margin(Margin::symmetric(6, 2))
                .show(ui, |ui| {
                    ui.label(RichText::new(label).small().strong().color(fg));
                });
        }
        UiNode::Separator => {
            ui.separator();
        }
    }
}

const fn text_color(tone: BadgeTone, theme: &ResolvedTheme) -> Color32 {
    match tone {
        BadgeTone::Neutral => theme.foreground,
        BadgeTone::Muted => theme.muted,
        BadgeTone::Accent | BadgeTone::Success => theme.accent,
        BadgeTone::Warning => theme.urgent,
        BadgeTone::Danger => theme.privacy_indicator,
    }
}

const fn badge_colors(tone: BadgeTone, theme: &ResolvedTheme) -> (Color32, Color32) {
    match tone {
        BadgeTone::Neutral => (theme.panel_surface(), theme.foreground),
        BadgeTone::Muted => (theme.panel_surface(), theme.muted),
        BadgeTone::Accent | BadgeTone::Success => (theme.accent, theme.background),
        BadgeTone::Warning => (theme.urgent, theme.background),
        BadgeTone::Danger => (theme.privacy_indicator, theme.background),
    }
}

fn render_sparkline(ui: &mut Ui, label: &str, values: &[f64], theme: &ResolvedTheme) {
    ui.label(RichText::new(label).small().color(theme.muted));
    let desired = Vec2::new(ui.available_width().max(120.0), 42.0);
    let (rect, _resp) = ui.allocate_exact_size(desired, egui::Sense::hover());
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, CornerRadius::same(4), theme.panel_surface());
    painter.rect_stroke(
        rect,
        CornerRadius::same(4),
        Stroke::new(1.0, theme.muted),
        egui::StrokeKind::Inside,
    );

    if values.len() < 2 {
        painter.text(
            rect.center(),
            Align2::CENTER_CENTER,
            "waiting for samples",
            egui::FontId::proportional(11.0),
            theme.muted,
        );
        return;
    }

    let min_v = values.iter().copied().fold(f64::INFINITY, f64::min);
    let max_v = values.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    let span = (max_v - min_v).max(1.0);
    let pad = 4.0_f32;
    let inner = Rect::from_min_max(
        Pos2::new(rect.left() + pad, rect.top() + pad),
        Pos2::new(rect.right() - pad, rect.bottom() - pad),
    );
    let denom = u32::try_from(values.len().saturating_sub(1)).unwrap_or(1);
    let points: Vec<Pos2> = values
        .iter()
        .enumerate()
        .map(|(i, &val)| {
            let idx_f = f32::from(u16::try_from(i).unwrap_or(u16::MAX));
            #[allow(clippy::cast_precision_loss)]
            let t = idx_f / (denom as f32).max(1.0);
            #[allow(clippy::cast_possible_truncation)]
            let norm = ((val - min_v) / span).clamp(0.0, 1.0) as f32;
            Pos2::new(
                t.mul_add(inner.width(), inner.left()),
                norm.mul_add(-inner.height(), inner.bottom()),
            )
        })
        .collect();
    painter.add(egui::Shape::line(points, Stroke::new(1.5, theme.accent)));
}

#[cfg(test)]
mod tests {
    use super::*;
    use trellis_proto::{AudioState, BatteryStatus, PowerState, PrivacyState, PrivacyTrigger};

    /// State of process `pid` (`Z`: ended, but nobody has waited for it), `None` once it is gone.
    fn process_state(pid: &str) -> Option<char> {
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
        stat.rsplit_once(") ")?.1.chars().next()
    }

    #[test]
    fn a_finished_command_does_not_stay_as_a_zombie() -> Result<(), Box<dyn std::error::Error>> {
        let file = std::env::temp_dir().join(format!("trellis-reap-{}", std::process::id()));
        let script = format!("echo $$ > '{}'", file.display());
        spawn_detached("sh", &["-c", &script]);
        spawn_detached("/nonexistent/trellis-test-program", &[]);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        let mut last = None;
        while std::time::Instant::now() < deadline {
            let pid = std::fs::read_to_string(&file).unwrap_or_default();
            // The line is complete once it ends.
            if let Some(pid) = pid.strip_suffix('\n') {
                last = process_state(pid);
                if last.is_none() {
                    std::fs::remove_file(&file)?;
                    return Ok(());
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let _ = std::fs::remove_file(&file);
        Err(format!("still there, state {last:?}").into())
    }

    #[test]
    fn builtin_system_sprout_evaluates_into_valid_ui_tree_and_respects_blackout() {
        let drawer = DrawerState::new(None);
        let snap = StateSnapshot {
            audio: AudioState {
                sink_volume_pct: 72,
                sink_muted: false,
                active_capture_streams: 1,
                ..AudioState::default()
            },
            power: PowerState {
                battery_pct: Some(85),
                battery_status: BatteryStatus::Discharging,
                profile: PowerProfile::Performance,
                on_ac_power: false,
                lid_closed: false,
            },
            ..StateSnapshot::default()
        };
        let tree = drawer.evaluate_selected(&snap);
        assert!(tree.is_ok(), "builtin system sprout failed: {tree:?}");

        let blackout = StateSnapshot {
            privacy: PrivacyState {
                active: true,
                trigger: Some(PrivacyTrigger::UserHotkey),
                clipboard_masked: true,
                session_locked: false,
            },
            ..snap
        };
        assert!(matches!(
            drawer.evaluate_selected(&blackout),
            Err(RhaiHostError::BlockedByPrivacyBlackout)
        ));
    }

    #[test]
    fn user_sprout_loader_sorts_rhai_files_and_skips_other_extensions() {
        let dir = std::env::temp_dir().join(format!("trellis-sprouts-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        assert!(std::fs::create_dir_all(&dir).is_ok());
        assert!(std::fs::write(dir.join("z-net.rhai"), r#"ui_label("net")"#).is_ok());
        assert!(std::fs::write(dir.join("a-cpu.rhai"), r#"ui_label("cpu")"#).is_ok());
        assert!(std::fs::write(dir.join("notes.txt"), "ignored").is_ok());

        let loaded = load_user_sprouts_from_dir(&dir);
        let names: Vec<&str> = loaded.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, vec!["a-cpu", "z-net"]);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn power_profile_cycle_wraps_through_all_profiles() {
        assert_eq!(
            next_power_profile_name(PowerProfile::Balanced),
            "performance"
        );
        assert_eq!(
            next_power_profile_name(PowerProfile::Performance),
            "power-saver"
        );
        assert_eq!(
            next_power_profile_name(PowerProfile::PowerSaver),
            "balanced"
        );
    }
}

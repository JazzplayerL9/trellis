//! Multi-output `dwl`-style compositor workspace state machine.
//!
//! Owns connected outputs, per-output tags and layouts, window lifecycle, smart dock/undock
//! origin recall, named scratchpads, terminal window swallowing, urgency indicators, and
//! [`trellis_proto::WmState`] export.

pub use groups::SavedTab;
use std::collections::{BTreeMap, HashMap};

use serde::{Deserialize, Serialize};
use trellis_layout::Registry;
use trellis_proto::config::TilingConfig;
use trellis_proto::window_place::TileSlot;
use trellis_proto::{
    LayoutId, OutputState, ProtoError, Rect, ShowDesktop, TrellisConfig, WindowSummary, WmState,
};

use crate::actions::{ActionOutcome, CompositorAction, NOTE_POPUP_APP_ID, NoteTarget};
use crate::layout::center_rect;
use crate::look::tabs::under_strip;
use crate::privacy::PrivacyGate;
use crate::rules::{CompiledRuleSet, WindowKind};
use crate::tags::TagMask;

mod arrangement;
pub use arrangement::Arrangement;
mod drag_ops;
pub use drag_ops::TileGrip;
mod floating;
mod fullscreen;
mod groups;
mod layouts;
mod rule_place;
mod scene_place;
mod show_desktop;
mod window_keys;
mod window_ops;

pub use window_ops::WindowPlacement;
pub(crate) use window_ops::WindowSpot;

/// Metadata supplied when a new Wayland/XWayland window maps.
#[derive(Debug, Clone)]
pub struct NewWindowSpec {
    /// Wayland `app_id` or `XWayland` class.
    pub app_id: String,
    /// Initial window title.
    pub title: String,
    /// Initial requested logical size (used when floating).
    pub initial_size: (u32, u32),
    /// Window classification hint for smart auto-floating.
    pub kind: WindowKind,
    /// Optional parent window ID (if launched from a terminal for window swallowing).
    pub parent_terminal_id: Option<u64>,
}

/// Reserved screen-edge exclusive zones (in logical pixels) reported by `wlr-layer-shell-v1`
/// surfaces such as status bars and docks.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct OutputInsets {
    /// Reserved pixels at the top edge.
    pub top: u32,
    /// Reserved pixels at the bottom edge.
    pub bottom: u32,
    /// Reserved pixels at the left edge.
    pub left: u32,
    /// Reserved pixels at the right edge.
    pub right: u32,
}

impl OutputInsets {
    /// Returns `true` when no edge has an active exclusive zone.
    #[must_use]
    pub const fn is_zero(self) -> bool {
        self.top == 0 && self.bottom == 0 && self.left == 0 && self.right == 0
    }
}

/// Per-workspace tiling state (`layout`, `mfact`, `nmaster`) remembered independently for
/// each tag view (`1..=9`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct TagLayoutState {
    /// Id of the layout of this workspace (`tile`, `monocle`, `floating`, ...).
    pub layout: LayoutId,
    /// Master-stack split ratio (`0.1..=0.9`) on this workspace.
    pub mfact: f32,
    /// Number of windows in the master area (`1..=16`) on this workspace.
    pub nmaster: u8,
}

#[derive(Debug, Clone)]
struct ManagedOutput {
    name: String,
    geometry: Rect,
    /// Dynamic `wlr-layer-shell` exclusive zones (takes precedence over `config.bar.height_px`
    /// once a real layer-shell client claims space).
    insets: Option<OutputInsets>,
    selected_tags: TagMask,
    layout: LayoutId,
    nmaster: u8,
    mfact: f32,
    /// Remembers the last focused window ID per tag-mask bitset so switching workspaces
    /// restores the previously active window automatically.
    last_focused_by_tag: BTreeMap<u16, u64>,
    /// Remembers `(layout, mfact, nmaster)` independently per tag-mask bitset.
    per_tag_layout: BTreeMap<u16, TagLayoutState>,
    /// Set while the output shows its desktop instead of its windows; see [`show_desktop`].
    desktop: Option<show_desktop::DesktopView>,
}

impl ManagedOutput {
    fn save_current_tag_layout(&mut self) {
        self.per_tag_layout.insert(
            self.selected_tags.bits(),
            TagLayoutState {
                layout: self.layout,
                mfact: self.mfact,
                nmaster: self.nmaster,
            },
        );
    }

    /// Loads what was remembered for `tags`; a workspace seen for the first time starts with
    /// the settings' values.
    fn load_tag_layout(&mut self, tags: TagMask, tiling: &TilingConfig, registry: &Registry) {
        let saved = self
            .per_tag_layout
            .get(&tags.bits())
            .copied()
            .unwrap_or_else(|| TagLayoutState {
                layout: layouts::starting_layout(tiling, registry, tags.bits()),
                mfact: tiling.mfact,
                nmaster: tiling.nmaster,
            });
        self.layout = saved.layout;
        self.mfact = saved.mfact.clamp(0.1, 0.9);
        self.nmaster = saved.nmaster.clamp(0, 16);
    }
}

#[derive(Debug, Clone)]
struct ScratchpadSlot {
    name: String,
    visible: bool,
}

#[derive(Debug, Clone)]
#[allow(clippy::struct_excessive_bools)] // independent facts, not a state
struct ManagedWindow {
    id: u64,
    app_id: String,
    title: String,
    output: String,
    /// Remembered connector name so re-docking restores the window to its original display.
    origin_output: String,
    tags: TagMask,
    /// It floats by its own choice; see [`CompositorCore::floats`] for how it behaves.
    floating: bool,
    /// Where it was put while it floated, for the next time it does.
    free_place: Option<Rect>,
    urgent: bool,
    /// Where it is now: the whole output while it is fullscreen.
    geometry: Rect,
    /// Set while it is fullscreen: the slot or floating rectangle it goes back to.
    windowed: Option<Rect>,
    /// A floating window that got the focus over a fullscreen one, and is shown above it.
    above_fullscreen: bool,
    /// Whether there is anything to see of it. Some windows only want the keyboard.
    has_drawn: bool,
    /// Its share of the row or column it is tiled in; `1.0` is an equal one.
    weight: f32,
    /// How small its frame may be when it is tiled; `0` for any size.
    least: (u32, u32),
    /// The greatest size of the frame, `0` for none.
    most: (u32, u32),
    /// The tile a scene ([`scene_place`]) or a rule ([`rule_place`]) gave it.
    slot: Option<TileSlot>,
    scratchpad: Option<ScratchpadSlot>,
    /// If `Some(child_id)`, this terminal is currently swallowed by `child_id`.
    swallowed_by: Option<u64>,
    /// If `Some(term_id)`, this GUI window is currently swallowing `term_id`.
    swallows_terminal: Option<u64>,
    /// It waits behind the tab of its group that is shown; see [`groups`].
    behind_tab: bool,
    /// Optional deterministic slot index assigned during an in-session reload restore.
    restore_slot: Option<usize>,
    /// Which tab of its group it was before a reload.
    restore_tab: Option<u32>,
    /// Its place among the windows of the scene that was started on its tags.
    scene_slot: Option<usize>,
}

impl ManagedWindow {
    /// Whether it is one of the windows of its tags: not swallowed, not a hidden scratchpad, not
    /// behind another tab.
    const fn is_present(&self) -> bool {
        self.swallowed_by.is_none() && !self.is_scratchpad_hidden() && !self.behind_tab
    }

    const fn is_scratchpad_hidden(&self) -> bool {
        matches!(self.scratchpad, Some(ScratchpadSlot { visible: false, .. }))
    }
}

/// Size given to a window that a rule floats only once its `app_id` arrives (after map).
///
/// Wayland toplevels map at their initial commit, after `set_app_id`, so a rule usually
/// floats them at map time. This late path covers clients that set (or change) their
/// `app_id` after mapping, and callers that map with an empty `app_id` first. The `Super+N`
/// quick-note popup is a single text line, so it gets a short strip instead of the
/// launcher-sized default.
fn late_float_size(app_id: &str) -> (u32, u32) {
    if app_id == NOTE_POPUP_APP_ID {
        (640, 140)
    } else {
        (680, 440)
    }
}

/// Pure-Rust `dwl`-modeled window manager core.
#[derive(Debug, Clone)]
pub struct CompositorCore {
    config: TrellisConfig,
    rules: CompiledRuleSet,
    privacy: PrivacyGate,
    outputs: BTreeMap<String, ManagedOutput>,
    focused_output: Option<String>,
    windows: HashMap<u64, ManagedWindow>,
    /// Deterministic tiling insertion order per window ID.
    window_order: Vec<u64>,
    /// The order floating windows are stacked in, the topmost last. Holds every window.
    stacking: Vec<u64>,
    focused_window: Option<u64>,
    /// Focus history, least recent first (`dwl`'s focus stack). Closing the focused window
    /// hands focus to the most recent still-visible entry, so a transient popup (the
    /// `Super+N` quick note, a launcher) returns focus to the window it was opened over.
    focus_history: Vec<u64>,
    /// What the window keys remember between presses; see `window_keys`.
    keys: window_keys::KeyMemory,
    next_window_id: u64,
    /// The layouts on offer and what they asked to keep (`workspace/layouts.rs`).
    layouts: layouts::LayoutHost,
    /// The tiles that hold several windows.
    groups: Vec<groups::Group>,
}

impl CompositorCore {
    /// Creates a new [`CompositorCore`] initialized with `config`.
    ///
    /// # Errors
    /// Returns [`ProtoError`] if any rule in `config` fails compilation.
    pub fn new(config: TrellisConfig) -> Result<Self, ProtoError> {
        let rules = CompiledRuleSet::compile(&config.rules)?;
        let privacy = PrivacyGate::new(
            config.privacy.blackout_on_screen_lock,
            config.privacy.mask_clipboard_after_blackout,
        );
        Ok(Self {
            config,
            rules,
            privacy,
            outputs: BTreeMap::new(),
            focused_output: None,
            windows: HashMap::new(),
            window_order: Vec::new(),
            stacking: Vec::new(),
            focused_window: None,
            focus_history: Vec::new(),
            keys: window_keys::KeyMemory::default(),
            next_window_id: 1,
            layouts: layouts::LayoutHost::default(),
            groups: Vec::new(),
        })
    }

    /// Returns a reference to the active [`TrellisConfig`].
    #[must_use]
    pub const fn config(&self) -> &TrellisConfig {
        &self.config
    }

    /// Returns a reference to the authoritative [`PrivacyGate`].
    #[must_use]
    pub const fn privacy_gate(&self) -> &PrivacyGate {
        &self.privacy
    }

    /// Returns a mutable reference to the authoritative [`PrivacyGate`].
    pub const fn privacy_gate_mut(&mut self) -> &mut PrivacyGate {
        &mut self.privacy
    }

    /// Applies a validated hot-reloaded [`TrellisConfig`] without dropping open windows.
    ///
    /// # Errors
    /// Returns [`ProtoError`] if compiling updated window rules fails.
    pub fn apply_config(&mut self, config: TrellisConfig) -> Result<(), ProtoError> {
        let rules = CompiledRuleSet::compile(&config.rules)?;
        self.privacy.apply_policy(
            config.privacy.blackout_on_screen_lock,
            config.privacy.mask_clipboard_after_blackout,
        );
        let before = std::mem::replace(&mut self.config, config);
        self.rules = rules;
        self.follow_changed_layouts(&before.tiling);
        self.relayout_all();
        Ok(())
    }

    /// Connects (or updates) an output monitor.
    ///
    /// If previously evacuated windows remember `name` as their `origin_output`, they are
    /// automatically restored to `name` on re-dock!
    pub fn connect_output(&mut self, name: impl Into<String>, geometry: Rect) {
        let name = name.into();
        let is_new = !self.outputs.contains_key(&name);
        let layout = self.starting_layout_for(TagMask::TAG_ONE.bits());

        self.outputs
            .entry(name.clone())
            .and_modify(|o| o.geometry = geometry)
            .or_insert_with(|| ManagedOutput {
                name: name.clone(),
                geometry,
                insets: None,
                selected_tags: TagMask::TAG_ONE,
                layout,
                nmaster: self.config.tiling.nmaster,
                mfact: self.config.tiling.mfact,
                last_focused_by_tag: BTreeMap::new(),
                per_tag_layout: BTreeMap::new(),
                desktop: None,
            });

        if self.focused_output.is_none() {
            self.focused_output = Some(name.clone());
        }

        if is_new {
            let connected: std::collections::BTreeSet<String> =
                self.outputs.keys().cloned().collect();
            for win in self.windows.values_mut() {
                let returning_home = win.origin_output == name && win.output != name;
                // Windows stranded on an output that no longer exists (e.g. every monitor
                // was unplugged, or mapped onto the "default" placeholder) adopt this one.
                let orphaned = !connected.contains(&win.output);
                if returning_home || orphaned {
                    win.output.clone_from(&name);
                }
            }
        }

        self.relayout_all();
    }

    /// Updates protocol-reported `wlr-layer-shell-v1` exclusive zone insets for `output_name`
    /// and immediately relayouts tiled windows to respect the new usable work area.
    pub fn set_output_insets(&mut self, output_name: &str, insets: Option<OutputInsets>) {
        if let Some(out) = self.outputs.get_mut(output_name) {
            out.insets = insets;
            self.relayout_all();
        }
    }

    /// Disconnects an output monitor, evacuating all of its windows cleanly to another
    /// connected output while preserving their tags and remembering `name` as `origin_output`.
    pub fn disconnect_output(&mut self, name: &str) {
        if self.outputs.remove(name).is_none() {
            return;
        }
        self.forget_output_layout(name);
        let fallback_output = self.outputs.keys().next().cloned();
        if self.focused_output.as_deref() == Some(name) {
            self.focused_output.clone_from(&fallback_output);
        }

        if let Some(ref target) = fallback_output {
            for win in self.windows.values_mut() {
                if win.output == name {
                    win.output.clone_from(target);
                }
            }
        }
        // The focused window may now sit on a tag the fallback output isn't showing.
        self.ensure_focus_visible();
        self.relayout_all();
    }

    /// Maps a new window onto the focused output, applying window rules, smart auto-float,
    /// and optional terminal swallowing, and returns its stable window ID.
    pub fn map_window(&mut self, spec: NewWindowSpec) -> u64 {
        self.map_window_with_focus(spec, true)
    }

    /// Maps a new window like [`Self::map_window`], optionally skipping automatic focus
    /// acquisition (used during reload restoration so unfocused terminals do not steal focus).
    pub fn map_window_with_focus(&mut self, spec: NewWindowSpec, auto_focus: bool) -> u64 {
        self.map_window_that(spec, auto_focus, true)
    }

    /// Maps a window like [`Self::map_window_with_focus`]. With `has_drawn` false it ends no
    /// fullscreen until [`Self::window_drew`].
    pub(crate) fn map_window_that(
        &mut self,
        spec: NewWindowSpec,
        auto_focus: bool,
        has_drawn: bool,
    ) -> u64 {
        let id = self.next_window_id;
        self.next_window_id = self.next_window_id.saturating_add(1);

        let decision = self.rules.evaluate(&spec.app_id, &spec.title, spec.kind);
        let named = decision.output.clone();
        let output_name = named
            .clone()
            .filter(|name| self.outputs.contains_key(name))
            .or_else(|| self.focused_output.clone())
            .or_else(|| self.outputs.keys().next().cloned())
            .unwrap_or_else(|| "default".to_owned());

        let (selected_tags, work_area) = self.outputs.get(&output_name).map_or(
            (
                TagMask::TAG_ONE,
                Rect {
                    x: 0,
                    y: 0,
                    width: 1920,
                    height: 1080,
                },
            ),
            |o| (o.selected_tags, self.work_area_for(o.geometry, o.insets)),
        );

        let tags = decision.tag_override.unwrap_or(selected_tags);
        if tags.intersects(selected_tags) {
            // A window that opens in view is seen, among the others and with their focus
            // rules, whether or not it takes the focus itself.
            let _ = self.end_show_desktop(&output_name);
        }
        let (geometry, by_rule) = self.opening_frame(&decision, &spec, work_area);

        // Handle terminal window swallowing if enabled and parent terminal exists.
        let swallows_terminal = if self.config.tiling.enable_window_swallowing
            && decision.scratchpad.is_none()
            && !decision.floating
            && let Some(parent_id) = spec.parent_terminal_id
            && let Some(parent) = self.windows.get_mut(&parent_id)
            && parent.swallowed_by.is_none()
        {
            parent.swallowed_by = Some(id);
            self.replace_tab(parent_id, id);
            Some(parent_id)
        } else {
            None
        };

        let output_name_for_focus = output_name.clone();
        let behind_tab = swallows_terminal.is_some_and(|terminal| self.is_behind_tab(terminal));
        let slot = decision
            .slot
            .filter(|_| spec.kind != WindowKind::DialogOrModal && !decision.floating);
        let win = ManagedWindow {
            id,
            app_id: spec.app_id,
            title: spec.title,
            output: output_name.clone(),
            // A screen that is not there yet gets it when it is connected.
            origin_output: named.unwrap_or(output_name),
            tags,
            floating: decision.floating,
            free_place: by_rule,
            urgent: false,
            geometry,
            windowed: None,
            above_fullscreen: false,
            has_drawn,
            weight: decision.share.unwrap_or(1.0),
            least: (0, 0),
            most: (0, 0),
            slot,
            scratchpad: decision.scratchpad.map(|name| ScratchpadSlot {
                name,
                visible: true,
            }),
            swallowed_by: None,
            swallows_terminal,
            behind_tab,
            restore_slot: None,
            restore_tab: None,
            scene_slot: None,
        };

        self.windows.insert(id, win);
        self.place_in_tiling_order(id);
        self.stacking.push(id);
        self.place_new_sized(id, spec.initial_size);
        if auto_focus {
            if tags.intersects(selected_tags) {
                self.focus_window(Some(id));
            } else if let Some(out) = self.outputs.get_mut(&output_name_for_focus) {
                // A rule sent it to a tag the user isn't viewing: don't hand it the keyboard
                // now, but make it the remembered focus when that tag is viewed.
                out.last_focused_by_tag.insert(tags.bits(), id);
            }
        }
        self.ensure_focus_visible();
        self.relayout_all();
        id
    }

    /// Gives a window that a rule floated *at map* the same centered size a late float gets.
    ///
    /// Wayland toplevels map at their initial commit with their `app_id` already set, so
    /// rules float them in [`Self::map_window`] rather than in
    /// [`Self::update_window_metadata`]. This keeps their geometry exactly what the late path
    /// gave them (the compact note strip, the launcher-sized box, centered on the work area)
    /// instead of the generic map size. Tiled and fullscreen windows are left alone.
    ///
    /// Returns `true` if the geometry changed.
    pub fn center_rule_floated_window(&mut self, id: u64) -> bool {
        let work = self.windows.get(&id).and_then(|win| {
            self.outputs
                .get(&win.output)
                .map(|o| self.work_area_for(o.geometry, o.insets))
        });
        let Some((app_id, area)) = self.windows.get(&id).map(|win| &win.app_id).zip(work) else {
            return false;
        };
        let (float_w, float_h) = late_float_size(app_id);
        let centered = self
            .frame_by_rules(id, (float_w, float_h))
            .unwrap_or_else(|| center_rect(area, float_w, float_h));
        let Some(win) = self.windows.get_mut(&id) else {
            return false;
        };
        if !win.floating || win.is_fullscreen() {
            return false;
        }
        let changed = win.geometry != centered;
        win.geometry = centered;
        changed
    }

    /// Unmaps (closes) a window, automatically unswallowing any parent terminal it swallowed
    /// and restoring sensible focus.
    pub fn unmap_window(&mut self, id: u64) {
        match self.windows.get(&id).map(|win| win.swallows_terminal) {
            Some(Some(terminal)) => self.replace_tab(id, terminal),
            // Another tab takes its place, and the focus if it had it.
            Some(None) => {
                let _ = self.leave_group(id);
            }
            None => {}
        }
        let Some(removed) = self.windows.remove(&id) else {
            return;
        };
        self.window_order.retain(|&w| w != id);
        self.stacking.retain(|&w| w != id);
        self.focus_history.retain(|&w| w != id);
        for out in self.outputs.values_mut() {
            out.last_focused_by_tag.retain(|_, &mut v| v != id);
        }

        if let Some(term_id) = removed.swallows_terminal
            && let Some(term) = self.windows.get_mut(&term_id)
        {
            term.swallowed_by = None;
            if self.focused_window == Some(id) {
                self.focus_window(Some(term_id));
            }
        } else if self.focused_window == Some(id) {
            let next = self
                .most_recent_visible_window_on(&removed.output)
                .or_else(|| self.preferred_visible_window_on(&removed.output));
            self.focus_window(next);
        }

        self.ensure_focus_visible();
        self.relayout_all();
    }

    /// Updates a mapped window's `title` and/or `app_id` (e.g., from Wayland
    /// `xdg_toplevel::set_title` / `set_app_id`), re-evaluating floating rules when `app_id`
    /// changes. Returns `(metadata_changed, relayout_triggered)`.
    pub fn update_window_metadata(
        &mut self,
        id: u64,
        title: Option<String>,
        app_id: Option<String>,
    ) -> (bool, bool) {
        let Some((title_changed, app_id_changed, output_name, cur_app_id, cur_title, was_floating)) =
            self.windows.get_mut(&id).map(|win| {
                let tc = if let Some(new_title) = title
                    && win.title != new_title
                {
                    win.title = new_title;
                    true
                } else {
                    false
                };
                let ac = if let Some(new_app_id) = app_id
                    && win.app_id != new_app_id
                {
                    win.app_id = new_app_id;
                    true
                } else {
                    false
                };
                (
                    tc,
                    ac,
                    win.output.clone(),
                    win.app_id.clone(),
                    win.title.clone(),
                    win.floating,
                )
            })
        else {
            return (false, false);
        };

        let mut needs_relayout = false;
        if app_id_changed && !was_floating {
            let outcome = self
                .rules
                .evaluate(&cur_app_id, &cur_title, WindowKind::Normal);
            if outcome.floating {
                let work = self
                    .outputs
                    .get(&output_name)
                    .map(|o| self.work_area_for(o.geometry, o.insets));
                // It joined a group before anyone knew.
                self.take_out_dialog(id);
                let size = late_float_size(&cur_app_id);
                let by_rule = self.frame_by_rules(id, size);
                if let Some(win) = self.windows.get_mut(&id) {
                    win.floating = true;
                    if let Some(area) = work {
                        let frame = by_rule.unwrap_or_else(|| center_rect(area, size.0, size.1));
                        win.set_windowed_geometry(frame);
                    }
                    needs_relayout = true;
                }
            }
        }
        if needs_relayout {
            self.relayout_all();
        }
        (title_changed || app_id_changed, needs_relayout)
    }

    /// Sets active focus to `window_id` (clearing its urgency flag and recording it in the
    /// output's per-tag focus history).
    ///
    /// A window on an output that shows its desktop brings the windows of that output back.
    pub fn focus_window(&mut self, window_id: Option<u64>) {
        // The keyboard goes to nothing that is not seen.
        let showed = window_id.is_some_and(|id| self.show_tab(id));
        if let Some(win) = window_id.and_then(|id| self.windows.get(&id))
            && let Some(out) = self.outputs.get_mut(&win.output)
            && win.tags.intersects(out.selected_tags)
        {
            out.desktop = None;
        }
        if let Some(id) = window_id
            && let Some((out_name, win_tags)) = self.windows.get_mut(&id).map(|win| {
                win.urgent = false;
                (win.output.clone(), win.tags)
            })
        {
            self.focused_output = Some(out_name.clone());
            self.focused_window = Some(id);
            self.focus_history.retain(|&w| w != id);
            self.focus_history.push(id);
            if let Some(out) = self.outputs.get_mut(&out_name) {
                if win_tags.intersects(out.selected_tags) {
                    out.last_focused_by_tag.insert(out.selected_tags.bits(), id);
                }
                if win_tags.bits().is_power_of_two() {
                    out.last_focused_by_tag.insert(win_tags.bits(), id);
                }
            }
        } else if window_id.is_none() {
            self.focused_window = None;
        }
        if self.settle_fullscreen() || showed || self.focus_moves_tiles() {
            self.relayout_all();
        }
    }

    fn sort_by_restore_slot(&mut self) {
        self.window_order.sort_by_key(|wid| {
            self.windows
                .get(wid)
                .and_then(|w| w.restore_slot)
                .map_or((1_u8, 0_usize), |slot| (0_u8, slot))
        });
    }

    /// Places a reload-restored window onto its saved `tags`, `floating` mode, and deterministic
    /// `slot_index` without letting late-arriving apps shuffle tiling order or steal focus.
    #[allow(clippy::too_many_arguments)]
    pub fn apply_restored_window_placement(
        &mut self,
        id: u64,
        tags: TagMask,
        slot_index: usize,
        floating: bool,
        was_focused: bool,
        has_focused_restore: bool,
    ) {
        let Some(out_name) = self.windows.get_mut(&id).map(|win| {
            if !tags.is_empty() {
                win.tags = tags;
            }
            win.floating = floating;
            win.restore_slot = Some(slot_index);
            win.output.clone()
        }) else {
            return;
        };

        // Keep restored windows ordered strictly by their pre-reload slot index while preserving
        // insertion order for any non-restored windows.
        self.sort_by_restore_slot();

        let target_tags = self.windows.get(&id).map_or(TagMask::TAG_ONE, |w| w.tags);
        let visible_now = self
            .outputs
            .get(&out_name)
            .is_some_and(|o| target_tags.intersects(o.selected_tags));

        if let Some(out) = self.outputs.get_mut(&out_name)
            && (was_focused || !out.last_focused_by_tag.contains_key(&target_tags.bits()))
        {
            out.last_focused_by_tag.insert(target_tags.bits(), id);
        }

        if was_focused && visible_now {
            self.focus_window(Some(id));
        } else if has_focused_restore {
            // If another already-mapped restored window was the focused one, keep focus on it;
            // otherwise focus the first visible window once available.
            let current_is_visible = self
                .focused_window
                .and_then(|fid| self.windows.get(&fid))
                .is_some_and(|w| {
                    w.output == out_name
                        && self
                            .outputs
                            .get(&out_name)
                            .is_some_and(|o| w.tags.intersects(o.selected_tags))
                });
            if !current_is_visible {
                let next = self.preferred_visible_window_on(&out_name);
                self.focus_window(next);
            }
        } else if visible_now && self.focused_window.is_none() {
            self.focus_window(Some(id));
        }
        // Windows come back in any order; the one in use is on top.
        if let Some(focused) = self.focused_window {
            let _ = self.raise_window(focused);
        }

        self.relayout_all();
    }

    /// Marks a window as requesting attention (sets urgency without stealing focus if it is
    /// not already the focused window).
    pub fn set_urgent(&mut self, window_id: u64, urgent: bool) {
        if self.focused_window == Some(window_id) && urgent {
            return;
        }
        if let Some(win) = self.windows.get_mut(&window_id) {
            win.urgent = urgent;
        }
    }

    /// Switches the focused output to view `tags` (ignoring empty masks), saving the current
    /// workspace's focused window and tiling parameters and restoring those of `tags`.
    pub fn view_tags(&mut self, tags: TagMask) {
        if tags.is_empty() {
            return;
        }
        let Some(ref out_name) = self.focused_output.clone() else {
            return;
        };
        self.settle_view_history();
        // Going to a tag, the same one too, is asking for its windows.
        let _ = self.leave_show_desktop(out_name);
        if let Some(fid) = self.focused_window
            && self.is_window_visible_on(fid, out_name)
            && let Some(out) = self.outputs.get_mut(out_name)
        {
            out.last_focused_by_tag
                .insert(out.selected_tags.bits(), fid);
        }
        if let Some(out) = self.outputs.get_mut(out_name) {
            out.save_current_tag_layout();
            out.selected_tags = tags;
            out.load_tag_layout(tags, &self.config.tiling, &self.layouts.registry);
        }
        self.focused_window = self.preferred_visible_window_on(out_name);
        if let Some(fid) = self.focused_window
            && let Some(win) = self.windows.get_mut(&fid)
        {
            win.urgent = false;
        }
        self.relayout_all();
    }

    /// Toggles `tags` on the focused output's active view (never allowing an empty view).
    pub fn toggle_view_tags(&mut self, tags: TagMask) {
        let Some(ref out_name) = self.focused_output.clone() else {
            return;
        };
        self.settle_view_history();
        let was_desktop = self.leave_show_desktop(out_name).is_some();
        if let Some(fid) = self.focused_window
            && self.is_window_visible_on(fid, out_name)
            && let Some(out) = self.outputs.get_mut(out_name)
        {
            out.last_focused_by_tag
                .insert(out.selected_tags.bits(), fid);
        }
        if let Some(out) = self.outputs.get_mut(out_name) {
            out.save_current_tag_layout();
            let next_tags = out.selected_tags.toggle_non_empty(tags);
            out.selected_tags = next_tags;
            out.load_tag_layout(next_tags, &self.config.tiling, &self.layouts.registry);
        }
        let keep_current = self
            .focused_window
            .is_some_and(|fid| self.is_window_visible_on(fid, out_name));
        // With the desktop shown nobody had the focus; a window of another output keeps it.
        if !keep_current && (!was_desktop || self.focused_window.is_none()) {
            self.focused_window = self.preferred_visible_window_on(out_name);
        }
        self.relayout_all();
    }

    /// Changes the active layout on the focused output's current workspace. A layout that does
    /// not exist changes nothing.
    pub fn set_layout(&mut self, layout: LayoutId) {
        if let Some(output) = self.focused_output.clone() {
            self.set_layout_on(&output, layout);
        }
    }

    /// [`Self::set_layout`] for the workspace shown on `output`. `false`, having changed
    /// nothing, if there is no such output or layout.
    pub fn set_layout_on(&mut self, output: &str, layout: LayoutId) -> bool {
        if !self.layouts.registry.contains(layout) {
            return false;
        }
        let Some(out) = self.outputs.get_mut(output) else {
            return false;
        };
        out.layout = layout;
        out.save_current_tag_layout();
        self.relayout_all();
        true
    }

    /// Adjusts `mfact` on the focused output's current workspace by `delta`, clamped to `0.1..=0.9`.
    pub fn adjust_mfact(&mut self, delta: f32) {
        if !delta.is_finite() {
            return;
        }
        let Some(ref out_name) = self.focused_output.clone() else {
            return;
        };
        let tile = self.a_tile_on(out_name);
        if let Some(tile) = tile
            && self.tell_layout(tile, &format!("main {delta}")).is_some()
        {
            return;
        }
        if let Some(out) = self.outputs.get_mut(out_name) {
            out.mfact = (out.mfact + delta).clamp(0.1, 0.9);
            out.save_current_tag_layout();
        }
        self.relayout_all();
    }

    /// Moves the currently focused window onto `tags` (ignoring empty masks) and relayouts.
    pub fn send_focused_to_tags(&mut self, tags: TagMask) {
        if tags.is_empty() {
            return;
        }
        let moved = if let Some(id) = self.focused_window
            && let Some(win) = self.windows.get_mut(&id)
        {
            win.tags = tags;
            Some((id, win.output.clone()))
        } else {
            None
        };
        if let Some((moved_id, out_name)) = moved {
            if let Some(out) = self.outputs.get_mut(&out_name) {
                out.last_focused_by_tag.insert(tags.bits(), moved_id);
            }
            self.relayout_all();
            if self
                .outputs
                .get(&out_name)
                .is_some_and(|o| !tags.intersects(o.selected_tags))
            {
                let next = self.preferred_visible_window_on(&out_name);
                self.focus_window(next);
            }
        }
    }

    /// Cycles focus forward (`forward = true`) or backward (`forward = false`) across visible
    /// windows on the focused output.
    ///
    /// On an output that shows its desktop the windows come back instead, with the focus where
    /// it was.
    pub fn cycle_focus(&mut self, forward: bool) {
        if self.end_show_desktop_in_focus() {
            return;
        }
        let Some(ref out_name) = self.focused_output.clone() else {
            return;
        };
        let Some(selected) = self.outputs.get(out_name).map(|o| o.selected_tags) else {
            return;
        };
        let visible: Vec<u64> = self
            .window_order
            .iter()
            .copied()
            .filter(|id| {
                self.windows.get(id).is_some_and(|w| {
                    w.output == *out_name && w.is_present() && w.tags.intersects(selected)
                })
            })
            .collect();
        if visible.is_empty() {
            return;
        }
        let last_idx = visible.len().saturating_sub(1);
        let current_idx = self
            .focused_window
            .and_then(|fid| visible.iter().position(|&id| id == fid));
        // When focus is not among the visible windows (`None`), start at the matching end.
        let next_idx = match (current_idx, forward) {
            (Some(i), true) if i < last_idx => i.saturating_add(1),
            (_, true) => 0,
            (Some(i), false) if i > 0 => i.saturating_sub(1),
            (_, false) => last_idx,
        };
        if let Some(&target_id) = visible.get(next_idx) {
            self.focus_window(Some(target_id));
            let _ = self.raise_window(target_id);
        }
    }

    /// Executes a typed [`CompositorAction`] and returns the resulting [`ActionOutcome`].
    pub fn execute_action(&mut self, action: CompositorAction) -> ActionOutcome {
        self.settle_window_switch(&action);
        match action {
            CompositorAction::TogglePrivacyBlackout => {
                ActionOutcome::PrivacyChanged(self.privacy.toggle_user_hotkey())
            }
            CompositorAction::EnterSafeModeRollback => ActionOutcome::ShellSignal("safe_mode"),
            CompositorAction::ToggleAiConsole => ActionOutcome::ShellSignal("toggle_ai_console"),
            CompositorAction::TalkToAi => ActionOutcome::ShellSignal("talk_to_ai"),
            CompositorAction::ToggleFloating if self.toggle_floating() => {
                ActionOutcome::RelayoutRequired
            }
            CompositorAction::ToggleFloating => ActionOutcome::NoOp,
            CompositorAction::ModifyOrGraftFocusedApp => {
                ActionOutcome::ShellSignal("modify_or_graft_focused")
            }
            CompositorAction::ExitSession => ActionOutcome::ExitRequested,
            CompositorAction::ReloadSession => ActionOutcome::ReloadRequested,
            CompositorAction::ViewTag(tag) => {
                TagMask::from_tag(tag).map_or(ActionOutcome::NoOp, |mask| {
                    self.view_tags(mask);
                    ActionOutcome::RelayoutRequired
                })
            }
            CompositorAction::ToggleViewTag(tag) => {
                TagMask::from_tag(tag).map_or(ActionOutcome::NoOp, |mask| {
                    self.toggle_view_tags(mask);
                    ActionOutcome::RelayoutRequired
                })
            }
            CompositorAction::SendFocusedToTag(tag) => {
                TagMask::from_tag(tag).map_or(ActionOutcome::NoOp, |mask| {
                    self.send_focused_to_tags(mask);
                    ActionOutcome::RelayoutRequired
                })
            }
            CompositorAction::FocusNext => {
                self.cycle_focus(true);
                ActionOutcome::RelayoutRequired
            }
            CompositorAction::FocusPrev => {
                self.cycle_focus(false);
                ActionOutcome::RelayoutRequired
            }
            CompositorAction::AdjustMfact(delta) => {
                self.adjust_mfact(delta);
                ActionOutcome::RelayoutRequired
            }
            CompositorAction::SetLayout(layout) => {
                self.set_layout(layout);
                ActionOutcome::RelayoutRequired
            }
            CompositorAction::NextLayout | CompositorAction::PrevLayout => {
                self.step_layout(action == CompositorAction::NextLayout);
                ActionOutcome::RelayoutRequired
            }
            CompositorAction::ToggleFullscreen => {
                if self.toggle_fullscreen() {
                    ActionOutcome::RelayoutRequired
                } else {
                    ActionOutcome::NoOp
                }
            }
            CompositorAction::CloseFocused => self
                .focused_window
                .map_or(ActionOutcome::NoOp, ActionOutcome::CloseWindowRequested),
            CompositorAction::SpawnTerminal => ActionOutcome::SpawnTerminalRequested,
            CompositorAction::SpawnLauncher => ActionOutcome::SpawnLauncherRequested,
            CompositorAction::OpenNotePopup => self.note_popup_outcome(),
            CompositorAction::SpawnDrawer => ActionOutcome::SpawnDrawerRequested,
            CompositorAction::ToggleWidgets => ActionOutcome::ToggleWidgetsRequested,
            CompositorAction::ShowDesktop => self
                .toggle_show_desktop()
                .map_or(ActionOutcome::NoOp, |_| ActionOutcome::RelayoutRequired),
            CompositorAction::LockSession => ActionOutcome::LockSessionRequested,
            CompositorAction::ToggleStayAwake(level) => ActionOutcome::StayAwakeRequested(
                trellis_proto::stay_awake::AwakeCommand::Toggle(level),
            ),
            CompositorAction::BlankScreens => {
                ActionOutcome::StayAwakeRequested(trellis_proto::stay_awake::AwakeCommand::Blank)
            }
            CompositorAction::OpenPowerMenu => ActionOutcome::PowerMenuRequested,
            CompositorAction::ToggleKeySheet => ActionOutcome::KeySheetRequested,
            CompositorAction::EditZones => ActionOutcome::ZoneEditorRequested,
            CompositorAction::StartScene(id) => ActionOutcome::SceneRequested(id),
            CompositorAction::StartApp { app, new } => {
                ActionOutcome::AppRequested(crate::app_keys::AppAsked { app, new })
            }
            CompositorAction::ClipboardList { older } => {
                ActionOutcome::ClipboardListRequested { older }
            }
            CompositorAction::Window(action) => self.execute_window_action(action),
            CompositorAction::ToggleNightLight => {
                ActionOutcome::NightLightRequested(trellis_proto::night_light::NightCommand::Toggle)
            }
            CompositorAction::ToggleScratchpad(name) => {
                self.toggle_scratchpad(&name);
                ActionOutcome::RelayoutRequired
            }
        }
    }

    /// Toggles visibility of all windows assigned to named scratchpad `name`, moving shown
    /// scratchpads onto the currently focused output and active tags.
    pub fn toggle_scratchpad(&mut self, name: &str) {
        let _ = self.end_show_desktop_in_focus();
        let focused_out = self.focused_output.clone();
        let active_tags = focused_out
            .as_ref()
            .and_then(|o| self.outputs.get(o))
            .map_or(TagMask::TAG_ONE, |o| o.selected_tags);

        let any_visible = self.windows.values().any(|w| {
            w.scratchpad
                .as_ref()
                .is_some_and(|slot| slot.name == name && slot.visible)
        });

        let mut shown_id = None;
        for win in self.windows.values_mut() {
            if let Some(ref mut slot) = win.scratchpad
                && slot.name == name
            {
                slot.visible = !any_visible;
                if slot.visible {
                    if let Some(ref out) = focused_out {
                        win.output.clone_from(out);
                    }
                    win.tags = active_tags;
                    shown_id = Some(win.id);
                }
            }
        }
        if let Some(id) = shown_id {
            self.focus_window(Some(id));
        }
        self.ensure_focus_visible();
        self.relayout_all();
    }

    /// Returns the primary/focused output's `(selected_tags, layout, mfact, nmaster)` for
    /// in-session reload checkpointing.
    #[must_use]
    pub fn primary_output_view(&self) -> (u16, LayoutId, f32, u8) {
        let out = self
            .focused_output
            .as_ref()
            .and_then(|name| self.outputs.get(name))
            .or_else(|| self.outputs.values().next());
        out.map_or(
            (TagMask::TAG_ONE.bits(), LayoutId::TILE, 0.55_f32, 1_u8),
            |o| (o.selected_tags.bits(), o.layout, o.mfact, o.nmaster),
        )
    }

    /// The name of the output with the keyboard.
    pub(crate) fn focused_output_name(&self) -> Option<&str> {
        self.focused_output.as_deref()
    }

    /// Returns a copy of the primary output's saved per-workspace `(layout, mfact, nmaster)` map.
    #[must_use]
    pub fn primary_output_per_tag_layouts(&self) -> BTreeMap<u16, TagLayoutState> {
        let out = self
            .focused_output
            .as_ref()
            .and_then(|name| self.outputs.get(name))
            .or_else(|| self.outputs.values().next());
        let Some(o) = out else {
            return BTreeMap::new();
        };
        let mut map = o.per_tag_layout.clone();
        map.insert(
            o.selected_tags.bits(),
            TagLayoutState {
                layout: o.layout,
                mfact: o.mfact,
                nmaster: o.nmaster,
            },
        );
        map
    }

    /// Restores the primary/focused output's tag selection, layout, `mfact`, `nmaster`, and
    /// per-workspace layout map after an in-session compositor reload.
    pub fn restore_output_view(
        &mut self,
        selected_tags: TagMask,
        layout: LayoutId,
        mfact: f32,
        nmaster: u8,
        per_tag_layouts: &BTreeMap<u16, TagLayoutState>,
    ) {
        let Some(out_name) = self.focused_output.clone() else {
            return;
        };
        if selected_tags.is_empty() {
            // A corrupt/empty mask must not overwrite the current workspace's layout.
            return;
        }
        // None at all is only for the settings: older versions had a key that went there.
        let least = self.config.tiling.nmaster.min(1);
        if let Some(out) = self.outputs.get_mut(&out_name) {
            out.per_tag_layout.clear();
            for (&mask, &state) in per_tag_layouts {
                if mask != 0 {
                    out.per_tag_layout.insert(
                        mask,
                        TagLayoutState {
                            layout: layouts::known_or_tile(&self.layouts.registry, state.layout),
                            mfact: state.mfact.clamp(0.1, 0.9),
                            nmaster: state.nmaster.clamp(least, 16),
                        },
                    );
                }
            }
            out.selected_tags = selected_tags;
            out.layout = layouts::known_or_tile(&self.layouts.registry, layout);
            out.mfact = mfact.clamp(0.1, 0.9);
            out.nmaster = nmaster.clamp(least, 16);
            out.save_current_tag_layout();
        }
        self.ensure_focus_visible();
        self.relayout_all();
    }

    /// The `app_id` and tags of window `id`, also while it is swallowed or in a scratchpad.
    pub(crate) fn window_app_and_tags(&self, id: u64) -> Option<(&str, u16)> {
        let window = self.windows.get(&id)?;
        Some((&window.app_id, window.tags.bits()))
    }

    /// Exports the current State Graph snapshot (`wm.*`) for `trellis-supervisor` and shell UI.
    #[must_use]
    pub fn export_wm_state(&self) -> WmState {
        let mut outputs = Vec::with_capacity(self.outputs.len());
        for out in self.outputs.values() {
            let mut occupied = 0_u16;
            let mut urgent = 0_u16;
            for win in self.windows.values() {
                if win.output == out.name
                    && win.swallowed_by.is_none()
                    && !win.is_scratchpad_hidden()
                {
                    occupied |= win.tags.bits();
                    if win.urgent {
                        urgent |= win.tags.bits();
                    }
                }
            }
            let focused_win = self
                .focused_window
                .and_then(|id| self.windows.get(&id))
                .filter(|w| w.output == out.name);

            outputs.push(OutputState {
                name: out.name.clone(),
                geometry: out.geometry,
                selected_tags: out.selected_tags.bits(),
                occupied_tags: occupied,
                urgent_tags: urgent,
                layout: out.layout,
                layout_symbol: self
                    .layout_info(out.layout)
                    .map(|info| info.symbol.clone())
                    .unwrap_or_default(),
                focused_title: focused_win.map(|w| w.title.clone()),
                focused_app_id: focused_win.map(|w| w.app_id.clone()),
                show_desktop: out
                    .desktop
                    .map_or(ShowDesktop::Off, show_desktop::DesktopView::step),
            });
        }

        let windows = self
            .window_order
            .iter()
            .filter(|id| self.windows.get(id).is_some_and(ManagedWindow::is_present))
            .filter_map(|&id| self.window_summary(id))
            .collect();

        WmState {
            focused_output: self.focused_output.clone(),
            focused_window_id: self.focused_window,
            outputs,
            windows,
            hidden_tabs: self
                .all_tabs()
                .filter(|&(_, behind)| behind)
                .filter_map(|(id, _)| self.window_summary(id))
                .collect(),
            // The core knows no shortcuts; the server layer fills this in.
            layout_keys: std::collections::BTreeMap::new(),
            scene_quiet: false,
        }
    }

    /// What [`Self::export_wm_state`] says of window `id`, also while it is not shown.
    #[must_use]
    pub fn window_summary(&self, id: u64) -> Option<WindowSummary> {
        let w = self.windows.get(&id)?;
        Some(WindowSummary {
            id: w.id,
            app_id: w.app_id.clone(),
            title: w.title.clone(),
            output: w.output.clone(),
            tag_mask: w.tags.bits(),
            floating: self.is_floating(w),
            fullscreen: w.is_fullscreen(),
            urgent: w.urgent,
            geometry: w.geometry,
            // The layout core has no Wayland clients; the server layer fills this in.
            pid: None,
        })
    }

    fn work_area_for(&self, output_geo: Rect, insets: Option<OutputInsets>) -> Rect {
        if let Some(ins) = insets {
            let x = output_geo
                .x
                .saturating_add(i32::try_from(ins.left.min(output_geo.width)).unwrap_or(0));
            let y = output_geo
                .y
                .saturating_add(i32::try_from(ins.top.min(output_geo.height)).unwrap_or(0));
            let width = output_geo
                .width
                .saturating_sub(ins.left.saturating_add(ins.right));
            let height = output_geo
                .height
                .saturating_sub(ins.top.saturating_add(ins.bottom));
            return Rect {
                x,
                y,
                width,
                height,
            };
        }
        if !self.config.bar.enabled {
            return output_geo;
        }
        let bar_h = u32::from(self.config.bar.height_px).min(output_geo.height);
        match self.config.bar.edge {
            trellis_proto::config::BarEdge::Top => Rect {
                x: output_geo.x,
                y: output_geo
                    .y
                    .saturating_add(i32::try_from(bar_h).unwrap_or(0)),
                width: output_geo.width,
                height: output_geo.height.saturating_sub(bar_h),
            },
            trellis_proto::config::BarEdge::Bottom => Rect {
                x: output_geo.x,
                y: output_geo.y,
                width: output_geo.width,
                height: output_geo.height.saturating_sub(bar_h),
            },
        }
    }

    /// Whether window `id` is shown on its own output: on a selected tag there, not a hidden
    /// scratchpad and not swallowed, and the output is not showing its desktop instead
    /// ([`Self::show_desktop`]). Unknown ids are `false`. (A window stacked behind a
    /// monocle or fullscreen window on the same tag still counts as shown.)
    #[must_use]
    pub fn is_window_shown(&self, id: u64) -> bool {
        self.windows
            .get(&id)
            .is_some_and(|w| self.is_window_visible_on(id, &w.output))
    }

    /// The `app_id` (or X11 class) of window `id`, if it exists.
    #[must_use]
    pub fn window_app_id(&self, id: u64) -> Option<&str> {
        self.windows.get(&id).map(|w| w.app_id.as_str())
    }

    fn is_window_visible_on(&self, id: u64, output_name: &str) -> bool {
        let Some(selected) = self
            .outputs
            .get(output_name)
            .filter(|o| o.desktop.is_none())
            .map(|o| o.selected_tags)
        else {
            return false;
        };
        self.windows.get(&id).is_some_and(|w| {
            w.output == output_name && w.is_present() && w.tags.intersects(selected)
        })
    }

    /// Invariant repair: keyboard focus must never rest on a window the user cannot see
    /// (hidden tag, hidden scratchpad, swallowed terminal, or destroyed). If it does, move it
    /// to the remembered/first visible window on the focused output. `None` stays `None`.
    fn ensure_focus_visible(&mut self) {
        let Some(fid) = self.focused_window else {
            return;
        };
        let out_name = self
            .windows
            .get(&fid)
            .map(|w| w.output.clone())
            .or_else(|| self.focused_output.clone());
        let Some(out_name) = out_name else {
            self.focused_window = None;
            return;
        };
        if self.is_window_visible_on(fid, &out_name) {
            return;
        }
        let next = self.preferred_visible_window_on(&out_name);
        self.focus_window(next);
    }

    /// Most recently focused window still visible on `output_name` (top of the focus stack).
    fn most_recent_visible_window_on(&self, output_name: &str) -> Option<u64> {
        self.focus_history
            .iter()
            .rev()
            .copied()
            .find(|&id| self.is_window_visible_on(id, output_name))
    }

    /// Resolves `Super+N`: which window a quick note is about, or why nothing should open.
    ///
    /// - Privacy Blackout active: [`ActionOutcome::NoOp`]. A note is sent to the AI
    ///   workshop, and blackout means the AI gets nothing, so the popup never opens.
    /// - The focused window is already a note popup: [`ActionOutcome::NoOp`] (pressing
    ///   `Super+N` twice must not file a note about the popup itself).
    /// - Otherwise [`ActionOutcome::NotePopupRequested`] carrying the focused window's id
    ///   and title, captured *now*, before the popup maps and takes focus; `None` when no
    ///   window is focused.
    fn note_popup_outcome(&self) -> ActionOutcome {
        if self.privacy.is_active() {
            return ActionOutcome::NoOp;
        }
        let focused = self.focused_window.and_then(|id| self.windows.get(&id));
        if focused.is_some_and(|w| w.app_id == NOTE_POPUP_APP_ID) {
            return ActionOutcome::NoOp;
        }
        ActionOutcome::NotePopupRequested(focused.map(|w| NoteTarget {
            window_id: w.id,
            title: w.title.clone(),
        }))
    }

    fn preferred_visible_window_on(&self, output_name: &str) -> Option<u64> {
        let out = self.outputs.get(output_name)?;
        if let Some(&remembered) = out.last_focused_by_tag.get(&out.selected_tags.bits())
            && self.is_window_visible_on(remembered, output_name)
        {
            return Some(remembered);
        }
        self.first_visible_window_on(output_name)
    }

    fn first_visible_window_on(&self, output_name: &str) -> Option<u64> {
        let selected = self.outputs.get(output_name)?.selected_tags;
        self.window_order.iter().copied().find(|id| {
            self.windows.get(id).is_some_and(|w| {
                w.output == output_name && w.is_present() && w.tags.intersects(selected)
            })
        })
    }

    fn relayout_all(&mut self) {
        self.settle_groups();
        let _ = self.settle_fullscreen();
        let output_snapshots: Vec<ManagedOutput> = self.outputs.values().cloned().collect();
        for out in output_snapshots {
            let work_area = self.work_area_for(out.geometry, out.insets);
            let tiled_ids: Vec<u64> = self
                .window_order
                .iter()
                .copied()
                .filter(|id| {
                    self.windows.get(id).is_some_and(|w| {
                        w.output == out.name
                            && !w.floating
                            && w.is_present()
                            && w.tags.intersects(out.selected_tags)
                    })
                })
                .collect();

            let rects = self.arrange_tiles(&out, work_area, &tiled_ids);

            for (id, rect) in tiled_ids.into_iter().zip(rects) {
                let rect = if self.tabs_of(id).is_some() {
                    under_strip(rect)
                } else {
                    rect
                };
                if let Some(win) = self.windows.get_mut(&id) {
                    win.set_windowed_geometry(rect);
                }
            }
            self.put_back_free_windows(&out.name);
        }
        self.cover_outputs();
        // The place their group has now, for all who ask where a hidden tab is.
        self.settle_groups();
    }
}

impl trellis_proto::CompositorBackend for CompositorCore {
    fn export_wm_state(&self) -> WmState {
        Self::export_wm_state(self)
    }

    fn export_privacy_state(&self) -> trellis_proto::PrivacyState {
        self.privacy.state()
    }

    fn apply_config(&mut self, config: TrellisConfig) -> Result<(), ProtoError> {
        Self::apply_config(self, config)
    }
}

#[cfg(test)]
mod tests {
    use trellis_proto::config::WindowRuleConfig;

    use super::*;

    fn test_core() -> Result<CompositorCore, ProtoError> {
        let mut cfg = TrellisConfig::default();
        cfg.rules.clear();
        cfg.rules.push(WindowRuleConfig {
            name: "btop-scratch".to_owned(),
            app_id_regex: Some("^btop2$".to_owned()),
            scratchpad: Some("btop2".to_owned()),
            ..WindowRuleConfig::default()
        });
        let mut core = CompositorCore::new(cfg)?;
        core.connect_output(
            "eDP-1",
            Rect {
                x: 0,
                y: 0,
                width: 1920,
                height: 1080,
            },
        );
        Ok(core)
    }

    /// `TagMask` for tag `n`, as a test error instead of a panic if `n` is out of range.
    fn tag(n: u8) -> Result<TagMask, ProtoError> {
        TagMask::from_tag(n).ok_or_else(|| ProtoError::Validation {
            field: "test".to_owned(),
            reason: format!("tag {n} out of range"),
        })
    }

    fn spec(app_id: &str) -> NewWindowSpec {
        NewWindowSpec {
            app_id: app_id.to_owned(),
            title: app_id.to_owned(),
            initial_size: (800, 600),
            kind: WindowKind::Normal,
            parent_terminal_id: None,
        }
    }

    fn core_with_tag_rule() -> Result<CompositorCore, ProtoError> {
        let mut core = test_core()?;
        let mut cfg = core.config().clone();
        cfg.rules.push(WindowRuleConfig {
            name: "mail-to-tag-3".to_owned(),
            app_id_regex: Some("^mail$".to_owned()),
            tag: Some(3),
            ..WindowRuleConfig::default()
        });
        core = CompositorCore::new(cfg)?;
        core.connect_output(
            "eDP-1",
            Rect {
                x: 0,
                y: 0,
                width: 1920,
                height: 1080,
            },
        );
        Ok(core)
    }

    #[test]
    fn window_ruled_onto_hidden_tag_does_not_steal_focus_but_is_remembered()
    -> Result<(), ProtoError> {
        let mut core = core_with_tag_rule()?;
        let term = core.map_window(spec("foot"));
        let mail = core.map_window(spec("mail"));
        assert_eq!(
            core.focused_window,
            Some(term),
            "hidden-tag window must not take focus"
        );
        assert!(
            core.windows
                .get(&mail)
                .is_some_and(|w| w.tags.bits() == 0b100)
        );
        core.view_tags(TagMask::from_raw(0b100));
        assert_eq!(
            core.focused_window,
            Some(mail),
            "remembered focus when its tag is viewed"
        );
        Ok(())
    }

    #[test]
    fn hiding_focused_scratchpad_moves_focus_to_a_visible_window() -> Result<(), ProtoError> {
        let mut core = test_core()?;
        let term = core.map_window(spec("foot"));
        let pad = core.map_window(spec("btop2"));
        assert_eq!(core.focused_window, Some(pad));
        core.toggle_scratchpad("btop2");
        assert!(
            core.windows
                .get(&pad)
                .is_some_and(ManagedWindow::is_scratchpad_hidden)
        );
        assert_eq!(
            core.focused_window,
            Some(term),
            "focus must leave the hidden scratchpad"
        );
        Ok(())
    }

    #[test]
    fn hidden_non_floating_scratchpad_does_not_occupy_a_tile() -> Result<(), ProtoError> {
        let mut core = test_core()?;
        let a = core.map_window(spec("foot"));
        let pad = core.map_window(spec("btop2"));
        if let Some(w) = core.windows.get_mut(&pad) {
            w.floating = false; // e.g. a later rule or restore unset floating
        }
        core.toggle_scratchpad("btop2");
        let full = core.windows.get(&a).map(|w| w.geometry);
        let solo = solo_tile(
            &core,
            core.work_area_for(
                Rect {
                    x: 0,
                    y: 0,
                    width: 1920,
                    height: 1080,
                },
                None,
            ),
        );
        assert_eq!(full, solo, "lone visible window must fill the work area");
        Ok(())
    }

    #[test]
    fn focus_next_from_unlisted_focus_starts_at_first_window_and_prev_at_last()
    -> Result<(), ProtoError> {
        let mut core = test_core()?;
        let a = core.map_window(spec("a"));
        let b = core.map_window(spec("b"));
        let c = core.map_window(spec("c"));
        core.focused_window = None;
        core.cycle_focus(true);
        assert_eq!(core.focused_window, Some(a));
        core.focused_window = None;
        core.cycle_focus(false);
        assert_eq!(core.focused_window, Some(c));
        core.focus_window(Some(c));
        core.cycle_focus(true);
        assert_eq!(core.focused_window, Some(a), "wraps forward");
        core.cycle_focus(false);
        assert_eq!(core.focused_window, Some(c), "wraps backward");
        core.cycle_focus(false);
        assert_eq!(core.focused_window, Some(b));
        Ok(())
    }

    #[test]
    fn restore_output_view_ignores_empty_mask_entirely() -> Result<(), ProtoError> {
        let mut core = test_core()?;
        let before = core.primary_output_view();
        core.restore_output_view(
            TagMask::from_raw(0),
            LayoutId::MONOCLE,
            0.8,
            3,
            &BTreeMap::new(),
        );
        assert_eq!(core.primary_output_view(), before);
        core.restore_output_view(
            TagMask::from_raw(0b10),
            LayoutId::MONOCLE,
            0.8,
            3,
            &BTreeMap::new(),
        );
        assert_eq!(
            core.primary_output_view(),
            (0b10, LayoutId::MONOCLE, 0.8, 3)
        );
        // An older version could save none at all, by a key hit by accident.
        let tag = TagMask::from_raw(0b10);
        core.restore_output_view(tag, LayoutId::TILE, 0.8, 0, &BTreeMap::new());
        assert_eq!(core.primary_output_view().3, 1);
        Ok(())
    }

    #[test]
    fn windows_stranded_without_outputs_adopt_the_next_connected_output() -> Result<(), ProtoError>
    {
        let mut core = test_core()?;
        let a = core.map_window(spec("foot"));
        core.disconnect_output("eDP-1");
        let b = core.map_window(spec("late"));
        core.connect_output(
            "HDMI-A-1",
            Rect {
                x: 0,
                y: 0,
                width: 2560,
                height: 1440,
            },
        );
        for id in [a, b] {
            assert_eq!(
                core.windows.get(&id).map(|w| w.output.as_str()),
                Some("HDMI-A-1"),
                "window {id} must not stay on a disconnected output"
            );
        }
        Ok(())
    }

    #[test]
    fn restored_focus_fallback_records_focus_bookkeeping() -> Result<(), ProtoError> {
        let mut core = test_core()?;
        let a = core.map_window_with_focus(spec("a"), false);
        core.apply_restored_window_placement(a, TagMask::TAG_ONE, 0, false, false, true);
        assert_eq!(core.focused_window, Some(a));
        assert_eq!(core.focused_output.as_deref(), Some("eDP-1"));
        assert_eq!(
            core.outputs
                .get("eDP-1")
                .and_then(|o| o.last_focused_by_tag.get(&1).copied()),
            Some(a)
        );
        Ok(())
    }

    #[test]
    fn floating_geometry_on_a_tiny_output_never_panics() -> Result<(), ProtoError> {
        let mut core = test_core()?;
        core.connect_output(
            "eDP-1",
            Rect {
                x: 0,
                y: 0,
                width: 20,
                height: 20,
            },
        );
        let pad = core.map_window(spec("btop2"));
        // Output + window smaller than 2 * 32 px made the old `clamp(min > max)` panic.
        let got = core.set_floating_geometry(
            pad,
            Rect {
                x: 500,
                y: -500,
                width: 10,
                height: 10,
            },
        );
        assert_eq!(got.map(|r| (r.width, r.height)), Some((10, 10)));
        Ok(())
    }

    #[test]
    fn unplugging_an_output_never_leaves_focus_on_a_hidden_window() -> Result<(), ProtoError> {
        let mut core = test_core()?;
        core.connect_output(
            "DP-1",
            Rect {
                x: 1920,
                y: 0,
                width: 1920,
                height: 1080,
            },
        );
        let laptop_win = core.map_window(spec("foot"));
        // Focus DP-1 on tag 2, map a window there, then view tag 2 only on DP-1.
        core.focused_output = Some("DP-1".to_owned());
        core.view_tags(tag(2)?);
        let monitor_win = core.map_window(spec("mpv"));
        assert_eq!(core.focused_window, Some(monitor_win));
        // DP-1 goes away: its window moves to eDP-1, which is showing tag 1 only.
        core.disconnect_output("DP-1");
        assert_ne!(
            core.focused_window,
            Some(monitor_win),
            "focus must not stay on a hidden window"
        );
        assert_eq!(core.focused_window, Some(laptop_win));
        Ok(())
    }

    #[test]
    fn floating_geometry_requests_apply_but_never_strand_or_touch_tiled_windows()
    -> Result<(), ProtoError> {
        let mut core = test_core()?;
        let tiled = core.map_window(spec("foot"));
        let pad = core.map_window(spec("btop2")); // scratchpad rule => floating
        let tiled_before = core.windows.get(&tiled).map(|w| w.geometry);
        let req = Rect {
            x: 100,
            y: 120,
            width: 640,
            height: 480,
        };
        assert_eq!(core.set_floating_geometry(pad, req), Some(req));
        assert_eq!(
            core.set_floating_geometry(tiled, req),
            tiled_before,
            "tiled is layout-owned"
        );
        let far = core.set_floating_geometry(
            pad,
            Rect {
                x: 99_999,
                y: -99_999,
                width: 640,
                height: 480,
            },
        );
        assert_eq!(
            far.map(|r| (r.x, r.y)),
            Some((1920 - 32, 32 - 480)),
            "corner stays visible"
        );
        assert_eq!(core.set_floating_geometry(999, req), None);
        Ok(())
    }

    #[test]
    fn dock_and_undock_migrates_windows_and_restores_origin_output() -> Result<(), ProtoError> {
        let mut core = test_core()?;
        core.connect_output(
            "DP-1",
            Rect {
                x: 1920,
                y: 0,
                width: 2560,
                height: 1440,
            },
        );
        // Focus DP-1 by mapping on eDP-1 first, then move focus via output connect order.
        let w1 = core.map_window(NewWindowSpec {
            app_id: "foot".to_owned(),
            title: "Shell".to_owned(),
            initial_size: (800, 600),
            kind: WindowKind::Normal,
            parent_terminal_id: None,
        });
        // Force w1 onto DP-1 as its origin by disconnecting eDP-1? Better: disconnect DP-1 after mapping on it.
        core.disconnect_output("eDP-1");
        let w2 = core.map_window(NewWindowSpec {
            app_id: "code".to_owned(),
            title: "Editor".to_owned(),
            initial_size: (1200, 900),
            kind: WindowKind::Normal,
            parent_terminal_id: None,
        });
        assert_ne!(w1, w2);
        // Reconnect eDP-1 (w1 remembers eDP-1 as origin!).
        core.connect_output(
            "eDP-1",
            Rect {
                x: 0,
                y: 0,
                width: 1920,
                height: 1080,
            },
        );
        let snap = core.export_wm_state();
        let w1_out = snap
            .windows
            .iter()
            .find(|w| w.id == w1)
            .map(|w| w.output.as_str());
        let w2_out = snap
            .windows
            .iter()
            .find(|w| w.id == w2)
            .map(|w| w.output.as_str());
        assert_eq!(w1_out, Some("eDP-1"));
        assert_eq!(w2_out, Some("DP-1"));

        // Undock DP-1 -> w2 migrates cleanly to eDP-1.
        core.disconnect_output("DP-1");
        let snap2 = core.export_wm_state();
        let w2_after_undock = snap2
            .windows
            .iter()
            .find(|w| w.id == w2)
            .map(|w| w.output.as_str());
        assert_eq!(w2_after_undock, Some("eDP-1"));

        // Re-dock DP-1 -> w2 automatically returns to DP-1!
        core.connect_output(
            "DP-1",
            Rect {
                x: 1920,
                y: 0,
                width: 2560,
                height: 1440,
            },
        );
        let snap3 = core.export_wm_state();
        let w2_redocked = snap3
            .windows
            .iter()
            .find(|w| w.id == w2)
            .map(|w| w.output.as_str());
        assert_eq!(w2_redocked, Some("DP-1"));
        Ok(())
    }

    #[test]
    fn terminal_window_swallowing_hides_parent_and_restores_on_close() -> Result<(), ProtoError> {
        let mut core = test_core()?;
        let term = core.map_window(NewWindowSpec {
            app_id: "foot".to_owned(),
            title: "Terminal".to_owned(),
            initial_size: (800, 600),
            kind: WindowKind::Normal,
            parent_terminal_id: None,
        });
        let viewer = core.map_window(NewWindowSpec {
            app_id: "zathura".to_owned(),
            title: "Manual.pdf".to_owned(),
            initial_size: (800, 600),
            kind: WindowKind::Normal,
            parent_terminal_id: Some(term),
        });

        let during = core.export_wm_state();
        assert_eq!(during.windows.len(), 1);
        assert_eq!(during.windows.first().map(|w| w.id), Some(viewer));

        core.unmap_window(viewer);
        let after = core.export_wm_state();
        assert_eq!(after.windows.len(), 1);
        assert_eq!(after.windows.first().map(|w| w.id), Some(term));
        assert_eq!(after.focused_window_id, Some(term));
        Ok(())
    }

    #[test]
    fn scratchpad_toggle_hides_and_reappears_on_new_tag() -> Result<(), ProtoError> {
        let mut core = test_core()?;
        let sp = core.map_window(NewWindowSpec {
            app_id: "btop2".to_owned(),
            title: "System Stats".to_owned(),
            initial_size: (900, 600),
            kind: WindowKind::Normal,
            parent_terminal_id: None,
        });
        assert_eq!(core.export_wm_state().windows.len(), 1);

        // Toggle off -> hidden.
        core.toggle_scratchpad("btop2");
        assert_eq!(core.export_wm_state().windows, Vec::new());

        // Switch to tag 4 and toggle on -> appears on tag 4!
        let tag4 = tag(4)?;
        core.view_tags(tag4);
        core.toggle_scratchpad("btop2");
        let snap = core.export_wm_state();
        assert_eq!(snap.windows.len(), 1);
        assert_eq!(snap.windows.first().map(|w| w.id), Some(sp));
        assert_eq!(snap.windows.first().map(|w| w.tag_mask), Some(tag4.bits()));
        Ok(())
    }

    #[test]
    fn urgency_marks_background_tag_and_clears_on_focus() -> Result<(), ProtoError> {
        let mut core = test_core()?;
        let w1 = core.map_window(NewWindowSpec {
            app_id: "foot".to_owned(),
            title: "One".to_owned(),
            initial_size: (800, 600),
            kind: WindowKind::Normal,
            parent_terminal_id: None,
        });
        let tag3 = tag(3)?;
        core.view_tags(tag3);
        let w2 = core.map_window(NewWindowSpec {
            app_id: "chat".to_owned(),
            title: "Chat".to_owned(),
            initial_size: (800, 600),
            kind: WindowKind::Normal,
            parent_terminal_id: None,
        });
        assert_eq!(core.export_wm_state().focused_window_id, Some(w2));

        // Background w1 becomes urgent without stealing focus.
        core.set_urgent(w1, true);
        let snap = core.export_wm_state();
        assert_eq!(snap.focused_window_id, Some(w2));
        assert_eq!(
            snap.outputs.first().map(|o| o.urgent_tags),
            Some(TagMask::TAG_ONE.bits())
        );

        // Focusing w1 clears urgency.
        core.focus_window(Some(w1));
        let snap2 = core.export_wm_state();
        assert_eq!(snap2.outputs.first().map(|o| o.urgent_tags), Some(0));
        Ok(())
    }

    #[test]
    fn view_tags_remembers_last_focused_window_per_workspace() -> Result<(), ProtoError> {
        let mut core = test_core()?;
        let w1 = core.map_window(NewWindowSpec {
            app_id: "foot".to_owned(),
            title: "Left".to_owned(),
            initial_size: (800, 600),
            kind: WindowKind::Normal,
            parent_terminal_id: None,
        });
        let w2 = core.map_window(NewWindowSpec {
            app_id: "firefox".to_owned(),
            title: "Right".to_owned(),
            initial_size: (800, 600),
            kind: WindowKind::Normal,
            parent_terminal_id: None,
        });
        // Explicitly select w2 on tag 1 (second window, not first).
        core.focus_window(Some(w2));
        assert_eq!(core.export_wm_state().focused_window_id, Some(w2));

        // Switch to tag 2, open w3 & w4, and select w3.
        let tag2 = tag(2)?;
        core.view_tags(tag2);
        let w3 = core.map_window(NewWindowSpec {
            app_id: "foot".to_owned(),
            title: "Tag2-A".to_owned(),
            initial_size: (800, 600),
            kind: WindowKind::Normal,
            parent_terminal_id: None,
        });
        let _w4 = core.map_window(NewWindowSpec {
            app_id: "foot".to_owned(),
            title: "Tag2-B".to_owned(),
            initial_size: (800, 600),
            kind: WindowKind::Normal,
            parent_terminal_id: None,
        });
        core.focus_window(Some(w3));

        // Switching back to tag 1 must restore w2 (not jump to w1!).
        core.view_tags(TagMask::TAG_ONE);
        assert_eq!(core.export_wm_state().focused_window_id, Some(w2));
        // Switching back to tag 2 must restore w3!
        core.view_tags(tag2);
        assert_eq!(core.export_wm_state().focused_window_id, Some(w3));
        // Closing w2 on tag 1 falls back cleanly to w1.
        core.view_tags(TagMask::TAG_ONE);
        core.unmap_window(w2);
        assert_eq!(core.export_wm_state().focused_window_id, Some(w1));
        Ok(())
    }

    #[test]
    fn reload_restore_preserves_window_order_tags_and_focus_despite_spawn_race()
    -> Result<(), ProtoError> {
        let mut core = test_core()?;
        let tag2 = tag(2)?;

        // Simulate slot 1 (right/stack, focused=true) connecting BEFORE slot 0 (left/master, focused=false)
        // and slot 2 (on tag 2) connecting last.
        let right = core.map_window_with_focus(
            NewWindowSpec {
                app_id: "foot".to_owned(),
                title: "Right".to_owned(),
                initial_size: (800, 600),
                kind: WindowKind::Normal,
                parent_terminal_id: None,
            },
            false,
        );
        core.apply_restored_window_placement(right, TagMask::TAG_ONE, 1, false, true, true);

        let left = core.map_window_with_focus(
            NewWindowSpec {
                app_id: "foot".to_owned(),
                title: "Left".to_owned(),
                initial_size: (800, 600),
                kind: WindowKind::Normal,
                parent_terminal_id: None,
            },
            false,
        );
        core.apply_restored_window_placement(left, TagMask::TAG_ONE, 0, false, false, true);

        let bg = core.map_window_with_focus(
            NewWindowSpec {
                app_id: "foot".to_owned(),
                title: "Tag2".to_owned(),
                initial_size: (800, 600),
                kind: WindowKind::Normal,
                parent_terminal_id: None,
            },
            false,
        );
        core.apply_restored_window_placement(bg, tag2, 2, false, false, true);

        let wm = core.export_wm_state();
        let ids: Vec<u64> = wm.windows.iter().map(|w| w.id).collect();
        assert_eq!(ids, vec![left, right, bg]);
        // Slot 0 (`left`) must sit to the left of slot 1 (`right`) despite mapping second!
        let left_x = wm
            .windows
            .iter()
            .find(|w| w.id == left)
            .map(|w| w.geometry.x);
        let right_x = wm
            .windows
            .iter()
            .find(|w| w.id == right)
            .map(|w| w.geometry.x);
        assert!(left_x < right_x);
        // Active focus must remain on `right` (which was focused before reload)!
        assert_eq!(wm.focused_window_id, Some(right));
        // `bg` must live on tag 2, not tag 1.
        assert_eq!(
            wm.windows.iter().find(|w| w.id == bg).map(|w| w.tag_mask),
            Some(tag2.bits())
        );
        Ok(())
    }

    #[test]
    fn per_workspace_layout_mfact_and_nmaster_are_independent() -> Result<(), ProtoError> {
        let mut core = test_core()?;
        let tag2 = tag(2)?;

        // Adjust workspace 1 split width and layout.
        core.adjust_mfact(0.15); // 0.55 -> 0.70
        assert!(core.arrange_tags("eDP-1", TagMask::TAG_ONE, None, Some(2)));
        core.set_layout(LayoutId::MONOCLE);
        let (_, l1, m1, n1) = core.primary_output_view();
        assert_eq!(l1, LayoutId::MONOCLE);
        assert!((m1 - 0.70).abs() < 0.001);
        assert_eq!(n1, 2);

        // Switching to workspace 2 must start with clean defaults (Tile, 0.55, 1)!
        core.view_tags(tag2);
        let (_, l2, m2, n2) = core.primary_output_view();
        assert_eq!(l2, LayoutId::TILE);
        assert!((m2 - 0.55).abs() < 0.001);
        assert_eq!(n2, 1);

        // Adjust workspace 2 independently.
        core.adjust_mfact(-0.15); // 0.55 -> 0.40
        // Switching back to workspace 1 must restore its custom (Monocle, 0.70, 2).
        core.view_tags(TagMask::TAG_ONE);
        let (_, l1_back, m1_back, n1_back) = core.primary_output_view();
        assert_eq!(l1_back, LayoutId::MONOCLE);
        assert!((m1_back - 0.70).abs() < 0.001);
        assert_eq!(n1_back, 2);

        // Switching back to workspace 2 must keep its 0.40 split!
        core.view_tags(tag2);
        let (_, l2_back, m2_back, n2_back) = core.primary_output_view();
        assert_eq!(l2_back, LayoutId::TILE);
        assert!((m2_back - 0.40).abs() < 0.001);
        assert_eq!(n2_back, 1);
        Ok(())
    }

    const fn rect(x: i32, y: i32, width: u32, height: u32) -> Rect {
        Rect {
            x,
            y,
            width,
            height,
        }
    }

    /// `test_core()` plus a second output `DP-1` to the right of `eDP-1` (which stays focused).
    fn two_output_core() -> Result<CompositorCore, ProtoError> {
        let mut core = test_core()?;
        core.connect_output("DP-1", rect(1920, 0, 2560, 1440));
        Ok(core)
    }

    /// Maps `app_id` onto `output` by pointing the focused output at it first.
    fn map_on(core: &mut CompositorCore, output: &str, app_id: &str) -> u64 {
        core.focused_output = Some(output.to_owned());
        core.map_window(spec(app_id))
    }

    /// Geometry the layout gives a lone tiled window inside `area` with `core`'s tiling config.
    #[allow(
        clippy::unnecessary_wraps,
        reason = "compared with optional geometries"
    )]
    fn solo_tile(core: &CompositorCore, area: Rect) -> Option<Rect> {
        let gaps = trellis_layout::Gaps {
            inner: core.config().tiling.inner_gap_px,
            outer: core.config().tiling.outer_gap_px,
        };
        Some(gaps.around(gaps.area(area)))
    }

    fn geometry_of(core: &CompositorCore, id: u64) -> Option<Rect> {
        core.windows.get(&id).map(|w| w.geometry)
    }

    fn remembered(core: &CompositorCore, output: &str, bits: u16) -> Option<u64> {
        core.outputs
            .get(output)
            .and_then(|o| o.last_focused_by_tag.get(&bits).copied())
    }

    fn float_rule(name: &str, app: Option<&str>, title: Option<&str>) -> WindowRuleConfig {
        WindowRuleConfig {
            name: name.to_owned(),
            app_id_regex: app.map(str::to_owned),
            title_regex: title.map(str::to_owned),
            floating: Some(true),
            ..WindowRuleConfig::default()
        }
    }

    #[test]
    fn output_insets_is_zero_only_when_every_edge_is_zero() {
        let zero = OutputInsets::default();
        assert!(zero.is_zero());
        for insets in [
            OutputInsets { top: 1, ..zero },
            OutputInsets { bottom: 1, ..zero },
            OutputInsets { left: 1, ..zero },
            OutputInsets { right: 1, ..zero },
        ] {
            assert!(!insets.is_zero(), "{insets:?} reserves space");
        }
    }

    #[test]
    fn apply_config_compiles_rules_applies_privacy_and_relayouts() -> Result<(), ProtoError> {
        let mut core = test_core()?;
        let a = core.map_window(spec("foot"));
        let with_bar = geometry_of(&core, a);
        assert_eq!(
            with_bar,
            solo_tile(&core, rect(0, 28, 1920, 1052)),
            "default top bar"
        );

        let mut cfg = core.config().clone();
        cfg.bar.enabled = false;
        cfg.privacy.blackout_on_screen_lock = false;
        core.apply_config(cfg.clone())?;
        assert!(!core.config().bar.enabled);
        assert_eq!(
            geometry_of(&core, a),
            solo_tile(&core, rect(0, 0, 1920, 1080)),
            "relayout fills the bar-less output"
        );
        assert!(
            !core.privacy_gate_mut().set_screen_locked(true).active,
            "privacy policy from the new config is applied"
        );
        let _ = core.privacy_gate_mut().set_screen_locked(false);

        let mut bad = cfg.clone();
        bad.bar.enabled = true;
        bad.rules.push(float_rule("broken", Some("("), None));
        assert!(core.apply_config(bad.clone()).is_err());
        assert!(
            !core.config().bar.enabled,
            "rejected config leaves state as-is"
        );

        // The `CompositorBackend` trait entry point forwards to the same logic.
        assert!(
            <CompositorCore as trellis_proto::CompositorBackend>::apply_config(&mut core, bad)
                .is_err()
        );
        cfg.bar.enabled = true;
        <CompositorCore as trellis_proto::CompositorBackend>::apply_config(&mut core, cfg)?;
        assert!(core.config().bar.enabled);
        assert_eq!(geometry_of(&core, a), with_bar);
        Ok(())
    }

    #[test]
    fn set_output_insets_relayouts_against_layer_shell_work_area() -> Result<(), ProtoError> {
        let mut core = test_core()?;
        let a = core.map_window(spec("foot"));
        let before = geometry_of(&core, a);
        let insets = OutputInsets {
            top: 40,
            bottom: 10,
            left: 0,
            right: 0,
        };
        core.set_output_insets("eDP-1", Some(insets));
        assert_eq!(
            core.outputs.get("eDP-1").and_then(|o| o.insets),
            Some(insets)
        );
        let inset_tile = solo_tile(&core, rect(0, 40, 1920, 1030));
        assert_eq!(geometry_of(&core, a), inset_tile);
        assert_ne!(inset_tile, before);
        core.set_output_insets("nope", Some(OutputInsets::default()));
        assert_eq!(
            geometry_of(&core, a),
            inset_tile,
            "unknown output is a no-op"
        );
        core.set_output_insets("eDP-1", None);
        assert_eq!(geometry_of(&core, a), before, "back to the config bar area");
        Ok(())
    }

    #[test]
    fn work_area_for_honors_insets_then_bar_edge_then_full_output() -> Result<(), ProtoError> {
        let mut core = test_core()?;
        let geo = rect(100, 50, 1000, 800);
        let insets = OutputInsets {
            top: 30,
            bottom: 20,
            left: 10,
            right: 40,
        };
        assert_eq!(
            core.work_area_for(geo, Some(insets)),
            rect(110, 80, 950, 750)
        );
        assert_eq!(core.work_area_for(geo, None), rect(100, 78, 1000, 772));
        core.config.bar.edge = trellis_proto::config::BarEdge::Bottom;
        assert_eq!(core.work_area_for(geo, None), rect(100, 50, 1000, 772));
        core.config.bar.enabled = false;
        assert_eq!(core.work_area_for(geo, None), geo);
        Ok(())
    }

    #[test]
    fn floating_windows_center_only_when_rules_ask_for_it() -> Result<(), ProtoError> {
        let mut core = test_core()?;
        let pip = core.map_window(NewWindowSpec {
            kind: WindowKind::PictureInPicture,
            ..spec("mpv")
        });
        assert_eq!(
            geometry_of(&core, pip),
            Some(rect(0, 28, 800, 600)),
            "PiP floats at the work-area origin, uncentered"
        );
        let dialog = core.map_window(NewWindowSpec {
            kind: WindowKind::DialogOrModal,
            ..spec("polkit")
        });
        assert_eq!(
            geometry_of(&core, dialog),
            Some(center_rect(rect(0, 28, 1920, 1052), 800, 600))
        );
        Ok(())
    }

    #[test]
    fn note_popup_captures_the_focused_window_before_the_popup_maps() -> Result<(), ProtoError> {
        let mut core = test_core()?;
        assert_eq!(
            core.execute_action(CompositorAction::OpenNotePopup),
            ActionOutcome::NotePopupRequested(None),
            "no focused window: popup opens without a target"
        );
        let _editor = core.map_window(spec("editor"));
        let game = core.map_window(NewWindowSpec {
            title: "Floaty Jumper".to_owned(),
            ..spec("game")
        });
        assert_eq!(
            core.execute_action(CompositorAction::OpenNotePopup),
            ActionOutcome::NotePopupRequested(Some(NoteTarget {
                window_id: game,
                title: "Floaty Jumper".to_owned(),
            }))
        );
        // The popup is a normal toplevel: mapping it moves focus onto it...
        let popup = core.map_window(spec(NOTE_POPUP_APP_ID));
        assert_eq!(core.export_wm_state().focused_window_id, Some(popup));
        // ...so a second Super+N must not file a note about the popup itself.
        assert_eq!(
            core.execute_action(CompositorAction::OpenNotePopup),
            ActionOutcome::NoOp
        );
        // Closing the popup returns focus to the game, not to the first tiled window.
        core.unmap_window(popup);
        assert_eq!(core.export_wm_state().focused_window_id, Some(game));
        Ok(())
    }

    #[test]
    fn note_popup_is_refused_during_privacy_blackout() -> Result<(), ProtoError> {
        let mut core = test_core()?;
        let game = core.map_window(spec("game"));
        let on = core.execute_action(CompositorAction::TogglePrivacyBlackout);
        assert!(matches!(on, ActionOutcome::PrivacyChanged(p) if p.active));
        assert_eq!(
            core.execute_action(CompositorAction::OpenNotePopup),
            ActionOutcome::NoOp,
            "blackout means the AI workshop gets nothing"
        );
        // Screen-lock blackout refuses too, independently of the hotkey.
        let _ = core.execute_action(CompositorAction::TogglePrivacyBlackout);
        let _ = core.privacy_gate_mut().set_screen_locked(true);
        assert!(core.privacy_gate().is_active());
        assert_eq!(
            core.execute_action(CompositorAction::OpenNotePopup),
            ActionOutcome::NoOp
        );
        let _ = core.privacy_gate_mut().set_screen_locked(false);
        assert!(matches!(
            core.execute_action(CompositorAction::OpenNotePopup),
            ActionOutcome::NotePopupRequested(Some(NoteTarget { window_id, .. })) if window_id == game
        ));
        Ok(())
    }

    #[test]
    fn closing_the_focused_window_returns_focus_to_the_most_recent_one() -> Result<(), ProtoError> {
        let mut core = test_core()?;
        let a = core.map_window(spec("a"));
        let b = core.map_window(spec("b"));
        let c = core.map_window(spec("c"));
        core.focus_window(Some(b));
        core.focus_window(Some(c));
        core.focus_window(Some(a));
        // History is b, c, a (most recent last). Closing a goes to c, then to b.
        core.unmap_window(a);
        assert_eq!(core.focused_window, Some(c));
        core.unmap_window(c);
        assert_eq!(core.focused_window, Some(b));
        core.unmap_window(b);
        assert_eq!(core.focused_window, None);
        assert!(
            core.focus_history.is_empty(),
            "history never outlives windows"
        );
        Ok(())
    }

    #[test]
    fn late_floated_note_popup_gets_a_compact_strip() -> Result<(), ProtoError> {
        let mut core = test_core()?;
        let mut cfg = core.config().clone();
        cfg.rules = TrellisConfig::default().rules;
        core.apply_config(cfg)?;
        let note = core.map_window(spec(""));
        let _ = core.update_window_metadata(note, None, Some(NOTE_POPUP_APP_ID.to_owned()));
        assert_eq!(
            geometry_of(&core, note),
            Some(center_rect(rect(0, 28, 1920, 1052), 640, 140))
        );
        let launcher = core.map_window(spec(""));
        let _ = core.update_window_metadata(launcher, None, Some("trellis-launcher".to_owned()));
        assert_eq!(
            geometry_of(&core, launcher),
            Some(center_rect(rect(0, 28, 1920, 1052), 680, 440))
        );
        Ok(())
    }

    #[test]
    fn map_time_rule_floats_are_centered_like_late_floats() -> Result<(), ProtoError> {
        let mut core = test_core()?;
        let mut cfg = core.config().clone();
        cfg.rules = TrellisConfig::default().rules;
        core.apply_config(cfg)?;
        let work = rect(0, 28, 1920, 1052);
        let tiled = core.map_window(spec("foot"));
        let tiled_before = geometry_of(&core, tiled);
        let note = core.map_window(spec(NOTE_POPUP_APP_ID));
        assert_eq!(
            geometry_of(&core, tiled),
            tiled_before,
            "a rule-floated window never takes a tile"
        );
        assert!(core.center_rule_floated_window(note));
        assert_eq!(geometry_of(&core, note), Some(center_rect(work, 640, 140)));
        assert!(
            !core.center_rule_floated_window(note),
            "already centered: nothing changes"
        );
        let shell = core.map_window(spec("trellis-safe-shell"));
        assert!(core.center_rule_floated_window(shell));
        assert_eq!(geometry_of(&core, shell), Some(center_rect(work, 680, 440)));
        assert!(
            !core.center_rule_floated_window(tiled),
            "tiled windows keep their tile"
        );
        assert_eq!(geometry_of(&core, tiled), tiled_before);
        assert!(!core.center_rule_floated_window(9_999), "unknown id");
        Ok(())
    }

    #[test]
    fn unmapping_an_unfocused_window_never_moves_focus() -> Result<(), ProtoError> {
        let mut core = test_core()?;
        let a = core.map_window(spec("a"));
        let b = core.map_window(spec("b"));
        let c = core.map_window(spec("c"));
        core.focused_window = None;
        core.unmap_window(c);
        assert_eq!(core.focused_window, None, "no focus is invented on unmap");
        core.focus_window(Some(a));
        core.unmap_window(b);
        assert_eq!(core.focused_window, Some(a));
        Ok(())
    }

    #[test]
    fn unmap_forgets_only_the_closed_window_in_tag_focus_history() -> Result<(), ProtoError> {
        let mut core = test_core()?;
        let _a = core.map_window(spec("a"));
        let b = core.map_window(spec("b"));
        let tag2 = tag(2)?;
        core.view_tags(tag2);
        let c = core.map_window(spec("c"));
        let d = core.map_window(spec("d"));
        assert_eq!(remembered(&core, "eDP-1", 1), Some(b));
        core.unmap_window(c);
        assert_eq!(remembered(&core, "eDP-1", 1), Some(b), "tag 1 memory kept");
        assert_eq!(core.focused_window, Some(d));
        core.unmap_window(d);
        assert_eq!(remembered(&core, "eDP-1", tag2.bits()), None);
        core.view_tags(TagMask::TAG_ONE);
        assert_eq!(core.focused_window, Some(b));
        Ok(())
    }

    #[test]
    fn unmapping_unfocused_swallower_restores_terminal_without_taking_focus()
    -> Result<(), ProtoError> {
        let mut core = test_core()?;
        let term = core.map_window(spec("foot"));
        let viewer = core.map_window(NewWindowSpec {
            parent_terminal_id: Some(term),
            ..spec("zathura")
        });
        let other = core.map_window(spec("other"));
        assert_eq!(core.focused_window, Some(other));
        core.unmap_window(viewer);
        assert_eq!(
            core.windows.get(&term).map(|w| w.swallowed_by),
            Some(None),
            "terminal is unswallowed"
        );
        assert_eq!(core.focused_window, Some(other), "focus stays put");
        Ok(())
    }

    #[test]
    fn update_window_metadata_reports_changes_and_refloats_on_rule_match() -> Result<(), ProtoError>
    {
        let mut cfg = TrellisConfig::default();
        cfg.rules.clear();
        cfg.rules
            .push(float_rule("floaty-app", Some("^floaty$"), None));
        cfg.rules
            .push(float_rule("float-title", None, Some("^float-me$")));
        let mut core = CompositorCore::new(cfg)?;
        core.connect_output("eDP-1", rect(0, 0, 1920, 1080));
        let a = core.map_window(spec("foot"));
        let tiled = geometry_of(&core, a);

        assert_eq!(
            core.update_window_metadata(999, Some("x".into()), None),
            (false, false)
        );
        assert_eq!(
            core.update_window_metadata(a, Some("foot".into()), Some("foot".into())),
            (false, false),
            "identical metadata is not a change"
        );
        assert_eq!(
            core.update_window_metadata(a, Some("vim".into()), None),
            (true, false)
        );
        assert_eq!(core.windows.get(&a).map(|w| w.title.as_str()), Some("vim"));
        assert_eq!(
            core.update_window_metadata(a, None, Some("bar".into())),
            (true, false)
        );
        assert_eq!(core.windows.get(&a).map(|w| w.app_id.as_str()), Some("bar"));
        // A title-only change never re-evaluates floating rules, even if one would match.
        assert_eq!(
            core.update_window_metadata(a, Some("float-me".into()), None),
            (true, false)
        );
        assert_eq!(core.windows.get(&a).map(|w| w.floating), Some(false));
        assert_eq!(geometry_of(&core, a), tiled);

        let b = core.map_window(spec("b"));
        assert_eq!(
            core.update_window_metadata(b, None, Some("floaty".into())),
            (true, true),
            "app_id change matching a floating rule floats the window"
        );
        assert_eq!(core.windows.get(&b).map(|w| w.floating), Some(true));
        assert_eq!(
            geometry_of(&core, b),
            Some(center_rect(rect(0, 28, 1920, 1052), 680, 440))
        );
        assert_eq!(
            core.update_window_metadata(b, None, Some("still-floating".into())),
            (true, false),
            "already-floating windows are not re-placed"
        );
        Ok(())
    }

    #[test]
    fn restored_placement_records_tag_memory_but_only_focused_overwrites() -> Result<(), ProtoError>
    {
        let mut core = test_core()?;
        let tag2 = tag(2)?;
        let a = core.map_window_with_focus(spec("a"), false);
        let b = core.map_window_with_focus(spec("b"), false);
        core.apply_restored_window_placement(a, tag2, 0, false, false, false);
        assert_eq!(
            remembered(&core, "eDP-1", tag2.bits()),
            Some(a),
            "first claims it"
        );
        core.apply_restored_window_placement(b, tag2, 1, false, false, false);
        assert_eq!(
            remembered(&core, "eDP-1", tag2.bits()),
            Some(a),
            "unfocused keeps it"
        );
        core.apply_restored_window_placement(b, tag2, 1, false, true, false);
        assert_eq!(
            remembered(&core, "eDP-1", tag2.bits()),
            Some(b),
            "focused wins"
        );
        assert_eq!(core.focused_window, None, "hidden tag never takes focus");
        Ok(())
    }

    #[test]
    fn restored_placement_refocuses_when_current_focus_is_on_another_output()
    -> Result<(), ProtoError> {
        let mut core = two_output_core()?;
        let f = map_on(&mut core, "DP-1", "f");
        core.focused_output = Some("eDP-1".to_owned());
        let r = core.map_window_with_focus(spec("r"), false);
        assert_eq!(
            core.windows.get(&r).map(|w| w.output.as_str()),
            Some("eDP-1")
        );
        assert_eq!(core.focused_window, Some(f));
        core.apply_restored_window_placement(r, TagMask::TAG_ONE, 0, false, false, true);
        assert_eq!(core.focused_window, Some(r));
        Ok(())
    }

    #[test]
    fn restored_unfocused_window_does_not_steal_existing_focus() -> Result<(), ProtoError> {
        let mut core = test_core()?;
        let a = core.map_window(spec("a"));
        let b = core.map_window_with_focus(spec("b"), false);
        core.apply_restored_window_placement(b, TagMask::TAG_ONE, 0, false, false, false);
        assert_eq!(core.focused_window, Some(a));
        Ok(())
    }

    #[test]
    fn toggle_view_tags_merges_views_and_keeps_visible_focus() -> Result<(), ProtoError> {
        let mut core = test_core()?;
        let tag2 = tag(2)?;
        let _a = core.map_window(spec("a"));
        let b = core.map_window(spec("b"));
        core.view_tags(tag2);
        let c = core.map_window(spec("c"));
        core.view_tags(TagMask::TAG_ONE);
        assert_eq!(core.focused_window, Some(b));

        core.toggle_view_tags(tag2);
        assert_eq!(core.primary_output_view().0, 0b11);
        assert_eq!(core.focused_window, Some(b), "still-visible focus is kept");

        core.toggle_view_tags(TagMask::TAG_ONE);
        assert_eq!(core.primary_output_view().0, 0b10);
        assert_eq!(core.focused_window, Some(c), "focus leaves the hidden tag");

        core.toggle_view_tags(tag2);
        assert_eq!(
            core.primary_output_view().0,
            0b10,
            "view never becomes empty"
        );
        Ok(())
    }

    #[test]
    fn send_focused_to_hidden_tag_moves_window_and_refocuses() -> Result<(), ProtoError> {
        let mut core = test_core()?;
        let tag2 = tag(2)?;
        let a = core.map_window(spec("a"));
        let b = core.map_window(spec("b"));
        core.send_focused_to_tags(TagMask::from_raw(0));
        assert_eq!(core.windows.get(&b).map(|w| w.tags), Some(TagMask::TAG_ONE));
        core.send_focused_to_tags(tag2);
        assert_eq!(core.windows.get(&b).map(|w| w.tags), Some(tag2));
        assert_eq!(
            core.focused_window,
            Some(a),
            "focus moves to a visible window"
        );
        assert_eq!(remembered(&core, "eDP-1", tag2.bits()), Some(b));
        assert_eq!(
            geometry_of(&core, a),
            solo_tile(&core, rect(0, 28, 1920, 1052)),
            "remaining window retiles alone"
        );
        core.view_tags(tag2);
        assert_eq!(core.focused_window, Some(b));
        Ok(())
    }

    #[test]
    fn cycle_focus_steps_forward_and_ignores_other_outputs() -> Result<(), ProtoError> {
        let mut core = two_output_core()?;
        let a = map_on(&mut core, "eDP-1", "a");
        let b = map_on(&mut core, "eDP-1", "b");
        let _c = map_on(&mut core, "DP-1", "c");
        core.focus_window(Some(a));
        core.cycle_focus(true);
        assert_eq!(
            core.focused_window,
            Some(b),
            "forward steps to the next window"
        );
        core.cycle_focus(true);
        assert_eq!(core.focused_window, Some(a), "wraps without visiting DP-1");
        Ok(())
    }

    #[test]
    fn primary_output_per_tag_layouts_includes_live_and_saved_workspaces() -> Result<(), ProtoError>
    {
        assert!(
            CompositorCore::new(TrellisConfig::default())?
                .primary_output_per_tag_layouts()
                .is_empty()
        );
        let mut core = test_core()?;
        core.set_layout(LayoutId::MONOCLE);
        core.view_tags(tag(2)?);
        let map = core.primary_output_per_tag_layouts();
        assert_eq!(map.keys().copied().collect::<Vec<_>>(), vec![1, 2]);
        assert_eq!(map.get(&1).map(|s| s.layout), Some(LayoutId::MONOCLE));
        assert_eq!(map.get(&2).map(|s| s.layout), Some(LayoutId::TILE));
        Ok(())
    }

    #[test]
    fn restore_output_view_drops_zero_mask_entries_and_clamps_saved_layouts()
    -> Result<(), ProtoError> {
        let mut core = test_core()?;
        let saved = TagLayoutState {
            layout: LayoutId::MONOCLE,
            mfact: 5.0,
            nmaster: 200,
        };
        let per_tag = BTreeMap::from([(0, saved), (0b10, saved)]);
        core.restore_output_view(TagMask::TAG_ONE, LayoutId::TILE, 0.5, 2, &per_tag);
        let map = core.primary_output_per_tag_layouts();
        assert_eq!(map.keys().copied().collect::<Vec<_>>(), vec![1, 0b10]);
        assert_eq!(
            map.get(&0b10),
            Some(&TagLayoutState {
                layout: LayoutId::MONOCLE,
                mfact: 0.9,
                nmaster: 16,
            })
        );
        Ok(())
    }

    #[test]
    fn export_wm_state_scopes_occupancy_and_focus_per_output() -> Result<(), ProtoError> {
        let mut core = two_output_core()?;
        let a = map_on(&mut core, "eDP-1", "a");
        let _b = map_on(&mut core, "eDP-1", "b");
        core.send_focused_to_tags(tag(3)?);
        let _c = map_on(&mut core, "DP-1", "c");
        core.send_focused_to_tags(tag(4)?);
        core.focus_window(Some(a));
        let wm = core.export_wm_state();
        let out = |name: &str| wm.outputs.iter().find(|o| o.name == name);
        assert_eq!(out("eDP-1").map(|o| o.occupied_tags), Some(0b101));
        assert_eq!(out("DP-1").map(|o| o.occupied_tags), Some(0b1000));
        assert_eq!(
            out("eDP-1").and_then(|o| o.focused_title.clone()),
            Some("a".to_owned())
        );
        assert_eq!(out("DP-1").map(|o| o.focused_title.clone()), Some(None));
        Ok(())
    }

    #[test]
    fn first_visible_window_on_skips_other_outputs() -> Result<(), ProtoError> {
        let mut core = two_output_core()?;
        let external = map_on(&mut core, "DP-1", "dp");
        let laptop = map_on(&mut core, "eDP-1", "edp");
        assert_eq!(external, 1);
        assert_eq!(core.first_visible_window_on("eDP-1"), Some(laptop));
        assert_eq!(core.first_visible_window_on("DP-1"), Some(external));
        assert_eq!(core.first_visible_window_on("nope"), None);
        Ok(())
    }

    #[test]
    fn compositor_backend_trait_exports_live_state() -> Result<(), ProtoError> {
        let mut core = test_core()?;
        let a = core.map_window(spec("a"));
        let _ = core.privacy_gate_mut().toggle_user_hotkey();
        let wm = <CompositorCore as trellis_proto::CompositorBackend>::export_wm_state(&core);
        assert_eq!(wm, core.export_wm_state());
        assert_eq!(wm.focused_window_id, Some(a));
        let privacy =
            <CompositorCore as trellis_proto::CompositorBackend>::export_privacy_state(&core);
        assert!(privacy.active);
        assert_eq!(privacy, core.privacy_gate().state());
        Ok(())
    }
}

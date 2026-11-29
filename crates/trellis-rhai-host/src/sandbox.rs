//! Hard-sandboxed Rhai execution engine for ephemeral Trellis Desktop sprouts.
//!
//! # Security & Stability Invariants
//! 1. **Zero Ambient Authority:** Scripts cannot access files, network sockets, environment
//!    variables, processes, or `eval`.
//! 2. **Strict Resource Caps:** Every evaluation enforces [`SandboxLimits`] (`max_operations`,
//!    `max_call_levels`, `max_expr_depth`, string/array/map caps) so an infinite loop or
//!    exponential allocation terminates immediately.
//! 3. **Privacy Blackout Cutoff:** When `snapshot.privacy.active` is `true`, [`RhaiHost`]
//!    refuses to execute sprouts against desktop state and returns
//!    [`RhaiHostError::BlockedByPrivacyBlackout`].
//! 4. **Panic Isolation:** Evaluation runs inside [`std::panic::catch_unwind`] so a faulty
//!    script can never bring down `trellis-shell`.

use std::panic::{AssertUnwindSafe, catch_unwind};

use rhai::{Array, Dynamic, Engine, EvalAltResult, Map, Scope, serde::from_dynamic};
use trellis_proto::StateSnapshot;

use crate::error::{Result, RhaiHostError};
use crate::ui_tree::UiNode;

/// Default maximum Rhai VM operations allowed per sprout render pass.
pub const DEFAULT_MAX_OPERATIONS: u64 = 50_000;

/// Resource ceilings enforced on every sandboxed Rhai sprout execution.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SandboxLimits {
    /// Hard cap on VM operations (halts infinite loops cleanly).
    pub max_operations: u64,
    /// Maximum function call stack depth.
    pub max_call_levels: usize,
    /// Maximum expression AST nesting depth.
    pub max_expr_depth: usize,
    /// Maximum string length in bytes.
    pub max_string_size: usize,
    /// Maximum array element count.
    pub max_array_size: usize,
    /// Maximum object map entry count.
    pub max_map_size: usize,
}

impl Default for SandboxLimits {
    fn default() -> Self {
        Self {
            max_operations: DEFAULT_MAX_OPERATIONS,
            max_call_levels: 32,
            max_expr_depth: 32,
            max_string_size: 16 * 1024,
            max_array_size: 512,
            max_map_size: 256,
        }
    }
}

/// Reusable, locked-down Rhai runtime that turns ephemeral scripts + State Graph snapshots
/// into validated [`UiNode`] trees.
pub struct RhaiHost {
    engine: Engine,
    limits: SandboxLimits,
}

impl Default for RhaiHost {
    fn default() -> Self {
        Self::new(SandboxLimits::default())
    }
}

impl RhaiHost {
    /// Creates a new sandboxed [`RhaiHost`] configured with `limits`.
    #[must_use]
    pub fn new(limits: SandboxLimits) -> Self {
        let mut engine = Engine::new();
        engine.set_max_operations(limits.max_operations);
        engine.set_max_call_levels(limits.max_call_levels);
        engine.set_max_expr_depths(limits.max_expr_depth, limits.max_expr_depth / 2);
        engine.set_max_string_size(limits.max_string_size);
        engine.set_max_array_size(limits.max_array_size);
        engine.set_max_map_size(limits.max_map_size);
        // Explicitly disable dynamic `eval` so scripts cannot bypass AST validation.
        engine.disable_symbol("eval");
        // Zero ambient authority: `Engine::new()` installs a `FileModuleResolver`, which would
        // let `import "/any/path"` read and run arbitrary `.rhai` files from disk.
        engine.set_module_resolver(rhai::module_resolvers::DummyModuleResolver::new());
        // `print`/`debug` default to the host's stdout/stderr; sprouts get no output channel.
        engine.on_print(|_| {});
        engine.on_debug(|_, _, _| {});

        register_ui_helpers(&mut engine);
        Self { engine, limits }
    }

    /// Returns the configured [`SandboxLimits`].
    #[must_use]
    pub const fn limits(&self) -> SandboxLimits {
        self.limits
    }

    /// Evaluates a Rhai sprout `script` against a read-only projection of `snapshot` and
    /// validates the returned [`UiNode`] tree.
    ///
    /// # Errors
    ///
    /// Returns:
    /// - [`RhaiHostError::BlockedByPrivacyBlackout`] if `snapshot.privacy.active` is `true`
    /// - [`RhaiHostError::ScriptCompile`] on syntax errors
    /// - [`RhaiHostError::OperationLimitExceeded`] if `script` exceeds `max_operations`
    /// - [`RhaiHostError::ScriptRuntime`] on runtime errors or caught panics
    /// - [`RhaiHostError::InvalidUiTree`] if the return value is not a valid bounded [`UiNode`]
    pub fn render_sprout(&self, script: &str, snapshot: &StateSnapshot) -> Result<UiNode> {
        if snapshot.privacy.active {
            return Err(RhaiHostError::BlockedByPrivacyBlackout);
        }

        let ast = self
            .engine
            .compile(script)
            .map_err(|err| RhaiHostError::ScriptCompile(err.to_string()))?;

        let mut scope = Scope::new();
        scope.push_constant("state", snapshot_to_rhai_map(snapshot));

        let eval_outcome = catch_unwind(AssertUnwindSafe(|| {
            self.engine.eval_ast_with_scope::<Dynamic>(&mut scope, &ast)
        }));

        let raw_value = match eval_outcome {
            Ok(Ok(val)) => val,
            Ok(Err(err)) => {
                if matches!(*err, EvalAltResult::ErrorTooManyOperations(_)) {
                    return Err(RhaiHostError::OperationLimitExceeded {
                        limit: self.limits.max_operations,
                    });
                }
                return Err(RhaiHostError::ScriptRuntime(err.to_string()));
            }
            Err(_) => {
                return Err(RhaiHostError::ScriptRuntime(
                    "sprout evaluation panicked inside sandbox (isolated cleanly)".to_owned(),
                ));
            }
        };

        let node: UiNode = from_dynamic(&raw_value)
            .map_err(|err| RhaiHostError::InvalidUiTree(format!("expected UiNode: {err}")))?;
        let _ = node.validate_and_count()?;
        Ok(node)
    }
}

fn snapshot_to_rhai_map(snapshot: &StateSnapshot) -> Map {
    let mut audio = Map::new();
    audio.insert(
        "sink_name".into(),
        snapshot
            .audio
            .default_sink_name
            .clone()
            .unwrap_or_default()
            .into(),
    );
    audio.insert(
        "sink_volume_pct".into(),
        i64::from(snapshot.audio.sink_volume_pct).into(),
    );
    audio.insert("sink_muted".into(), snapshot.audio.sink_muted.into());
    audio.insert("mic_hot".into(), snapshot.audio.is_mic_hot().into());

    let mut power = Map::new();
    power.insert(
        "battery_pct".into(),
        snapshot
            .power
            .battery_pct
            .map_or(Dynamic::UNIT, |p| Dynamic::from(i64::from(p))),
    );
    power.insert("on_ac_power".into(), snapshot.power.on_ac_power.into());
    power.insert("lid_closed".into(), snapshot.power.lid_closed.into());
    power.insert(
        "profile".into(),
        format!("{:?}", snapshot.power.profile).into(),
    );

    let mut wm = Map::new();
    wm.insert(
        "output_count".into(),
        i64::try_from(snapshot.wm.outputs.len()).unwrap_or(0).into(),
    );
    wm.insert(
        "window_count".into(),
        i64::try_from(snapshot.wm.windows.len()).unwrap_or(0).into(),
    );
    let focused_title = snapshot
        .wm
        .outputs
        .first()
        .and_then(|o| o.focused_title.clone())
        .unwrap_or_default();
    wm.insert("focused_title".into(), focused_title.into());

    let mut root = Map::new();
    root.insert("audio".into(), Dynamic::from_map(audio));
    root.insert("power".into(), Dynamic::from_map(power));
    root.insert("wm".into(), Dynamic::from_map(wm));
    root
}

fn register_ui_helpers(engine: &mut Engine) {
    engine.register_fn("ui_heading", |text: &str| {
        let mut m = Map::new();
        m.insert("kind".into(), "heading".into());
        m.insert("text".into(), text.into());
        Dynamic::from_map(m)
    });

    engine.register_fn("ui_label", |text: &str| {
        let mut m = Map::new();
        m.insert("kind".into(), "label".into());
        m.insert("text".into(), text.into());
        Dynamic::from_map(m)
    });

    engine.register_fn("ui_metric", |label: &str, value: &str, unit: &str| {
        let mut m = Map::new();
        m.insert("kind".into(), "metric".into());
        m.insert("label".into(), label.into());
        m.insert("value".into(), value.into());
        m.insert("unit".into(), unit.into());
        Dynamic::from_map(m)
    });

    engine.register_fn("ui_progress", |label: &str, fraction: f64| {
        let mut m = Map::new();
        m.insert("kind".into(), "progress_bar".into());
        m.insert("label".into(), label.into());
        m.insert("fraction".into(), fraction.into());
        Dynamic::from_map(m)
    });

    engine.register_fn("ui_sparkline", |label: &str, values: Array| {
        let mut m = Map::new();
        m.insert("kind".into(), "sparkline".into());
        m.insert("label".into(), label.into());
        m.insert("values".into(), Dynamic::from_array(values));
        Dynamic::from_map(m)
    });

    engine.register_fn("ui_badge", |label: &str, tone: &str| {
        let mut m = Map::new();
        m.insert("kind".into(), "badge".into());
        m.insert("label".into(), label.into());
        m.insert("tone".into(), tone.into());
        Dynamic::from_map(m)
    });

    engine.register_fn("ui_column", |children: Array| {
        let mut m = Map::new();
        m.insert("kind".into(), "column".into());
        m.insert("children".into(), Dynamic::from_array(children));
        Dynamic::from_map(m)
    });

    engine.register_fn("ui_row", |children: Array| {
        let mut m = Map::new();
        m.insert("kind".into(), "row".into());
        m.insert("children".into(), Dynamic::from_array(children));
        Dynamic::from_map(m)
    });

    engine.register_fn("ui_separator", || {
        let mut m = Map::new();
        m.insert("kind".into(), "separator".into());
        Dynamic::from_map(m)
    });
}

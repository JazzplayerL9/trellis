//! Hard-sandboxed Rhai execution engine for ephemeral Trellis Desktop sprouts.
//!
//! # Security & Stability Invariants
//! 1. **Zero Ambient Authority:** Scripts cannot access files, network sockets, environment
//!    variables, processes, or `eval`.
//! 2. **Strict Resource Caps:** Every evaluation enforces [`SandboxLimits`] (`max_operations`,
//!    `max_call_levels`, `max_expr_depth`, string/array/map caps) so an infinite loop or
//!    exponential allocation terminates immediately.
//! 3. **Privacy Blackout Cutoff:** In a blackout or behind the lock screen, [`RhaiHost`]
//!    refuses to execute sprouts against desktop state and returns
//!    [`RhaiHostError::BlockedByPrivacyBlackout`].
//! 4. **Time Limit:** Every evaluation also has [`SandboxLimits::max_time`]. Operations are not
//!    all equal (sorting an array is one), so counting them does not bound the time alone.
//! 5. **No Ambient State:** A script sees one frame of inputs and can leave behind only its own
//!    bounded [`WidgetStorage`], and that only from a handler.
//! 6. **Panic Isolation:** Evaluation runs inside [`std::panic::catch_unwind`] so a faulty
//!    script can never bring down `trellis-shell`.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::time::{Duration, Instant};

use chrono::{DateTime, Local};
use rhai::serde::to_dynamic;
use rhai::{AST, CallFnOptions, Dynamic, Engine, EvalAltResult, Scope};
use trellis_proto::{StateSnapshot, is_twelve_hour_clock};
use trellis_values::Values;

use crate::api::state::{
    BUSY_PROGRAMS, SystemReadings, publish_desktop, publish_machine, state_map,
};
use crate::api::ui::node_of;
use crate::api::{self, ClockPart, Frame, Phase, SharedFrame};
use crate::error::{Result, RhaiHostError};
use crate::storage::WidgetStorage;
use crate::ui_tree::UiNode;

/// Default maximum Rhai VM operations allowed per sprout render pass.
pub const DEFAULT_MAX_OPERATIONS: u64 = 50_000;

/// Largest script accepted, in bytes.
pub const MAX_SCRIPT_BYTES: usize = 64 * 1024;

/// How many operations run between two looks at the clock.
const OPS_PER_TIME_CHECK: u64 = 128;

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
    /// Maximum variables in scope at once.
    pub max_variables: usize,
    /// Maximum functions a script may define.
    pub max_functions: usize,
    /// Longest one evaluation may take.
    pub max_time: Duration,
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
            max_variables: 256,
            max_functions: 64,
            max_time: Duration::from_millis(250),
        }
    }
}

/// What one evaluation reads.
#[derive(Debug, Clone)]
pub struct WidgetInput {
    /// Privacy Blackout is on or the screen is locked: nothing runs.
    pub blackout: bool,
    /// The `state` variable ([`state_map`]).
    pub state: Dynamic,
    /// The time the script sees.
    pub now: DateTime<Local>,
    /// Whether the user's clock counts to twelve ([`is_twelve_hour_clock`]).
    pub twelve_hour: bool,
    /// The widget's stored values.
    pub storage: WidgetStorage,
}

impl WidgetInput {
    /// The input for a widget with nothing stored, at the current time.
    #[must_use]
    pub fn new(snapshot: &StateSnapshot, system: &SystemReadings) -> Self {
        let (mut values, now) = (Values::default(), Instant::now());
        publish_desktop(&mut values, snapshot, now);
        publish_machine(&mut values, system, now);
        Self {
            blackout: snapshot.privacy.hides_content(),
            state: state_map(&values, now),
            now: Local::now(),
            twelve_hour: is_twelve_hour_clock(&snapshot.config.bar.clock_format),
            storage: WidgetStorage::default(),
        }
    }
}

impl Default for WidgetInput {
    fn default() -> Self {
        Self::new(&StateSnapshot::default(), &SystemReadings::default())
    }
}

/// Longest [`RhaiHost::check`] goes on trying controls, so a script with many slow ones cannot
/// keep its caller waiting.
const MAX_CHECK_TIME: std::time::Duration = std::time::Duration::from_secs(5);

/// A compiled widget script.
#[derive(Debug, Clone)]
pub struct WidgetScript {
    ast: AST,
    reads_system: bool,
    reads_programs: bool,
}

impl WidgetScript {
    /// Whether the script mentions `system`, so the host has to sample the machine for it.
    #[must_use]
    pub const fn reads_system(&self) -> bool {
        self.reads_system
    }

    /// Whether the script names [`BUSY_PROGRAMS`], so that nothing of it may reach the AI.
    #[must_use]
    pub const fn reads_programs(&self) -> bool {
        self.reads_programs
    }

    /// Whether it defines a function `name` taking `args` arguments.
    fn has_handler(&self, name: &str, args: usize) -> bool {
        self.ast
            .iter_functions()
            .any(|f| f.name == name && f.params.len() == args)
    }
}

/// What a script asked to have shown.
#[derive(Debug, Clone, PartialEq)]
pub struct WidgetOutput {
    /// The validated contents.
    pub tree: UiNode,
    /// How long until it should run again, if it needs a timer at all.
    pub refresh: Option<Duration>,
    /// The width it asked for, in logical pixels.
    pub width: Option<u32>,
}

/// Refresh interval of a script that reads the clock and names none.
const fn clock_refresh(shown: ClockPart) -> Duration {
    Duration::from_secs(match shown {
        ClockPart::Second => 1,
        ClockPart::Minute => 60,
    })
}

/// Refresh interval of a script that reads the machine and names none.
const SYSTEM_REFRESH: Duration = Duration::from_secs(2);

/// Reusable, locked-down Rhai runtime that turns ephemeral scripts + State Graph snapshots
/// into validated [`UiNode`] trees.
pub struct RhaiHost {
    engine: Engine,
    limits: SandboxLimits,
    frame: SharedFrame,
    functions: Vec<&'static str>,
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
        engine.set_max_variables(limits.max_variables);
        engine.set_max_functions(limits.max_functions);
        // Explicitly disable dynamic `eval` so scripts cannot bypass AST validation.
        engine.disable_symbol("eval");
        // Zero ambient authority: `Engine::new()` installs a `FileModuleResolver`, which would
        // let `import "/any/path"` read and run arbitrary `.rhai` files from disk.
        engine.set_module_resolver(rhai::module_resolvers::DummyModuleResolver::new());
        // `print`/`debug` default to the host's stdout/stderr; sprouts get no output channel.
        engine.on_print(|_| {});
        engine.on_debug(|_, _, _| {});
        // Rhai's own `sleep` would block the thread that draws every widget.
        let no_sleep = || -> api::ApiResult<()> {
            Err("sleep is not available; the script runs again on its own".into())
        };
        engine.register_fn("sleep", move |_: i64| no_sleep());
        engine.register_fn("sleep", move |_: f64| no_sleep());

        let frame = SharedFrame::default();
        let functions = api::register(&mut engine, &frame);
        provide_state(&mut engine, &frame);
        limit_time(&mut engine, &frame);
        Self {
            engine,
            limits,
            frame,
            functions,
        }
    }

    /// Returns the configured [`SandboxLimits`].
    #[must_use]
    pub const fn limits(&self) -> SandboxLimits {
        self.limits
    }

    /// The names of the functions Trellis gives to scripts.
    #[must_use]
    pub fn function_names(&self) -> &[&'static str] {
        &self.functions
    }

    /// Compiles `script`.
    ///
    /// # Errors
    /// [`RhaiHostError::ScriptCompile`], with the line and position.
    pub fn compile(&self, script: &str) -> Result<WidgetScript> {
        if script.len() > MAX_SCRIPT_BYTES {
            return Err(RhaiHostError::ScriptCompile(format!(
                "the script is longer than {MAX_SCRIPT_BYTES} bytes"
            )));
        }
        let ast = self
            .engine
            .compile(script)
            .map_err(|err| RhaiHostError::ScriptCompile(err.to_string()))?;
        Ok(WidgetScript {
            ast,
            reads_system: script.contains("system"),
            reads_programs: script.contains(BUSY_PROGRAMS),
        })
    }

    /// Runs `script` from the top and returns what it wants shown.
    ///
    /// # Errors
    /// - [`RhaiHostError::BlockedByPrivacyBlackout`] during Privacy Blackout
    /// - [`RhaiHostError::OperationLimitExceeded`] or [`RhaiHostError::TimeLimitExceeded`]
    /// - [`RhaiHostError::ScriptRuntime`] on runtime errors or caught panics
    /// - [`RhaiHostError::InvalidUiTree`] if it does not end in a valid element, or a button
    ///   names a function the script does not have
    pub fn draw(&self, script: &WidgetScript, input: &WidgetInput) -> Result<WidgetOutput> {
        let value = self.run(input, Phase::Drawing, || {
            self.engine
                .eval_ast_with_scope::<Dynamic>(&mut Scope::new(), &script.ast)
        })?;
        let hint = if value.is_unit() {
            " (does the last line end with a semicolon?)"
        } else {
            ""
        };
        let tree = node_of(value).map_err(|why| {
            RhaiHostError::InvalidUiTree(format!(
                "the script has to end with what to show: {why}{hint}"
            ))
        })?;
        let _ = tree.validate_and_count()?;
        check_handlers(&tree, script)?;
        let frame = self.frame.lock();
        let asked = frame
            .refresh_secs
            .map(|secs| Duration::from_secs(u64::from(secs)));
        let clock = frame.used_time.map(clock_refresh);
        let machine = script.reads_system.then_some(SYSTEM_REFRESH);
        let refresh = asked.or_else(|| clock.into_iter().chain(machine).min());
        Ok(WidgetOutput {
            tree,
            refresh,
            width: frame.width,
        })
    }

    /// Runs the handler `action` as a click on its button would, and returns the widget's
    /// storage afterwards. On an error nothing it stored counts.
    ///
    /// # Errors
    /// As for [`Self::draw`].
    pub fn act(
        &self,
        script: &WidgetScript,
        input: &WidgetInput,
        action: &str,
        arg: Option<&serde_json::Value>,
    ) -> Result<WidgetStorage> {
        let args: Vec<Dynamic> = arg
            .map(to_dynamic)
            .transpose()
            .map_err(|err| RhaiHostError::ScriptRuntime(err.to_string()))?
            .into_iter()
            .collect();
        if !script.has_handler(action, args.len()) {
            return Err(RhaiHostError::ScriptRuntime(format!(
                "there is no function {action} to call"
            )));
        }
        let _returned = self.run(input, Phase::Acting, || {
            self.engine.call_fn_with_options::<Dynamic>(
                CallFnOptions::new().eval_ast(false),
                &mut Scope::new(),
                &script.ast,
                action,
                args,
            )
        })?;
        Ok(std::mem::take(&mut self.frame.lock().storage))
    }

    /// Tries a script out: draws it, then presses every button and checkbox once, drawing again
    /// after each. Nothing is kept. Returns the first drawing.
    ///
    /// # Errors
    /// The first failure, as for [`Self::draw`]; a failing handler is named.
    pub fn check(&self, script: &WidgetScript, input: &WidgetInput) -> Result<WidgetOutput> {
        let started = Instant::now();
        let first = self.draw(script, input)?;
        let mut controls = Vec::new();
        first.tree.walk(&mut |node| {
            if matches!(node, UiNode::Button { .. } | UiNode::Checkbox { .. }) {
                controls.push(node.clone());
            }
        });
        for control in controls {
            if started.elapsed() > MAX_CHECK_TIME {
                return Err(RhaiHostError::TimeLimitExceeded {
                    limit: MAX_CHECK_TIME,
                });
            }
            let (label, storage) = match &control {
                UiNode::Button { label, action, arg } => {
                    (label, self.act(script, input, action, arg.as_ref()))
                }
                UiNode::Checkbox {
                    label,
                    key,
                    checked,
                } => (label, toggled(&input.storage, key, *checked)),
                _ => continue,
            };
            let named = |err| RhaiHostError::InControl {
                label: label.clone(),
                source: Box::new(err),
            };
            let after = WidgetInput {
                storage: storage.map_err(named)?,
                ..input.clone()
            };
            self.draw(script, &after).map_err(named)?;
        }
        Ok(first)
    }

    /// Evaluates a Rhai sprout `script` against a read-only projection of `snapshot` and
    /// validates the returned [`UiNode`] tree.
    ///
    /// # Errors
    /// As for [`Self::compile`] and [`Self::draw`].
    pub fn render_sprout(&self, script: &str, snapshot: &StateSnapshot) -> Result<UiNode> {
        if snapshot.privacy.hides_content() {
            return Err(RhaiHostError::BlockedByPrivacyBlackout);
        }
        let input = WidgetInput::new(snapshot, &SystemReadings::default());
        self.draw(&self.compile(script)?, &input)
            .map(|output| output.tree)
    }

    /// Runs `eval` with `input` in the shared frame, turning every way it can fail into an
    /// error.
    fn run(
        &self,
        input: &WidgetInput,
        phase: Phase,
        eval: impl FnOnce() -> std::result::Result<Dynamic, Box<EvalAltResult>>,
    ) -> Result<Dynamic> {
        if input.blackout {
            return Err(RhaiHostError::BlockedByPrivacyBlackout);
        }
        *self.frame.lock() = Frame {
            now: input.now,
            twelve_hour: input.twelve_hour,
            state: input.state.clone(),
            storage: input.storage.clone(),
            phase,
            deadline: Instant::now().checked_add(self.limits.max_time),
            ..Frame::default()
        };
        match catch_unwind(AssertUnwindSafe(eval)) {
            Ok(Ok(value)) => Ok(value),
            Ok(Err(err)) => Err(self.explain(&err)),
            Err(_) => Err(RhaiHostError::ScriptRuntime(
                "sprout evaluation panicked inside sandbox (isolated cleanly)".to_owned(),
            )),
        }
    }

    /// `err` as ours. A limit hit inside a script function arrives wrapped in one
    /// `ErrorInFunctionCall` per call level.
    fn explain(&self, err: &EvalAltResult) -> RhaiHostError {
        match err.unwrap_inner() {
            EvalAltResult::ErrorTooManyOperations(_) => RhaiHostError::OperationLimitExceeded {
                limit: self.limits.max_operations,
            },
            EvalAltResult::ErrorTerminated(..) => RhaiHostError::TimeLimitExceeded {
                limit: self.limits.max_time,
            },
            _ => RhaiHostError::ScriptRuntime(err.to_string()),
        }
    }
}

/// Makes `state` readable everywhere, functions included: a Rhai function does not see the
/// script's scope, and a handler that could not read the battery would be a trap.
fn provide_state(engine: &mut Engine, frame: &SharedFrame) {
    let frame = frame.clone();
    #[allow(deprecated)] // "NOT deprecated, but volatile", says Rhai.
    engine.on_var(move |name, _, context| {
        Ok(
            (name == "state" && !context.scope().contains(name))
                .then(|| frame.lock().state.clone()),
        )
    });
}

/// Ends an evaluation that runs past its frame's deadline.
fn limit_time(engine: &mut Engine, frame: &SharedFrame) {
    let frame = frame.clone();
    engine.on_progress(move |operations| {
        (operations.is_multiple_of(OPS_PER_TIME_CHECK)
            && frame
                .lock()
                .deadline
                .is_some_and(|deadline| Instant::now() > deadline))
        .then_some(Dynamic::UNIT)
    });
}

/// `storage` with the checkbox at `key` flipped.
///
/// # Errors
/// [`RhaiHostError::ScriptRuntime`] when the storage is full.
pub fn toggled(storage: &WidgetStorage, key: &str, checked: bool) -> Result<WidgetStorage> {
    let mut storage = storage.clone();
    storage
        .set(key, serde_json::Value::Bool(!checked))
        .map_err(RhaiHostError::ScriptRuntime)?;
    Ok(storage)
}

fn check_handlers(tree: &UiNode, script: &WidgetScript) -> Result<()> {
    let mut missing = None;
    tree.walk(&mut |node| {
        if let UiNode::Button { label, action, arg } = node
            && missing.is_none()
            && !script.has_handler(action, usize::from(arg.is_some()))
        {
            let params = if arg.is_some() { "value" } else { "" };
            missing = Some(format!(
                "the button \"{label}\" calls {action}, but the script has no \
                 `fn {action}({params})`"
            ));
        }
    });
    missing.map_or(Ok(()), |why| Err(RhaiHostError::InvalidUiTree(why)))
}

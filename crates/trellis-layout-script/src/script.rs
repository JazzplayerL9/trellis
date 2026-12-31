//! One script as a [`Layout`].

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use rhai::{AST, Array, Dynamic, Engine, EvalAltResult, FLOAT, INT, Map, Scope};
use trellis_layout::geometry::Axis;
use trellis_layout::{
    Fill, Gaps, Info, Input, Layout, LayoutError, MasterAt, Memory, Params, Placement, Registry,
    Request, Tile,
};
use trellis_proto::{LayoutId, Rect};

use crate::rects::{self, ScriptTile};

/// The largest script.
pub const MAX_SCRIPT_BYTES: usize = 32 * 1024;

/// How many steps one call may take.
pub const MAX_OPERATIONS: u64 = 50_000;

/// How long one call may take. The window manager waits for it, so it is a part of one picture.
pub const MAX_TIME: Duration = Duration::from_millis(5);

/// A script that was too slow this often is not asked again.
pub const MAX_LATE: u32 = 3;

/// Look at the clock after this many steps.
const STEPS_PER_LOOK: u64 = 256;

/// The answers kept, for windows that have not changed.
const KEPT: usize = 8;

/// The longest name and symbol.
const MAX_NAME: usize = 60;
const MAX_SYMBOL: usize = 4;

/// A layout that asks a script.
pub struct ScriptLayout {
    info: Info,
    engine: Engine,
    ast: AST,
    /// When the call that is running has to end.
    deadline: Deadline,
    late: AtomicU32,
    kept: Mutex<Vec<(Question, Result<Placement, LayoutError>)>>,
}

type Deadline = Arc<Mutex<Option<Instant>>>;

/// An [`Input`] of its own.
#[derive(Debug, PartialEq)]
struct Question {
    area: Rect,
    output: Rect,
    tiles: Vec<Tile>,
    focused: Option<usize>,
    params: Params,
}

impl ScriptLayout {
    /// The layout `id` from the text of its script, after a trial with one to eight windows.
    ///
    /// # Errors
    /// What is wrong with the script, in words for its author.
    pub fn new(id: LayoutId, script: &str) -> Result<Self, String> {
        if script.len() > MAX_SCRIPT_BYTES {
            return Err(format!("it is longer than {MAX_SCRIPT_BYTES} bytes"));
        }
        let deadline = Deadline::default();
        // `info` first: some helpers depend on what it says.
        let plain = Info::new(id, id.as_str(), "[?]");
        let engine = engine(&plain, &deadline);
        let ast = engine.compile(script).map_err(|error| error.to_string())?;
        let has = |name: &str, params: usize| {
            ast.iter_functions()
                .any(|f| f.name == name && f.params.len() == params)
        };
        if !has("arrange", 1) {
            return Err("it has no `fn arrange(ctx)`".to_owned());
        }
        let info = if has("info", 0) {
            let said = call(&engine, &ast, &deadline, "info", ()).map_err(|error| error.words)?;
            read_info(plain, said)?
        } else {
            plain
        };
        let layout = Self {
            engine: self::engine(&info, &deadline),
            info,
            ast,
            deadline,
            late: AtomicU32::new(0),
            kept: Mutex::default(),
        };
        layout.tried()
    }

    /// `self`, if it has an answer of use for one to eight windows.
    fn tried(self) -> Result<Self, String> {
        let id = self.info.id;
        let layout = Arc::new(self);
        let mut registry = Registry::new();
        registry
            .register(Arc::<Self>::clone(&layout))
            .map_err(|error| error.to_string())?;
        for (width, height) in [(1920, 1080), (1080, 1920)] {
            let screen = Rect {
                x: 0,
                y: 0,
                width,
                height,
            };
            for count in 1..=8 {
                let tiles: Vec<Tile> = (1..=count).map(Tile::new).collect();
                let arranged = registry.arrange(
                    id,
                    &Request {
                        work_area: screen,
                        output: screen,
                        tiles: &tiles,
                        focused: Some(0),
                        params: &Params::default(),
                        memory: &Memory::default(),
                        gaps: Gaps { inner: 0, outer: 0 },
                    },
                );
                if let Some(problem) = arranged.problem {
                    let s = if count == 1 { "" } else { "s" };
                    return Err(format!("with {count} window{s}: {problem}"));
                }
            }
        }
        drop(registry);
        let layout = Arc::into_inner(layout).ok_or("it is still in use")?;
        layout.late.store(0, Ordering::Relaxed);
        Ok(layout)
    }

    fn ask(&self, input: &Input<'_>) -> Result<Placement, LayoutError> {
        if self.late.load(Ordering::Relaxed) >= MAX_LATE {
            let words = "the script was too slow several times; change its file to try again";
            return Err(LayoutError::Refused(words.to_owned()));
        }
        let answer = call(
            &self.engine,
            &self.ast,
            &self.deadline,
            "arrange",
            (context(input),),
        );
        match answer {
            Ok(value) => read_placement(value).map_err(LayoutError::Refused),
            Err(failure) => {
                if failure.late {
                    self.late.fetch_add(1, Ordering::Relaxed);
                }
                Err(LayoutError::Refused(failure.words))
            }
        }
    }
}

impl Layout for ScriptLayout {
    fn info(&self) -> Info {
        self.info.clone()
    }

    fn arrange(&self, input: &Input<'_>) -> Result<Placement, LayoutError> {
        let question = Question {
            area: input.area,
            output: input.output,
            tiles: input.tiles.to_vec(),
            focused: input.focused,
            params: input.params.clone(),
        };
        let mut kept = self.kept.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some((_, answer)) = kept.iter().find(|(asked, _)| *asked == question) {
            return answer.clone();
        }
        let answer = self.ask(input);
        if kept.len() >= KEPT {
            drop(kept.remove(0));
        }
        kept.push((question, answer.clone()));
        answer
    }
}

/// An engine that can reach nothing but numbers.
fn engine(info: &Info, deadline: &Deadline) -> Engine {
    let mut engine = Engine::new();
    engine
        .set_max_operations(MAX_OPERATIONS)
        .set_max_call_levels(16)
        .set_max_expr_depths(32, 32)
        .set_max_string_size(1024)
        .set_max_array_size(512)
        .set_max_map_size(64)
        .set_max_variables(128)
        .set_max_functions(32)
        .disable_symbol("eval")
        // `import` would read files.
        .set_module_resolver(rhai::module_resolvers::DummyModuleResolver::new())
        .on_print(|_| {})
        .on_debug(|_, _, _| {});
    // Rhai's own would stop the desktop, and a clock makes answers differ.
    let none = || -> Result<(), Box<EvalAltResult>> { Err("a layout has no clock".into()) };
    engine.register_fn("sleep", move |_: INT| none());
    engine.register_fn("sleep", move |_: FLOAT| none());
    engine.register_fn("timestamp", none);
    rects::register(&mut engine, info);
    let deadline = Arc::clone(deadline);
    engine.on_progress(move |steps| {
        let over = steps.is_multiple_of(STEPS_PER_LOOK)
            && deadline
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .is_some_and(|end| Instant::now() > end);
        over.then_some(Dynamic::UNIT)
    });
    engine
}

/// Why a call has no answer.
struct Failure {
    words: String,
    late: bool,
}

/// Calls the script's function `name`, within the limits.
fn call(
    engine: &Engine,
    ast: &AST,
    deadline: &Deadline,
    name: &str,
    args: impl rhai::FuncArgs,
) -> Result<Dynamic, Failure> {
    let set = |end| *deadline.lock().unwrap_or_else(PoisonError::into_inner) = end;
    set(Some(Instant::now() + MAX_TIME));
    // Only the function: what is written outside of functions never runs.
    let options = rhai::CallFnOptions::new().eval_ast(false);
    let answer = catch_unwind(AssertUnwindSafe(|| {
        engine.call_fn_with_options::<Dynamic>(options, &mut Scope::new(), ast, name, args)
    }));
    set(None);
    match answer {
        Ok(Ok(value)) => Ok(value),
        Ok(Err(error)) => {
            let inner = error.unwrap_inner();
            let late = matches!(
                inner,
                EvalAltResult::ErrorTooManyOperations(_) | EvalAltResult::ErrorTerminated(..)
            );
            let words = if late {
                "the script takes too long".to_owned()
            } else {
                error.to_string()
            };
            Err(Failure { words, late })
        }
        Err(_) => Err(Failure {
            words: "the script made the engine fail".to_owned(),
            late: true,
        }),
    }
}

/// What the script gets.
fn context(input: &Input<'_>) -> Map {
    let int = |number: usize| Dynamic::from_int(INT::try_from(number).unwrap_or(INT::MAX));
    let tiles: Array = input
        .tiles
        .iter()
        .enumerate()
        .map(|(at, tile)| {
            Dynamic::from(ScriptTile {
                tile: *tile,
                focused: input.focused == Some(at),
            })
        })
        .collect();
    let params = input.params;
    let fill = match params.fill {
        Fill::Expand => "expand",
        Fill::Keep => "keep",
    };
    [
        ("area", Dynamic::from(input.area)),
        ("output", Dynamic::from(input.output)),
        ("count", int(tiles.len())),
        ("tiles", Dynamic::from_array(tiles)),
        ("focused", input.focused.map_or(Dynamic::from_int(-1), int)),
        (
            "master_share",
            Dynamic::from_float(params.master_share.into()),
        ),
        ("master_count", int(params.master_count.into())),
        ("column_count", int(params.column_count.into())),
        ("fill", fill.into()),
    ]
    .into_iter()
    .map(|(key, value)| (key.into(), value))
    .collect()
}

/// The rectangles in `value`: a list, or a map with `rects` and `top`.
fn read_placement(value: Dynamic) -> Result<Placement, String> {
    let (rects, top) = if value.is_map() {
        let mut map = value.cast::<Map>();
        let top = map.remove("top").filter(|top| !top.is_unit());
        let top = top
            .map(|top| top.as_int().map_err(|_| "`top` is no whole number"))
            .transpose()?;
        let rects = map.remove("rects").ok_or("the answer has no `rects`")?;
        (rects, top.and_then(|top| usize::try_from(top).ok()))
    } else {
        (value, None)
    };
    let kind = rects.type_name();
    let rects = rects
        .try_cast::<Array>()
        .ok_or_else(|| format!("`arrange` returned {kind}, not a list of rectangles"))?
        .into_iter()
        .map(|rect| {
            let kind = rect.type_name();
            rect.try_cast::<Rect>()
                .ok_or_else(|| format!("the list has {kind} where a rectangle is expected"))
        })
        .collect::<Result<_, _>>()?;
    Ok(Placement {
        rects,
        top,
        memory: None,
    })
}

/// `plain` with what the script's `info` said.
fn read_info(plain: Info, said: Dynamic) -> Result<Info, String> {
    let said = said
        .try_cast::<Map>()
        .ok_or("`info` does not return #{ ... }")?;
    let mut info = plain;
    for (key, value) in said {
        let text = || {
            value
                .clone()
                .into_string()
                .map_err(|kind| format!("`{key}` is {kind}, not a text"))
        };
        let short = |text: String, most: usize| -> Result<String, String> {
            let clean = !text.trim().is_empty() && !text.chars().any(char::is_control);
            if clean && text.chars().count() <= most {
                Ok(text)
            } else {
                Err(format!("`{key}` must have 1 to {most} characters"))
            }
        };
        match key.as_str() {
            "name" => info.name = short(text()?, MAX_NAME)?,
            "symbol" => info.symbol = short(text()?, MAX_SYMBOL)?,
            "master" => {
                info.master = Some(match text()?.as_str() {
                    "left" => MasterAt::Left,
                    "right" => MasterAt::Right,
                    "top" => MasterAt::Top,
                    "bottom" => MasterAt::Bottom,
                    "middle" => MasterAt::Middle,
                    other => return Err(format!("there is no `master` {other:?}")),
                });
            }
            "shares" => {
                info.shares = Some(match text()?.as_str() {
                    "rows" => Axis::Vertical,
                    "columns" => Axis::Horizontal,
                    other => return Err(format!("there is no `shares` {other:?}")),
                });
            }
            "needs_focus" => {
                info.needs_focus = value
                    .as_bool()
                    .map_err(|kind| format!("`{key}` is {kind}, not true or false"))?;
            }
            other => return Err(format!("`info` has an unknown entry `{other}`")),
        }
    }
    Ok(info)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SCREEN: Rect = Rect {
        x: 0,
        y: 0,
        width: 1000,
        height: 800,
    };

    fn id() -> LayoutId {
        LayoutId::literal("mine")
    }

    fn why(script: &str) -> String {
        ScriptLayout::new(id(), script).map_or_else(|error| error, |_| "it is fine".to_owned())
    }

    fn places(script: &str, tiles: &[Tile]) -> Result<Vec<(i32, i32, u32, u32)>, String> {
        let layout = ScriptLayout::new(id(), script)?;
        let answer = layout.arrange(&Input {
            area: SCREEN,
            output: SCREEN,
            tiles,
            focused: Some(0),
            params: &Params::default(),
            memory: &Memory::default(),
        });
        let rects = answer.map_err(|error| error.to_string())?.rects;
        Ok(rects
            .iter()
            .map(|r| (r.x, r.y, r.width, r.height))
            .collect())
    }

    #[test]
    fn the_examples_fill_the_screen() -> Result<(), String> {
        let three = [1, 2, 3].map(Tile::new);
        let shelf = include_str!("../examples/layouts/shelf.rhai");
        assert_eq!(
            places(shelf, &three)?,
            [(0, 0, 1000, 440), (0, 440, 500, 360), (500, 440, 500, 360)]
        );
        let desk = include_str!("../examples/layouts/desk.rhai");
        assert_eq!(
            places(desk, &three)?,
            [(225, 0, 550, 800), (775, 0, 225, 800), (0, 0, 225, 800)]
        );
        Ok(())
    }

    #[test]
    fn the_example_in_the_settings_guide_works() -> Result<(), String> {
        let guide = include_str!("../../../docs/CONFIGURATION.md");
        let script = guide
            .split_once("```rhai\n")
            .and_then(|(_, rest)| rest.split_once("```"))
            .ok_or("no example")?
            .0;
        assert_eq!(
            places(script, &[1, 2].map(Tile::new))?,
            [(0, 0, 1000, 440), (0, 440, 1000, 360)]
        );
        Ok(())
    }

    #[test]
    fn windows_share_by_weight_only_where_the_user_can_change_it() -> Result<(), String> {
        let heavy = Tile {
            weight: 3.0,
            ..Tile::new(1)
        };
        let tiles = [heavy, Tile::new(2)];
        let plain = "fn arrange(ctx) { ctx.area.columns(ctx.tiles) }";
        assert_eq!(
            places(plain, &tiles)?,
            [(0, 0, 500, 800), (500, 0, 500, 800)]
        );
        let shares = format!("{plain} fn info() {{ #{{ shares: \"columns\" }} }}");
        assert_eq!(
            places(&shares, &tiles)?,
            [(0, 0, 750, 800), (750, 0, 250, 800)]
        );
        Ok(())
    }

    #[test]
    fn a_wrong_script_is_refused_with_its_reason() {
        for (script, reason) in [
            ("fn arrange(", "position"),
            ("fn place(ctx) {}", "no `fn arrange(ctx)`"),
            ("fn arrange(ctx) { }", "not a list"),
            ("fn arrange(ctx) { [1] }", "where a rectangle is expected"),
            ("fn arrange(ctx) { [ctx.area] }", "with 2 windows"),
            ("fn arrange(ctx) { ctx.area.left(\"half\") }", "a number"),
            ("fn arrange(ctx) { loop {} }", "takes too long"),
            ("fn arrange(ctx) { sleep(1) }", "no clock"),
            ("fn arrange(ctx) { timestamp() }", "no clock"),
            ("fn arrange(ctx) { eval(\"1\") }", "eval"),
            ("import \"/etc/x\" as x; fn arrange(ctx) { x::y() }", "x"),
            ("fn arrange(ctx) { arrange(ctx) }", "Stack overflow"),
            (
                "fn arrange(ctx) { [] } fn info() { #{ nam: \"a\" } }",
                "`nam`",
            ),
            (
                "fn arrange(ctx) { [] } fn info() { #{ name: \"\" } }",
                "`name`",
            ),
        ] {
            assert!(why(script).contains(reason), "{script}: {}", why(script));
        }
        assert!(why(&" ".repeat(MAX_SCRIPT_BYTES + 1)).contains("longer"));
    }

    #[test]
    fn one_that_is_too_slow_again_and_again_is_not_asked_any_more() -> Result<(), String> {
        // Fine in the trial, which has at most eight windows.
        let slow = "fn arrange(ctx) { if ctx.count > 8 { loop {} } ctx.area.rows(ctx.tiles) }";
        let layout = ScriptLayout::new(id(), slow)?;
        let ask = |count: u64| {
            let tiles: Vec<Tile> = (1..=count).map(Tile::new).collect();
            let answer = layout.arrange(&Input {
                area: SCREEN,
                output: SCREEN,
                tiles: &tiles,
                focused: None,
                params: &Params::default(),
                memory: &Memory::default(),
            });
            answer.map_or_else(|error| error.to_string(), |_| "fine".to_owned())
        };
        assert_eq!(ask(3), "fine");
        for count in 9..12 {
            // The second time it is only remembered, not counted again.
            assert!(ask(count).contains("too long") && ask(count).contains("too long"));
        }
        assert!(ask(4).contains("several times"));
        Ok(())
    }

    #[test]
    fn what_is_outside_of_functions_does_not_run() {
        let script = "loop {} fn arrange(ctx) { ctx.area.rows(ctx.count) }";
        assert_eq!(why(script), "it is fine");
    }
}

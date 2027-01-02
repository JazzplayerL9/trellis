//! What a script remembers, between Rhai's values and those of [`trellis_layout`].

use rhai::{Array, Dynamic, Engine, INT, Map};
use trellis_layout::{Change, Memory, Value};

/// Deeper lists in lists are refused.
const MAX_DEPTH: usize = 16;

/// A window in the memory of a script: a kind of its own, so that the window manager finds it there
/// and can put another number in its place when the window comes back with one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScriptWindow(pub u64);

pub fn register(engine: &mut Engine) {
    engine
        .register_type_with_name::<ScriptWindow>("WindowName")
        .register_fn("==", |one: ScriptWindow, other: ScriptWindow| one == other)
        .register_fn("!=", |one: ScriptWindow, other: ScriptWindow| one != other)
        // For a map, whose names are texts.
        .register_fn("to_string", |one: &mut ScriptWindow| one.0.to_string());
}

/// `memory` as the map `ctx.memory`.
pub fn to_script(memory: &Memory) -> Dynamic {
    let entries = memory.0.iter();
    let map: Map = entries
        .map(|(key, value)| (key.into(), value_to_script(value)))
        .collect();
    Dynamic::from_map(map)
}

fn value_to_script(value: &Value) -> Dynamic {
    match value {
        Value::Bool(yes) => Dynamic::from_bool(*yes),
        Value::Int(number) => Dynamic::from_int(*number),
        Value::Number(number) => Dynamic::from_float(*number),
        Value::Text(text) => text.into(),
        Value::Window(id) => Dynamic::from(ScriptWindow(*id)),
        Value::List(items) => Dynamic::from_array(items.iter().map(value_to_script).collect()),
        Value::Map(entries) => {
            let entries = entries.iter();
            let map: Map = entries
                .map(|(key, value)| (key.into(), value_to_script(value)))
                .collect();
            Dynamic::from_map(map)
        }
    }
}

/// The memory in `value`, which a script returned.
pub fn to_memory(value: Dynamic) -> Result<Memory, String> {
    let kind = value.type_name();
    let map = value
        .try_cast::<Map>()
        .ok_or_else(|| format!("`memory` is {kind}, not #{{ ... }}"))?;
    let entries = map.into_iter().filter(|(_, value)| !value.is_unit());
    let memory = entries
        .map(|(key, value)| Ok((key.to_string(), from_script(value, 1)?)))
        .collect::<Result<_, String>>();
    let memory = Memory(memory?);
    if memory.fits() {
        Ok(memory)
    } else {
        let most = Memory::MAX_BYTES / 1024;
        Err(format!("`memory` is larger than {most} KiB"))
    }
}

fn from_script(value: Dynamic, depth: usize) -> Result<Value, String> {
    if depth > MAX_DEPTH {
        return Err(format!("`memory` is more than {MAX_DEPTH} lists deep"));
    }
    let deeper = depth.saturating_add(1);
    if let Ok(yes) = value.as_bool() {
        return Ok(Value::Bool(yes));
    }
    if let Ok(number) = value.as_int() {
        return Ok(Value::Int(number));
    }
    if let Ok(number) = value.as_float() {
        return if number.is_finite() {
            Ok(Value::Number(number))
        } else {
            Err("`memory` has a number that is not finite".to_owned())
        };
    }
    if value.is_string() {
        return Ok(Value::Text(value.to_string()));
    }
    if value.is_array() {
        let items = value.cast::<Array>().into_iter();
        let items = items.map(|item| from_script(item, deeper));
        return items.collect::<Result<_, _>>().map(Value::List);
    }
    if value.is_map() {
        let entries = value.cast::<Map>().into_iter();
        let entries =
            entries.map(|(key, value)| Ok((key.to_string(), from_script(value, deeper)?)));
        return entries.collect::<Result<_, String>>().map(Value::Map);
    }
    let kind = value.type_name();
    let window = value.try_cast::<ScriptWindow>();
    window
        .map(|window| Value::Window(window.0))
        .ok_or_else(|| format!("`memory` cannot keep {kind}"))
}

/// What `message` or `resize` of a script returned: `#{ memory, order }`, or nothing.
pub fn to_change(value: Dynamic) -> Result<Option<Change>, String> {
    if value.is_unit() {
        return Ok(None);
    }
    let mut map = value
        .try_cast::<Map>()
        .ok_or("the answer is not #{ memory: ... }")?;
    let memory = map.remove("memory").ok_or("the answer has no `memory`")?;
    let order = map.remove("order").filter(|order| !order.is_unit());
    if let Some(other) = map.keys().next() {
        return Err(format!("the answer has an unknown entry `{other}`"));
    }
    let order = order
        .map(|order| {
            let list = order.try_cast::<Array>()?.into_iter();
            list.map(|one| Some(one.try_cast::<ScriptWindow>()?.0))
                .collect::<Option<Vec<u64>>>()
        })
        .map(|order| order.ok_or("`order` is not a list of `window` of ctx.tiles"))
        .transpose()?;
    Ok(Some(Change {
        memory: Some(to_memory(memory)?),
        order,
        ..Change::default()
    }))
}

pub fn index(at: usize) -> Dynamic {
    Dynamic::from_int(INT::try_from(at).unwrap_or(INT::MAX))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_memory_is_the_same_after_a_script() -> Result<(), String> {
        let inner = [("who".to_owned(), Value::Window(7))].into();
        let list = vec![Value::Map(inner), Value::Number(0.5), Value::Bool(true)];
        let memory = Memory(
            [
                ("list".to_owned(), Value::List(list)),
                ("text".to_owned(), Value::Text("a".to_owned())),
                ("count".to_owned(), Value::Int(-3)),
            ]
            .into(),
        );
        assert_eq!(to_memory(to_script(&memory))?, memory);
        Ok(())
    }

    #[test]
    fn what_cannot_be_kept_is_refused() {
        let why = |value: Dynamic| {
            let map: Map = [("a".into(), value)].into();
            to_memory(Dynamic::from_map(map)).err().unwrap_or_default()
        };
        let mut deep = Dynamic::from_int(1);
        for _ in 0..MAX_DEPTH {
            deep = Dynamic::from_array(vec![deep]);
        }
        assert!(why(deep).contains("deep"));
        assert!(why(Dynamic::from_float(f64::NAN)).contains("finite"));
        assert!(why(Dynamic::from_char('a')).contains("cannot keep"));
        assert!(why(vec![Dynamic::from_int(1); 3000].into()).contains("larger"));
    }
}

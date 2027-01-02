//! What a layout remembers ([`trellis_layout::Memory`]) as a scene's file has it.
//!
//! The windows are what differs: in the file each is a place in the order of the scene.

use std::collections::BTreeMap;

use trellis_layout::{Memory, Value};
use trellis_proto::scene::{SceneValue, SceneWindow, SceneWorkspace};

use crate::workspace::CompositorCore;

/// For [`CompositorCore::expect_scene`]: what `place` has for its layout.
pub(super) fn to_layout(place: &SceneWorkspace) -> Option<Memory> {
    let slot = |one: SceneWindow| {
        let at = one.window.checked_sub(1)?;
        u64::try_from(place.slot_at(at)?).ok()
    };
    let entries = place.memory.iter();
    let memory = entries.map(|(key, value)| (key.clone(), value_of(value, &slot)));
    let memory = Memory(memory.collect());
    (!memory.0.is_empty()).then_some(memory)
}

fn value_of(value: &SceneValue, slot: &dyn Fn(SceneWindow) -> Option<u64>) -> Value {
    match value {
        SceneValue::Bool(yes) => Value::Bool(*yes),
        SceneValue::Int(number) => Value::Int(*number),
        SceneValue::Number(number) => Value::Number(*number),
        SceneValue::Text(text) => Value::Text(text.clone()),
        SceneValue::Window(one) => {
            Value::Window(slot(*one).unwrap_or(CompositorCore::NOT_OF_SCENE))
        }
        SceneValue::List(items) => {
            Value::List(items.iter().map(|item| value_of(item, slot)).collect())
        }
        SceneValue::Map(entries) => {
            let entries = entries.iter();
            let all = entries.map(|(key, value)| (key.clone(), value_of(value, slot)));
            Value::Map(all.collect())
        }
    }
}

/// `memory` for a scene whose windows are `order`. `None` if a file cannot hold it, or if it is
/// about none of them.
pub(super) fn to_scene(memory: &Memory, order: &[u64]) -> Option<BTreeMap<String, SceneValue>> {
    if memory.is_about(|_| true) && !memory.is_about(|id| order.contains(&id)) {
        return None;
    }
    let entries = memory.0.iter();
    let all = entries.map(|(key, value)| Some((key.clone(), scene_value_of(value, order)?)));
    all.collect()
}

fn scene_value_of(value: &Value, order: &[u64]) -> Option<SceneValue> {
    Some(match value {
        Value::Bool(yes) => SceneValue::Bool(*yes),
        Value::Int(number) => SceneValue::Int(*number),
        // Nobody sees a tenth of a thousandth of the screen, and somebody may read the file.
        Value::Number(number) if number.is_finite() => {
            SceneValue::Number((number * 10_000.0).round() / 10_000.0)
        }
        Value::Number(_) => return None,
        Value::Text(text) => SceneValue::Text(text.clone()),
        Value::Window(id) => {
            let at = order.iter().position(|own| own == id);
            SceneValue::Window(SceneWindow {
                window: at.map_or(0, |at| at.saturating_add(1)),
            })
        }
        Value::List(items) => {
            let items = items.iter().map(|item| scene_value_of(item, order));
            SceneValue::List(items.collect::<Option<_>>()?)
        }
        // It would be read as a window.
        Value::Map(entries) if entries.len() == 1 && entries.contains_key("window") => return None,
        Value::Map(entries) => {
            let entries = entries.iter();
            let all =
                entries.map(|(key, value)| Some((key.clone(), scene_value_of(value, order)?)));
            SceneValue::Map(all.collect::<Option<_>>()?)
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_is_the_same_after_the_file() -> Result<(), Box<dyn std::error::Error>> {
        let of = |first, second, third| {
            let map = [("at".to_owned(), Value::Window(third))];
            let list = vec![
                Value::Text("columns".to_owned()),
                Value::Number(0.625),
                Value::Window(first),
                Value::Window(second),
                Value::Map(map.into()),
                Value::Int(3),
                Value::Bool(true),
            ];
            Memory([("tree".to_owned(), Value::List(list))].into())
        };
        let memory = to_scene(&of(70, 50, 60), &[50, 70]).ok_or("none")?;
        let place = SceneWorkspace {
            order: vec!["a".to_owned(), "b".to_owned()],
            memory,
            ..toml::from_str("number = 1")?
        };
        let place: SceneWorkspace = toml::from_str(&toml::to_string(&place)?)?;
        assert_eq!(
            to_layout(&place),
            Some(of(1, 0, CompositorCore::NOT_OF_SCENE))
        );
        assert_eq!(to_scene(&of(1, 2, 3), &[9]), None, "about none of them");
        Ok(())
    }
}

//! A widget's own small memory: a bounded map of keys to plain values.
//!
//! Scripts read it with `load` and change it with `save` (in handlers only) and by checkboxes.
//! It holds data, never code, and each widget sees only its own. The bounds keep a widget from
//! filling the archive: at most [`MAX_KEYS`] keys and [`MAX_STORAGE_BYTES`] of JSON in all.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::ui_tree::MAX_UI_NAME_LEN;

/// Most keys one widget may store.
pub const MAX_KEYS: usize = 32;

/// Largest stored state of one widget, as JSON, in bytes.
pub const MAX_STORAGE_BYTES: usize = 8 * 1024;

/// Where a set [`Alert`] is kept. Scripts cannot store under this key themselves.
const ALERT_KEY: &str = "\u{1}alert";

/// Something the widget asked to have said at a certain time, because the user pressed one of
/// its buttons. It needs no script to run until then.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Alert {
    /// When, in seconds since 1970.
    pub at: i64,
    /// What to say.
    pub text: String,
}

/// One widget's stored values.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct WidgetStorage {
    values: BTreeMap<String, Value>,
}

impl WidgetStorage {
    /// Reads what [`Self::to_json`] wrote. Anything unreadable or over the bounds gives an
    /// empty storage: a widget must cope with starting fresh anyway.
    #[must_use]
    pub fn from_json(text: &str) -> Self {
        if text.len() > MAX_STORAGE_BYTES {
            return Self::default();
        }
        let storage: Self = serde_json::from_str(text).unwrap_or_default();
        if storage.values.len() > MAX_KEYS {
            return Self::default();
        }
        storage
    }

    /// The values as JSON.
    #[must_use]
    pub fn to_json(&self) -> String {
        serde_json::to_string(&self.values).unwrap_or_else(|_| "{}".to_owned())
    }

    /// The value under `key`.
    #[must_use]
    pub fn get(&self, key: &str) -> Option<&Value> {
        self.values.get(key)
    }

    /// Whether `key` holds `true`.
    #[must_use]
    pub fn is_on(&self, key: &str) -> bool {
        self.get(key) == Some(&Value::Bool(true))
    }

    /// Whether nothing is stored.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.values.is_empty()
    }

    /// Stores `value` under `key`; `null` removes the key.
    ///
    /// # Errors
    /// A sentence saying which bound it would break; nothing changes then.
    pub fn set(&mut self, key: &str, value: Value) -> Result<(), String> {
        if key.is_empty() || key.len() > MAX_UI_NAME_LEN {
            return Err(format!(
                "a storage key must be 1 to {MAX_UI_NAME_LEN} bytes long"
            ));
        }
        if key == ALERT_KEY {
            return Err("that storage key is taken".to_owned());
        }
        self.put(key, value)
    }

    /// The alert that is set.
    #[must_use]
    pub fn alert(&self) -> Option<Alert> {
        Alert::deserialize(self.values.get(ALERT_KEY)?).ok()
    }

    /// Sets the widget's one alert, or takes it back.
    ///
    /// # Errors
    /// As for [`Self::set`]: it takes up one key.
    pub fn set_alert(&mut self, alert: Option<&Alert>) -> Result<(), String> {
        let value = alert.map_or(
            Value::Null,
            |alert| serde_json::json!({ "at": alert.at, "text": alert.text }),
        );
        self.put(ALERT_KEY, value)
    }

    fn put(&mut self, key: &str, value: Value) -> Result<(), String> {
        if value.is_null() {
            self.values.remove(key);
            return Ok(());
        }
        if !self.values.contains_key(key) && self.values.len() >= MAX_KEYS {
            return Err(format!("a widget can store at most {MAX_KEYS} keys"));
        }
        let previous = self.values.insert(key.to_owned(), value);
        if self.to_json().len() <= MAX_STORAGE_BYTES {
            return Ok(());
        }
        match previous {
            Some(value) => self.values.insert(key.to_owned(), value),
            None => self.values.remove(key),
        };
        Err(format!(
            "a widget can store at most {MAX_STORAGE_BYTES} bytes in all"
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn values_survive_and_null_removes() -> Result<(), String> {
        let mut s = WidgetStorage::default();
        s.set("done", json!(true))?;
        s.set("names", json!(["a", 2]))?;
        let mut s = WidgetStorage::from_json(&s.to_json());
        assert!(s.is_on("done"));
        assert_eq!(s.get("names"), Some(&json!(["a", 2])));
        s.set("done", Value::Null)?;
        assert_eq!(s.get("done"), None);
        assert!(!s.is_empty());
        Ok(())
    }

    #[test]
    fn bounds_hold_and_a_refused_write_changes_nothing() -> Result<(), String> {
        let mut s = WidgetStorage::default();
        assert!(s.set("", json!(1)).is_err());
        assert!(s.set(&"k".repeat(MAX_UI_NAME_LEN + 1), json!(1)).is_err());
        for n in 0..MAX_KEYS {
            s.set(&format!("k{n}"), json!(n))?;
        }
        assert!(s.set("one-more", json!(1)).is_err());
        s.set("k0", json!("replacing is fine"))?;
        let before = s.clone();
        assert!(s.set("k0", json!("x".repeat(MAX_STORAGE_BYTES))).is_err());
        assert!(s.set("k1", json!("x".repeat(MAX_STORAGE_BYTES))).is_err());
        assert_eq!(s, before);
        Ok(())
    }

    #[test]
    fn an_alert_is_kept_apart_from_what_scripts_store() -> Result<(), String> {
        let mut s = WidgetStorage::default();
        assert_eq!(s.alert(), None);
        let tea = Alert {
            at: 5,
            text: "Tea".to_owned(),
        };
        s.set_alert(Some(&tea))?;
        assert_eq!(WidgetStorage::from_json(&s.to_json()).alert(), Some(tea));
        assert!(s.set(ALERT_KEY, json!({ "at": 1, "text": "x" })).is_err());
        s.set_alert(None)?;
        assert!(s.is_empty());
        Ok(())
    }

    #[test]
    fn damaged_or_oversized_state_starts_fresh() {
        assert!(WidgetStorage::from_json("[1,2").is_empty());
        assert!(WidgetStorage::from_json("[1]").is_empty());
        let big = format!("{{\"a\":\"{}\"}}", "x".repeat(MAX_STORAGE_BYTES));
        assert!(WidgetStorage::from_json(&big).is_empty());
        let many: BTreeMap<String, u8> = (0..=MAX_KEYS).map(|n| (n.to_string(), 0)).collect();
        let many = serde_json::to_string(&many).unwrap_or_default();
        assert!(WidgetStorage::from_json(&many).is_empty());
    }
}

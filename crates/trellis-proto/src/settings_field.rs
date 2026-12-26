//! What a settings page needs to know about a value, read from its JSON schema.
//!
//! A setting is described once, where its type is: the doc comment says what it does, `title`
//! gives it a plain name, `range` its limits. [`fields_of`] turns that into a list a page or a
//! command line can work through, so neither repeats names, limits or defaults. It reads
//! [`crate::TrellisConfig::json_schema`] as well as the schema of a single type.
//!
//! What a control cannot show (a list of tables, say) is a [`Kind::Other`]: it is still listed,
//! so a page can say that it is there instead of hiding it.
//!
//! # Research
//! GNOME's `GSettings` schemas (key, summary, description, range, default in one place) and KDE's
//! `KConfigXT` do the same. Theirs are files of their own; ours come from the types, which already
//! had a schema.

use serde_json::Value;

/// What values a setting takes.
#[derive(Debug, Clone, PartialEq)]
pub enum Kind {
    /// On or off.
    Switch,
    /// A number.
    Number {
        /// The smallest, if there is a limit.
        least: Option<f64>,
        /// The largest, if there is a limit.
        most: Option<f64>,
        /// Whether it has to be a whole number.
        whole: bool,
    },
    /// One of these: the value, and what to show for it.
    Choice(Vec<(String, String)>),
    /// Free text, up to this many characters if there is a limit.
    Text(Option<u64>),
    /// Something no simple control can show.
    Other,
}

/// One setting.
#[derive(Debug, Clone, PartialEq)]
pub struct Field {
    /// Its name in the file.
    pub key: String,
    /// Its name for people.
    pub name: String,
    /// What it does, in a sentence or two.
    pub about: String,
    /// The values it takes.
    pub kind: Kind,
    /// What it is unless the user says otherwise; `Null` if the schema does not say.
    pub default: Value,
}

/// The settings in the table at `path` of `schema`; none if there is no such table.
#[must_use]
pub fn fields_of(schema: &Value, path: &[&str]) -> Vec<Field> {
    let mut table = follow(schema, schema);
    let mut defaults = schema.get("default").cloned().unwrap_or_default();
    for part in path {
        let Some(next) = table.get("properties").and_then(|all| all.get(part)) else {
            return Vec::new();
        };
        // A table's own default counts for more than what is said around it.
        defaults = next
            .get("default")
            .or_else(|| defaults.get(part))
            .cloned()
            .unwrap_or_default();
        table = follow(schema, next);
    }
    let Some(properties) = table.get("properties").and_then(Value::as_object) else {
        return Vec::new();
    };
    properties
        .iter()
        .map(|(key, property)| field(schema, key, property, &defaults))
        .collect()
}

fn field(schema: &Value, key: &str, property: &Value, defaults: &Value) -> Field {
    let target = follow(schema, property);
    let text = |name: &str| {
        let own = property.get(name).or_else(|| target.get(name));
        own.and_then(Value::as_str).map(str::to_owned)
    };
    let default = property
        .get("default")
        .or_else(|| defaults.get(key))
        .cloned()
        .unwrap_or_default();
    Field {
        key: key.to_owned(),
        // The title of a type is its Rust name, which is no help to anyone.
        name: property
            .get("title")
            .and_then(Value::as_str)
            .map_or_else(|| plain(key), str::to_owned),
        about: text("description").unwrap_or_default(),
        kind: kind(target),
        default,
    }
}

/// What `part` refers to, or itself. An optional value counts as its type.
fn follow<'a>(schema: &'a Value, part: &'a Value) -> &'a Value {
    let mut part = part;
    // Bounded, because a schema may refer to itself.
    for _ in 0..8 {
        let of_optional = part.get("anyOf").and_then(Value::as_array).and_then(|all| {
            let mut real = all.iter().filter(|one| !is_null(one));
            real.next().filter(|_| real.next().is_none())
        });
        let referred = part
            .get("$ref")
            .and_then(Value::as_str)
            .and_then(|to| to.strip_prefix('#'))
            .and_then(|to| schema.pointer(to));
        match referred.or(of_optional) {
            Some(next) => part = next,
            None => return part,
        }
    }
    part
}

fn is_null(schema: &Value) -> bool {
    schema.get("type").and_then(Value::as_str) == Some("null")
}

fn kind(schema: &Value) -> Kind {
    if let Some(choices) = choices(schema) {
        return Kind::Choice(choices);
    }
    let name = match schema.get("type") {
        Some(Value::String(one)) => one.as_str(),
        // `["string", "null"]`: an optional value.
        Some(Value::Array(all)) => all
            .iter()
            .filter_map(Value::as_str)
            .find(|one| *one != "null")
            .unwrap_or_default(),
        _ => "",
    };
    let limit = |key: &str| schema.get(key).and_then(Value::as_f64);
    match name {
        "boolean" => Kind::Switch,
        "number" | "integer" => Kind::Number {
            least: limit("minimum"),
            most: limit("maximum"),
            whole: name == "integer",
        },
        "string" => Kind::Text(schema.get("maxLength").and_then(Value::as_u64)),
        _ => Kind::Other,
    }
}

/// The values of an enum without data: either plain, or each with a description.
fn choices(schema: &Value) -> Option<Vec<(String, String)>> {
    if let Some(all) = schema.get("enum").and_then(Value::as_array) {
        let words = all.iter().filter_map(Value::as_str);
        return Some(words.map(|one| (one.to_owned(), plain(one))).collect());
    }
    let mut out = Vec::new();
    for one in schema.get("oneOf")?.as_array()? {
        let label = one.get("title").and_then(Value::as_str);
        let values: Vec<&str> = match (one.get("const"), one.get("enum")) {
            (Some(value), _) => vec![value.as_str()?],
            (None, Some(values)) => values
                .as_array()?
                .iter()
                .filter_map(Value::as_str)
                .collect(),
            (None, None) => return None,
        };
        for value in values {
            let label = label.map_or_else(|| plain(value), str::to_owned);
            out.push((value.to_owned(), label));
        }
    }
    Some(out)
}

/// `idle_minutes` as "Idle minutes".
fn plain(key: &str) -> String {
    let words = key.replace(['_', '-'], " ");
    let mut letters = words.chars();
    letters.next().map_or_else(String::new, |first| {
        first.to_uppercase().chain(letters).collect()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use schemars::JsonSchema;
    use serde::{Deserialize, Serialize};

    #[derive(Debug, Serialize, Deserialize, JsonSchema)]
    #[serde(rename_all = "snake_case")]
    enum Pet {
        /// Purrs.
        #[schemars(title = "A cat")]
        Cat,
        /// Barks.
        BigDog,
    }

    #[derive(Debug, Serialize, Deserialize, JsonSchema)]
    #[serde(default)]
    struct Room {
        /// How warm it is.
        #[schemars(title = "Warmth", range(min = 5.0, max = 30.5))]
        degrees: f64,
        /// Who lives here.
        pet: Pet,
        #[schemars(length(max = 12))]
        door_sign: Option<String>,
        lights: Vec<bool>,
        lit: bool,
    }

    impl Default for Room {
        fn default() -> Self {
            Self {
                degrees: 20.5,
                pet: Pet::BigDog,
                door_sign: None,
                lights: Vec::new(),
                lit: true,
            }
        }
    }

    fn find<'a>(fields: &'a [Field], key: &str) -> Result<&'a Field, String> {
        let mut all = fields.iter();
        all.find(|f| f.key == key)
            .ok_or_else(|| format!("{key} is missing"))
    }

    #[test]
    fn a_type_describes_its_settings() -> Result<(), String> {
        let schema = schemars::schema_for!(Room).to_value();
        let fields = fields_of(&schema, &[]);
        assert_eq!(fields.len(), 5);
        let want = Field {
            key: "degrees".into(),
            name: "Warmth".into(),
            about: "How warm it is.".into(),
            kind: Kind::Number {
                least: Some(5.0),
                most: Some(30.5),
                whole: false,
            },
            default: 20.5.into(),
        };
        assert_eq!(find(&fields, "degrees")?, &want);
        let pet = find(&fields, "pet")?;
        assert_eq!(
            (pet.name.as_str(), pet.about.as_str()),
            ("Pet", "Who lives here.")
        );
        assert_eq!(pet.default, "big_dog");
        let choices = [("cat", "A cat"), ("big_dog", "Big dog")];
        let choices = choices.map(|(a, b)| (a.to_owned(), b.to_owned()));
        assert_eq!(pet.kind, Kind::Choice(choices.to_vec()));
        let sign = find(&fields, "door_sign")?;
        assert_eq!(
            (&sign.kind, sign.name.as_str()),
            (&Kind::Text(Some(12)), "Door sign")
        );
        assert_eq!(find(&fields, "lights")?.kind, Kind::Other);
        assert_eq!(find(&fields, "lit")?.kind, Kind::Switch);
        Ok(())
    }

    /// Later pages are to be made from this.
    #[test]
    fn the_configuration_can_be_read_section_by_section() -> Result<(), String> {
        let schema = crate::TrellisConfig::json_schema().to_value();
        let voice = fields_of(&schema, &["ai", "voice"]);
        let threads = find(&voice, "threads")?;
        assert!(matches!(threads.kind, Kind::Number { whole: true, .. }));
        assert_eq!(threads.default, 3);
        let listen = find(&voice, "listen")?;
        assert_eq!(
            (&listen.kind, &listen.default),
            (&Kind::Switch, &true.into())
        );
        assert!(listen.about.starts_with("Let the user talk to the AI"));
        for (section, shown) in [("theme", "accent"), ("bar", "height_px")] {
            assert_ne!(
                find(&fields_of(&schema, &[section]), shown)?.kind,
                Kind::Other
            );
        }
        assert_eq!(fields_of(&schema, &["ai", "nothing"]), [] as [Field; 0]);
        assert_eq!(
            fields_of(&schema, &["ai", "voice", "threads"]),
            [] as [Field; 0]
        );
        Ok(())
    }

    #[test]
    fn a_schema_that_refers_to_itself_ends() {
        let schema = serde_json::json!({ "$ref": "#" });
        assert_eq!(fields_of(&schema, &[]), [] as [Field; 0]);
        assert_eq!(fields_of(&Value::Null, &["a"]), [] as [Field; 0]);
    }
}

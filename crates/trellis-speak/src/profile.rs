//! What makes a voice sound the way it does.
//!
//! [`Profile`] is the one place where the values, their limits and their descriptions are
//! written down. [`fields`] reads them from its schema, for the settings page, the command line
//! and the checks alike.

use std::sync::OnceLock;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use trellis_proto::settings_field::{Field, Kind, fields_of};

use crate::cast::{CAST, label};
use crate::effect::Amount;

/// Most voices mixed into one.
pub const MOST_MIXED: usize = 3;

/// A voice mixed into the main one.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Mix {
    /// Which voice, one of [`CAST`].
    pub voice: String,
    /// How much of it, from 0 to 1.
    pub amount: f64,
}

impl Mix {
    /// `amount` of `voice`.
    #[must_use]
    pub fn new(voice: &str, amount: f64) -> Self {
        Self {
            voice: voice.to_owned(),
            amount,
        }
    }
}

/// How words are pronounced.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Accent {
    /// As the main voice does by nature.
    #[default]
    #[schemars(title = "The voice's own")]
    Own,
    /// American English.
    American,
    /// British English.
    British,
}

/// How a voice sounds.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Profile {
    /// Who speaks.
    #[schemars(title = "Voice")]
    pub voice: String,
    /// Up to three other voices blended in. A little of another voice changes the character.
    #[schemars(title = "Mix in")]
    pub mix: Vec<Mix>,
    /// 1 is the voice's natural speed; more is faster.
    #[schemars(title = "Speed", range(min = 0.5, max = 2.0))]
    pub speed: f64,
    /// 1 is the usual length; more takes longer breaths between sentences.
    #[schemars(title = "Pauses", range(min = 0.0, max = 3.0))]
    pub pauses: f64,
    /// In decibels below the loudest possible, so -14 is louder than -20.
    #[schemars(title = "Volume", range(min = -30.0, max = -12.0))]
    pub loudness: f64,
    /// How words are pronounced.
    #[schemars(title = "Accent")]
    pub accent: Accent,
    /// Takes the melody out of the voice. At 1 it speaks on a single note.
    #[schemars(title = "Robot: flat", range(min = 0.0, max = 1.0))]
    pub flatness: f64,
    /// Lets the voice ring as if it came out of a metal box.
    #[schemars(title = "Robot: metal", range(min = 0.0, max = 1.0))]
    pub metal: f64,
    /// Adds copies of the voice that drift a little, like several speaking at once.
    #[schemars(title = "Robot: many voices", range(min = 0.0, max = 1.0))]
    pub chorus: f64,
}

impl Default for Profile {
    /// The speech library's own default voice, which `say.conf` changes.
    fn default() -> Self {
        Self {
            voice: "af_heart".to_owned(),
            mix: Vec::new(),
            speed: 1.0,
            pauses: 1.0,
            loudness: -18.0,
            accent: Accent::Own,
            flatness: 0.0,
            metal: 0.0,
            chorus: 0.0,
        }
    }
}

/// `value` for the model, which counts in `f32`.
#[must_use]
#[allow(clippy::cast_possible_truncation)]
pub const fn narrow(value: f64) -> f32 {
    value as f32
}

impl Profile {
    /// How strong the robot effect is.
    #[must_use]
    pub const fn effect(&self) -> Amount {
        Amount {
            flatness: narrow(self.flatness),
            metal: narrow(self.metal),
            chorus: narrow(self.chorus),
        }
    }

    /// Its values by key.
    #[must_use]
    pub fn values(&self) -> serde_json::Map<String, Value> {
        match serde_json::to_value(self) {
            Ok(Value::Object(values)) => values,
            // A plain struct always becomes an object.
            _ => serde_json::Map::new(),
        }
    }
}

/// The values of a profile, for people: names, descriptions and limits.
#[must_use]
pub fn fields() -> &'static [Field] {
    static FIELDS: OnceLock<Vec<Field>> = OnceLock::new();
    FIELDS.get_or_init(|| {
        let schema = schemars::schema_for!(Profile).to_value();
        let mut fields = fields_of(&schema, &[]);
        for field in &mut fields {
            if field.key == "voice" {
                let all = CAST.iter().map(|one| ((*one).to_owned(), label(one)));
                field.kind = Kind::Choice(all.collect());
            }
        }
        // In the order of the struct, which is the order of importance.
        let order = [
            "voice", "mix", "speed", "pauses", "loudness", "accent", "flatness", "metal", "chorus",
        ];
        fields.sort_by_key(|f| order.iter().position(|key| *key == f.key));
        fields
    })
}

/// The field called `key`, by its key or its name for people.
///
/// # Errors
/// A sentence that lists the keys.
pub fn field(key: &str) -> Result<&'static Field, String> {
    let same = |f: &&Field| f.key == key || f.name.eq_ignore_ascii_case(key);
    fields().iter().find(same).ok_or_else(|| {
        let keys: Vec<&str> = fields().iter().map(|f| f.key.as_str()).collect();
        format!(
            "There is no \"{key}\" to set. There is: {}.",
            keys.join(", ")
        )
    })
}

/// Checks the value of `key` in `profile`.
///
/// # Errors
/// What is wrong with it, in a sentence.
pub fn check(profile: &Profile, key: &str) -> Result<(), String> {
    let field = field(key)?;
    let name = &field.name;
    let values = profile.values();
    let value = values.get(&field.key).unwrap_or(&Value::Null);
    match &field.kind {
        Kind::Number { least, most, .. } => {
            let (least, most) = (least.unwrap_or(f64::MIN), most.unwrap_or(f64::MAX));
            // A number that is none (NaN) has become null.
            if !value.as_f64().is_some_and(|n| (least..=most).contains(&n)) {
                return Err(format!("{name} goes from {least} to {most}."));
            }
        }
        Kind::Choice(all) if !all.iter().any(|(one, _)| value == one) => {
            return Err(format!("{name}: there is no {value}."));
        }
        _ => {}
    }
    if field.key == "mix" {
        check_mix(profile)?;
    }
    Ok(())
}

fn check_mix(profile: &Profile) -> Result<(), String> {
    if profile.mix.len() > MOST_MIXED {
        return Err(format!("At most {MOST_MIXED} voices can be mixed in."));
    }
    let mut seen: Vec<&str> = Vec::new();
    for Mix { voice, amount } in &profile.mix {
        if !CAST.contains(&voice.as_str()) {
            return Err(format!("Mix in: there is no voice \"{voice}\"."));
        }
        if !(0.0..=1.0).contains(amount) {
            return Err(format!("Mix in: {voice} goes from 0 to 1."));
        }
        if seen.contains(&voice.as_str()) {
            return Err(format!("Mix in: {voice} is there twice."));
        }
        seen.push(voice);
    }
    Ok(())
}

/// `text`, as typed after a key on the command line, as a value of `field`.
///
/// # Errors
/// What was expected, in a sentence.
pub fn parse_value(field: &Field, text: &str) -> Result<Value, String> {
    let text = text.trim();
    if field.key == "mix" {
        let parts = text.split([',', ' ']).filter(|part| !part.is_empty());
        let mix = parts.filter(|part| *part != "none").map(|part| {
            let (voice, amount) = part.split_once(':').unwrap_or((part, "0.3"));
            let amount: f64 = amount.parse().map_err(|_| {
                "Write it as voice:amount, for example af_sky:0.2,af_nova:0.1, or none.".to_owned()
            })?;
            Ok(serde_json::json!({ "voice": voice, "amount": amount }))
        });
        return mix.collect::<Result<Vec<_>, String>>().map(Value::from);
    }
    match &field.kind {
        Kind::Number { .. } => text
            .parse::<f64>()
            .ok()
            .filter(|n| n.is_finite())
            .map(Value::from)
            .ok_or_else(|| format!("{} is a number, for example 1.1.", field.name)),
        Kind::Switch => match text {
            "on" | "true" | "yes" => Ok(true.into()),
            "off" | "false" | "no" => Ok(false.into()),
            _ => Err(format!("{} is on or off.", field.name)),
        },
        Kind::Choice(all) => {
            let same = |(value, name): &&(String, String)| {
                value.eq_ignore_ascii_case(text)
                    || name.eq_ignore_ascii_case(text)
                    || name
                        .split_once(" (")
                        .is_some_and(|(name, _)| name.eq_ignore_ascii_case(text))
            };
            let found = all.iter().find(same).map(|(value, _)| value.clone().into());
            found.ok_or_else(|| {
                let values: Vec<&str> = all.iter().map(|(value, _)| value.as_str()).collect();
                format!(
                    "{}: there is no \"{text}\". There is: {}.",
                    field.name,
                    values.join(", ")
                )
            })
        }
        Kind::Text(_) | Kind::Other => Ok(text.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_value_is_described_with_its_limits() -> Result<(), String> {
        let keys: Vec<&str> = fields().iter().map(|f| f.key.as_str()).collect();
        assert_eq!(keys.len(), Profile::default().values().len());
        assert_eq!(keys.first(), Some(&"voice"));
        for one in fields() {
            assert!(!one.about.is_empty() && !one.name.is_empty(), "{}", one.key);
            assert!(!one.default.is_null(), "{}", one.key);
            assert!(
                !one.about.contains('['),
                "{}: links are for developers",
                one.key
            );
        }
        let speed = field("Speed")?;
        let limits = Kind::Number {
            least: Some(0.5),
            most: Some(2.0),
            whole: false,
        };
        assert_eq!((speed.key.as_str(), &speed.kind), ("speed", &limits));
        assert!(matches!(&field("voice")?.kind, Kind::Choice(all) if all.len() == CAST.len()));
        assert!(matches!(&field("accent")?.kind, Kind::Choice(all) if all.len() == 3));
        assert!(field("pitch").is_err_and(|e| e.contains("speed, pauses")));
        Ok(())
    }

    #[test]
    fn values_out_of_range_are_refused_by_name() {
        let with = |change: fn(&mut Profile), key: &str| {
            let mut profile = Profile::default();
            change(&mut profile);
            check(&profile, key)
        };
        assert_eq!(with(|_| {}, "speed"), Ok(()));
        assert_eq!(with(|p| p.speed = 2.0, "speed"), Ok(()));
        let limits = Err("Speed goes from 0.5 to 2.".to_owned());
        assert_eq!(with(|p| p.speed = 2.01, "speed"), limits);
        assert_eq!(with(|p| p.speed = f64::NAN, "speed"), limits);
        assert!(
            with(|p| p.speed = 9.0, "pauses").is_ok(),
            "only what is asked about"
        );
        assert!(with(|p| p.voice = "af_nobody".into(), "voice").is_err());
        let mix = |names: &[(&str, f64)]| {
            let mix = names.iter().map(|(voice, amount)| Mix::new(voice, *amount));
            let profile = Profile {
                mix: mix.collect(),
                ..Profile::default()
            };
            check(&profile, "mix")
        };
        assert!(mix(&[("af_sky", 0.0), ("af_nova", 1.0), ("am_onyx", 0.5)]).is_ok());
        assert!(mix(&[("af_sky", 1.1)]).is_err());
        assert!(mix(&[("af_sky", 0.1), ("af_sky", 0.1)]).is_err());
        assert!(mix(&[("nobody", 0.1)]).is_err());
        assert!(
            mix(&[
                ("af_sky", 0.1),
                ("af_nova", 0.1),
                ("am_onyx", 0.1),
                ("am_adam", 0.1)
            ])
            .is_err()
        );
    }

    #[test]
    fn typed_values_are_understood() -> Result<(), String> {
        let read = |key: &str, text: &str| parse_value(field(key)?, text);
        assert_eq!(read("speed", " 1.25 ")?, 1.25);
        assert!(read("speed", "fast").is_err() && read("speed", "inf").is_err());
        assert_eq!(read("voice", "Bella")?, "af_bella");
        assert_eq!(read("voice", "bm_lewis")?, "bm_lewis");
        assert_eq!(read("accent", "british")?, "british");
        assert!(read("accent", "scottish").is_err_and(|e| e.contains("american")));
        let mix = serde_json::json!([
            { "voice": "af_sky", "amount": 0.2 }, { "voice": "am_onyx", "amount": 0.3 }
        ]);
        assert_eq!(read("mix", "af_sky:0.2, am_onyx")?, mix);
        assert_eq!(read("mix", "none")?, serde_json::json!([]));
        assert!(read("mix", "af_sky:lots").is_err());
        Ok(())
    }
}

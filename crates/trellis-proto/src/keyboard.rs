//! How the user names keyboard layouts: `us`, `us(dvorak)`, `us, de(nodeadkeys)`.

use std::fmt;

/// Most layouts at a time. XKB keeps the one in use in two bits.
pub const MAX_LAYOUTS: usize = 4;

/// Longest list of layouts or options, in bytes.
const MAX_LIST: usize = 256;

/// Layouts, options and the model of a keyboard, as XKB wants them: lists with commas, and as many
/// variants as layouts.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct KeyboardLayouts {
    /// `us,de`.
    pub layout: String,
    /// `,nodeadkeys`.
    pub variant: String,
    /// `ctrl:nocaps,grp:win_space_toggle`.
    pub options: String,
    /// `pc105`. Empty: the usual one.
    pub model: String,
}

impl KeyboardLayouts {
    /// From the settings `input.xkb_layout` and `input.xkb_options`. `None` if no layout is named:
    /// then it is the system's.
    ///
    /// # Errors
    /// What is wrong with them, in a sentence.
    pub fn parse(layouts: &str, options: &str) -> Result<Option<Self>, String> {
        if layouts.len() > MAX_LIST || options.len() > MAX_LIST {
            return Err(format!("is longer than {MAX_LIST} characters"));
        }
        let options: Vec<&str> = parts(options).collect();
        if let Some(bad) = options.iter().find(|option| !is_name(option, ":_-+")) {
            return Err(format!("has an option that cannot be one: {bad:?}"));
        }
        let named = parts(layouts)
            .map(parse_one)
            .collect::<Result<Vec<_>, _>>()?;
        if named.len() > MAX_LAYOUTS {
            return Err(format!("names more than {MAX_LAYOUTS} layouts"));
        }
        if named.is_empty() {
            return Ok(None);
        }
        let (layout, variant): (Vec<_>, Vec<_>) = named.into_iter().unzip();
        Ok(Some(Self {
            layout: layout.join(","),
            variant: variant.join(","),
            options: options.join(","),
            model: String::new(),
        }))
    }

    /// From the text of `/etc/vconsole.conf`, where `localectl` keeps the layout, or Debian's
    /// `/etc/default/keyboard`, which has the same names. `None` if it says nothing of use.
    #[must_use]
    pub fn of_system(text: &str) -> Option<Self> {
        let value = |name: &str| {
            let of = |line: &str| {
                let value = line.trim().strip_prefix(name)?.strip_prefix('=')?;
                Some(value.trim().trim_matches(['"', '\'']).to_owned())
            };
            let value = text.lines().filter_map(of).next_back();
            value
                .filter(|value| value.len() <= MAX_LIST && is_name(value, ",:_-+ "))
                .unwrap_or_default()
        };
        let layout = value("XKBLAYOUT");
        (!layout.is_empty()).then(|| Self {
            layout,
            variant: value("XKBVARIANT"),
            options: value("XKBOPTIONS"),
            model: value("XKBMODEL"),
        })
    }
}

impl fmt::Display for KeyboardLayouts {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut variants = self.variant.split(',');
        for (at, layout) in self.layout.split(',').enumerate() {
            if at > 0 {
                f.write_str(", ")?;
            }
            f.write_str(layout)?;
            if let Some(variant) = variants.next().filter(|variant| !variant.is_empty()) {
                write!(f, "({variant})")?;
            }
        }
        Ok(())
    }
}

/// The entries of a list with commas.
fn parts(list: &str) -> impl Iterator<Item = &str> {
    list.split(',')
        .map(str::trim)
        .filter(|part| !part.is_empty())
}

/// The names go into the names of files of XKB, so there are no others.
fn is_name(text: &str, also: &str) -> bool {
    text.chars()
        .all(|c| c.is_ascii_alphanumeric() || also.contains(c))
}

/// A layout and its variant, which may be empty.
fn parse_one(text: &str) -> Result<(String, String), String> {
    let (layout, variant) = match text.split_once('(') {
        Some((layout, rest)) => (layout.trim(), rest.strip_suffix(')').unwrap_or("(").trim()),
        None => (text, ""),
    };
    if layout.is_empty() || !is_name(layout, "_-") || !is_name(variant, "_-") {
        return Err(format!(
            "has {text:?}, which is not a layout such as us or us(dvorak)"
        ));
    }
    Ok((layout.to_owned(), variant.to_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layouts_are_written_with_their_variant() -> Result<(), String> {
        let all = KeyboardLayouts::parse(" us(dvorak), de ,ru(phonetic)", "ctrl:nocaps")?;
        let all = all.ok_or("none")?;
        assert_eq!(all.layout, "us,de,ru");
        assert_eq!(all.variant, "dvorak,,phonetic");
        assert_eq!(all.options, "ctrl:nocaps");
        assert_eq!(all.to_string(), "us(dvorak), de, ru(phonetic)");
        assert_eq!(KeyboardLayouts::parse(" ", "")?, None);
        Ok(())
    }

    #[test]
    fn what_cannot_be_a_layout_is_refused() {
        for (layouts, options) in [
            ("us(dvorak", ""),
            ("(dvorak)", ""),
            ("../../etc/x", ""),
            ("us de", ""),
            ("us,de,fr,ru,gr", ""),
            ("us", "ctrl:no caps"),
            ("us", "../x"),
        ] {
            let parsed = KeyboardLayouts::parse(layouts, options);
            assert!(parsed.is_err(), "{layouts} {options}");
        }
        assert!(KeyboardLayouts::parse(&"us,".repeat(200), "").is_err());
    }

    #[test]
    fn the_system_s_layout_is_found_in_either_file() {
        let arch = "# Written by systemd\nKEYMAP=us\nXKBLAYOUT=us,de\nXKBVARIANT=dvorak,\n\
                    XKBMODEL=pc105+inet\nXKBOPTIONS=terminate:ctrl_alt_bksp\n";
        let found = KeyboardLayouts::of_system(arch).unwrap_or_default();
        assert_eq!(found.to_string(), "us(dvorak), de");
        assert_eq!(found.model, "pc105+inet");
        let debian = "XKBMODEL=\"pc105\"\nXKBLAYOUT=\"gb\"\nXKBVARIANT=\"\"\nXKBOPTIONS=\"\"\n";
        let found = KeyboardLayouts::of_system(debian).unwrap_or_default();
        assert_eq!((found.layout.as_str(), found.variant.as_str()), ("gb", ""));
        assert_eq!(KeyboardLayouts::of_system("KEYMAP=de\n"), None);
        assert_eq!(KeyboardLayouts::of_system("XKBLAYOUT=../x\n"), None);
    }
}

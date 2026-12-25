//! `printers.toml`: the user's 3D printers, their addresses and keys, and how far the AI may go.
//!
//! ```toml
//! [printers.voron-a]
//! address = "192.0.2.10"     # an IP address in your own network, no name
//! port = 7125                # Moonraker's port, which is the default
//! # api_key = "..."          # if Moonraker asks for one; then only you may read this file
//!
//! [printers.voron-a.limits]  # all optional
//! nozzle_max = 250
//! bed_max = 100
//! move_max = 10
//! nozzle_above_bed = 5
//! ```
//!
//! A file of its own, because it can hold keys. The AI is told the names and nothing else.
//!
//! An address has to be an IP address in a private range. A name could be made to mean another
//! machine, and an address on the internet is a mistake that would send the key there. The
//! connection is not encrypted, as Moonraker's own is not.

use std::collections::BTreeMap;
use std::fmt;
use std::net::{IpAddr, SocketAddr};
use std::os::unix::fs::PermissionsExt as _;
use std::path::Path;

use serde::Deserialize;
use trellis_mcp::config::valid_server_name;
use zeroize::Zeroizing;

/// The file name inside the Trellis config directory.
pub const CONFIG_FILE_NAME: &str = "printers.toml";

/// Most printers.
const MAX_PRINTERS: usize = 16;

/// Nothing in the config can allow more than this, in degrees Celsius and millimetres.
const NOZZLE_CEILING: u16 = 320;
const BED_CEILING: u16 = 130;
const MOVE_CEILING: u16 = 100;

/// A key for a printer. It is never printed, and its memory is cleared when it is dropped.
#[derive(Clone, PartialEq, Eq, Deserialize)]
#[serde(from = "String")]
pub struct Key(Zeroizing<String>);

impl From<String> for Key {
    fn from(key: String) -> Self {
        Self(Zeroizing::new(key))
    }
}

/// For the message to `trellis-printer-link`, which is the only one with a key in it.
impl serde::Serialize for Key {
    fn serialize<S: serde::Serializer>(&self, to: S) -> Result<S::Ok, S::Error> {
        to.serialize_str(&self.0)
    }
}

impl Key {
    /// The key itself, to send it to its printer or to take it out of a text.
    #[must_use]
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Key {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Key(..)")
    }
}

/// What the AI may not go beyond, also when the user said yes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct PrinterLimits {
    /// Hottest nozzle, in degrees Celsius.
    pub nozzle_max: u16,
    /// Hottest bed, and any other heater.
    pub bed_max: u16,
    /// Longest move on one axis, in millimetres.
    pub move_max: u16,
    /// Least height of the nozzle above the bed after a move, in millimetres.
    pub nozzle_above_bed: u16,
}

impl Default for PrinterLimits {
    fn default() -> Self {
        Self {
            nozzle_max: 250,
            bed_max: 100,
            move_max: 10,
            nozzle_above_bed: 5,
        }
    }
}

const fn default_port() -> u16 {
    7125
}

/// One printer.
#[derive(Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PrinterConfig {
    address: IpAddr,
    #[serde(default = "default_port")]
    port: u16,
    #[serde(default)]
    api_key: Option<Key>,
    /// What the AI may not go beyond.
    #[serde(default)]
    pub limits: PrinterLimits,
}

impl fmt::Debug for PrinterConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // The address is private too, and errors and logs are made with this.
        f.debug_struct("PrinterConfig")
            .field("limits", &self.limits)
            .finish_non_exhaustive()
    }
}

impl PrinterConfig {
    /// Where it is.
    #[must_use]
    pub const fn address(&self) -> SocketAddr {
        SocketAddr::new(self.address, self.port)
    }

    /// Its key, if it needs one.
    #[must_use]
    pub const fn key(&self) -> Option<&Key> {
        self.api_key.as_ref()
    }

    /// `text` without this printer's address and key.
    #[must_use]
    pub fn redact(&self, text: &str) -> String {
        let text = text.replace(&self.address.to_string(), "[address]");
        match &self.api_key {
            Some(key) => text.replace(key.expose(), "[key]"),
            None => text,
        }
    }

    fn check(&self) -> Result<(), &'static str> {
        let private = match self.address {
            IpAddr::V4(v4) => v4.is_private() || v4.is_loopback() || v4.is_link_local(),
            IpAddr::V6(v6) => v6.is_unique_local() || v6.is_loopback(),
        };
        if !private {
            return Err("address has to be an IP address in your own network (a private range)");
        }
        if self.port == 0 {
            return Err("port cannot be 0");
        }
        let odd = |key: &Key| {
            !(8..=256).contains(&key.0.len()) || !key.0.bytes().all(|b| b.is_ascii_graphic())
        };
        if self.api_key.as_ref().is_some_and(odd) {
            return Err("api_key does not look like one");
        }
        let limits = &self.limits;
        if limits.nozzle_max > NOZZLE_CEILING
            || limits.bed_max > BED_CEILING
            || limits.move_max > MOVE_CEILING
        {
            return Err("limits can be nozzle_max 320, bed_max 130 and move_max 100 at most");
        }
        Ok(())
    }
}

/// The printers by name.
pub type PrinterList = BTreeMap<String, PrinterConfig>;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    #[serde(default)]
    printers: PrinterList,
}

/// The printers in the text of a `printers.toml`.
///
/// # Errors
/// A sentence that never quotes the file, because the mistake may be in the key's line.
pub fn parse(text: &str) -> Result<PrinterList, String> {
    let file: File = toml::from_str(text).map_err(|error| {
        let line = error.span().map_or(1, |span| {
            let before = text.get(..span.start).unwrap_or_default();
            before.matches('\n').count().saturating_add(1)
        });
        format!("{CONFIG_FILE_NAME}: line {line} is not understood")
    })?;
    if file.printers.len() > MAX_PRINTERS {
        return Err(format!("{CONFIG_FILE_NAME}: too many printers"));
    }
    for (name, printer) in &file.printers {
        if !valid_server_name(name) {
            return Err(format!(
                "{CONFIG_FILE_NAME}: a printer's name has to be lowercase letters, digits and -"
            ));
        }
        printer
            .check()
            .map_err(|why| format!("{CONFIG_FILE_NAME}: {name}: {why}"))?;
    }
    Ok(file.printers)
}

/// The printers in the file `path`; none if there is no such file.
///
/// # Errors
/// A sentence if it cannot be used, or holds a key and others may read it.
pub fn load(path: &Path) -> Result<PrinterList, String> {
    let say = |error: std::io::Error| format!("{CONFIG_FILE_NAME}: {error}");
    let text = match std::fs::read_to_string(path) {
        Ok(text) => Zeroizing::new(text),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(PrinterList::new());
        }
        Err(error) => return Err(say(error)),
    };
    let printers = parse(&text)?;
    let mode = std::fs::metadata(path).map_err(say)?.permissions().mode();
    if mode & 0o077 != 0 && printers.values().any(|printer| printer.key().is_some()) {
        return Err(format!(
            "{CONFIG_FILE_NAME} holds a key and others may read it: chmod 600 it"
        ));
    }
    Ok(printers)
}

#[cfg(test)]
mod tests {
    use trellis_test_support::scratch::ScratchDir;

    use super::*;

    const KEY: &str = "0123456789abcdef";

    fn one(rest: &str) -> Result<PrinterList, String> {
        parse(&format!("[printers.voron-a]\n{rest}\n"))
    }

    #[test]
    fn a_printer_has_an_address_and_careful_limits() -> Result<(), String> {
        let printers = one("address = \"192.168.7.9\"")?;
        let printer = printers.get("voron-a").ok_or("missing")?;
        assert_eq!(printer.address().to_string(), "192.168.7.9:7125");
        assert_eq!(printer.limits, PrinterLimits::default());
        assert_eq!(printer.key(), None);
        let printers = one("address = \"10.0.0.1\"\nport = 80\nlimits.nozzle_max = 300")?;
        let printer = printers.get("voron-a").ok_or("missing")?;
        assert_eq!(
            (printer.limits.nozzle_max, printer.limits.bed_max),
            (300, 100)
        );
        assert_eq!(parse(""), Ok(PrinterList::new()));
        Ok(())
    }

    #[test]
    fn names_the_internet_and_wide_limits_are_refused() {
        for bad in [
            "",
            "address = \"printer.local\"",
            "address = \"8.8.8.8\"",
            "address = \"0.0.0.0\"",
            "address = \"255.255.255.255\"",
            "address = \"2001:4860::1\"",
            "address = \"::ffff:8.8.8.8\"",
            "address = \"10.0.0.1\"\nport = 0",
            "address = \"10.0.0.1\"\nmacro = \"x\"",
            "address = \"10.0.0.1\"\napi_key = \"short\"",
            "address = \"10.0.0.1\"\napi_key = \"0123456789\\r\\nHost: x\"",
            "address = \"10.0.0.1\"\nlimits.nozzle_max = 321",
            "address = \"10.0.0.1\"\nlimits.bed_max = 131",
            "address = \"10.0.0.1\"\nlimits.move_max = 101",
        ] {
            assert!(one(bad).is_err(), "{bad:?}");
        }
        assert!(parse("[printers.\"A B\"]\naddress = \"10.0.0.1\"").is_err());
    }

    /// The example as it is reaches no machine: its addresses are for documentation.
    #[test]
    fn the_example_is_refused_until_the_addresses_are_real() -> Result<(), String> {
        let example = include_str!("../../../../docs/printers.example.toml");
        assert!(parse(example).is_err_and(|e| e.contains("your own network")));
        let real = example.replace("192.0.2.", "10.0.0.");
        assert_eq!(parse(&real)?.len(), 2);
        Ok(())
    }

    #[test]
    fn neither_address_nor_key_is_ever_printed() -> Result<(), String> {
        let text = format!("address = \"10.1.2.3\"\napi_key = \"{KEY}\"");
        let printers = one(&text)?;
        let printer = printers.get("voron-a").ok_or("missing")?;
        let shown = format!("{printers:?} {:?}", printer.key());
        let said = printer.redact(&format!("at 10.1.2.3 with {KEY}"));
        assert_eq!(said, "at [address] with [key]");
        let broken = one(&format!("address = \"10.1.2.3\"\napi_key = {KEY}")).err();
        for text in [shown, broken.unwrap_or_default()] {
            assert_ne!(text, "");
            assert!(!text.contains(KEY) && !text.contains("10.1.2.3"), "{text}");
        }
        Ok(())
    }

    #[test]
    fn a_file_with_a_key_has_to_be_private() -> Result<(), Box<dyn std::error::Error>> {
        let dir = ScratchDir::new("printers")?;
        let path = dir.join(CONFIG_FILE_NAME);
        assert_eq!(load(&path)?, PrinterList::new());
        let set = |mode| std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode));
        std::fs::write(&path, "[printers.a]\naddress = \"10.0.0.1\"\n")?;
        set(0o644)?;
        assert_eq!(load(&path)?.len(), 1);
        let text = format!("[printers.a]\naddress = \"10.0.0.1\"\napi_key = \"{KEY}\"\n");
        std::fs::write(&path, text)?;
        for (mode, fine) in [(0o600, true), (0o640, false), (0o604, false)] {
            set(mode)?;
            assert_eq!(load(&path).is_ok(), fine, "{mode:o}");
        }
        Ok(())
    }
}

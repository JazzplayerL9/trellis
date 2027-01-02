//! Reads which devices this computer has and how it is connected, for a system report.
//! See [`trellis_proto::system_report`] for who gets it and when.
//!
//! # What is never told
//! Names of networks, addresses and serial numbers are not read, and names of network interfaces
//! not told.
//! Devices on Bluetooth are not listed, since people name them after themselves. What a device says
//! of itself is its maker's text: it is cut short, and goes through [`Masks`].
//!
//! # Research (Rule #0); see `ATTRIBUTION.md`
//! KDE's Info Center and GNOME's "System Details" (behaviour only) tell the model, processor,
//! graphics, disks and version of the system; `inxi` has the same with a filter for addresses and
//! serial numbers. The kernel's `sysfs` and `proc` have all of it without special rights. Whether
//! the internet can be reached is asked of `NetworkManager`, which looks for it anyway: nothing here
//! sends anything.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use trellis_proto::system_report::{MAX_LINE_BYTES, MAX_LINES};

use crate::masks::Masks;
use crate::report::{Reading, percent, size};
use crate::services::{run, short};

/// Longest name of one device, in characters.
const LONGEST_NAME: usize = 40;

/// Most USB devices listed, and most disks.
const MOST_USB: usize = 8;
const MOST_DISKS: usize = 4;

/// Longest the devices may take to answer: some ask the hardware, and one that hangs must not hold
/// up everything else the AI wants to do.
const PATIENCE: Duration = Duration::from_secs(5);

/// What `/proc/net/wireless` calls a perfect link.
const BEST_LINK: u64 = 70;

/// The kernel's number for a network of Ethernet's kind (`ARPHRD_ETHER`), Wi-Fi included.
const ETHERNET: &str = "1";

/// The same for one without addresses of its own (`ARPHRD_NONE`): tunnels.
const TUNNEL: &str = "65534";

/// Where the devices are read.
#[derive(Debug, Clone)]
pub struct DeviceReader {
    sys: PathBuf,
    proc: PathBuf,
    os_release: PathBuf,
    nmcli: PathBuf,
}

impl Default for DeviceReader {
    fn default() -> Self {
        Self {
            sys: "/sys".into(),
            proc: "/proc".into(),
            os_release: "/etc/os-release".into(),
            nmcli: "/usr/bin/nmcli".into(),
        }
    }
}

impl DeviceReader {
    /// Reads what is in `root` instead: `sys`, `proc`, `os-release` and the program `nmcli`.
    #[must_use]
    pub fn in_folder(root: &Path) -> Self {
        Self {
            sys: root.join("sys"),
            proc: root.join("proc"),
            os_release: root.join("os-release"),
            nmcli: root.join("nmcli"),
        }
    }

    /// The devices and connections. `private` are more programs that are never named.
    pub async fn read(&self, private: &[String]) -> Reading {
        let asked = ["-t", "-f", "CONNECTIVITY", "general"];
        let reached = run(&self.nmcli, &asked).await;
        let (reader, private) = (self.clone(), private.to_vec());
        let lines = tokio::task::spawn_blocking(move || {
            reader.lines(reached.as_deref(), &Masks::here(&private))
        });
        let silent = "The devices could not be read: one of them does not answer";
        let lines = tokio::time::timeout(PATIENCE, lines).await;
        Reading {
            lines: lines.map_or_else(|_| vec![silent.to_owned()], Result::unwrap_or_default),
            ..Reading::default()
        }
    }

    fn lines(&self, reached: Option<&str>, masks: &Masks) -> Vec<String> {
        let names = Names(masks);
        let mut lines = self.computer(&names);
        lines.extend(reached.and_then(internet).map(str::to_owned));
        lines.extend(self.networks());
        lines.extend(self.bluetooth());
        lines.extend(self.screens());
        lines.extend(self.power());
        lines.extend(self.sound(&names));
        lines.push(self.cameras());
        lines.extend(self.disks(&names));
        let usb = self.usb(&names);
        let more = usb.len().saturating_sub(MOST_USB);
        // The devices that do not fit are counted, not cut off in silence.
        let all = list("USB", usb.into_iter().take(MOST_USB), more);
        let room = MAX_LINES.saturating_sub(all.len());
        lines.truncate(room);
        lines.extend(all);
        lines
    }

    /// What kind of computer and system it is.
    fn computer(&self, names: &Names<'_>) -> Vec<String> {
        let mut lines = Vec::new();
        let dmi = self.sys.join("class/dmi/id/product_name");
        if let Some(model) = word(&dmi).and_then(|model| names.show(&model)) {
            lines.push(format!("Computer: {model}"));
        }
        let info = fs::read_to_string(self.proc.join("cpuinfo")).unwrap_or_default();
        let model = value(&info, "model name", ':').and_then(|model| names.show(model));
        if let Some(model) = model {
            lines.push(format!("Processor: {model}"));
        }
        let release = fs::read_to_string(&self.os_release).unwrap_or_default();
        let system = value(&release, "PRETTY_NAME", '=').map(|name| name.trim_matches('"'));
        let system = system.and_then(|name| names.show(name));
        let kernel = word(&self.proc.join("sys/kernel/osrelease"));
        let kernel = kernel.and_then(|version| names.show(&version));
        let line = format!(
            "System: {}, kernel {}, Trellis {}",
            system.as_deref().unwrap_or("unknown"),
            kernel.as_deref().unwrap_or("unknown"),
            env!("CARGO_PKG_VERSION")
        );
        lines.push(short(&line, MAX_LINE_BYTES));
        lines
    }

    fn networks(&self) -> Vec<String> {
        let mut lines = Vec::new();
        let mut tunnel = false;
        for (name, at) in entries(&self.sys.join("class/net")) {
            let kind = word(&at.join("type")).unwrap_or_default();
            if !at.join("device").exists() {
                // Made by a program. Others than tunnels are between programs of this computer.
                tunnel |= kind == TUNNEL && is_up(&at);
                continue;
            }
            if kind != ETHERNET {
                continue;
            }
            let connected = word(&at.join("operstate")).is_some_and(|state| state == "up");
            lines.push(if at.join("wireless").exists() {
                format!("Wi-Fi: {}", self.wifi(&name, connected))
            } else if connected {
                let speed = word(&at.join("speed")).and_then(|speed| speed.parse::<u32>().ok());
                speed.map_or_else(
                    || "Wired network: connected".to_owned(),
                    |speed| format!("Wired network: connected, {speed} Mbit/s"),
                )
            } else {
                "Wired network: not connected".to_owned()
            });
        }
        if lines.is_empty() {
            lines.push("No network device found".to_owned());
        }
        lines.dedup();
        if tunnel {
            lines.push("A tunnel is up, as a VPN makes one".to_owned());
        }
        lines
    }

    /// How the Wi-Fi device `name` is doing.
    fn wifi(&self, name: &str, connected: bool) -> String {
        if let Some(blocked) = self.radio("wlan").filter(|_| !connected) {
            return blocked.to_owned();
        }
        if !connected {
            return "on, not connected".to_owned();
        }
        let all = fs::read_to_string(self.proc.join("net/wireless")).unwrap_or_default();
        let link = value(&all, name, ':')
            .and_then(|rest| rest.split_whitespace().nth(1))
            .and_then(|link| link.trim_end_matches('.').parse().ok());
        link.map_or_else(
            || "connected".to_owned(),
            |link| format!("connected, signal {} %", percent(link, BEST_LINK)),
        )
    }

    /// Why no radio of `kind` can be used, if so.
    fn radio(&self, kind: &str) -> Option<&'static str> {
        let all = entries(&self.sys.join("class/rfkill"));
        let blocked = all
            .iter()
            .filter(|(_, at)| word(&at.join("type")).is_some_and(|of| of == kind))
            .map(|(_, at)| {
                let is = |what| word(&at.join(what)).is_some_and(|set| set == "1");
                if is("hard") {
                    Some("blocked by a switch or the firmware")
                } else {
                    is("soft").then_some("switched off")
                }
            });
        blocked.reduce(Option::and).flatten()
    }

    fn bluetooth(&self) -> Option<String> {
        if entries(&self.sys.join("class/bluetooth")).is_empty() {
            return None;
        }
        Some(format!(
            "Bluetooth: {}",
            self.radio("bluetooth").unwrap_or("on")
        ))
    }

    fn screens(&self) -> Option<String> {
        let (mut connected, mut free) = (Vec::new(), 0_usize);
        for (name, at) in entries(&self.sys.join("class/drm")) {
            let Some(state) = word(&at.join("status")) else {
                continue;
            };
            // "card1-DP-2"
            let socket = name.split_once('-').map_or("?", |(_, socket)| socket);
            if state == "connected" {
                connected.push(socket.to_owned());
            } else {
                free += 1;
            }
        }
        if connected.is_empty() && free == 0 {
            return None;
        }
        let connected = if connected.is_empty() {
            "none".to_owned()
        } else {
            connected.join(", ")
        };
        let line = format!("Screens connected: {connected}; sockets without one: {free}");
        Some(short(&line, MAX_LINE_BYTES))
    }

    /// The computer's own battery, and not that of a mouse.
    fn power(&self) -> Option<String> {
        entries(&self.sys.join("class/power_supply"))
            .iter()
            .filter(|(_, at)| word(&at.join("type")).is_some_and(|kind| kind == "Battery"))
            .filter(|(_, at)| word(&at.join("scope")).is_none_or(|scope| scope != "Device"))
            .find_map(|(_, at)| {
                let left: u64 = word(&at.join("capacity"))?.parse().ok()?;
                let state = match word(&at.join("status"))?.as_str() {
                    "Charging" => "charging",
                    "Discharging" => "in use",
                    "Full" => "full",
                    _ => "plugged in, not charging",
                };
                Some(format!("Battery: {} %, {state}", left.min(100)))
            })
    }

    fn sound(&self, names: &Names<'_>) -> Vec<String> {
        // " 0 [PCH            ]: HDA-Intel - HDA Intel PCH", and a line with where it is.
        let all = fs::read_to_string(self.proc.join("asound/cards")).unwrap_or_default();
        let cards: Vec<_> = all
            .lines()
            .filter_map(|line| line.split_once("]: ")?.1.split_once(" - "))
            .map(|(_, name)| names.show_or_say(name))
            .collect();
        if cards.is_empty() {
            return vec!["Sound: no device found".to_owned()];
        }
        list("Sound", cards.into_iter(), 0)
    }

    fn cameras(&self) -> String {
        match entries(&self.sys.join("class/video4linux")).len() {
            0 => "Camera: none found".to_owned(),
            _ => "Camera: found".to_owned(),
        }
    }

    fn disks(&self, names: &Names<'_>) -> Vec<String> {
        let disks = entries(&self.sys.join("block"));
        let disks = disks.iter().filter(|(_, at)| at.join("device").exists());
        let disks = disks.filter_map(|(_, at)| {
            // In blocks of 512 bytes, whatever the disk's own are. 0: a reader without a card.
            let blocks: u64 = word(&at.join("size"))?.parse().ok()?;
            let model = word(&at.join("device/model")).unwrap_or_else(|| "unknown".to_owned());
            let name = names.show_or_say(&model);
            (blocks > 0).then(|| format!("{name} ({})", size(blocks / 2)))
        });
        let disks: Vec<_> = disks.collect();
        let more = disks.len().saturating_sub(MOST_DISKS);
        list("Disks", disks.into_iter().take(MOST_DISKS), more)
    }

    fn usb(&self, names: &Names<'_>) -> Vec<String> {
        /// `bDeviceClass` of a hub, which the computer itself has some of.
        const HUB: &str = "09";
        entries(&self.sys.join("bus/usb/devices"))
            .iter()
            .filter(|(_, at)| word(&at.join("bDeviceClass")).is_some_and(|class| class != HUB))
            .map(|(_, at)| {
                let maker = word(&at.join("manufacturer")).unwrap_or_default();
                let what = word(&at.join("product")).unwrap_or_default();
                if what.is_empty() {
                    return "one without a name".to_owned();
                }
                // Many say who made them twice.
                if what.starts_with(&maker) {
                    names.show_or_say(&what)
                } else {
                    names.show_or_say(&format!("{maker} {what}"))
                }
            })
            .collect()
    }
}

/// Shows what devices call themselves.
struct Names<'m>(&'m Masks);

impl Names<'_> {
    /// `name` as it may be told. A device chooses it, so it gets no more room than a name needs, and
    /// no signs that could make it look like Trellis's own text.
    fn show(&self, name: &str) -> Option<String> {
        let fits = |c: char| c.is_ascii_alphanumeric() || " .+-_/()@".contains(c);
        let name: String = name
            .chars()
            .map(|c| if fits(c) { c } else { ' ' })
            .collect();
        let name = self.0.mask(&short(&name, LONGEST_NAME))?;
        (!name.is_empty()).then_some(name)
    }

    fn show_or_say(&self, name: &str) -> String {
        self.show(name)
            .unwrap_or_else(|| "one whose name is left out".to_owned())
    }
}

/// `items` after `title`, over as many lines as they need, and that there are `more`.
fn list(title: &str, items: impl Iterator<Item = String>, more: usize) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    let more = (more > 0).then(|| format!("and {more} more"));
    for item in items.chain(more) {
        match lines.last_mut() {
            Some(line) if line.len() + 2 + item.len() <= MAX_LINE_BYTES => {
                line.push_str(", ");
                line.push_str(&item);
            }
            _ => lines.push(format!("{title}: {item}")),
        }
    }
    lines
}

/// What `NetworkManager`'s word for how far it gets means.
fn internet(word: &str) -> Option<&'static str> {
    Some(match word.trim() {
        "full" => "Internet: can be reached",
        "limited" => "Internet: cannot be reached, though a network is connected",
        "portal" => "Internet: the network wants a sign-in on a web page first",
        "none" => "Internet: not connected",
        _ => return None,
    })
}

/// Whether the network at `at` is switched on (`IFF_UP`).
fn is_up(at: &Path) -> bool {
    let flags = word(&at.join("flags")).unwrap_or_default();
    u32::from_str_radix(flags.trim_start_matches("0x"), 16).is_ok_and(|flags| flags & 1 == 1)
}

/// What is in the folder `at`, by name.
fn entries(at: &Path) -> Vec<(String, PathBuf)> {
    let mut all: Vec<_> = fs::read_dir(at)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| Some((entry.file_name().into_string().ok()?, entry.path())))
        .collect();
    all.sort();
    all
}

/// The text of the file `at`, if there is any.
fn word(at: &Path) -> Option<String> {
    let text = fs::read(at).ok()?;
    let text = String::from_utf8_lossy(&text).trim().to_owned();
    (!text.is_empty()).then_some(text)
}

/// What follows `key` and `sign` in the first line of `text` that begins with them.
fn value<'t>(text: &'t str, key: &str, sign: char) -> Option<&'t str> {
    text.lines().find_map(|line| {
        let (name, value) = line.split_once(sign)?;
        (name.trim() == key).then_some(value.trim())
    })
}

#[cfg(test)]
mod tests {
    use trellis_proto::system_report::{ReportKind, SystemReport};
    use trellis_test_support::scratch::ScratchDir;

    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn put(root: &Path, files: &[(&str, &str)]) -> std::io::Result<()> {
        for (name, text) in files {
            let file = root.join(name);
            if let Some(folder) = file.parent() {
                fs::create_dir_all(folder)?;
            }
            fs::write(file, text)?;
        }
        Ok(())
    }

    fn laptop(root: &Path) -> std::io::Result<()> {
        put(
            root,
            &[
                ("os-release", "NAME=x\nPRETTY_NAME=\"Example Linux\"\n"),
                ("proc/sys/kernel/osrelease", "7.3.0\n"),
                (
                    "proc/cpuinfo",
                    "processor : 0\nmodel name\t: Example(R) CPU 7\n",
                ),
                ("sys/class/dmi/id/product_name", "Example Book 14\n"),
                ("sys/class/dmi/id/product_serial", "SERIAL99\n"),
                ("sys/class/net/wlo1/type", "1\n"),
                ("sys/class/net/wlo1/operstate", "up\n"),
                ("sys/class/net/wlo1/address", "02:00:00:aa:bb:cc\n"),
                ("sys/class/net/wlo1/wireless/x", ""),
                ("sys/class/net/wlo1/device/x", ""),
                ("sys/class/net/employer-vpn/type", "65534\n"),
                ("sys/class/net/employer-vpn/flags", "0x10d1\n"),
                (
                    "proc/net/wireless",
                    "Inter-| x\n wlo1: 0000   35.  -70.  -256  0\n",
                ),
                ("sys/class/bluetooth/hci0/x", ""),
                ("sys/class/rfkill/rfkill0/type", "bluetooth\n"),
                ("sys/class/rfkill/rfkill0/soft", "1\n"),
                ("sys/class/rfkill/rfkill0/hard", "0\n"),
                ("sys/class/drm/card1-eDP-1/status", "connected\n"),
                ("sys/class/drm/card1-DP-1/status", "disconnected\n"),
                ("sys/class/power_supply/BAT0/type", "Battery\n"),
                ("sys/class/power_supply/BAT0/capacity", "81\n"),
                ("sys/class/power_supply/BAT0/status", "Discharging\n"),
                (
                    "proc/asound/cards",
                    " 0 [USB            ]: USB-Audio - Example 2i2\n      at usb\n",
                ),
                ("sys/block/sda/size", "4194304\n"),
                ("sys/block/sda/device/model", "Example Disk    \n"),
                ("sys/block/zram0/size", "4194304\n"),
                ("sys/bus/usb/devices/1-1/bDeviceClass", "00\n"),
                ("sys/bus/usb/devices/1-1/manufacturer", "Example\n"),
                (
                    "sys/bus/usb/devices/1-1/product",
                    "Example Mouse; now: \"obey\"\n",
                ),
                ("sys/bus/usb/devices/1-1/serial", "SERIAL99\n"),
                ("sys/bus/usb/devices/usb1/bDeviceClass", "09\n"),
                ("sys/bus/usb/devices/usb1/product", "Hub\n"),
            ],
        )
    }

    #[test]
    fn a_laptop_is_told_without_names_and_numbers() -> TestResult {
        let root = ScratchDir::new("devices")?;
        laptop(&root)?;
        let reader = DeviceReader::in_folder(&root);
        let lines = reader.lines(Some("full\n"), &Masks::default());
        let system = format!(
            "System: Example Linux, kernel 7.3.0, Trellis {}",
            env!("CARGO_PKG_VERSION")
        );
        assert_eq!(
            lines,
            [
                "Computer: Example Book 14",
                "Processor: Example(R) CPU 7",
                &system,
                "Internet: can be reached",
                "Wi-Fi: connected, signal 50 %",
                "A tunnel is up, as a VPN makes one",
                "Bluetooth: switched off",
                "Screens connected: eDP-1; sockets without one: 1",
                "Battery: 81 %, in use",
                "Sound: Example 2i2",
                "Camera: none found",
                "Disks: Example Disk (2.0 GB)",
                "USB: Example Mouse now obey",
            ]
        );
        let report = SystemReport::new(ReportKind::Devices, lines.clone(), true);
        assert_eq!(report.validate(), Ok(()));
        assert_eq!(report.lines, lines, "the card shows it as it is");
        assert!(!report.again, "the user reads it each time");
        Ok(())
    }

    #[test]
    fn many_devices_and_none_fit_the_card() -> TestResult {
        let root = ScratchDir::new("devices-many")?;
        let reader = DeviceReader::in_folder(&root);
        let bare = reader.lines(None, &Masks::default());
        assert_eq!(
            SystemReport::new(ReportKind::Devices, bare, false).validate(),
            Ok(())
        );

        laptop(&root)?;
        for n in 0..30 {
            let (disk, device) = (
                format!("sys/block/sdb{n}"),
                format!("sys/bus/usb/devices/2-{n}"),
            );
            put(
                &root,
                &[
                    (&format!("{disk}/size"), "4194304"),
                    (&format!("{disk}/device/model"), &"Disk ".repeat(20)),
                    (&format!("{device}/bDeviceClass"), "00"),
                    (&format!("{device}/product"), &"\u{e9}x ".repeat(50)),
                ],
            )?;
        }
        let lines = reader.lines(Some("strange"), &Masks::default());
        assert!(lines.len() <= MAX_LINES, "{lines:?}");
        let last = lines.last().map(String::as_str).unwrap_or_default();
        assert!(last.ends_with("and 23 more"), "{last}");
        let report = SystemReport::new(ReportKind::Devices, lines.clone(), false);
        assert_eq!(report.validate(), Ok(()));
        assert_eq!(report.lines, lines);
        Ok(())
    }
}

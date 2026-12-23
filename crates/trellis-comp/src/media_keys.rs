//! Volume, microphone, brightness and media-player keys.
//!
//! Laptop function keys arrive as ordinary `evdev` key codes (`linux/input-event-codes.h`:
//! `KEY_MUTE` 113, `KEY_VOLUMEDOWN` 114, `KEY_VOLUMEUP` 115, `KEY_NEXTSONG` 163,
//! `KEY_PLAYPAUSE` 164, `KEY_PREVIOUSSONG` 165, `KEY_STOPCD` 166, `KEY_PAUSECD` 201,
//! `KEY_PLAYCD` 207, `KEY_BRIGHTNESSDOWN` 224, `KEY_BRIGHTNESSUP` 225, `KEY_MICMUTE` 248).
//! The compositor handles them itself, before any chord or client, and swallows both press and
//! release, so an app never acts on the same key a second time. They work on the lock screen
//! too, like sway's `bindsym --locked` bindings for the same keys.
//!
//! Each key runs one small, standard tool, the same ones sway's and Hyprland's example configs
//! use:
//! * `wpctl` (`WirePlumber`) for the default sink and source: 5% steps, capped at 100%;
//! * `brightnessctl`, which goes through `systemd-logind`'s `SetBrightness` when the user
//!   cannot write the backlight directly, and keeps at least 1% (`--min-value=1%`, attached,
//!   because the value is optional) so the panel never goes dark;
//! * `playerctl` (MPRIS) for the active media player.

/// A key the compositor handles itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaKey {
    /// Raise the output volume.
    VolumeUp,
    /// Lower the output volume.
    VolumeDown,
    /// Mute or unmute the output.
    Mute,
    /// Mute or unmute the microphone.
    MicMute,
    /// Brighten the screen.
    BrightnessUp,
    /// Dim the screen.
    BrightnessDown,
    /// Play or pause the active player.
    PlayPause,
    /// Next track.
    Next,
    /// Previous track.
    Previous,
    /// Stop playback.
    Stop,
}

impl MediaKey {
    /// The key for an `evdev` key code, if it is one of these.
    #[must_use]
    pub const fn from_evdev(code: u32) -> Option<Self> {
        Some(match code {
            113 => Self::Mute,
            114 => Self::VolumeDown,
            115 => Self::VolumeUp,
            163 => Self::Next,
            164 | 201 | 207 => Self::PlayPause,
            165 => Self::Previous,
            166 => Self::Stop,
            224 => Self::BrightnessDown,
            225 => Self::BrightnessUp,
            248 => Self::MicMute,
            _ => return None,
        })
    }

    /// A command to run alongside [`Self::command`]: changing the volume also unmutes the
    /// output, as GNOME and KDE do. Otherwise a sink muted by accident (say, across a lid
    /// close) makes the volume keys look dead: the level changes and nothing is heard.
    #[must_use]
    pub const fn also(self) -> Option<&'static [&'static str]> {
        match self {
            Self::VolumeUp | Self::VolumeDown => {
                Some(&["wpctl", "set-mute", "@DEFAULT_AUDIO_SINK@", "0"])
            }
            _ => None,
        }
    }

    /// The command this key runs, program first.
    #[must_use]
    pub const fn command(self) -> &'static [&'static str] {
        match self {
            Self::VolumeUp => &[
                "wpctl",
                "set-volume",
                "-l",
                "1.0",
                "@DEFAULT_AUDIO_SINK@",
                "5%+",
            ],
            Self::VolumeDown => &["wpctl", "set-volume", "@DEFAULT_AUDIO_SINK@", "5%-"],
            Self::Mute => &["wpctl", "set-mute", "@DEFAULT_AUDIO_SINK@", "toggle"],
            Self::MicMute => &["wpctl", "set-mute", "@DEFAULT_AUDIO_SOURCE@", "toggle"],
            Self::BrightnessUp => &["brightnessctl", "-q", "set", "5%+"],
            Self::BrightnessDown => &["brightnessctl", "-q", "--min-value=1%", "set", "5%-"],
            Self::PlayPause => &["playerctl", "play-pause"],
            Self::Next => &["playerctl", "next"],
            Self::Previous => &["playerctl", "previous"],
            Self::Stop => &["playerctl", "stop"],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn laptop_function_keys_map_to_their_tools() {
        let cases = [
            (113, MediaKey::Mute, "wpctl"),
            (114, MediaKey::VolumeDown, "wpctl"),
            (115, MediaKey::VolumeUp, "wpctl"),
            (248, MediaKey::MicMute, "wpctl"),
            (224, MediaKey::BrightnessDown, "brightnessctl"),
            (225, MediaKey::BrightnessUp, "brightnessctl"),
            (164, MediaKey::PlayPause, "playerctl"),
            (201, MediaKey::PlayPause, "playerctl"),
            (207, MediaKey::PlayPause, "playerctl"),
            (163, MediaKey::Next, "playerctl"),
            (165, MediaKey::Previous, "playerctl"),
            (166, MediaKey::Stop, "playerctl"),
        ];
        for (code, key, program) in cases {
            assert_eq!(MediaKey::from_evdev(code), Some(key), "code {code}");
            assert_eq!(key.command().first(), Some(&program), "{key:?}");
        }
        // Letters, digits and modifiers stay with the chords and clients.
        for code in [1, 2, 16, 28, 29, 42, 56, 57, 125] {
            assert_eq!(MediaKey::from_evdev(code), None, "code {code}");
        }
    }

    #[test]
    fn changing_the_volume_unmutes_and_nothing_else_does() {
        let unmute: &[&str] = &["wpctl", "set-mute", "@DEFAULT_AUDIO_SINK@", "0"];
        assert_eq!(MediaKey::VolumeUp.also(), Some(unmute));
        assert_eq!(MediaKey::VolumeDown.also(), Some(unmute));
        for key in [
            MediaKey::Mute,
            MediaKey::MicMute,
            MediaKey::BrightnessUp,
            MediaKey::PlayPause,
        ] {
            assert_eq!(key.also(), None, "{key:?}");
        }
    }

    #[test]
    fn volume_is_capped_and_brightness_never_reaches_black() {
        assert!(
            MediaKey::VolumeUp
                .command()
                .windows(2)
                .any(|w| w == ["-l", "1.0"])
        );
        // `--min-value` takes an optional argument, so it must be attached: with a space
        // (`-n 1%`), brightnessctl reads `1%` as the command and changes nothing.
        assert_eq!(
            MediaKey::BrightnessDown.command(),
            ["brightnessctl", "-q", "--min-value=1%", "set", "5%-"]
        );
        assert_eq!(MediaKey::Mute.command().last(), Some(&"toggle"));
        assert_eq!(
            MediaKey::MicMute.command().get(2),
            Some(&"@DEFAULT_AUDIO_SOURCE@")
        );
    }
}

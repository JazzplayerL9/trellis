//! Windows that no picture of the screen shows, and whose titles the AI does not get.
//!
//! Password managers are always among them: no setting takes them off the list, so that neither a
//! mistake nor a text that talks the AI into changing settings can. `[privacy] private_windows` in
//! `trellis.toml` adds others.
//!
//! What this is not: a browser shows passwords in windows of its own, and a password manager that
//! lives in it as an extension is part of them.
//!
//! # Research (Rule #0); see `ATTRIBUTION.md`
//! Windows (`WDA_EXCLUDEFROMCAPTURE`) and macOS (`NSWindowSharingNone`) let a program hide its
//! windows, which `KeePassXC` and others do there by default. Wayland has no such request. `KWin`
//! (`excludeFromCapture`) and Hyprland (`no_screen_share`) have a window rule instead, which the
//! user has to know about; here the known programs need none.

/// The `app_id`s of password managers and of programs that ask for passwords, in lower case. For
/// an X11 window it is the class.
const PASSWORD_PROGRAMS: [&str; 34] = [
    "1password",
    "bitwarden",
    "com.1password.1password",
    "com.belmoussaoui.authenticator",
    "com.bitwarden.desktop",
    "com.dashlane.dashlane",
    "com.github.bilelmoussaoui.authenticator",
    "com.nordpass.nordpass",
    "dashlane",
    "enpass",
    "gcr-prompter",
    "io.ente.auth",
    "io.enpass.enpass",
    "keepass",
    "keepass2",
    "keepassx",
    "keepassxc",
    "keeperpassword",
    "kwalletd5",
    "kwalletd6",
    "kwalletmanager5",
    "lastpass",
    "me.proton.pass",
    "nordpass",
    "org.gnome.seahorse.application",
    "org.gnome.world.secrets",
    "org.kde.kwalletmanager",
    "org.kde.kwalletmanager5",
    "org.kde.ksshaskpass",
    "org.keepassxc.keepassxc",
    "pinentry",
    "proton-pass",
    "qtpass",
    "seahorse",
];

/// Whether the windows of the program `app_id` are private. `more` is
/// [`PrivacyConfig::private_windows`](crate::config::PrivacyConfig::private_windows).
#[must_use]
pub fn is_private(app_id: &str, more: &[String]) -> bool {
    let app_id = app_id.trim();
    let app_id = app_id.strip_suffix(".desktop").unwrap_or(app_id);
    let is = |known: &str| known.eq_ignore_ascii_case(app_id);
    // pinentry-qt, pinentry-gnome3, ...
    let pinentry = app_id.to_ascii_lowercase().contains("pinentry");
    pinentry || PASSWORD_PROGRAMS.into_iter().any(is) || more.iter().any(|id| is(id))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn password_managers_are_private_whatever_is_configured() {
        for app_id in [
            "org.keepassxc.KeePassXC",
            "KeePassXC",
            "org.keepassxc.KeePassXC.desktop",
            "1Password",
            "Bitwarden",
            "org.gnupg.pinentry-qt",
        ] {
            assert!(is_private(app_id, &[]), "{app_id}");
        }
        for app_id in ["", "foot", "brave-browser", "keepassxc-notes"] {
            assert!(!is_private(app_id, &[]), "{app_id}");
        }
        let more = ["org.gnucash.GnuCash".to_owned()];
        assert!(is_private("org.gnucash.gnucash", &more));
        assert!(is_private("keepassxc", &more));
    }
}

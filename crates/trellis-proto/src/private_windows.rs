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

/// Starts of the process names of such programs and their helpers, in lower case.
const PASSWORD_PROCESSES: [&str; 26] = [
    "1password",
    "authenticator",
    "bitwarden",
    "dashlane",
    "enpass",
    "ente_auth",
    "gcr-",
    "gnome-keyring",
    "gopass-",
    "gpg-agent",
    "keepass",
    "keeper",
    "ksecret",
    "ksshaskpass",
    "kwallet",
    "lastpass",
    "nordpass",
    "oo7-",
    "pass",
    "proton pass",
    "proton-pass",
    "qtpass",
    "rbw-",
    "seahorse",
    "secret",
    "ssh-",
];

/// Process names of such programs for the terminal, too short to go by how they start.
const PASSWORD_COMMANDS: [&str; 7] = ["bw", "gopass", "gpg", "gpg2", "lpass", "op", "rbw"];

/// Most characters the kernel keeps of a process's name (`TASK_COMM_LEN`, without its end).
const MAX_PROCESS_NAME: usize = 15;

/// Whether the process called `name` belongs to a private program.
///
/// A process is not called as its windows are: the kernel has the file's name, cut to 15
/// characters, and helpers have names of their own. So this goes by how a name starts, and by the
/// last part of an `app_id` in `more` (`org.gnucash.GnuCash` runs as `gnucash`). It hides a few
/// others, too, which does less harm than naming one too many.
#[must_use]
pub fn is_private_process(name: &str, more: &[String]) -> bool {
    let name = name.trim().trim_start_matches('.').to_ascii_lowercase();
    let starts = |known: &str| {
        let known: String = known.to_ascii_lowercase();
        let known: String = known.chars().take(MAX_PROCESS_NAME).collect();
        !known.is_empty() && name.starts_with(&known)
    };
    let of_more = |id: &String| {
        let id = id.trim();
        let id = id.strip_suffix(".desktop").unwrap_or(id);
        starts(id) || id.rsplit('.').next().is_some_and(starts)
    };
    name.contains("pinentry")
        || PASSWORD_COMMANDS.contains(&name.as_str())
        || PASSWORD_PROCESSES.into_iter().any(starts)
        || more.iter().any(of_more)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn processes_of_private_programs_are_known_by_their_short_names() {
        let more = [
            "org.gnucash.GnuCash".to_owned(),
            "my-very-long-diary-app".to_owned(),
        ];
        for name in [
            "keepassxc",
            "keepassxc-proxy",
            "keepassxc-cli",
            "KeePassXC",
            ".keepassxc-wrap",
            "secrets",
            "ksshaskpass",
            "authenticator",
            "gnome-keyring-d",
            "bitwarden-deskt",
            "1Password-Brows",
            "kwalletd6",
            "pinentry-qt",
            "gcr-prompter",
            "ssh-agent",
            "op",
            "gpg",
            "rbw-agent",
            "Proton Pass",
            "gopass-jsonapi",
            "oo7-daemon",
            "gnucash",
            "my-very-long-di",
        ] {
            assert!(is_private_process(name, &more), "{name}");
        }
        for name in ["firefox", "opera", "bwrap", "foot", "sshd", "gnuplot", ""] {
            assert!(!is_private_process(name, &more), "{name}");
        }
        assert!(!is_private_process(
            "firefox",
            &[String::new(), "org.x.".to_owned()]
        ));
    }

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

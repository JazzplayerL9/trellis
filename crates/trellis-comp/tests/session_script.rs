//! `systemd/trellis-session` with stand-ins for every program it starts: what the session's
//! programs find in their environment, and that nothing of the desktop before is left running.

use std::error::Error;
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::process::Command;

type TestResult = Result<(), Box<dyn Error>>;

struct Fake(PathBuf);

impl Drop for Fake {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

impl Fake {
    fn new(label: &str, kde_plugin: bool) -> Result<Self, Box<dyn Error>> {
        let name = format!("trellis-session-{label}-{}", std::process::id());
        let fake = Self(std::env::temp_dir().join(name));
        let (bin, themes) = (fake.0.join("bin"), fake.0.join("qt/platformthemes"));
        std::fs::create_dir_all(&bin)?;
        std::fs::create_dir_all(&themes)?;
        std::fs::create_dir_all(fake.0.join("config/kdedefaults"))?;
        if kde_plugin {
            std::fs::write(themes.join("KDEPlasmaPlatformTheme6.so"), "")?;
        }
        for (program, body) in [
            ("systemctl", "echo \"systemctl $*\" >> \"$LOG\""),
            ("dbus-update-activation-environment", ":"),
            ("trellis-comp", "echo comp >> \"$LOG\"; env > \"$LOG.env\""),
        ] {
            let path = bin.join(program);
            std::fs::write(&path, format!("#!/bin/sh\n{body}\n"))?;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755))?;
        }
        Ok(fake)
    }

    /// Runs the session; returns the calls in order and the compositor's environment.
    fn run(&self, set: &[(&str, &str)]) -> Result<(String, String), Box<dyn Error>> {
        let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../systemd/trellis-session");
        // Without the wallet's start program, which is not a stand-in.
        let text = std::fs::read_to_string(script)?.replace("/usr/lib/pam_kwallet_init", "/none");
        let copy = self.0.join("trellis-session");
        std::fs::write(&copy, text)?;
        let log = self.0.join("log");
        let path = format!("{}:/usr/bin:/bin", self.0.join("bin").display());
        let status = Command::new("sh")
            .arg(&copy)
            .env_clear()
            .env("PATH", path)
            .env("HOME", &self.0)
            .env("XDG_CONFIG_HOME", self.0.join("config"))
            .env("XDG_RUNTIME_DIR", &self.0)
            .env("TRELLIS_QT_PLUGINS", self.0.join("qt"))
            .env("LOG", &log)
            .envs(set.iter().copied())
            .status()?;
        assert!(status.success(), "{status}");
        let env = std::fs::read_to_string(self.0.join("log.env"))?;
        Ok((std::fs::read_to_string(log)?, env))
    }
}

#[test]
fn qt_programs_follow_the_look_chosen_in_kde() -> TestResult {
    let fake = Fake::new("kde", true)?;
    let (calls, env) = fake.run(&[])?;
    assert!(env.contains("QT_QPA_PLATFORMTHEME=kde\n"), "{env}");
    let dirs = format!(
        "XDG_CONFIG_DIRS={}/config/kdedefaults:/etc/xdg\n",
        fake.0.display()
    );
    assert!(env.contains(&dirs), "{env}");
    let imported = |l: &str| l.contains("import-environment") && l.contains("QT_QPA_PLATFORMTHEME");
    assert!(calls.lines().any(imported), "{calls}");
    Ok(())
}

#[test]
fn a_theme_the_user_set_stays() -> TestResult {
    let (_, env) = Fake::new("own", true)?.run(&[("QT_QPA_PLATFORMTHEME", "qt6ct")])?;
    assert!(env.contains("QT_QPA_PLATFORMTHEME=qt6ct\n"), "{env}");
    assert!(!env.contains("kdedefaults"), "{env}");
    Ok(())
}

#[test]
fn without_kdes_plugin_nothing_is_promised() -> TestResult {
    let (calls, env) = Fake::new("none", false)?.run(&[])?;
    assert!(!env.contains("QT_QPA_PLATFORMTHEME"), "{env}");
    assert!(!calls.contains("QT_QPA_PLATFORMTHEME"), "{calls}");
    Ok(())
}

/// The portal is a service of the user, not of the session: it is stopped before the first
/// program can ask it, and again for the desktop that comes next.
#[test]
fn the_portal_of_another_desktop_does_not_stay() -> TestResult {
    let (calls, _) = Fake::new("portal", true)?.run(&[])?;
    // Only the calls that matter here, by one word each.
    let order: Vec<&str> = calls
        .lines()
        .filter_map(|line| match line {
            "comp" => Some("compositor"),
            l if l.contains("import-environment") => Some("import"),
            l if l.contains("stop xdg-desktop-portal.service") => Some("stop"),
            _ => None,
        })
        .collect();
    assert_eq!(order, ["import", "stop", "compositor", "stop"], "{calls}");
    Ok(())
}

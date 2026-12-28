//! End-to-end autostart: real desktop files in a private temp dir, planned and run through a
//! whole login (start, reload, user quit, crash loop) with a fake spawner. Nothing is spawned
//! and neither systemd nor the live session is touched.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::io;
use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use trellis_comp::autostart::{
    AppRunner, AutostartManager, EntryStatus, PlanInputs, PlannedApp, ReloadDecision,
    plan_autostart, session_env,
};
use trellis_proto::config::AutostartEntry;
use trellis_proto::session_config::SessionConfig;

#[derive(Default)]
struct FakeSpawner {
    started: Vec<(String, Vec<String>, BTreeMap<String, String>)>,
    exited: Vec<u32>,
}

impl FakeSpawner {
    fn kill(&mut self, argv0: &str) {
        if let Some(idx) = self
            .started
            .iter()
            .rposition(|(_, argv, _)| argv.first().map(String::as_str) == Some(argv0))
            .and_then(|i| u32::try_from(i).ok())
        {
            self.exited.push(idx + 1000);
        }
    }
    fn count(&self, argv0: &str) -> usize {
        self.started
            .iter()
            .filter(|(_, argv, _)| argv.first().map(String::as_str) == Some(argv0))
            .count()
    }
}

impl AppRunner for FakeSpawner {
    fn start(
        &mut self,
        unit: &str,
        argv: &[String],
        env: &BTreeMap<String, String>,
    ) -> io::Result<u32> {
        let pid = u32::try_from(self.started.len()).map_err(io::Error::other)? + 1000;
        self.started
            .push((unit.to_owned(), argv.to_vec(), env.clone()));
        Ok(pid)
    }
    fn scope_active(&mut self, _unit: &str) -> bool {
        false
    }
    fn reap(&mut self) -> Vec<u32> {
        std::mem::take(&mut self.exited)
    }
    fn stop(&mut self, _units: &[String]) {}
    fn random(&mut self) -> u64 {
        u64::try_from(self.started.len()).unwrap_or(0) + 0xabc0
    }
}

struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn fixtures() -> io::Result<Scratch> {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let root = std::env::temp_dir().join(format!(
        "trellis-autostart-e2e-{}-{nanos}",
        std::process::id()
    ));
    let files = [
        (
            "user/proton.vpn.app.gtk.desktop",
            "[Desktop Entry]\nType=Application\nExec=protonvpn-app\n",
        ),
        (
            "user/org.keepassxc.KeePassXC.desktop",
            "[Desktop Entry]\nType=Application\nExec=keepassxc\nTryExec=keepassxc\nX-GNOME-Autostart-enabled=true\n",
        ),
        (
            "user/baloo_file.desktop",
            "[Desktop Entry]\nType=Application\nExec=/usr/lib/kf6/baloo_file\n",
        ),
        (
            "system/baloo_file.desktop",
            "[Desktop Entry]\nType=Application\nExec=/usr/lib/kf6/baloo_file\nOnlyShowIn=KDE;\n",
        ),
        (
            "system/org.kde.plasmashell.desktop",
            "[Desktop Entry]\nExec=/usr/bin/plasmashell\nOnlyShowIn=KDE;\n",
        ),
    ];
    for (rel, body) in files {
        let path = root.join(rel);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(path, body)?;
    }
    Ok(Scratch(root))
}

/// Plans the fixtures: the user overrides and skips `baloo_file`, plasmashell is KDE-only.
fn planned_apps() -> Result<Vec<PlannedApp>, Box<dyn std::error::Error>> {
    let scratch = fixtures()?;
    let dirs = [scratch.0.join("user"), scratch.0.join("system")];
    let session = SessionConfig {
        autostart_skip: vec!["baloo_file".to_owned()],
        ..SessionConfig::default()
    };
    let entries = [AutostartEntry {
        name: "scratch-term".to_owned(),
        command: "foot".to_owned(),
        args: vec!["--app-id".to_owned(), "scratch".to_owned()],
    }];
    let desktops = vec!["Trellis".to_owned()];
    let installed = |p: &str| {
        [
            "/usr/lib/polkit-kde-authentication-agent-1",
            "protonvpn-app",
            "keepassxc",
            "foot",
            "/usr/lib/kf6/baloo_file",
            "/usr/bin/plasmashell",
        ]
        .contains(&p)
    };
    let plan = plan_autostart(&PlanInputs {
        dirs: &dirs,
        desktops: &desktops,
        session: &session,
        config_entries: &entries,
        is_installed: &installed,
    });
    let keys: Vec<&str> = plan.apps.iter().map(|a| a.key.as_str()).collect();
    assert_eq!(
        keys,
        [
            "polkit-agent",
            "xdg:org.keepassxc.KeePassXC",
            "xdg:proton.vpn.app.gtk",
            "config:scratch-term"
        ]
    );
    let skipped: BTreeSet<&str> = plan.skipped.iter().map(|s| s.id.as_str()).collect();
    assert_eq!(
        skipped,
        BTreeSet::from(["baloo_file", "org.kde.plasmashell"])
    );

    Ok(plan.apps)
}

#[test]
fn a_login_with_reloads_restarts_only_what_the_compositor_took_down()
-> Result<(), Box<dyn std::error::Error>> {
    let env = session_env(
        [(OsString::from("HOME"), OsString::from("/home/test"))],
        "wayland-test-9",
        None,
    );
    let mut spawner = FakeSpawner::default();
    let mut mgr = AutostartManager::new(planned_apps()?, env.clone(), None);
    let t0 = Instant::now();

    // Login: everything starts once, in scopes, with the session environment.
    let _ = mgr.on_compositor_ready(&mut spawner, t0);
    assert_eq!(spawner.started.len(), 4);
    for (unit, _, env) in &spawner.started {
        assert!(
            unit.starts_with("app-trellis-")
                && unit.rsplit_once('.').is_some_and(|(_, ext)| ext == "scope"),
            "{unit}"
        );
        assert_eq!(
            env.get("WAYLAND_DISPLAY").map(String::as_str),
            Some("wayland-test-9")
        );
        assert_eq!(
            env.get("XDG_CURRENT_DESKTOP").map(String::as_str),
            Some("Trellis")
        );
        assert_eq!(
            env.get("DESKTOP_SESSION").map(String::as_str),
            Some("trellis")
        );
    }
    assert_eq!(
        spawner.started.first().map(|(u, _, _)| u.as_str()),
        Some(r"app-trellis-polkit\x2dkde\x2dauthentication\x2dagent\x2d1-000000000000abc0.scope")
    );

    // The user closes the scratch terminal; nothing restarts it.
    spawner.kill("foot");
    mgr.poll(&mut spawner, t0 + Duration::from_secs(120));
    assert_eq!(mgr.status("config:scratch-term"), Some(EntryStatus::Exited));

    // trellis-reload: the GTK app dies with the compositor, KeePassXC (Qt6) reconnects.
    let t1 = t0 + Duration::from_secs(300);
    mgr.on_compositor_exit(&mut spawner, t1, Duration::ZERO);
    spawner.kill("protonvpn-app");
    mgr.set_env(session_env(
        env.iter()
            .map(|(k, v)| (OsString::from(k), OsString::from(v))),
        "wayland-test-9",
        Some(":1"),
    ));
    let decisions = mgr.on_compositor_ready(&mut spawner, t1 + Duration::from_secs(1));
    let decision = |key: &str| decisions.iter().find(|(k, _)| k == key).map(|(_, d)| *d);
    assert_eq!(
        decision("xdg:proton.vpn.app.gtk"),
        Some(ReloadDecision::Restart)
    );
    assert_eq!(
        decision("xdg:org.keepassxc.KeePassXC"),
        Some(ReloadDecision::KeepRunning)
    );
    assert_eq!(
        decision("config:scratch-term"),
        Some(ReloadDecision::StayStopped)
    );
    assert_eq!(spawner.count("protonvpn-app"), 2);
    assert_eq!(spawner.count("keepassxc"), 1);
    assert_eq!(spawner.count("foot"), 1);
    let restarted_env = spawner
        .started
        .last()
        .map(|(_, _, e)| e.clone())
        .unwrap_or_default();
    assert_eq!(
        restarted_env.get("DISPLAY").map(String::as_str),
        Some(":1"),
        "the new compositor's XWayland display reaches restarted apps"
    );

    // Three more reloads that each kill the freshly restarted app within a minute: the first
    // two restart it, the third (third quick exit in a row) gives up.
    let mut now = t1;
    for _ in 0..3 {
        now += Duration::from_secs(5);
        mgr.on_compositor_exit(&mut spawner, now, Duration::ZERO);
        spawner.kill("protonvpn-app");
        let _ = mgr.on_compositor_ready(&mut spawner, now);
    }
    assert_eq!(
        mgr.status("xdg:proton.vpn.app.gtk"),
        Some(EntryStatus::GaveUp)
    );
    assert_eq!(spawner.count("protonvpn-app"), 4);
    Ok(())
}

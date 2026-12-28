//! Reload-rule tests with a fake runner (nothing is ever spawned).

use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, Instant};

use super::*;
use crate::autostart::desktop::{AppSource, PlannedApp};

/// Records every start; tests decide which PIDs exit and which scopes stay active.
#[derive(Debug, Default)]
struct FakeRunner {
    started: Vec<(String, Vec<String>, BTreeMap<String, String>)>,
    exited: Vec<u32>,
    active_scopes: BTreeSet<String>,
    fail: BTreeSet<String>,
    stopped: Vec<String>,
}

impl FakeRunner {
    fn pid_of(&self, argv0: &str) -> Option<u32> {
        self.started
            .iter()
            .rposition(|(_, argv, _)| argv.first().map(String::as_str) == Some(argv0))
            .and_then(|i| u32::try_from(i).ok())
            .map(|i| i + 100)
    }
    fn kill(&mut self, argv0: &str) {
        if let Some(pid) = self.pid_of(argv0) {
            self.exited.push(pid);
        }
    }
    fn starts_of(&self, argv0: &str) -> usize {
        self.started
            .iter()
            .filter(|(_, argv, _)| argv.first().map(String::as_str) == Some(argv0))
            .count()
    }
}

impl AppRunner for FakeRunner {
    fn start(
        &mut self,
        unit: &str,
        argv: &[String],
        env: &BTreeMap<String, String>,
    ) -> io::Result<u32> {
        if argv.first().is_some_and(|a| self.fail.contains(a)) {
            return Err(io::Error::from(io::ErrorKind::NotFound));
        }
        let pid = u32::try_from(self.started.len()).map_err(io::Error::other)? + 100;
        self.started
            .push((unit.to_owned(), argv.to_vec(), env.clone()));
        Ok(pid)
    }
    fn scope_active(&mut self, unit: &str) -> bool {
        self.active_scopes.contains(unit)
    }
    fn reap(&mut self) -> Vec<u32> {
        std::mem::take(&mut self.exited)
    }
    fn stop(&mut self, units: &[String]) {
        self.stopped.extend_from_slice(units);
    }
    fn random(&mut self) -> u64 {
        u64::try_from(self.started.len()).unwrap_or(0)
    }
}

fn app(key: &str, argv0: &str, source: AppSource) -> PlannedApp {
    PlannedApp {
        key: key.to_owned(),
        app_id: key.split(':').next_back().unwrap_or(key).to_owned(),
        source,
        argv: vec![argv0.to_owned()],
    }
}

fn laptop_apps() -> Vec<PlannedApp> {
    vec![
        app("polkit-agent", "agent", AppSource::PolkitAgent),
        app("xdg:keepassxc", "keepassxc", AppSource::Config),
        app("xdg:protonvpn", "protonvpn-app", AppSource::Config),
        app("xdg:insync", "insync", AppSource::Config),
    ]
}

#[test]
fn reload_decision_table() {
    use EntryStatus::{Exited, FailedToStart, GaveUp, Running};
    use ReloadDecision::{GiveUp as G, KeepRunning as K, Restart as R, StayStopped as S};
    // (status, alive, was_running, essential, quick_exits) -> decision
    let table = [
        (Running, true, true, false, 0, K),
        (Running, true, false, false, 5, K),
        (Exited, false, true, false, 0, R),
        (Exited, false, true, false, CRASH_LOOP_LIMIT - 1, R),
        (Exited, false, true, false, CRASH_LOOP_LIMIT, G),
        (Exited, false, false, false, 0, S),
        (Exited, false, false, true, 0, R),
        (Exited, false, true, false, u32::MAX, G),
        (Exited, false, false, true, CRASH_LOOP_LIMIT, R),
        (FailedToStart, false, false, false, 1, S),
        (FailedToStart, false, false, true, 1, R),
        (GaveUp, false, true, true, 0, S),
        (GaveUp, true, true, true, 0, S),
    ];
    for (status, alive, was, essential, quick, want) in table {
        assert_eq!(
            reload_decision(status, alive, was, essential, quick),
            want,
            "{status:?} alive={alive} was_running={was} essential={essential} quick={quick}"
        );
    }
}

#[test]
fn login_starts_everything_once_and_quits_are_never_restarted_mid_session() {
    let mut runner = FakeRunner::default();
    let env = BTreeMap::from([("WAYLAND_DISPLAY".to_owned(), "wayland-x".to_owned())]);
    let mut mgr = AutostartManager::new(laptop_apps(), env, None);
    let t0 = Instant::now();
    let decisions = mgr.on_compositor_ready(&mut runner, t0);
    assert_eq!(decisions.len(), 4);
    assert!(decisions.iter().all(|(_, d)| *d == ReloadDecision::Restart));
    assert_eq!(runner.started.len(), 4);
    let first = runner.started.first();
    assert_eq!(
        first.map(|(unit, _, _)| unit.as_str()),
        Some("app-trellis-polkit\\x2dagent-0000000000000000.scope")
    );
    assert_eq!(
        first.and_then(|(_, _, env)| env.get("WAYLAND_DISPLAY").cloned()),
        Some("wayland-x".to_owned())
    );
    assert_eq!(mgr.status("xdg:insync"), Some(EntryStatus::Running));

    runner.kill("insync");
    mgr.poll(&mut runner, t0 + Duration::from_secs(300));
    assert_eq!(mgr.status("xdg:insync"), Some(EntryStatus::Exited));
    mgr.poll(&mut runner, t0 + Duration::from_secs(301));
    assert_eq!(
        runner.starts_of("insync"),
        1,
        "a quit app is not restarted by polling"
    );
}

#[test]
fn reload_restarts_only_what_died_with_the_compositor() {
    let mut runner = FakeRunner::default();
    let mut mgr = AutostartManager::new(laptop_apps(), BTreeMap::new(), None);
    let t0 = Instant::now();
    let _ = mgr.on_compositor_ready(&mut runner, t0);
    // The user quit insync long before the reload.
    runner.kill("insync");
    mgr.poll(&mut runner, t0 + Duration::from_secs(100));
    let t1 = t0 + Duration::from_secs(600);
    mgr.on_compositor_exit(&mut runner, t1, Duration::ZERO);
    // The GTK app loses its Wayland connection; the Qt6 one reconnects and stays.
    runner.kill("protonvpn-app");
    let decisions = mgr.on_compositor_ready(&mut runner, t1 + Duration::from_secs(2));
    let get = |key: &str| decisions.iter().find(|(k, _)| k == key).map(|(_, d)| *d);
    assert_eq!(get("xdg:protonvpn"), Some(ReloadDecision::Restart));
    assert_eq!(get("xdg:keepassxc"), Some(ReloadDecision::KeepRunning));
    assert_eq!(get("xdg:insync"), Some(ReloadDecision::StayStopped));
    assert_eq!(get("polkit-agent"), Some(ReloadDecision::KeepRunning));
    assert_eq!(runner.starts_of("protonvpn-app"), 2);
    assert_eq!(runner.starts_of("keepassxc"), 1);
    assert_eq!(runner.starts_of("insync"), 1);
    assert_eq!(mgr.starts("xdg:protonvpn"), 2);
    // Each restart gets a fresh scope name.
    let units: Vec<&str> = runner
        .started
        .iter()
        .filter(|(_, a, _)| a.first().map(String::as_str) == Some("protonvpn-app"))
        .map(|(u, _, _)| u.as_str())
        .collect();
    assert_eq!(units.len(), 2);
    assert_ne!(units.first(), units.get(1));
    assert_eq!(mgr.unit("xdg:protonvpn"), units.get(1).copied());
}

#[test]
fn the_polkit_agent_is_always_restarted_with_a_growing_bounded_pause() {
    let mut runner = FakeRunner::default();
    let mut mgr = AutostartManager::new(laptop_apps(), BTreeMap::new(), None);
    let mut now = Instant::now();
    let _ = mgr.on_compositor_ready(&mut runner, now);
    // It dies right after every start: 2, 4, 8, ... 60, 60 seconds.
    let mut starts = 1;
    for want in [2, 4, 8, 16, 32, 60, 60, 60] {
        runner.kill("agent");
        mgr.poll(&mut runner, now);
        let pause = Duration::from_secs(want);
        mgr.poll(
            &mut runner,
            now + pause.saturating_sub(Duration::from_millis(1)),
        );
        assert_eq!(runner.starts_of("agent"), starts, "too early ({want} s)");
        now += pause;
        mgr.poll(&mut runner, now);
        starts += 1;
        assert_eq!(runner.starts_of("agent"), starts, "after {want} s");
        assert_eq!(mgr.status("polkit-agent"), Some(EntryStatus::Running));
    }
    // After a long run the pause is short again.
    now += CRASH_WINDOW;
    runner.kill("agent");
    mgr.poll(&mut runner, now);
    mgr.poll(&mut runner, now + Duration::from_secs(1));
    assert_eq!(runner.starts_of("agent"), starts + 1);
    // One that is down when a reload completes is started at once.
    now += Duration::from_secs(2);
    runner.kill("agent");
    mgr.on_compositor_exit(&mut runner, now, Duration::ZERO);
    let _ = mgr.on_compositor_ready(&mut runner, now);
    assert_eq!(runner.starts_of("agent"), starts + 2);
    // Ordinary apps are never restarted by polling.
    runner.kill("insync");
    mgr.poll(&mut runner, now);
    mgr.poll(&mut runner, now + Duration::from_secs(3600));
    assert_eq!(runner.starts_of("insync"), 1);
}

/// Starts the laptop's apps and lets insync fork: its first process exits, its scope lives on.
fn with_forked_insync(runner: &mut FakeRunner, t0: Instant) -> (AutostartManager, String) {
    let mut mgr = AutostartManager::new(laptop_apps(), BTreeMap::new(), None);
    let _ = mgr.on_compositor_ready(runner, t0);
    let unit = mgr.unit("xdg:insync").unwrap_or_default().to_owned();
    runner.active_scopes.insert(unit.clone());
    runner.kill("insync");
    mgr.poll(runner, t0 + Duration::from_secs(1));
    (mgr, unit)
}

#[test]
fn a_forked_app_the_user_quit_stays_stopped_after_a_reload() {
    let mut runner = FakeRunner::default();
    let t0 = Instant::now();
    let (mut mgr, unit) = with_forked_insync(&mut runner, t0);
    assert_eq!(mgr.status("xdg:insync"), Some(EntryStatus::Running));
    // The user quits it; the wrapper keeps polling until the reload.
    runner.active_scopes.remove(&unit);
    mgr.poll(&mut runner, t0 + Duration::from_secs(100));
    assert_eq!(mgr.status("xdg:insync"), Some(EntryStatus::Exited));
    let t1 = t0 + Duration::from_secs(200);
    mgr.on_compositor_exit(&mut runner, t1, Duration::ZERO);
    let d = mgr.on_compositor_ready(&mut runner, t1 + Duration::from_secs(1));
    assert!(d.contains(&("xdg:insync".to_owned(), ReloadDecision::StayStopped)));
    assert_eq!(runner.starts_of("insync"), 1);
}

#[test]
fn an_app_that_died_while_the_compositor_was_shutting_down_is_restarted() {
    let mut runner = FakeRunner::default();
    let mut mgr = AutostartManager::new(laptop_apps(), BTreeMap::new(), None);
    let t0 = Instant::now();
    let _ = mgr.on_compositor_ready(&mut runner, t0);
    let insync_quit = t0 + Duration::from_secs(100);
    let t1 = insync_quit + RELOAD_EXIT_GRACE;
    runner.kill("insync");
    mgr.poll(&mut runner, insync_quit);
    runner.kill("protonvpn-app");
    mgr.poll(&mut runner, insync_quit + RELOAD_EXIT_GRACE / 2);
    mgr.on_compositor_exit(&mut runner, t1, Duration::ZERO);
    let _ = mgr.on_compositor_ready(&mut runner, t1 + Duration::from_secs(1));
    assert_eq!(runner.starts_of("protonvpn-app"), 2);
    assert_eq!(
        runner.starts_of("insync"),
        1,
        "gone before the grace period"
    );
}

/// The compositor closes its connections and then needs a while to let go of the graphics
/// card: Proton VPN went down at once and was taken for quit.
#[test]
fn a_slow_reload_restarts_what_it_closed() {
    let mut runner = FakeRunner::default();
    let mut mgr = AutostartManager::new(laptop_apps(), BTreeMap::new(), None);
    let t0 = Instant::now();
    let _ = mgr.on_compositor_ready(&mut runner, t0);
    let quit = t0 + Duration::from_secs(100);
    let reload = quit + RELOAD_EXIT_GRACE;
    runner.kill("insync");
    mgr.poll(&mut runner, quit);
    runner.kill("protonvpn-app");
    mgr.poll(&mut runner, reload + Duration::from_millis(100));
    let took = Duration::from_secs(8);
    mgr.on_compositor_exit(&mut runner, reload + took, took);
    let _ = mgr.on_compositor_ready(&mut runner, reload + took * 2);
    assert_eq!(runner.starts_of("protonvpn-app"), 2);
    assert_eq!(runner.starts_of("insync"), 1, "quit before the reload");
}

#[test]
fn the_session_end_stops_exactly_the_scopes_still_running() {
    let mut runner = FakeRunner::default();
    let t0 = Instant::now();
    let (mut mgr, insync) = with_forked_insync(&mut runner, t0);
    // Someone else's scope is active too.
    runner
        .active_scopes
        .insert("app-trellis-other-0000000000000001.scope".to_owned());
    // KeePassXC was quit; Proton VPN is restarted by a reload but left a helper behind.
    runner.kill("keepassxc");
    let old_vpn = mgr.unit("xdg:protonvpn").unwrap_or_default().to_owned();
    runner.active_scopes.insert(old_vpn.clone());
    let t1 = t0 + Duration::from_secs(100);
    mgr.poll(&mut runner, t1);
    mgr.on_compositor_exit(&mut runner, t1 + Duration::from_secs(5), Duration::ZERO);
    assert!(runner.stopped.is_empty(), "a reload stops nothing");
    let _ = mgr.on_compositor_ready(&mut runner, t1 + Duration::from_secs(6));
    assert!(runner.stopped.is_empty(), "a reload stops nothing");

    let agent = mgr.unit("polkit-agent").unwrap_or_default().to_owned();
    mgr.on_session_end(&mut runner, t1 + Duration::from_secs(60));
    let stopped: BTreeSet<String> = runner.stopped.iter().cloned().collect();
    assert_eq!(stopped, BTreeSet::from([agent, insync, old_vpn]));
    assert_eq!(mgr.status("xdg:insync"), Some(EntryStatus::Exited));
}

#[test]
fn a_crash_loop_is_given_up_after_three_quick_exits() {
    let mut runner = FakeRunner::default();
    let mut mgr = AutostartManager::new(laptop_apps(), BTreeMap::new(), None);
    let mut now = Instant::now();
    let _ = mgr.on_compositor_ready(&mut runner, now);
    for round in 1..=CRASH_LOOP_LIMIT {
        now += Duration::from_secs(10);
        mgr.on_compositor_exit(&mut runner, now, Duration::ZERO);
        runner.kill("protonvpn-app");
        let decisions = mgr.on_compositor_ready(&mut runner, now + Duration::from_secs(1));
        let want = if round < CRASH_LOOP_LIMIT {
            ReloadDecision::Restart
        } else {
            ReloadDecision::GiveUp
        };
        assert!(
            decisions.contains(&("xdg:protonvpn".to_owned(), want)),
            "round {round}: {decisions:?}"
        );
    }
    assert_eq!(mgr.status("xdg:protonvpn"), Some(EntryStatus::GaveUp));
    let starts = runner.starts_of("protonvpn-app");
    assert_eq!(starts, usize::try_from(CRASH_LOOP_LIMIT).unwrap_or(0));
    // Given up stays given up.
    now += Duration::from_secs(600);
    mgr.on_compositor_exit(&mut runner, now, Duration::ZERO);
    let _ = mgr.on_compositor_ready(&mut runner, now);
    assert_eq!(runner.starts_of("protonvpn-app"), starts);
}

#[test]
fn a_long_run_resets_the_crash_count() {
    let mut runner = FakeRunner::default();
    let mut mgr = AutostartManager::new(laptop_apps(), BTreeMap::new(), None);
    let mut now = Instant::now();
    let _ = mgr.on_compositor_ready(&mut runner, now);
    for _ in 0..(CRASH_LOOP_LIMIT * 2) {
        // Each instance lives exactly CRASH_WINDOW: not a quick exit.
        now += CRASH_WINDOW;
        mgr.on_compositor_exit(&mut runner, now, Duration::ZERO);
        runner.kill("protonvpn-app");
        let _ = mgr.on_compositor_ready(&mut runner, now);
    }
    assert_eq!(mgr.status("xdg:protonvpn"), Some(EntryStatus::Running));
    assert_eq!(
        runner.starts_of("protonvpn-app"),
        usize::try_from(CRASH_LOOP_LIMIT * 2 + 1).unwrap_or(0)
    );
}

#[test]
fn a_forked_app_is_tracked_by_its_scope() {
    let mut runner = FakeRunner::default();
    let mut mgr = AutostartManager::new(laptop_apps(), BTreeMap::new(), None);
    let t0 = Instant::now();
    let _ = mgr.on_compositor_ready(&mut runner, t0);
    let unit = mgr
        .unit("xdg:insync")
        .map(ToOwned::to_owned)
        .unwrap_or_default();
    runner.active_scopes.insert(unit.clone());
    runner.kill("insync");
    mgr.poll(&mut runner, t0 + Duration::from_secs(1));
    assert_eq!(
        mgr.status("xdg:insync"),
        Some(EntryStatus::Running),
        "scope still active"
    );
    mgr.on_compositor_exit(&mut runner, t0 + Duration::from_secs(100), Duration::ZERO);
    let d = mgr.on_compositor_ready(&mut runner, t0 + Duration::from_secs(101));
    assert!(d.contains(&("xdg:insync".to_owned(), ReloadDecision::KeepRunning)));
    // Now the forked process dies too: the scope goes away and the next reload restarts it.
    runner.active_scopes.remove(&unit);
    mgr.on_compositor_exit(&mut runner, t0 + Duration::from_secs(200), Duration::ZERO);
    let d = mgr.on_compositor_ready(&mut runner, t0 + Duration::from_secs(201));
    assert!(
        d.contains(&("xdg:insync".to_owned(), ReloadDecision::Restart)),
        "{d:?}"
    );
    assert_eq!(runner.starts_of("insync"), 2);
}

#[test]
fn start_failures_are_recorded_and_only_the_agent_is_retried() {
    let mut runner = FakeRunner::default();
    runner.fail.insert("insync".to_owned());
    runner.fail.insert("agent".to_owned());
    let mut mgr = AutostartManager::new(laptop_apps(), BTreeMap::new(), None);
    let t0 = Instant::now();
    let _ = mgr.on_compositor_ready(&mut runner, t0);
    assert_eq!(mgr.status("xdg:insync"), Some(EntryStatus::FailedToStart));
    assert_eq!(mgr.status("polkit-agent"), Some(EntryStatus::FailedToStart));
    runner.fail.clear();
    mgr.on_compositor_exit(&mut runner, t0 + Duration::from_secs(5), Duration::ZERO);
    let _ = mgr.on_compositor_ready(&mut runner, t0 + Duration::from_secs(6));
    assert_eq!(mgr.status("xdg:insync"), Some(EntryStatus::FailedToStart));
    assert_eq!(mgr.status("polkit-agent"), Some(EntryStatus::Running));
}

#[test]
fn state_file_is_private_json() -> Result<(), Box<dyn std::error::Error>> {
    use std::os::unix::fs::PermissionsExt as _;
    let dir = std::env::temp_dir().join(format!("trellis-autostart-state-{}", std::process::id()));
    std::fs::create_dir_all(&dir)?;
    let path = dir.join("autostart.json");
    let mut runner = FakeRunner::default();
    let mut mgr = AutostartManager::new(laptop_apps(), BTreeMap::new(), Some(path.clone()));
    let _ = mgr.on_compositor_ready(&mut runner, Instant::now());
    let parsed: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&path)?)?;
    let first = parsed.get(0).ok_or("empty state")?;
    assert_eq!(
        first.get("key").and_then(|v| v.as_str()),
        Some("polkit-agent")
    );
    assert_eq!(
        first.get("status").and_then(|v| v.as_str()),
        Some("running")
    );
    assert_eq!(
        first.get("pid").and_then(serde_json::Value::as_u64),
        Some(100)
    );
    assert_eq!(
        std::fs::metadata(&path)?.permissions().mode() & 0o777,
        0o600
    );
    std::fs::remove_dir_all(&dir)?;
    Ok(())
}

#[test]
fn session_env_sets_identity_display_and_drops_per_process_vars() {
    let os = |k: &str, v: &str| (OsString::from(k), OsString::from(v));
    let env = session_env(
        [
            os("HOME", "/home/z"),
            os("XDG_CURRENT_DESKTOP", ""),
            os("XDG_SESSION_DESKTOP", "custom"),
            os("WAYLAND_DISPLAY", "stale"),
            os("NOTIFY_SOCKET", "/run/x"),
            os("WAYLAND_SOCKET", "5"),
            os("DISPLAY", ":9"),
        ],
        "wayland-trellis-0",
        Some(":0"),
    );
    let get = |k: &str| env.get(k).map(String::as_str);
    assert_eq!(get("WAYLAND_DISPLAY"), Some("wayland-trellis-0"));
    assert_eq!(get("DISPLAY"), Some(":0"));
    assert_eq!(
        get("XDG_CURRENT_DESKTOP"),
        Some("Trellis"),
        "empty is filled in"
    );
    assert_eq!(
        get("XDG_SESSION_DESKTOP"),
        Some("custom"),
        "set values are kept"
    );
    assert_eq!(get("DESKTOP_SESSION"), Some("trellis"));
    assert_eq!(get("XDG_SESSION_TYPE"), Some("wayland"));
    assert_eq!(get("HOME"), Some("/home/z"));
    assert_eq!(get("NOTIFY_SOCKET"), None);
    assert_eq!(get("WAYLAND_SOCKET"), None);
    let no_x = session_env([os("DISPLAY", ":9")], "w", None);
    assert_eq!(
        no_x.get("DISPLAY").map(String::as_str),
        Some(":9"),
        "kept until XWayland reports"
    );
    assert_eq!(current_desktops(&env), ["Trellis"]);
    let multi = BTreeMap::from([(
        "XDG_CURRENT_DESKTOP".to_owned(),
        "Trellis::GNOME".to_owned(),
    )]);
    assert_eq!(current_desktops(&multi), ["Trellis", "GNOME"]);
    assert_eq!(current_desktops(&BTreeMap::new()), Vec::<String>::new());
}

#[test]
fn scope_command_wraps_argv_in_systemd_run_and_systemd_cat() {
    let argv = vec!["insync".to_owned(), "start".to_owned()];
    let unit = "app-trellis-insync-00000000000000ab.scope";
    assert_eq!(
        scope_command(unit, &argv, true, true),
        [
            "systemd-run",
            "--user",
            "--scope",
            "--quiet",
            "--collect",
            "--slice=app.slice",
            "--unit=app-trellis-insync-00000000000000ab.scope",
            "--",
            "systemd-cat",
            "--identifier=app-trellis-insync-00000000000000ab",
            "--",
            "insync",
            "start",
        ]
    );
    assert_eq!(scope_command(unit, &argv, true, false).len(), 10);
    assert_eq!(
        scope_command(unit, &argv, false, true),
        argv,
        "no systemd-run: plain argv"
    );
}

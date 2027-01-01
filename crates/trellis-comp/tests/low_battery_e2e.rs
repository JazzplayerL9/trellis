//! A low battery from the reading to the request to logind: a made-up battery, a stand-in logind
//! and a stand-in notification service on a private D-Bus, and a headless compositor. The host's
//! logind and session bus are never contacted.

use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use trellis_comp::battery::BatteryReading;
use trellis_comp::logind::LogindBus;
use trellis_comp::notice_board::NoticeBoard;
use trellis_comp::wayland_headless::HeadlessWaylandServer;
use trellis_proto::TrellisConfig;
use trellis_test_support::scratch::ScratchDir;
use trellis_test_support::{FakeLogind, PrivateBus};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;
type Shared<T> = Arc<Mutex<T>>;

fn with<S, T>(shared: &Shared<S>, use_it: impl FnOnce(&mut S) -> T) -> T {
    use_it(&mut shared.lock().unwrap_or_else(PoisonError::into_inner))
}

/// What is on the screen: the id and text of the message, and its buttons.
#[derive(Debug, Default, Clone)]
struct Screen {
    last_id: u32,
    up: Option<(u32, String)>,
    buttons: Vec<String>,
    shown: usize,
}

struct Service(Shared<Screen>);

#[zbus::interface(name = "org.freedesktop.Notifications")]
impl Service {
    #[allow(
        clippy::too_many_arguments,
        clippy::needless_pass_by_value,
        reason = "the interface is the specification's"
    )]
    fn notify(
        &self,
        app: &str,
        replaces: u32,
        icon: &str,
        summary: &str,
        body: &str,
        actions: Vec<String>,
        hints: std::collections::HashMap<String, zbus::zvariant::OwnedValue>,
        expires: i32,
    ) -> u32 {
        let _ = (app, icon, hints, expires);
        with(&self.0, |screen| {
            if replaces == 0 {
                screen.last_id += 1;
            }
            let id = if replaces == 0 {
                screen.last_id
            } else {
                replaces
            };
            screen.up = Some((id, format!("{summary} | {body}")));
            screen.buttons = actions.into_iter().step_by(2).collect();
            screen.shown += 1;
            id
        })
    }

    fn close_notification(&self, id: u32) {
        with(&self.0, |screen| {
            screen.up.take_if(|(up, _)| *up == id);
        });
    }
}

struct Setup {
    server: HeadlessWaylandServer,
    battery: Shared<Option<BatteryReading>>,
    screen: Shared<Screen>,
    logind: FakeLogind,
    service: zbus::Connection,
    runtime: tokio::runtime::Runtime,
    _bus: PrivateBus,
    _dir: ScratchDir,
}

impl Setup {
    fn new(tag: &str, config: &str) -> TestResult<Self> {
        let dir = ScratchDir::new(tag)?;
        let bus = PrivateBus::start(tag)?;
        let logind = FakeLogind::start(&bus)?;
        let screen = Shared::<Screen>::default();
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()?;
        let service = runtime.block_on(async {
            zbus::connection::Builder::address(bus.address())?
                .name("org.freedesktop.Notifications")?
                .serve_at("/org/freedesktop/Notifications", Service(screen.clone()))?
                .build()
                .await
        })?;
        let config = TrellisConfig::parse_and_validate(config)?;
        let mut server =
            HeadlessWaylandServer::bind_in_dir(&dir, "wayland-low-battery", config, 800, 600)?;
        // A lock screen that never comes.
        server.set_locker_program("/usr/bin/true");
        server.enable_power_actions(LogindBus::at(bus.address()), false);
        let battery = Shared::<Option<BatteryReading>>::default();
        let read = Arc::clone(&battery);
        server.enable_low_battery(
            Arc::new(move || with(&read, |battery| *battery)),
            Some(NoticeBoard::start(Some(bus.address().to_owned()))?),
        );
        Ok(Self {
            server,
            battery,
            screen,
            logind,
            service,
            runtime,
            _bus: bus,
            _dir: dir,
        })
    }

    fn battery(&self, pct: u8, discharging: bool) {
        with(&self.battery, |battery| {
            *battery = Some(BatteryReading { pct, discharging });
        });
    }

    fn message(&self) -> String {
        with(&self.screen, |screen| {
            screen.up.clone().map(|(_, text)| text).unwrap_or_default()
        })
    }

    fn until(&mut self, what: &str, check: impl Fn(&Self) -> bool) -> TestResult {
        let limit = Instant::now() + Duration::from_secs(20);
        while !check(self) {
            if Instant::now() > limit {
                return Err(format!("{what}; on screen: {:?}", self.message()).into());
            }
            self.server.pump_once()?;
            std::thread::sleep(Duration::from_millis(5));
        }
        Ok(())
    }

    fn press(&self, key: &str) -> TestResult {
        let id = with(&self.screen, |screen| screen.up.as_ref().map(|(id, _)| *id));
        let body = (id.ok_or("nothing to press")?, key);
        self.runtime.block_on(self.service.emit_signal(
            None::<&str>,
            "/org/freedesktop/Notifications",
            "org.freedesktop.Notifications",
            "ActionInvoked",
            &body,
        ))?;
        Ok(())
    }
}

#[test]
fn the_warning_follows_the_charge_and_goes_with_the_plug() -> TestResult {
    let mut setup = Setup::new("low-battery", "")?;
    setup.battery(15, true);
    setup.until("no warning", |s| {
        s.message().starts_with("Battery low: 15 %")
    })?;
    setup.battery(14, true);
    setup.until("the charge is old", |s| {
        s.message().starts_with("Battery low: 14 %")
    })?;
    assert_eq!(with(&setup.screen, |screen| screen.last_id), 1, "one");
    setup.battery(14, false);
    setup.until("the warning stays", |s| s.message().is_empty())
}

#[test]
fn the_plug_ends_the_countdown() -> TestResult {
    let mut setup = Setup::new("low-battery-plug", "")?;
    setup.battery(5, true);
    setup.until("no countdown", |s| {
        s.message().contains("will hibernate in 60 seconds")
    })?;
    setup.battery(5, false);
    setup.until("no word of the plug", |s| {
        s.message().starts_with("Plugged in")
    })?;
    assert_eq!(setup.logind.power_calls(), Vec::<String>::new());
    Ok(())
}

#[test]
fn the_countdown_can_be_called_off() -> TestResult {
    let mut setup = Setup::new("low-battery-cancel", "")?;
    setup.battery(5, true);
    setup.until("no countdown", |s| s.message().contains("will hibernate"))?;
    let buttons = with(&setup.screen, |screen| screen.buttons.clone());
    assert_eq!(buttons, ["now", "cancel"]);
    setup.press("cancel")?;
    setup.until("cancel does nothing", |s| s.message().is_empty())?;
    assert_eq!(setup.logind.power_calls(), Vec::<String>::new());
    Ok(())
}

#[test]
fn it_hibernates_even_without_a_lock_screen() -> TestResult {
    let mut setup = Setup::new("low-battery-rest", "")?;
    setup.battery(4, true);
    setup.until("no countdown", |s| s.message().contains("will hibernate"))?;
    setup.press("now")?;
    setup.until("it stays on", |s| s.logind.power_calls() == ["Hibernate"])?;
    setup.until("the message stays", |s| s.message().is_empty())?;
    Ok(())
}

#[test]
fn a_block_does_not_turn_hibernating_into_sleeping() -> TestResult {
    let mut setup = Setup::new("low-battery-blocked", "")?;
    setup
        .logind
        .add_inhibitor("sleep:idle", "Backup", "Copying", "block");
    setup.battery(3, true);
    setup.until("no countdown", |s| s.message().contains("will hibernate"))
}

#[test]
fn a_machine_that_cannot_hibernate_sleeps_and_a_block_is_named() -> TestResult {
    let mut setup = Setup::new("low-battery-sleep", "")?;
    setup.logind.forbid_hibernating();
    setup
        .logind
        .add_inhibitor("sleep", "Backup", "Copying", "block");
    setup.battery(3, true);
    setup.until("no countdown", |s| s.message().contains("will go to sleep"))?;
    setup.press("now")?;
    setup.until("nobody is named", |s| {
        s.message().contains("Backup is blocking sleep")
    })?;
    assert_eq!(setup.logind.power_calls(), Vec::<String>::new());
    Ok(())
}

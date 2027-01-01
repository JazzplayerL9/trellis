//! Warns about a low battery and puts the machine to rest before it is empty
//! ([`crate::low_battery`] has the rules and where they come from).
//!
//! The action locks the screen first, as Sleep in the power menu does. That one gives up when
//! the lock screen does not come; this one goes on after [`LOCK_LIMIT`], because an empty
//! battery loses everything, and the session locks when it can. A stay-awake level of ours that
//! blocks sleep is turned off. Other programs' blocks are respected: logind refuses, the user
//! reads who it was, and a minute later it is tried again.

use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::{Duration, Instant};

use tracing::{info, warn};
use trellis_proto::config::CriticalAction;
use trellis_proto::stay_awake::{AwakeCommand, StayAwakeLevel};

use super::HeadlessWaylandServer;
use crate::battery::{BatteryPoll, BatteryRead};
use crate::logind::LogindBus;
use crate::low_battery::{COUNTDOWN, LowBattery, LowBatteryEvent, LowBatteryRule};
use crate::notice_board::{Notice, NoticeBoard};

/// How long the lock screen may take.
const LOCK_LIMIT: Duration = Duration::from_secs(5);
/// The buttons of the countdown.
const NOW: &str = "now";
const CANCEL: &str = "cancel";

/// What a worker reports.
#[derive(Debug)]
enum Report {
    /// What will be done when the minute is over, given what this machine can do.
    Plan(CriticalAction),
    Done,
    Failed(String),
}

/// Everything remembered about the low battery.
#[derive(Debug, Default)]
pub(super) struct LowBatteryLink {
    poll: BatteryPoll,
    judge: LowBattery,
    board: Option<NoticeBoard>,
    /// The warning that is up, without its percentage.
    warning: Option<Warning>,
    pct: u8,
    worker: Option<Receiver<Report>>,
    /// The action waits for the lock screen, since then.
    locking: Option<Instant>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Warning {
    Low,
    Counting(CriticalAction),
}

/// What the action is called on a button, and in "The laptop will … in 60 seconds".
const fn words(action: CriticalAction) -> Option<(&'static str, &'static str)> {
    match action {
        CriticalAction::Hibernate => Some(("Hibernate now", "hibernate")),
        CriticalAction::Sleep => Some(("Sleep now", "go to sleep")),
        CriticalAction::ShutDown => Some(("Shut down now", "shut down")),
        CriticalAction::Nothing => None,
    }
}

fn notice(warning: Warning, pct: u8) -> Notice {
    let action = match warning {
        Warning::Low => {
            return Notice {
                summary: format!("Battery low: {pct} %"),
                body: "Plug in the charger.".to_owned(),
                urgent: true,
                buttons: Vec::new(),
            };
        }
        Warning::Counting(action) => action,
    };
    let (body, buttons) = words(action).map_or_else(
        || {
            let body = "Save your work and plug in the charger.".to_owned();
            (body, Vec::new())
        },
        |(button, does)| {
            let seconds = COUNTDOWN.as_secs();
            (
                format!("The computer will {does} in {seconds} seconds unless you plug it in."),
                vec![(NOW, button.to_owned()), (CANCEL, "Cancel".to_owned())],
            )
        },
    );
    Notice {
        summary: format!("Battery almost empty: {pct} %"),
        body,
        urgent: true,
        buttons,
    }
}

impl LowBatteryLink {
    fn show(&self, notice: Notice) {
        if let Some(board) = &self.board {
            board.show(notice);
        }
    }

    fn warn(&mut self, warning: Warning) {
        self.warning = Some(warning);
        self.show(notice(warning, self.pct));
    }

    fn close(&mut self) {
        self.warning = None;
        if let Some(board) = &self.board {
            board.close();
        }
    }

    fn start_worker(&mut self, work: impl FnOnce() -> Report + Send + 'static) {
        let (sender, report) = mpsc::channel();
        let started = std::thread::Builder::new()
            .name("trellis-low-battery".to_owned())
            .spawn(move || {
                let _ = sender.send(work());
            });
        if let Err(err) = started {
            warn!(error = %err, "could not start a thread for the low battery");
        }
        self.worker = Some(report);
    }
}

impl HeadlessWaylandServer {
    /// Watches the battery with `read` and shows warnings on `board`. Actions go to the logind
    /// of [`Self::enable_power_actions`]. Only `--drm` passes the real ones; tests pass fakes.
    pub fn enable_low_battery(&mut self, read: BatteryRead, board: Option<NoticeBoard>) {
        self.low_battery.poll.set_reader(read);
        self.low_battery.board = board;
    }

    /// Reads, judges and acts; called once per pump.
    pub(super) fn tend_low_battery(&mut self, now: Instant) {
        let rule = LowBatteryRule::from_config(&self.state.core.config().power);
        if rule.is_disabled() {
            let link = &mut self.low_battery;
            link.poll.stop();
            link.locking = None;
            if link.judge != LowBattery::default() {
                link.judge = LowBattery::default();
                link.close();
            }
            return;
        }
        self.take_low_battery_answer(now);
        if let Some(reading) = self.low_battery.poll.take_answer(now) {
            if let Some(reading) = reading {
                self.low_battery.pct = reading.pct;
            }
            let event = self.low_battery.judge.observe(rule, reading, now);
            let next = now + self.low_battery.judge.next_read();
            self.low_battery.poll.read_again(next);
            if let Some(event) = event {
                self.on_low_battery(event, now);
            }
        }
        self.low_battery.poll.start_if_due(now);
        self.take_low_battery_report();
        self.rest_once_locked(now);
    }

    /// What the user pressed on the countdown.
    fn take_low_battery_answer(&mut self, now: Instant) {
        let link = &mut self.low_battery;
        let pressed = link.board.as_ref().and_then(NoticeBoard::pressed);
        match pressed.as_deref() {
            Some(CANCEL) => {
                info!("the user called off resting on a low battery");
                link.judge.cancel();
                link.close();
            }
            Some(NOW) if link.judge.hurry(now) => self.lock_before_rest(now),
            _ => {}
        }
    }

    fn on_low_battery(&mut self, event: LowBatteryEvent, now: Instant) {
        let link = &mut self.low_battery;
        match event {
            LowBatteryEvent::Low { pct } => {
                info!(pct, "the battery is low");
                link.warn(Warning::Low);
            }
            LowBatteryEvent::Critical { pct } => {
                warn!(pct, "the battery is almost empty");
                let wanted = self.state.core.config().power.battery_critical_action;
                let logind = self.power_menu_logind();
                self.low_battery
                    .start_worker(move || Report::Plan(possible(wanted, logind.as_ref())));
            }
            LowBatteryEvent::Changed { pct } => {
                if let (Some(warning), Some(board)) = (link.warning, &link.board) {
                    board.update(notice(warning, pct));
                }
            }
            LowBatteryEvent::Act => self.lock_before_rest(now),
            LowBatteryEvent::Over { was_counting } => {
                let called_off = was_counting || link.locking.take().is_some();
                link.close();
                if called_off {
                    info!("plugged in before the battery was empty");
                    link.show(Notice {
                        summary: "Plugged in".to_owned(),
                        body: "The computer stays on.".to_owned(),
                        ..Notice::default()
                    });
                }
            }
        }
    }

    fn lock_before_rest(&mut self, now: Instant) {
        if self.state.core.config().power.battery_critical_action == CriticalAction::Nothing {
            return;
        }
        if self.state.stay_awake_status().level.blocks_sleep() {
            self.state
                .apply_stay_awake(AwakeCommand::Set(StayAwakeLevel::Off));
        }
        self.low_battery.locking = Some(now);
        self.spawn_screen_locker();
    }

    fn rest_once_locked(&mut self, now: Instant) {
        let Some(since) = self.low_battery.locking else {
            return;
        };
        let locked = self.state.is_session_locked() && self.state.is_lock_surface_committed();
        let late = now.saturating_duration_since(since) >= LOCK_LIMIT;
        if !locked && !late {
            return;
        }
        self.low_battery.locking = None;
        let wanted = self.state.core.config().power.battery_critical_action;
        info!(locked, ?wanted, "resting before the battery is empty");
        let logind = self.power_menu_logind();
        self.low_battery.start_worker(move || {
            let Some(bus) = logind else {
                return Report::Failed("This session cannot control the machine".to_owned());
            };
            bus.wait_for_own_block();
            bus.rest(possible(wanted, Some(&bus)))
                .map_or_else(Report::Failed, |()| Report::Done)
        });
    }

    fn take_low_battery_report(&mut self) {
        let link = &mut self.low_battery;
        let report = match link.worker.as_ref().map(Receiver::try_recv) {
            None | Some(Err(TryRecvError::Empty)) => return,
            Some(Ok(report)) => report,
            Some(Err(TryRecvError::Disconnected)) => {
                Report::Failed("Trellis could not carry this out".to_owned())
            }
        };
        link.worker = None;
        match report {
            // The plug may have been faster.
            Report::Plan(action) => {
                if link.judge.is_counting() {
                    link.warn(Warning::Counting(action));
                    if action == CriticalAction::Nothing {
                        link.judge.only_warn();
                    }
                }
            }
            Report::Done => link.close(),
            Report::Failed(why) => {
                warn!(why, "could not rest on a low battery");
                link.warning = None;
                link.show(Notice {
                    summary: format!("Battery almost empty: {} %", link.pct),
                    body: format!("The computer could not be put to sleep: {why}. Plug it in."),
                    urgent: true,
                    buttons: Vec::new(),
                });
            }
        }
    }
}

/// `wanted`, or the next best that this machine can do. Nothing that loses work is ever put in
/// its place.
fn possible(wanted: CriticalAction, logind: Option<&LogindBus>) -> CriticalAction {
    let Some(logind) = logind else {
        return CriticalAction::Nothing;
    };
    match wanted {
        CriticalAction::Hibernate if !logind.can_hibernate() => CriticalAction::Sleep,
        wanted => wanted,
    }
}

//! The clipboard keeper (`trellis-clip`) against the real compositor, with real clients.
//!
//! What must hold: what a program copied can still be pasted after that program closed, in
//! every usual text type and with its other kept types; a copy with the password hint is
//! never read beyond the hint and never offered again; the keeper's offer does not lift the
//! mask that Privacy Blackout leaves; nobody but the one keeper sees the data-control global;
//! and the keeper carries what it kept over a restart of the compositor. X11 programs are in
//! `clipboard_keeper_x11_e2e.rs`.

use std::io::Read as _;
use std::os::fd::AsFd as _;
use std::os::unix::net::UnixStream;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::time::{Duration, Instant};

use clipboard_support::lock::Lock;
use clipboard_support::{DISPLAY, Desktop, HINT, HTML, Running, TEXT, TestResult, check, types_of};
use trellis_clip::channel::Channel;
use trellis_clip::history::History;
use trellis_clip::keeper::Session;
use trellis_comp::{KeyModifiers, KeySymbol};
use trellis_test_support::install_executable;
use wayland_client::protocol::{wl_registry, wl_seat};
use wayland_client::{Connection, Dispatch, QueueHandle, event_created_child};
use wayland_protocols::ext::data_control::v1::client::{
    ext_data_control_device_v1::{self, ExtDataControlDeviceV1},
    ext_data_control_manager_v1::ExtDataControlManagerV1,
    ext_data_control_offer_v1::ExtDataControlOfferV1,
    ext_data_control_source_v1::{self, ExtDataControlSourceV1},
};

mod clipboard_support;

#[test]
fn a_copy_stays_when_its_program_closes() -> TestResult {
    let mut desktop = Desktop::start("c1")?;
    let _keeper = desktop.keeper()?;
    let mut writer = desktop.open()?;
    desktop.copy_and_wait(
        &mut writer,
        &[
            ("application/x-office-thing", "not kept"),
            (HTML, "<b>git status</b>"),
            ("text/plain", "git status (plain)"),
            (TEXT, "git status"),
        ],
        2,
    )?;
    // One name for the text, and the HTML; not all that was offered.
    let mut asked = writer.app.asked.clone();
    asked.sort();
    check(asked == [HTML, TEXT], &format!("the keeper read {asked:?}"))?;

    drop(writer);
    let mut reader = desktop.open_and_wait_for_offer()?;
    let types = types_of(&reader);
    for ty in [TEXT, "text/plain", "UTF8_STRING", "STRING", HTML] {
        check(
            types.iter().any(|t| t == ty),
            &format!("{ty} is not offered: {types:?}"),
        )?;
    }
    check(
        !types.iter().any(|t| t == "application/x-office-thing"),
        "a type that was never read is offered",
    )?;
    check(
        desktop.paste(&mut reader, TEXT)? == "git status",
        "the text is not the copy",
    )?;
    check(
        desktop.paste(&mut reader, "STRING")? == "git status",
        "STRING is not the copy",
    )?;
    check(
        desktop.paste(&mut reader, HTML)? == "<b>git status</b>",
        "the HTML is not the copy",
    )?;

    // A new copy replaces it, and stays in its turn.
    desktop.copy_and_wait(&mut reader, &[(TEXT, "cargo test")], 1)?;
    drop(reader);
    let mut third = desktop.open_and_wait_for_offer()?;
    check(
        desktop.paste(&mut third, TEXT)? == "cargo test",
        "the second copy did not stay",
    )
}

#[test]
fn without_a_keeper_the_copy_is_gone_with_its_program() -> TestResult {
    let mut desktop = Desktop::start("c2")?;
    let mut writer = desktop.open()?;
    desktop.copy(&mut writer, &[(TEXT, "git status")])?;
    let _ = desktop.work(&mut writer, Duration::from_millis(300), |_, _| false)?;
    check(writer.app.asked.is_empty(), "somebody read the copy")?;
    drop(writer);
    let mut reader = desktop.open()?;
    let _ = desktop.work(&mut reader, Duration::from_millis(300), |_, _| false)?;
    check(
        reader.app.offered.is_none(),
        "something is offered without a keeper",
    )
}

#[test]
fn a_copy_with_the_password_hint_is_never_read_and_never_offered_again() -> TestResult {
    let mut desktop = Desktop::start("c3")?;
    let _keeper = desktop.keeper()?;
    let mut writer = desktop.open()?;
    // Something harmless first: it must not come back in place of the password.
    desktop.copy_and_wait(&mut writer, &[(TEXT, "harmless")], 1)?;
    check(writer.app.asked == [TEXT], "the first copy was not read")?;

    desktop.copy_and_wait(&mut writer, &[(TEXT, "hunter2"), (HINT, "secret")], 1)?;
    check(
        writer.app.asked == [HINT],
        &format!("more than the hint was read: {:?}", writer.app.asked),
    )?;
    drop(writer);
    let mut reader = desktop.open()?;
    let _ = desktop.work(&mut reader, Duration::from_millis(500), |_, _| false)?;
    check(
        reader.app.offered.is_none(),
        "something is offered after a password",
    )?;

    // A hint that says something else lets the copy be kept.
    desktop.copy_and_wait(
        &mut reader,
        &[(TEXT, "not a password"), (HINT, "public")],
        2,
    )?;
    check(
        reader.app.asked == [HINT, TEXT],
        "the hint was not read first",
    )?;
    drop(reader);
    let mut third = desktop.open_and_wait_for_offer()?;
    check(
        desktop.paste(&mut third, TEXT)? == "not a password",
        "it did not stay",
    )
}

#[test]
fn the_keepers_offer_does_not_lift_the_mask_of_privacy_blackout() -> TestResult {
    let mut desktop = Desktop::start("c4")?;
    let _keeper = desktop.keeper()?;
    let mut writer = desktop.open()?;
    desktop.copy_and_wait(&mut writer, &[(TEXT, "before the blackout")], 1)?;
    for _ in 0..2 {
        desktop
            .server
            .simulate_key(KeyModifiers::SUPER_SHIFT, KeySymbol::Letter('p'))?;
    }
    check(desktop.masked(), "blackout left no mask")?;
    drop(writer);
    let mut reader = desktop.open_and_wait_for_offer()?;
    check(reader.app.offered.is_some(), "the keeper did not take over")?;
    check(desktop.masked(), "the keeper's offer lifted the mask")?;
    // A copy by the user does.
    desktop.copy(&mut reader, &[(TEXT, "after")])?;
    check(!desktop.masked(), "a real copy did not lift the mask")
}

#[test]
fn only_the_one_keeper_sees_clipboard_control() -> TestResult {
    const GLOBAL: &str = "ext_data_control_manager_v1";
    let mut desktop = Desktop::start("c5")?;
    let capture = desktop.server.enable_capture_socket()?;
    let sees = |run: &Running| run.app.globals.iter().any(|global| global == GLOBAL);

    let normal = desktop.server.socket_path().to_owned();
    let ordinary = desktop.connect(&normal)?;
    check(
        !ordinary.app.globals.is_empty(),
        "an ordinary program sees nothing at all",
    )?;
    check(
        !sees(&ordinary),
        "an ordinary program sees clipboard control",
    )?;
    let tool = desktop.connect(&capture)?;
    check(!sees(&tool), "a capture tool sees clipboard control")?;

    let mut keeper = desktop.keeper()?;
    // There is nothing in the file system through which another program could get in.
    for entry in std::fs::read_dir(&desktop.dir)? {
        let name = entry?.file_name().to_string_lossy().into_owned();
        check(
            !name.contains("clip"),
            &format!("there is a socket: {name}"),
        )?;
    }

    // While the keeper lives nobody else is offered a connection, not even on its channel.
    desktop.idle(Duration::from_millis(100), |_| false)?;
    let second = Channel::new(desktop.channel.keepers.try_clone()?);
    check(
        second.take()?.connection.is_none(),
        "a second keeper was offered a connection",
    )?;

    // Once it is gone, a keeper started again on the same channel gets a new one.
    keeper.stop();
    desktop.idle(Duration::from_secs(10), |desktop| {
        !desktop.server.clipboard_keeper_connected()
    })?;
    check(
        !desktop.server.clipboard_keeper_connected(),
        "the keeper's end went unnoticed",
    )?;
    let _keeper = desktop.keeper()?;
    Ok(())
}

#[test]
fn the_keeper_carries_the_copy_over_a_restart_of_the_compositor() -> TestResult {
    let mut desktop = Desktop::start("c6")?;
    let _keeper = desktop.keeper()?;
    let mut writer = desktop.open()?;
    desktop.copy_and_wait(&mut writer, &[(TEXT, "survives")], 1)?;
    drop(writer);

    // The compositor goes, and a new one comes only after a while.
    let mut desktop = desktop.reload(Duration::from_millis(1300))?;
    let mut reader = desktop.open_and_wait_for_offer()?;
    check(
        desktop.paste(&mut reader, TEXT)? == "survives",
        "the copy did not survive",
    )
}

#[test]
fn an_older_copy_does_not_come_back_after_a_password_and_a_restart() -> TestResult {
    let mut desktop = Desktop::start("c7")?;
    let _keeper = desktop.keeper()?;
    let mut writer = desktop.open()?;
    desktop.copy_and_wait(&mut writer, &[(TEXT, "harmless")], 1)?;
    desktop.copy_and_wait(&mut writer, &[(TEXT, "hunter2"), (HINT, "secret")], 1)?;
    check(writer.app.asked == [HINT], "the password was read")?;
    drop(writer);

    let mut desktop = desktop.reload(Duration::ZERO)?;
    let mut reader = desktop.open()?;
    let _ = desktop.work(&mut reader, Duration::from_millis(500), |_, _| false)?;
    check(
        reader.app.offered.is_none(),
        "the copy from before the password came back",
    )
}

#[test]
fn an_offer_with_the_keepers_mark_by_another_program_is_a_copy_like_any_other() -> TestResult {
    let mut desktop = Desktop::start("c8")?;
    let _keeper = desktop.keeper()?;
    let mut writer = desktop.open()?;
    desktop.copy_and_wait(&mut writer, &[(TEXT, "first")], 1)?;
    let mark = trellis_clip::entry::OWN_MARK;
    desktop.copy_and_wait(&mut writer, &[(TEXT, "second"), (mark, "")], 1)?;
    check(writer.app.asked == [TEXT], "the marked copy was not read")?;
    drop(writer);
    let mut reader = desktop.open_and_wait_for_offer()?;
    check(
        desktop.paste(&mut reader, TEXT)? == "second",
        "an older copy came back in place of the marked one",
    )
}

fn toggle_blackout(desktop: &mut Desktop) -> TestResult {
    desktop
        .server
        .simulate_key(KeyModifiers::SUPER_SHIFT, KeySymbol::Letter('p'))?;
    Ok(())
}

#[test]
fn a_kept_copy_survives_the_lock_and_nobody_gets_it_meanwhile() -> TestResult {
    let mut desktop = Desktop::start("c14")?;
    let _keeper = desktop.keeper()?;
    let mut writer = desktop.open()?;
    desktop.copy_and_wait(&mut writer, &[(TEXT, "before the lock")], 1)?;
    drop(writer);
    let mut reader = desktop.open_and_wait_for_offer()?;
    check(reader.app.offered.is_some(), "the keeper did not take over")?;

    let lock = Lock::close(&mut desktop.server)?;
    // Even a program that still has the offer from before gets nothing from the keeper.
    check(
        desktop.paste(&mut reader, TEXT)?.is_empty(),
        "the kept copy was pasted while locked",
    )?;
    reader.app.offered = None;
    lock.open(&mut desktop.server)?;
    check(
        desktop.is_offered(&mut reader)?,
        "the window with the keyboard is offered nothing after the lock",
    )?;
    check(
        desktop.paste(&mut reader, TEXT)? == "before the lock",
        "the copy did not survive the lock",
    )
}

#[test]
fn a_copy_whose_program_closes_while_locked_is_there_after_the_lock() -> TestResult {
    let mut desktop = Desktop::start("c15")?;
    let _keeper = desktop.keeper()?;
    let mut writer = desktop.open()?;
    desktop.copy_and_wait(&mut writer, &[(TEXT, "before the lock")], 1)?;
    let lock = Lock::close(&mut desktop.server)?;
    drop(writer);
    desktop.idle(Duration::from_millis(300), |_| false)?;
    lock.open(&mut desktop.server)?;
    let mut reader = desktop.open_and_wait_for_offer()?;
    check(
        desktop.paste(&mut reader, TEXT)? == "before the lock",
        "the copy is gone",
    )
}

#[test]
fn the_lock_screen_can_neither_paste_nor_copy() -> TestResult {
    let mut desktop = Desktop::start("c16")?;
    let _keeper = desktop.keeper()?;
    let mut writer = desktop.open()?;
    desktop.copy_and_wait(&mut writer, &[(TEXT, "before the lock")], 1)?;

    let mut lock = Lock::close(&mut desktop.server)?;
    lock.show(&mut desktop.server)?;
    lock.press_a_key(&mut desktop.server)?;
    check(!lock.locker.offered, "the lock screen was offered the copy")?;
    lock.copy(&mut desktop.server)?;
    check(lock.locker.cancelled, "the lock screen's copy was accepted")?;
    lock.open(&mut desktop.server)?;
    drop(writer);
    let mut reader = desktop.open_and_wait_for_offer()?;
    check(
        desktop.paste(&mut reader, TEXT)? == "before the lock",
        "the clipboard changed while locked",
    )
}

/// What a keeper in the hands of the test has heard.
#[derive(Default)]
struct HandKeeper {
    manager: Option<ExtDataControlManagerV1>,
    seat: Option<wl_seat::WlSeat>,
    cancelled: usize,
}

impl Dispatch<wl_registry::WlRegistry, ()> for HandKeeper {
    fn event(
        keeper: &mut Self,
        registry: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        (): &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let wl_registry::Event::Global {
            name, interface, ..
        } = event
        {
            match interface.as_str() {
                "ext_data_control_manager_v1" => {
                    keeper.manager = Some(registry.bind(name, 1, qh, ()));
                }
                "wl_seat" => keeper.seat = Some(registry.bind(name, 1, qh, ())),
                _ => {}
            }
        }
    }
}

impl Dispatch<ExtDataControlSourceV1, ()> for HandKeeper {
    fn event(
        keeper: &mut Self,
        _: &ExtDataControlSourceV1,
        event: ext_data_control_source_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if matches!(event, ext_data_control_source_v1::Event::Cancelled) {
            keeper.cancelled += 1;
        }
    }
}

impl Dispatch<ExtDataControlDeviceV1, ()> for HandKeeper {
    fn event(
        _: &mut Self,
        _: &ExtDataControlDeviceV1,
        _: ext_data_control_device_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }

    event_created_child!(HandKeeper, ExtDataControlDeviceV1, [
        ext_data_control_device_v1::EVT_DATA_OFFER_OPCODE => (ExtDataControlOfferV1, ()),
    ]);
}

wayland_client::delegate_noop!(HandKeeper: ignore wl_seat::WlSeat);
wayland_client::delegate_noop!(HandKeeper: ignore ExtDataControlManagerV1);
wayland_client::delegate_noop!(HandKeeper: ignore ExtDataControlOfferV1);

/// The instant of a take-over, made as long as it takes: a keeper that offers what it has when
/// the test says so.
#[test]
fn the_keeper_replaces_nothing_but_an_empty_clipboard_and_its_own_offer() -> TestResult {
    let mut desktop = Desktop::start("c17")?;
    let connection = Channel::new(desktop.channel.keepers.try_clone()?)
        .take()?
        .connection
        .ok_or("no connection for the keeper")?;
    let connection = Connection::from_socket(connection)?;
    let mut queue = connection.new_event_queue::<HandKeeper>();
    let qh = queue.handle();
    let _registry = connection.display().get_registry(&qh, ());
    let mut keeper = HandKeeper::default();
    let mut settle = |desktop: &mut Desktop, keeper: &mut HandKeeper| -> TestResult {
        for _ in 0..4 {
            connection.flush()?;
            desktop.server.pump_once()?;
            if let Some(guard) = queue.prepare_read() {
                let _ = guard.read_without_dispatch();
            }
            queue.dispatch_pending(keeper)?;
        }
        Ok(())
    };
    settle(&mut desktop, &mut keeper)?;
    let manager = keeper.manager.clone().ok_or("no clipboard control")?;
    let seat = keeper.seat.clone().ok_or("no seat")?;
    let device = manager.get_data_device(&seat, &qh, ());
    let offer = |mark: &str| {
        let source = manager.create_data_source(&qh, ());
        source.offer(mark.to_owned());
        device.set_selection(Some(&source));
    };

    // Empty, and its own offer: both go through, and the first one is cancelled.
    offer("old/one");
    offer("old/two");
    settle(&mut desktop, &mut keeper)?;
    check(keeper.cancelled == 1, "it cannot replace its own offer")?;
    let mut writer = desktop.open()?;
    check(desktop.is_offered(&mut writer)?, "nothing is offered")?;
    check(types_of(&writer) == ["old/two"], "not its second offer")?;

    // A program copies; the keeper, who has not heard of it, comes a moment later.
    desktop.copy(&mut writer, &[(TEXT, "new")])?;
    offer("old/three");
    device.set_selection(None);
    settle(&mut desktop, &mut keeper)?;
    check(keeper.cancelled == 3, "it was not told that it is too late")?;
    desktop.settle(&mut writer)?;
    check(types_of(&writer) == [TEXT], "the new copy was replaced")?;

    // Nor while the session is locked, not even its own.
    desktop.clear(&mut writer)?;
    offer("old/four");
    settle(&mut desktop, &mut keeper)?;
    let lock = Lock::close(&mut desktop.server)?;
    offer("old/five");
    settle(&mut desktop, &mut keeper)?;
    check(keeper.cancelled == 4, "it was let in while locked")?;
    lock.open(&mut desktop.server)?;
    desktop.settle(&mut writer)?;
    check(types_of(&writer) == ["old/four"], "changed while locked")
}

#[test]
fn with_clear_on_lock_a_kept_copy_that_the_keeper_offers_is_dropped() -> TestResult {
    let mut desktop = Desktop::start_with("c9", "[clipboard]\nclear_on_lock = true\n")?;
    let _keeper = desktop.keeper()?;
    let mut writer = desktop.open()?;
    desktop.copy_and_wait(&mut writer, &[(TEXT, "before the lock")], 1)?;
    drop(writer);
    let mut reader = desktop.open_and_wait_for_offer()?;
    check(reader.app.offered.is_some(), "the keeper did not take over")?;

    let lock = Lock::close(&mut desktop.server)?;
    desktop.idle(Duration::from_millis(300), |_| false)?;
    lock.open(&mut desktop.server)?;
    check(
        !desktop.is_offered(&mut reader)?,
        "the copy is still offered after the lock",
    )?;

    // Afterwards it works as before.
    desktop.copy_and_wait(&mut reader, &[(TEXT, "after the lock")], 1)?;
    check(reader.app.asked == [TEXT], "nothing is read after the lock")?;
    drop(reader);
    let mut third = desktop.open_and_wait_for_offer()?;
    check(
        desktop.paste(&mut third, TEXT)? == "after the lock",
        "the copy after the lock did not stay",
    )
}

#[test]
fn with_clear_on_lock_a_kept_copy_whose_program_still_runs_is_dropped() -> TestResult {
    let mut desktop = Desktop::start_with("c10", "[clipboard]\nclear_on_lock = true\n")?;
    let _keeper = desktop.keeper()?;
    let mut writer = desktop.open()?;
    desktop.copy_and_wait(&mut writer, &[(TEXT, "before the lock")], 1)?;
    let lock = Lock::close(&mut desktop.server)?;
    desktop.idle(Duration::from_millis(300), |_| false)?;
    lock.open(&mut desktop.server)?;
    // The program itself still has it; the keeper does not.
    check(
        desktop.is_offered(&mut writer)?,
        "the program's copy is gone",
    )?;
    drop(writer);
    let mut reader = desktop.open()?;
    check(
        !desktop.is_offered(&mut reader)?,
        "the keeper kept the copy",
    )
}

#[test]
fn a_keeper_that_comes_while_the_session_is_locked_reads_nothing() -> TestResult {
    let mut desktop = Desktop::start("c11")?;
    let mut writer = desktop.open()?;
    desktop.copy(&mut writer, &[(TEXT, "git status")])?;
    let lock = Lock::close(&mut desktop.server)?;
    let _keeper = desktop.keeper()?;
    let _ = desktop.work(&mut writer, Duration::from_millis(300), |_, _| false)?;
    check(writer.app.asked.is_empty(), "it was read while locked")?;
    lock.open(&mut desktop.server)
}

#[test]
fn nothing_is_read_during_privacy_blackout_and_what_was_kept_stays() -> TestResult {
    let mut desktop = Desktop::start("c12")?;
    let _keeper = desktop.keeper()?;
    let mut writer = desktop.open()?;
    desktop.copy_and_wait(&mut writer, &[(TEXT, "before")], 1)?;
    toggle_blackout(&mut desktop)?;
    drop(writer);
    let mut reader = desktop.open_and_wait_for_offer()?;
    check(
        desktop.paste(&mut reader, TEXT)? == "before",
        "what was kept is gone in blackout",
    )?;

    desktop.copy(&mut reader, &[(TEXT, "in private")])?;
    let _ = desktop.work(&mut reader, Duration::from_millis(300), |_, _| false)?;
    check(reader.app.asked.is_empty(), "it was read during blackout")?;
    toggle_blackout(&mut desktop)?;
    let _ = desktop.work(&mut reader, Duration::from_millis(300), |_, _| false)?;
    check(reader.app.asked.is_empty(), "it was read after blackout")?;
    drop(reader);
    let mut third = desktop.open()?;
    check(
        !desktop.is_offered(&mut third)?,
        "something came back in place of the private copy",
    )
}

#[test]
fn a_clipboard_cleared_on_purpose_stays_clear() -> TestResult {
    let mut desktop = Desktop::start("c13")?;
    let _keeper = desktop.keeper()?;
    // Cleared by the program that copied.
    let mut writer = desktop.open()?;
    desktop.copy_and_wait(&mut writer, &[(TEXT, "for ten seconds")], 1)?;
    desktop.clear(&mut writer)?;
    let _ = desktop.work(&mut writer, Duration::from_millis(300), |_, _| false)?;
    drop(writer);
    let mut second = desktop.open()?;
    check(!desktop.is_offered(&mut second)?, "the copy came back")?;

    // Cleared while the keeper offers it.
    desktop.copy_and_wait(&mut second, &[(TEXT, "again")], 1)?;
    drop(second);
    let mut third = desktop.open_and_wait_for_offer()?;
    check(third.app.offered.is_some(), "the keeper did not take over")?;
    desktop.clear(&mut third)?;
    let _ = desktop.work(&mut third, Duration::from_millis(300), |_, _| false)?;
    check(third.app.offered.is_none(), "the kept copy came back")?;

    // A clear followed at once by a copy loses nothing.
    desktop.clear(&mut third)?;
    desktop.copy_and_wait(&mut third, &[(TEXT, "new")], 1)?;
    drop(third);
    let mut fourth = desktop.open_and_wait_for_offer()?;
    check(
        desktop.paste(&mut fourth, TEXT)? == "new",
        "the new copy is lost",
    )
}

/// A keeper that does one thing at a time when told to, so that a test can put events between
/// what it hears and what it does.
struct HeldKeeper {
    /// How many turns it may do; a negative number is no limit.
    turns: Arc<AtomicI32>,
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl HeldKeeper {
    fn start(desktop: &mut Desktop) -> Result<Self, Box<dyn std::error::Error>> {
        let turns = Arc::new(AtomicI32::new(-1));
        let stop = Arc::new(AtomicBool::new(false));
        let (left, end) = (Arc::clone(&turns), Arc::clone(&stop));
        let channel = Channel::new(desktop.channel.keepers.try_clone()?);
        let thread = std::thread::spawn(move || {
            let mut history = History::default();
            let connection = loop {
                match channel.take() {
                    Ok(news) if news.connection.is_some() => break news.connection,
                    Ok(_) if !end.load(Ordering::SeqCst) => {
                        std::thread::sleep(Duration::from_millis(2));
                    }
                    _ => return,
                }
            };
            let Some(Ok(mut session)) = connection.map(|c| Session::on(c, &mut history)) else {
                return;
            };
            while !end.load(Ordering::SeqCst) {
                let turns = left.load(Ordering::SeqCst);
                if turns == 0 {
                    std::thread::sleep(Duration::from_millis(1));
                    continue;
                }
                if session
                    .turn_with(Duration::from_millis(20), Some(&channel))
                    .is_err()
                {
                    return;
                }
                if turns > 0 {
                    left.fetch_sub(1, Ordering::SeqCst);
                }
            }
        });
        let keeper = Self {
            turns,
            stop,
            thread: Some(thread),
        };
        desktop.wait_for_keeper()?;
        Ok(keeper)
    }

    /// Lets it do `turns` turns, and waits until it has.
    fn hold_after(&self, turns: i32) -> TestResult {
        self.turns.store(turns, Ordering::SeqCst);
        for _ in 0..5000 {
            if self.turns.load(Ordering::SeqCst) == 0 {
                // One that began before it was held is over, too.
                std::thread::sleep(Duration::from_millis(50));
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        Err("the keeper does not work".into())
    }

    fn go_on(&self) {
        self.turns.store(-1, Ordering::SeqCst);
    }
}

impl Drop for HeldKeeper {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// Goes two steps down the list with the shortcut and lets go. The order to take that entry is
/// on its way to the keeper then. The window is a program that shows nothing.
fn choose_the_third(desktop: &mut Desktop) -> TestResult {
    walk_to_the_third(desktop)?;
    let_go(desktop)
}

fn walk_to_the_third(desktop: &mut Desktop) -> TestResult {
    let program = desktop.dir.join("list");
    install_executable(&program, b"#!/bin/sh\nexec sleep 20\n")?;
    desktop.server.set_clipboard_list_program(program);
    for _ in 0..2 {
        let _ = desktop
            .server
            .simulate_key(KeyModifiers::SUPER, KeySymbol::Letter('v'))?;
        desktop.server.inject_evdev_key(47, false)?;
    }
    Ok(())
}

fn let_go(desktop: &mut Desktop) -> TestResult {
    desktop.server.inject_evdev_key(125, false)?;
    desktop.server.pump_once()?;
    check(!desktop.server.clipboard_list_open(), "nothing was chosen")
}

/// The compositor says what was chosen and ends the window; the keeper may see the end first.
#[test]
fn a_choice_counts_although_the_window_is_gone_before_the_keeper_hears_of_it() -> TestResult {
    let mut desktop = Desktop::start("c24")?;
    let keeper = HeldKeeper::start(&mut desktop)?;
    let mut writer = desktop.open()?;
    for text in ["one", "two", "three"] {
        desktop.copy_and_wait(&mut writer, &[(TEXT, text)], 1)?;
    }
    drop(writer);
    let mut reader = desktop.open_and_wait_for_offer()?;
    walk_to_the_third(&mut desktop)?;
    // The keeper has the open list, and then does nothing until the window is gone.
    keeper.hold_after(3)?;
    let_go(&mut desktop)?;
    std::thread::sleep(Duration::from_millis(200));
    keeper.go_on();
    desktop.work(&mut reader, Duration::from_millis(500), |_, _| false)?;
    let text = desktop.paste(&mut reader, TEXT)?;
    check(text == "one", &format!("pasted {text:?}"))
}

#[test]
fn a_choice_that_the_lock_overtakes_leaves_the_clipboard_at_work() -> TestResult {
    let mut desktop = Desktop::start("c20")?;
    let keeper = HeldKeeper::start(&mut desktop)?;
    let mut writer = desktop.open()?;
    for text in ["one", "two", "three"] {
        desktop.copy_and_wait(&mut writer, &[(TEXT, text)], 1)?;
    }
    drop(writer);
    let mut reader = desktop.open_and_wait_for_offer()?;
    check(desktop.paste(&mut reader, TEXT)? == "three", "setup")?;

    keeper.hold_after(1)?;
    choose_the_third(&mut desktop)?;
    // The lock comes to the compositor before what the keeper makes of the choice.
    let lock = Lock::ask(&mut desktop.server)?;
    keeper.hold_after(1)?;
    let lock = lock.wait(&mut desktop.server)?;
    keeper.go_on();
    desktop.idle(Duration::from_millis(300), |_| false)?;
    reader.app.offered = None;
    lock.open(&mut desktop.server)?;
    check(desktop.is_offered(&mut reader)?, "nothing is offered")?;
    let text = desktop.paste(&mut reader, TEXT)?;
    check(text == "three", &format!("pasted {text:?}"))?;
    // And the keeper knows which copy is the current one.
    choose_the_third(&mut desktop)?;
    desktop.work(&mut reader, Duration::from_millis(300), |_, _| false)?;
    let text = desktop.paste(&mut reader, TEXT)?;
    check(text == "one", &format!("the list is in disorder: {text:?}"))
}

#[test]
fn a_copy_made_right_after_a_choice_is_kept_and_the_choice_is_not() -> TestResult {
    let mut desktop = Desktop::start("c21")?;
    let keeper = HeldKeeper::start(&mut desktop)?;
    let mut writer = desktop.open()?;
    for text in ["one", "two", "three"] {
        desktop.copy_and_wait(&mut writer, &[(TEXT, text)], 1)?;
    }
    keeper.hold_after(1)?;
    choose_the_third(&mut desktop)?;
    desktop.copy(&mut writer, &[(TEXT, "newest")])?;
    keeper.go_on();
    let read = desktop.work(&mut writer, Duration::from_secs(5), |_, run| {
        !run.app.asked.is_empty()
    })?;
    check(read, "the new copy was never read")?;
    desktop.work(&mut writer, Duration::from_millis(300), |_, _| false)?;
    drop(writer);
    let mut reader = desktop.open_and_wait_for_offer()?;
    let text = desktop.paste(&mut reader, TEXT)?;
    check(text == "newest", &format!("pasted {text:?}"))
}

#[test]
fn locking_ends_a_paste_that_is_under_way() -> TestResult {
    let mut desktop = Desktop::start("c22")?;
    let _keeper = desktop.keeper()?;
    let mut writer = desktop.open()?;
    let long = vec![b'x'; 4 * 1024 * 1024];
    desktop.copy_and_wait(&mut writer, &[(TEXT, &long)], 1)?;
    desktop.work(&mut writer, Duration::from_millis(500), |_, _| false)?;
    drop(writer);
    let mut reader = desktop.open_and_wait_for_offer()?;
    let offer = reader.app.offered.as_ref().ok_or("nothing to paste")?;
    let (mut from, to) = UnixStream::pair()?;
    offer.0.receive(TEXT.to_owned(), to.as_fd());
    desktop.settle(&mut reader)?;
    drop(to);
    // The first piece shows that it has begun.
    from.set_read_timeout(Some(Duration::from_secs(10)))?;
    let mut first = [0_u8; 1];
    from.read_exact(&mut first)?;
    let _lock = Lock::close(&mut desktop.server)?;
    desktop.idle(Duration::from_millis(300), |_| false)?;
    let mut rest = Vec::new();
    from.read_to_end(&mut rest)?;
    check(rest.len() + 1 < long.len(), "the paste went on")
}

/// `Ctrl+C` and `Ctrl+V` in many terminal programs run `wl-copy` and `wl-paste`, which open a
/// window for the keyboard and never draw.
#[test]
fn the_real_wl_copy_and_wl_paste_resize_no_window() -> TestResult {
    copy_and_paste_with_the_real_tools("wl-paste", false)
}

#[test]
fn the_real_wl_copy_and_wl_paste_end_no_fullscreen() -> TestResult {
    copy_and_paste_with_the_real_tools("wl-full", true)
}

fn copy_and_paste_with_the_real_tools(name: &str, fullscreen: bool) -> TestResult {
    let mut desktop = Desktop::start(name)?;
    let mut app = desktop.open()?;
    desktop.copy(&mut app, &[(TEXT, "no flicker")])?;
    if fullscreen {
        let _ = desktop
            .server
            .simulate_key(KeyModifiers::SUPER_SHIFT, KeySymbol::Letter('f'))?;
    }
    // It never draws either, so at first it is waited for itself. Then it is in the layout on
    // screen, as the terminal is.
    let settled = desktop.work(&mut app, Duration::from_secs(10), |desktop, _| {
        !desktop.server.state().layout_transaction_pending()
    })?;
    check(settled, "the window is not in the layout")?;
    let _ = desktop.work(&mut app, Duration::from_millis(300), |_, _| false)?;
    let told = app.app.told.clone();
    for tool in [&["wl-paste", "--no-newline"][..], &["wl-copy", "copied"]] {
        let Some((program, args)) = tool.split_first() else {
            continue;
        };
        let spawned = std::process::Command::new(program)
            .args(args)
            .env("XDG_RUNTIME_DIR", &desktop.dir)
            .env("WAYLAND_DISPLAY", DISPLAY)
            .env_remove("DISPLAY")
            .stdin(std::process::Stdio::null())
            .stdout(std::fs::File::create(desktop.dir.join("pasted"))?)
            .spawn();
        let mut child = match spawned {
            Ok(child) => child,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(err) => return Err(err.into()),
        };
        let deadline = Instant::now() + Duration::from_secs(10);
        while child.try_wait()?.is_none() {
            desktop.settle(&mut app)?;
            if Instant::now() > deadline {
                child.kill()?;
                child.wait()?;
                return Err(format!("{program} never ended").into());
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        if program == &"wl-paste" {
            let pasted = std::fs::read_to_string(desktop.dir.join("pasted"))?;
            assert_eq!(pasted, "no flicker");
        }
        let _ = desktop.work(&mut app, Duration::from_millis(300), |_, _| false)?;
        assert_eq!(app.app.told, told, "{program} resized the window");
        let state = desktop.server.state().core.export_wm_state();
        assert_eq!(
            state.windows.iter().any(|window| window.fullscreen),
            fullscreen,
            "after {program}"
        );
    }
    // `wl-copy` stays to serve pastes; another copy ends it.
    desktop.copy(&mut app, &[(TEXT, "the end")])
}

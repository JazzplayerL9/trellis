//! The clipboard keeper (`trellis-clip`) against the real compositor, with real clients.
//!
//! What must hold: what a program copied can still be pasted after that program closed, in
//! every usual text type and with its other kept types; a copy with the password hint is
//! never read beyond the hint and never offered again; the keeper's offer does not lift the
//! mask that Privacy Blackout leaves; nobody but the one keeper sees the data-control global;
//! and the keeper carries what it kept over a restart of the compositor. X11 programs are in
//! `clipboard_keeper_x11_e2e.rs`.

use std::os::unix::net::UnixStream;
use std::time::Duration;

use clipboard_support::{Desktop, HINT, HTML, Running, TEXT, TestResult, check, types_of};
use trellis_clip::channel::Channel;
use trellis_comp::{KeyModifiers, KeySymbol};
use wayland_client::protocol::wl_registry;
use wayland_client::{Connection, Dispatch, EventQueue, QueueHandle};
use wayland_protocols::ext::session_lock::v1::client::{
    ext_session_lock_manager_v1::{self, ExtSessionLockManagerV1},
    ext_session_lock_v1::{self, ExtSessionLockV1},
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

/// A lock screen without a surface.
#[derive(Default)]
struct Locker {
    manager: Option<ExtSessionLockManagerV1>,
}

impl Dispatch<wl_registry::WlRegistry, ()> for Locker {
    fn event(
        locker: &mut Self,
        registry: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        (): &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let wl_registry::Event::Global {
            name, interface, ..
        } = event
            && interface == "ext_session_lock_manager_v1"
        {
            locker.manager = Some(registry.bind(name, 1, qh, ()));
        }
    }
}

impl Dispatch<ExtSessionLockManagerV1, ()> for Locker {
    fn event(
        _: &mut Self,
        _: &ExtSessionLockManagerV1,
        _: ext_session_lock_manager_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ExtSessionLockV1, ()> for Locker {
    fn event(
        _: &mut Self,
        _: &ExtSessionLockV1,
        _: ext_session_lock_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

/// The locked session; [`Lock::open`] unlocks it.
struct Lock {
    connection: Connection,
    queue: EventQueue<Locker>,
    locker: Locker,
    object: Option<ExtSessionLockV1>,
}

impl Lock {
    fn settle(&mut self, desktop: &mut Desktop) -> TestResult {
        for _ in 0..4 {
            self.connection.flush()?;
            desktop.server.pump_once()?;
            if let Some(guard) = self.queue.prepare_read() {
                let _ = guard.read_without_dispatch();
            }
            self.queue.dispatch_pending(&mut self.locker)?;
        }
        Ok(())
    }

    fn close(desktop: &mut Desktop) -> Result<Self, Box<dyn std::error::Error>> {
        let stream = UnixStream::connect(desktop.server.socket_path())?;
        let connection = Connection::from_socket(stream)?;
        let queue = connection.new_event_queue();
        let qh = queue.handle();
        let _registry = connection.display().get_registry(&qh, ());
        let mut this = Self {
            connection,
            queue,
            locker: Locker::default(),
            object: None,
        };
        this.settle(desktop)?;
        let manager = this.locker.manager.as_ref().ok_or("no lock manager")?;
        this.object = Some(manager.lock(&qh, ()));
        this.settle(desktop)?;
        check(desktop.server.state().is_session_locked(), "not locked")?;
        Ok(this)
    }

    fn open(mut self, desktop: &mut Desktop) -> TestResult {
        self.object.take().ok_or("no lock")?.unlock_and_destroy();
        self.settle(desktop)?;
        check(!desktop.server.state().is_session_locked(), "still locked")
    }
}

fn toggle_blackout(desktop: &mut Desktop) -> TestResult {
    desktop
        .server
        .simulate_key(KeyModifiers::SUPER_SHIFT, KeySymbol::Letter('p'))?;
    Ok(())
}

#[test]
fn locking_drops_a_kept_copy_that_the_keeper_offers() -> TestResult {
    let mut desktop = Desktop::start("c9")?;
    let _keeper = desktop.keeper()?;
    let mut writer = desktop.open()?;
    desktop.copy_and_wait(&mut writer, &[(TEXT, "before the lock")], 1)?;
    drop(writer);
    let mut reader = desktop.open_and_wait_for_offer()?;
    check(reader.app.offered.is_some(), "the keeper did not take over")?;

    let lock = Lock::close(&mut desktop)?;
    desktop.idle(Duration::from_millis(300), |_| false)?;
    lock.open(&mut desktop)?;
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
fn locking_drops_a_kept_copy_whose_program_still_runs() -> TestResult {
    let mut desktop = Desktop::start("c10")?;
    let _keeper = desktop.keeper()?;
    let mut writer = desktop.open()?;
    desktop.copy_and_wait(&mut writer, &[(TEXT, "before the lock")], 1)?;
    let lock = Lock::close(&mut desktop)?;
    desktop.idle(Duration::from_millis(300), |_| false)?;
    lock.open(&mut desktop)?;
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
    let lock = Lock::close(&mut desktop)?;
    let _keeper = desktop.keeper()?;
    let _ = desktop.work(&mut writer, Duration::from_millis(300), |_, _| false)?;
    check(writer.app.asked.is_empty(), "it was read while locked")?;
    lock.open(&mut desktop)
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

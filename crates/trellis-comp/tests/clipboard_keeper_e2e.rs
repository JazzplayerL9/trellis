//! The clipboard keeper (`trellis-clip`) against the real compositor, with real clients.
//!
//! What must hold: what a program copied can still be pasted after that program closed, in
//! every usual text type and with its other kept types; a copy with the password hint is
//! never read beyond the hint and never offered again; the keeper's offer does not lift the
//! mask that Privacy Blackout leaves; nobody but the one keeper sees the data-control global;
//! and the keeper carries what it kept over a restart of the compositor. X11 programs are in
//! `clipboard_keeper_x11_e2e.rs`.

use std::time::Duration;

use clipboard_support::{Desktop, HINT, HTML, Running, TEXT, TestResult, check, types_of};
use trellis_clip::channel::Channel;
use trellis_comp::{KeyModifiers, KeySymbol};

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

//! Tray tests with badly behaved apps, on a private `dbus-daemon` (see [`super::bus_tests`]):
//! signal floods, huge icons, and apps that answer clicks late or not at all.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use futures_util::StreamExt as _;
use trellis_test_support::PrivateBus;
use zbus::object_server::SignalEmitter;
use zbus::zvariant::as_value::Serialize as AsValue;
use zbus::{Connection, MessageStream};

use super::bus_tests::{
    FakeItem, TestResult, connect_and_wait_for_watcher, empty_search, register, runtime,
    serve_with_menu, wait_call, wait_model,
};
use super::host::{CALL_TIMEOUT, FALLBACK_WINDOW, MAX_PROPS_BYTES};
use super::{ItemStatus, TrayCommand, TrayHandle, spawn_tray_on};

fn item(calls: &Arc<Mutex<Vec<String>>>, status: &Arc<Mutex<String>>) -> FakeItem {
    FakeItem {
        title: "Busy".to_owned(),
        argb: [255, 255, 0, 0],
        is_menu: false,
        status: Arc::clone(status),
        menu: Some("/MenuBar"),
        calls: Arc::clone(calls),
    }
}

#[test]
fn a_flood_of_change_signals_neither_stalls_the_tray_nor_is_read_one_by_one() -> TestResult {
    const SIGNALS: usize = 600;
    let bus = PrivateBus::start("flood")?;
    let tray = spawn_tray_on(Some(bus.address().to_owned()), empty_search(), || {});
    let rt = runtime()?;
    let calls = Arc::new(Mutex::new(Vec::new()));
    let status = Arc::new(Mutex::new("Active".to_owned()));
    let name = format!("org.kde.StatusNotifierItem-{}-7", std::process::id());
    let conn = rt.block_on(serve_with_menu(bus.address(), item(&calls, &status), &name))?;
    wait_model(&tray, "item listed", |m| m.items.len() == 1)?;

    let started = Instant::now();
    rt.block_on(async {
        let emitter = SignalEmitter::new(&conn, "/StatusNotifierItem")?;
        for n in 0..SIGNALS {
            // The last change must not get lost in the coalescing.
            if n + 1 == SIGNALS
                && let Ok(mut s) = status.lock()
            {
                "NeedsAttention".clone_into(&mut s);
            }
            FakeItem::new_status(&emitter, "x").await?;
        }
        Ok::<_, zbus::Error>(())
    })?;
    wait_model(&tray, "the last status", |m| {
        m.items
            .first()
            .is_some_and(|i| i.status == ItemStatus::NeedsAttention)
    })?;
    assert!(
        started.elapsed() < CALL_TIMEOUT,
        "a read had to time out first: {:?}",
        started.elapsed()
    );
    let reads = calls
        .lock()
        .map_err(|_| "calls")?
        .iter()
        .filter(|c| *c == "read")
        .count();
    assert!(reads < SIGNALS / 4, "{reads} reads for {SIGNALS} signals");
    Ok(())
}

/// Peak resident memory of this process, in KiB.
fn peak_rss_kib() -> Result<u64, Box<dyn std::error::Error>> {
    Ok(std::fs::read_to_string("/proc/self/status")?
        .lines()
        .find_map(|l| l.strip_prefix("VmHWM:"))
        .and_then(|v| v.split_whitespace().next())
        .ok_or("no VmHWM")?
        .parse()?)
}

/// A byte array encoded in one go: one element at a time, an unoptimized build under load can
/// take longer than [`CALL_TIMEOUT`].
struct Bytes(Vec<u8>);

impl serde::Serialize for Bytes {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_bytes(&self.0)
    }
}

impl zbus::zvariant::Type for Bytes {
    const SIGNATURE: &'static zbus::zvariant::Signature = <Vec<u8>>::SIGNATURE;
}

/// Registers an app that answers `GetAll` with one opaque white `side`×`side` icon. The reply
/// is encoded from typed data: zbus's own property support would build a `Value` per byte.
async fn serve_big_icon(address: &str, side: i32) -> zbus::Result<Connection> {
    let conn = connect_and_wait_for_watcher(address).await?;
    let mut calls = MessageStream::from(&conn);
    let peer = conn.clone();
    tokio::spawn(async move {
        while let Some(Ok(msg)) = calls.next().await {
            let header = msg.header();
            if header.member().map(zbus::names::MemberName::as_str) == Some("GetAll") {
                let bytes = usize::try_from(side * side * 4).unwrap_or(0);
                let icons = vec![(side, side, Bytes(vec![255_u8; bytes]))];
                let props = HashMap::from([("IconPixmap", AsValue(&icons))]);
                let _ = peer.reply(&header, &props).await;
            }
        }
    });
    register(&conn, "/StatusNotifierItem").await?;
    Ok(conn)
}

#[test]
fn big_icons_are_decoded_without_a_value_per_byte_and_huge_ones_refused() -> TestResult {
    let bus = PrivateBus::start("big")?;
    let tray = spawn_tray_on(Some(bus.address().to_owned()), empty_search(), || {});
    let rt = runtime()?;
    let huge_side = 1500;
    assert!(usize::try_from(huge_side * huge_side * 4)? > MAX_PROPS_BYTES);
    let huge = rt.block_on(serve_big_icon(bus.address(), huge_side))?;
    let before = peak_rss_kib()?;
    let big = rt.block_on(serve_big_icon(bus.address(), 1024))?;
    let m = wait_model(&tray, "the 1024 px icon", |m| !m.items.is_empty())?;
    let grown = peak_rss_kib()?.saturating_sub(before);
    assert!(grown < 120 * 1024, "decoding 4 MiB took {grown} KiB");

    let key = format!(
        "{}/StatusNotifierItem",
        big.unique_name().ok_or("unique name")?
    );
    assert_eq!(m.items.len(), 1, "only the acceptable item is listed");
    let first = m.items.first().ok_or("item")?;
    assert_eq!(first.key, key);
    assert_eq!(
        first.icon.as_ref().map(|i| i.pixel(3, 3)),
        Some([255, 255, 255, 255])
    );
    // The huge reply must not be listed later either; decoding it would take a while here.
    let end = Instant::now() + CALL_TIMEOUT + Duration::from_secs(3);
    while Instant::now() < end {
        let listed = tray.model.lock().map_err(|_| "model")?.items.len();
        assert_eq!(listed, 1, "the huge reply was accepted");
        std::thread::sleep(Duration::from_millis(50));
    }
    drop(huge);
    Ok(())
}

/// Watches for `time` that no menu opens.
fn no_menu_for(tray: &TrayHandle, time: Duration, why: &str) -> TestResult {
    let end = Instant::now() + time;
    while Instant::now() < end {
        if tray.model.lock().map_err(|_| "model")?.menu.is_some() {
            return Err(format!("a menu opened {why}").into());
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    Ok(())
}

#[test]
fn only_a_prompt_refusal_of_activate_opens_the_menu() -> TestResult {
    let bus = PrivateBus::start("slow")?;
    let tray = spawn_tray_on(Some(bus.address().to_owned()), empty_search(), || {});
    let rt = runtime()?;
    let calls = Arc::new(Mutex::new(Vec::new()));
    let status = Arc::new(Mutex::new("Active".to_owned()));
    let name = format!("org.kde.StatusNotifierItem-{}-8", std::process::id());
    let _conn = rt.block_on(serve_with_menu(bus.address(), item(&calls, &status), &name))?;
    wait_model(&tray, "item listed", |m| m.items.len() == 1)?;
    let key = format!("{name}/StatusNotifierItem");
    // `x < 0`: the app refuses after `y` milliseconds.
    let activate = |y: i32| {
        tray.send(TrayCommand::Activate {
            key: key.clone(),
            x: -1,
            y,
        });
    };
    let margin = Duration::from_millis(500);

    // Refused after the user already clicked something else.
    activate(300);
    wait_call(&calls, "Activate -1 300")?;
    tray.send(TrayCommand::SecondaryActivate {
        key: key.clone(),
        x: 1,
        y: 1,
    });
    no_menu_for(
        &tray,
        Duration::from_millis(300) + margin,
        "after a later click",
    )?;

    // Refused, but long after the click.
    let late = FALLBACK_WINDOW + Duration::from_millis(200);
    activate(i32::try_from(late.as_millis())?);
    no_menu_for(&tray, late + margin, "long after the click")?;

    // No answer within the call timeout.
    let hung = CALL_TIMEOUT + Duration::from_secs(5);
    activate(i32::try_from(hung.as_millis())?);
    no_menu_for(&tray, CALL_TIMEOUT + margin, "after a timeout")?;

    // A prompt refusal still does.
    activate(0);
    wait_model(&tray, "the fallback menu", |m| m.menu.is_some())?;
    Ok(())
}

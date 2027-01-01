//! Isolated real-Wayland E2E test for `trellis-shell`'s `ext-session-lock-v1` locker.
//!
//! Spawns an in-process headless `trellis-comp` Wayland server, drives `run_session_locker` over
//! an explicit Unix socket with a mock [`Authenticator`], verifies `Privacy Blackout` +
//! `LockSurface` engagement, sends a rejected password via compositor `wl_keyboard` events,
//! then sends the accepted password and asserts clean session unlock.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use trellis_comp::HeadlessWaylandServer;
use trellis_proto::TrellisConfig;
use trellis_shell::pam::Authenticator;
use trellis_shell::text::TextRenderer;
use trellis_shell::{AuthVisualState, LiveTheme, SessionLockOptions, run_session_locker};

struct MockAuthenticator {
    attempts: Arc<Mutex<Vec<String>>>,
}

impl Authenticator for MockAuthenticator {
    fn authenticate(&self, username: &str, password: &str) -> Result<(), String> {
        if username != "testuser" {
            return Err(format!("unexpected username: {username}"));
        }
        if let Ok(mut guard) = self.attempts.lock() {
            guard.push(password.to_owned());
        }
        if password == "open-sesame" {
            Ok(())
        } else {
            Err(String::from("Authentication failure"))
        }
    }
}

/// The bundled test font, so the lock card never depends on the host's fonts.
fn bundled_test_font() -> Result<Arc<TextRenderer>, Box<dyn std::error::Error>> {
    let font = std::fs::read(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fonts/NotoSans-TestSubset.ttf"
    ))?;
    Ok(Arc::new(TextRenderer::from_font_data(vec![(
        Arc::from(font),
        0,
        "test subset".to_owned(),
    )])?))
}

fn isolated_dir(label: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    std::env::temp_dir().join(format!(
        "trellis-lock-e2e-{label}-{}-{nanos}",
        std::process::id()
    ))
}

const fn ascii_to_evdev(ch: char) -> Option<u32> {
    match ch {
        'a' => Some(30),
        'b' => Some(48),
        'd' => Some(32),
        'e' => Some(18),
        'm' => Some(50),
        'n' => Some(49),
        'o' => Some(24),
        'p' => Some(25),
        's' => Some(31),
        '-' => Some(12),
        '\n' => Some(28),
        _ => None,
    }
}

fn send_word_and_enter(
    srv: &Arc<Mutex<HeadlessWaylandServer>>,
    word: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    for ch in word.chars().chain(std::iter::once('\n')) {
        let Some(code) = ascii_to_evdev(ch) else {
            return Err(format!("missing evdev mapping for '{ch}'").into());
        };
        let mut guard = srv.lock().map_err(|_| "compositor mutex poisoned")?;
        guard.inject_evdev_key(code, true)?;
        guard.inject_evdev_key(code, false)?;
        drop(guard);
        thread::sleep(Duration::from_millis(5));
    }
    Ok(())
}

fn wait_until<F: FnMut() -> bool>(timeout: Duration, mut pred: F) -> bool {
    let deadline = std::time::Instant::now() + timeout;
    while std::time::Instant::now() < deadline {
        if pred() {
            return true;
        }
        thread::sleep(Duration::from_millis(15));
    }
    pred()
}

fn wait_for_denied(status_rx: &mpsc::Receiver<AuthVisualState>) -> bool {
    let deadline = std::time::Instant::now() + Duration::from_secs(3);
    while std::time::Instant::now() < deadline {
        if let Ok(state) = status_rx.recv_timeout(Duration::from_millis(200))
            && matches!(state, AuthVisualState::Denied(_))
        {
            return true;
        }
    }
    false
}

/// Pumps the shared compositor every 2 ms until the returned flag is set.
fn spawn_pump(
    server: &Arc<Mutex<HeadlessWaylandServer>>,
) -> (Arc<AtomicBool>, thread::JoinHandle<()>) {
    let stop = Arc::new(AtomicBool::new(false));
    let pump_stop = Arc::clone(&stop);
    let pump_srv = Arc::clone(server);
    let handle = thread::spawn(move || {
        while !pump_stop.load(Ordering::Acquire) {
            if let Ok(mut guard) = pump_srv.lock() {
                let _ = guard.pump_once();
                let _ = guard.send_frame_callbacks();
            }
            thread::sleep(Duration::from_millis(2));
        }
    });
    (stop, handle)
}

#[test]
fn ext_session_lock_engages_rejects_bad_password_then_unlocks()
-> Result<(), Box<dyn std::error::Error>> {
    let dir = isolated_dir("unlock");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir)?;

    let server = HeadlessWaylandServer::bind_in_dir(
        &dir,
        "wayland-trellis-lock-e2e-0",
        TrellisConfig::default(),
        800,
        600,
    )?;
    let socket_path = server.socket_path().to_string_lossy().into_owned();
    let comp_shared = Arc::new(Mutex::new(server));

    let (stop_pump, pump_handle) = spawn_pump(&comp_shared);

    let attempts = Arc::new(Mutex::new(Vec::<String>::new()));
    let (ready_tx, ready_rx) = mpsc::channel();
    let (status_tx, status_rx) = mpsc::channel();
    let (done_tx, done_rx) = mpsc::channel();
    let auth = Arc::new(MockAuthenticator {
        attempts: Arc::clone(&attempts),
    });
    let text = bundled_test_font()?;
    let locker_handle = thread::spawn(move || {
        let res = run_session_locker(SessionLockOptions {
            wayland_socket: Some(socket_path),
            username: String::from("testuser"),
            theme: LiveTheme::new(TrellisConfig::default().theme),
            text,
            font_loader: None,
            authenticator: auth,
            enable_fprintd: false,
            fingerprint_finger: None,
            ready_tx: Some(ready_tx),
            status_tx: Some(status_tx),
        });
        let _ = done_tx.send(res);
    });

    ready_rx
        .recv_timeout(Duration::from_secs(5))
        .map_err(|_| "timed out waiting for lock surface activation")?;

    // Give the compositor one brief dispatch turn to record the committed SHM surface.
    let locked_ready = wait_until(Duration::from_secs(2), || {
        comp_shared.lock().is_ok_and(|g| {
            g.state().is_session_locked()
                && g.state().lock_surface_count() >= 1
                && g.state().is_lock_surface_committed()
                && g.state().core.privacy_gate().state().active
        })
    });
    assert!(
        locked_ready,
        "compositor did not confirm locked surface + privacy blackout"
    );

    // Wrong password keeps session locked and transitions UI to Denied.
    send_word_and_enter(&comp_shared, "bad")?;
    let saw_bad_attempt = wait_until(Duration::from_secs(3), || {
        attempts.lock().is_ok_and(|list| list.as_slice() == ["bad"])
    });
    assert!(
        saw_bad_attempt,
        "mock authenticator did not receive rejected attempt"
    );
    let denied_ok = wait_for_denied(&status_rx);
    assert!(
        denied_ok,
        "lock UI did not transition to AuthVisualState::Denied"
    );
    let still_locked = comp_shared
        .lock()
        .is_ok_and(|g| g.state().is_session_locked());
    assert!(
        still_locked,
        "session must remain locked after rejected password"
    );

    // Accepted password unlocks and exits locker cleanly.
    send_word_and_enter(&comp_shared, "open-sesame")?;
    let locker_result = done_rx
        .recv_timeout(Duration::from_secs(5))
        .map_err(|_| "timed out waiting for locker thread to unlock and exit")?;
    let _ = locker_handle.join();
    assert!(
        locker_result.is_ok(),
        "locker exited with error: {locker_result:?}"
    );

    let unlocked = wait_until(Duration::from_secs(3), || {
        comp_shared
            .lock()
            .is_ok_and(|g| !g.state().is_session_locked() && g.state().lock_surface_count() == 0)
    });
    assert!(unlocked, "compositor did not observe unlock_and_destroy");

    let recorded = attempts.lock().map_or_else(|_| Vec::new(), |g| g.clone());
    assert_eq!(recorded, vec!["bad", "open-sesame"]);

    stop_pump.store(true, Ordering::Release);
    let _ = pump_handle.join();
    let _ = std::fs::remove_dir_all(&dir);
    Ok(())
}

/// The locker requests the lock before it looks for a font: a font lookup that never finishes
/// (here: until the test lets it) must not leave the desktop unlocked. The card is redrawn
/// once the font is there.
#[test]
fn the_lock_does_not_wait_for_the_font() -> Result<(), Box<dyn std::error::Error>> {
    let dir = isolated_dir("font");
    std::fs::create_dir_all(&dir)?;
    let server = HeadlessWaylandServer::bind_in_dir(
        &dir,
        "wayland-trellis-lock-font-0",
        TrellisConfig::default(),
        800,
        600,
    )?;
    let socket_path = server.socket_path().to_string_lossy().into_owned();
    let comp = Arc::new(Mutex::new(server));
    let (stop_pump, pump_handle) = spawn_pump(&comp);

    let (ready_tx, ready_rx) = mpsc::channel();
    let (font_go, font_wait) = mpsc::channel::<()>();
    let font = bundled_test_font()?;
    thread::spawn(move || {
        run_session_locker(SessionLockOptions {
            wayland_socket: Some(socket_path),
            username: String::from("testuser"),
            theme: LiveTheme::new(TrellisConfig::default().theme),
            text: Arc::new(TextRenderer::pixel_fallback()),
            font_loader: Some(Box::new(move || {
                let _ = font_wait.recv_timeout(Duration::from_secs(20));
                font
            })),
            authenticator: Arc::new(MockAuthenticator {
                attempts: Arc::default(),
            }),
            enable_fprintd: false,
            fingerprint_finger: None,
            ready_tx: Some(ready_tx),
            status_tx: None,
        })
    });
    let frame = || {
        comp.lock().ok().map(|g| {
            let black = trellis_proto::config::RgbaColor {
                r: 0,
                g: 0,
                b: 0,
                a: 255,
            };
            let mut fb = trellis_comp::headless_render::Framebuffer::new(800, 600, black);
            g.state().composite_shm_overlays(&mut fb);
            // The card's title only: the clock below it may tick.
            (170..205_u32)
                .flat_map(|y| (0..800_u32).map(move |x| (x, y)))
                .map(|(x, y)| fb.get_pixel(x, y))
                .collect::<Vec<_>>()
        })
    };

    ready_rx
        .recv_timeout(Duration::from_secs(5))
        .map_err(|_| "the lock waited for the font")?;
    let locked = wait_until(Duration::from_secs(2), || {
        comp.lock()
            .is_ok_and(|g| g.state().is_session_locked() && g.state().is_lock_surface_committed())
    });
    assert!(locked);
    let before = frame();
    font_go.send(())?;
    let upgraded = wait_until(Duration::from_secs(3), || frame() != before);
    assert!(upgraded, "the card was not redrawn with the loaded font");

    stop_pump.store(true, Ordering::Release);
    let _ = pump_handle.join();
    let _ = std::fs::remove_dir_all(&dir);
    Ok(())
}

//! Linux-PAM (`libpam`) password verification and concurrent `fprintd` fingerprint watcher.
//!
//! # Architecture
//!
//! Arch's default `/etc/pam.d/system-auth` stack runs `pam_fprintd.so` sequentially *before*
//! `pam_unix.so`, which blocks password entry for 30+ seconds waiting for a finger swipe when
//! no finger is presented. To let users unlock immediately with **either** a password or a
//! fingerprint on the same screen, Trellis uses a dedicated `pam_unix.so` PAM service
//! (`trellis-lock`, falling back to `vlock` or `login`) on a background thread while
//! [`FprintdWatcher`] drives `fprintd-verify` concurrently.

use std::ffi::{CStr, CString};
use std::io::{BufRead, BufReader};
use std::marker::{PhantomData, PhantomPinned};
use std::os::raw::{c_char, c_int, c_void};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::ptr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

const PAM_SUCCESS: c_int = 0;
const PAM_BUF_ERR: c_int = 5;
const PAM_CONV_ERR: c_int = 19;
const PAM_PROMPT_ECHO_OFF: c_int = 1;
const PAM_PROMPT_ECHO_ON: c_int = 2;
const PAM_ERROR_MSG: c_int = 3;
const PAM_TEXT_INFO: c_int = 4;

#[repr(C)]
struct PamHandle {
    _data: [u8; 0],
    _marker: PhantomData<(*mut u8, PhantomPinned)>,
}

#[repr(C)]
struct PamMessage {
    msg_style: c_int,
    msg: *const c_char,
}

#[repr(C)]
struct PamResponse {
    resp: *mut c_char,
    resp_retcode: c_int,
}

#[repr(C)]
struct PamConv {
    conv: Option<
        unsafe extern "C" fn(
            num_msg: c_int,
            msg: *mut *const PamMessage,
            resp: *mut *mut PamResponse,
            appdata_ptr: *mut c_void,
        ) -> c_int,
    >,
    appdata_ptr: *mut c_void,
}

#[link(name = "pam")]
unsafe extern "C" {
    fn pam_start(
        service_name: *const c_char,
        user: *const c_char,
        pam_conversation: *const PamConv,
        pamh: *mut *mut PamHandle,
    ) -> c_int;
    fn pam_authenticate(pamh: *mut PamHandle, flags: c_int) -> c_int;
    fn pam_acct_mgmt(pamh: *mut PamHandle, flags: c_int) -> c_int;
    fn pam_end(pamh: *mut PamHandle, pam_status: c_int) -> c_int;
    fn pam_strerror(pamh: *mut PamHandle, errnum: c_int) -> *const c_char;
}

/// Overwrites all allocated buffer bytes of `secret` with zeros using volatile writes, then clears it.
pub fn zeroize_string(secret: &mut String) {
    // SAFETY: `as_mut_vec` exposes the underlying UTF-8 byte storage, which we zeroize before
    // `clear()` sets length to 0, preserving the UTF-8 invariant.
    let bytes = unsafe { secret.as_mut_vec() };
    zeroize_bytes(bytes);
    bytes.clear();
}

fn zeroize_bytes(bytes: &mut [u8]) {
    for byte in bytes {
        // SAFETY: `byte` is a valid aligned `&mut u8` derived from an exclusive slice.
        unsafe {
            ptr::write_volatile(byte, 0);
        }
    }
    std::sync::atomic::compiler_fence(std::sync::atomic::Ordering::SeqCst);
}

/// Selects the PAM service stack to authenticate against.
///
/// Prefers `trellis-lock` (installed by the Trellis package), then `vlock`, then `login`.
#[must_use]
pub fn select_pam_service() -> &'static str {
    select_pam_service_in(Path::new("/etc/pam.d"))
}

/// Selects the PAM service name present inside `pam_dir`, preferring `trellis-lock` -> `vlock` -> `login`.
#[must_use]
pub fn select_pam_service_in(pam_dir: &Path) -> &'static str {
    if pam_dir.join("trellis-lock").is_file() {
        "trellis-lock"
    } else if pam_dir.join("vlock").is_file() {
        "vlock"
    } else {
        "login"
    }
}

/// Resolves the current session username from `$USER`, `$LOGNAME`, or `getpwuid(geteuid())`.
#[must_use]
pub fn current_username() -> String {
    for key in ["USER", "LOGNAME"] {
        if let Ok(val) = std::env::var(key)
            && !val.trim().is_empty()
        {
            return val;
        }
    }

    // SAFETY: `geteuid()` and `getpwuid()` are standard POSIX calls returning either NULL or a
    // static passwd entry pointer valid until the next `getpw*` call on this thread.
    unsafe {
        let pw = libc::getpwuid(libc::geteuid());
        if !pw.is_null() && !(*pw).pw_name.is_null() {
            let name = CStr::from_ptr((*pw).pw_name).to_string_lossy().into_owned();
            if !name.trim().is_empty() {
                return name;
            }
        }
    }

    String::from("user")
}

/// Password authentication backend used by the session lock screen.
pub trait Authenticator: Send + Sync {
    /// Verifies `password` for `username`, returning `Ok(())` when unlocked.
    ///
    /// # Errors
    ///
    /// Returns a human-readable authentication failure message if verification fails.
    fn authenticate(&self, username: &str, password: &str) -> Result<(), String>;
}

/// Production [`Authenticator`] backed by `libpam`.
#[derive(Debug, Clone)]
pub struct PamAuthenticator {
    service: String,
}

impl PamAuthenticator {
    /// Creates a `PamAuthenticator` bound to `service` (e.g. `"trellis-lock"`).
    #[must_use]
    pub fn new(service: impl Into<String>) -> Self {
        Self {
            service: service.into(),
        }
    }

    /// Creates a `PamAuthenticator` using [`select_pam_service()`].
    #[must_use]
    pub fn for_system() -> Self {
        Self::new(select_pam_service())
    }
}

struct PamSessionGuard {
    handle: *mut PamHandle,
    last_status: c_int,
}

impl Drop for PamSessionGuard {
    fn drop(&mut self) {
        if !self.handle.is_null() {
            // SAFETY: `self.handle` was initialized by `pam_start` and has not yet been closed.
            unsafe {
                let _ = pam_end(self.handle, self.last_status);
            }
        }
    }
}

/// PAM conversation callback called by `libpam` to answer echo-off password prompts.
unsafe extern "C" fn pam_conv_callback(
    num_msg: c_int,
    msg: *mut *const PamMessage,
    resp: *mut *mut PamResponse,
    appdata_ptr: *mut c_void,
) -> c_int {
    let Ok(count) = usize::try_from(num_msg) else {
        return PAM_CONV_ERR;
    };
    if count == 0 || msg.is_null() || resp.is_null() || appdata_ptr.is_null() {
        return PAM_CONV_ERR;
    }

    // SAFETY: `appdata_ptr` points to the caller's live `CString` for the duration of PAM calls.
    let secret = unsafe { &*appdata_ptr.cast::<CString>() };

    // SAFETY: `libc::calloc` allocates an array of `count` zero-initialized `PamResponse` items
    // compatible with `libpam`'s C `free()` contract.
    let responses =
        unsafe { libc::calloc(count, std::mem::size_of::<PamResponse>()) }.cast::<PamResponse>();
    if responses.is_null() {
        return PAM_BUF_ERR;
    }

    let secret_bytes = secret.as_bytes_with_nul();

    for idx in 0..count {
        // SAFETY: `msg` holds `count` readable pointers according to the PAM conversation ABI.
        let msg_ptr = unsafe { *msg.add(idx) };
        if msg_ptr.is_null() {
            // SAFETY: `responses` holds `idx` entries initialized so far.
            unsafe { free_partial_responses(responses, idx) };
            return PAM_CONV_ERR;
        }
        // SAFETY: `msg_ptr` is non-null and points to a valid `PamMessage`.
        let style = unsafe { (*msg_ptr).msg_style };
        match style {
            PAM_PROMPT_ECHO_OFF => {
                // SAFETY: `libc::malloc` + `copy_nonoverlapping` yields a C-heap NUL-terminated
                // copy that PAM itself frees via `free()`.
                let copy = unsafe { libc::malloc(secret_bytes.len()) }.cast::<u8>();
                if copy.is_null() {
                    // SAFETY: `responses` holds `idx` initialized entries.
                    unsafe { free_partial_responses(responses, idx) };
                    return PAM_BUF_ERR;
                }
                // SAFETY: Both pointers are valid for `secret_bytes.len()` non-overlapping bytes.
                unsafe {
                    ptr::copy_nonoverlapping(secret_bytes.as_ptr(), copy, secret_bytes.len());
                    (*responses.add(idx)).resp = copy.cast::<c_char>();
                }
            }
            PAM_PROMPT_ECHO_ON | PAM_ERROR_MSG | PAM_TEXT_INFO => {}
            _ => {
                // SAFETY: `responses` holds `idx` initialized entries.
                unsafe { free_partial_responses(responses, idx) };
                return PAM_CONV_ERR;
            }
        }
    }

    // SAFETY: `resp` is non-null and receives ownership of `responses` on `PAM_SUCCESS`.
    unsafe {
        *resp = responses;
    }
    PAM_SUCCESS
}

unsafe fn free_partial_responses(responses: *mut PamResponse, initialized: usize) {
    for idx in 0..initialized {
        // SAFETY: Entries `< initialized` belong to the aborted allocation above.
        unsafe {
            let ptr = (*responses.add(idx)).resp;
            if !ptr.is_null() {
                libc::free(ptr.cast::<c_void>());
            }
        }
    }
    // SAFETY: `responses` was allocated via `libc::calloc`.
    unsafe {
        libc::free(responses.cast::<c_void>());
    }
}

fn format_pam_error(handle: *mut PamHandle, status: c_int) -> String {
    // SAFETY: `pam_strerror` accepts either a live `PamHandle` or null and returns a static string.
    let raw = unsafe { pam_strerror(handle, status) };
    if raw.is_null() {
        format!("PAM error ({status})")
    } else {
        // SAFETY: `pam_strerror` returns a NUL-terminated C string.
        unsafe { CStr::from_ptr(raw) }
            .to_string_lossy()
            .into_owned()
    }
}

impl Authenticator for PamAuthenticator {
    fn authenticate(&self, username: &str, password: &str) -> Result<(), String> {
        let c_service = CString::new(self.service.as_str())
            .map_err(|err| format!("invalid PAM service name: {err}"))?;
        let c_user =
            CString::new(username).map_err(|err| format!("invalid username for PAM: {err}"))?;
        let c_secret =
            CString::new(password).map_err(|err| format!("password contains NUL byte: {err}"))?;

        let secret_ptr: *const CString = &raw const c_secret;
        let conv = PamConv {
            conv: Some(pam_conv_callback),
            appdata_ptr: secret_ptr.cast_mut().cast::<c_void>(),
        };

        let mut pam_handle: *mut PamHandle = ptr::null_mut();
        // SAFETY: All pointers passed to `pam_start` are valid C strings / structs on the stack.
        let start_rc = unsafe {
            pam_start(
                c_service.as_ptr(),
                c_user.as_ptr(),
                &raw const conv,
                &raw mut pam_handle,
            )
        };
        let mut guard = PamSessionGuard {
            handle: pam_handle,
            last_status: start_rc,
        };

        let outcome = if start_rc == PAM_SUCCESS {
            // SAFETY: `guard.handle` was initialized with `PAM_SUCCESS` by `pam_start`.
            let auth_rc = unsafe { pam_authenticate(guard.handle, 0) };
            guard.last_status = auth_rc;
            if auth_rc == PAM_SUCCESS {
                // SAFETY: Authentication succeeded; check account validity (expiry/lockout).
                let acct_rc = unsafe { pam_acct_mgmt(guard.handle, 0) };
                guard.last_status = acct_rc;
                if acct_rc == PAM_SUCCESS {
                    Ok(())
                } else {
                    Err(format_pam_error(guard.handle, acct_rc))
                }
            } else {
                Err(format_pam_error(guard.handle, auth_rc))
            }
        } else {
            Err(format!(
                "PAM init failed: {}",
                format_pam_error(guard.handle, start_rc)
            ))
        };

        drop(guard);
        let mut raw_secret = c_secret.into_bytes_with_nul();
        zeroize_bytes(&mut raw_secret);
        outcome
    }
}

/// Incremental status emitted by the concurrent `fprintd-verify` fingerprint watcher.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FprintEvent {
    /// The reader has started to look for a finger.
    Ready,
    /// The reader went away; [`Self::Ready`] follows when it is back.
    ReaderLost(String),
    /// Device is ready for a finger touch or swipe.
    Prompt(String),
    /// Scan was unclear and the user should retry.
    Retry(String),
    /// Fingerprint matched the session user (`verify-match`).
    Matched,
    /// Fingerprint scan did not match (`verify-no-match` or hard error).
    Failed(String),
    /// No fingerprint hardware or enrolled prints are available.
    Unavailable,
}

/// Parses one stdout/stderr line from `fprintd-verify` into an [`FprintEvent`].
#[must_use]
pub fn parse_fprintd_line(line: &str) -> Option<FprintEvent> {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();

    if lower.contains("verify-match") {
        Some(FprintEvent::Matched)
    } else if lower.contains("verify-no-match") {
        Some(FprintEvent::Failed(String::from(
            "Fingerprint did not match - try again",
        )))
    } else if lower.contains("verify-retry-scan")
        || lower.contains("verify-swipe-too-short")
        || lower.contains("verify-finger-not-centered")
        || lower.contains("verify-remove-and-retry")
    {
        Some(FprintEvent::Retry(String::from("Retry fingerprint scan")))
    } else if lower.contains("noenrolledprints")
        || lower.contains("no devices")
        || lower.contains("no enrolled")
        || lower.contains("command not found")
    {
        Some(FprintEvent::Unavailable)
    } else if lower.starts_with("verify started") {
        Some(FprintEvent::Ready)
    } else if lower.contains("place your ") || lower.contains("swipe your ") {
        Some(FprintEvent::Prompt(trimmed.to_owned()))
    } else {
        None
    }
}

/// Arguments for `fprintd-verify`: `-f FINGER` when one is chosen, then `--` and the user, so
/// a user name can never be read as an option.
#[must_use]
pub fn fprintd_verify_args(username: &str, finger: Option<&str>) -> Vec<String> {
    let mut args = Vec::new();
    if let Some(finger) = finger {
        args.extend(["-f".to_owned(), finger.to_owned()]);
    }
    args.extend(["--".to_owned(), username.to_owned()]);
    args
}

/// What one `fprintd-verify` run amounted to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "independent facts about one finished process, not a state machine"
)]
pub struct FprintAttempt {
    /// It reported a match.
    pub matched: bool,
    /// It printed anything this module understands, other than that it has started.
    pub saw_any_event: bool,
    /// It said fingerprint unlock cannot work (no reader, nothing enrolled).
    pub saw_unavailable: bool,
    /// The lock screen still listens.
    pub channel_open: bool,
    /// It exited with success.
    pub exit_ok: bool,
    /// It ended within [`FAST_FAILURE`] of starting.
    pub fast: bool,
}

/// What the watcher does after an attempt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FprintNext {
    /// Stop watching.
    Stop,
    /// Start `fprintd-verify` again after this pause.
    RetryAfter(Duration),
    /// The reader went away (fprintd crashed or restarts): say so, then retry after this
    /// pause.
    ReaderLostRetryAfter(Duration),
}

/// An attempt that ends this soon without output means the daemon failed, not the finger.
pub const FAST_FAILURE: Duration = Duration::from_secs(2);

/// Pause before re-arming after an ordinary end (a timeout or a mismatch), short enough to
/// feel continuous and long enough for the "try again" message to be read.
pub const REARM_PAUSE: Duration = Duration::from_millis(650);

/// Longest pause between attempts while the reader is gone.
pub const MAX_READER_BACKOFF: Duration = Duration::from_secs(10);

/// Decides what follows an attempt. `lost_in_row` counts earlier consecutive fast failures.
///
/// A fast failure with no output used to be read as "no fingerprint support" and stopped the
/// watcher for the rest of the lock. On hardware whose libfprint driver crashes `fprintd` on
/// a mismatch (seen with the ELAN `04f3:0c4c` Match-on-Chip reader), that disabled
/// fingerprint unlock after the first bad read. fprintd is D-Bus activated and comes back on
/// the next call, so the watcher now backs off (1, 2, 4, 8, then every 10 seconds) and keeps
/// trying; only a definite "unavailable" answer or a missing `fprintd-verify` stops it.
#[must_use]
pub fn fprint_next(attempt: FprintAttempt, lost_in_row: u32) -> FprintNext {
    if attempt.matched || attempt.saw_unavailable || !attempt.channel_open {
        return FprintNext::Stop;
    }
    if !attempt.saw_any_event && !attempt.exit_ok && attempt.fast {
        let backoff = Duration::from_secs(1_u64 << lost_in_row.min(4));
        return FprintNext::ReaderLostRetryAfter(backoff.min(MAX_READER_BACKOFF));
    }
    FprintNext::RetryAfter(REARM_PAUSE)
}

/// What to tell the user when the reader was lost after `lost_in_row` earlier losses in a row.
///
/// "Restarting" the first time, and once, after a few failed restarts, that
/// the reader is not available. [`FprintEvent::Ready`] takes either back. Between and after those it stays quiet (the retries go on), so
/// a dead reader neither repeats a message every few seconds nor keeps covering the password
/// prompt's own messages.
#[must_use]
pub fn reader_lost_notice(lost_in_row: u32) -> Option<FprintEvent> {
    match lost_in_row {
        0 => Some(FprintEvent::ReaderLost(String::from(
            "Fingerprint reader restarting...",
        ))),
        3 => Some(FprintEvent::ReaderLost(String::from(
            "Fingerprint reader not responding - use your password",
        ))),
        _ => None,
    }
}

/// The pause leaves time for what a system does with the reader when it wakes up (a USB reset,
/// a restart of `fprintd`): a `fprintd-verify` whose daemon ends waits for ever.
const SLEEP_PACE: SleepPace = SleepPace {
    look: Duration::from_secs(1),
    settle: Duration::from_secs(2),
};

/// How long the computer has slept since it started: the clock that counts sleep minus the one
/// that does not.
fn time_asleep() -> Duration {
    let read = |clock| {
        let mut now = libc::timespec {
            tv_sec: 0,
            tv_nsec: 0,
        };
        // SAFETY: `now` is a valid, writable `timespec`.
        let ok = unsafe { libc::clock_gettime(clock, &raw mut now) } == 0;
        if !ok {
            return Duration::ZERO;
        }
        let nanos = u32::try_from(now.tv_nsec).unwrap_or(0);
        Duration::new(u64::try_from(now.tv_sec).unwrap_or(0), nanos)
    };
    // In this order, so that a pause between the two readings cannot look like sleep.
    let with_sleep = read(libc::CLOCK_BOOTTIME);
    with_sleep.saturating_sub(read(libc::CLOCK_MONOTONIC))
}

/// How the watcher deals with sleep.
#[derive(Debug, Clone, Copy)]
struct SleepPace {
    /// How often to look whether the computer has slept.
    look: Duration,
    /// Pause between waking up and the next attempt.
    settle: Duration,
}

/// Whether the computer has woken up since the watcher last asked, and the running attempt.
#[derive(Debug, Default)]
struct Attempts {
    child: Mutex<Option<Child>>,
    woke: AtomicBool,
}

/// Has the watcher start afresh whenever the computer wakes up, until `done` is dropped.
///
/// An attempt from before the sleep may never end. And if one ends while `fprintd` prepares for
/// the sleep, `fprintd` 1.94.5 cannot close the reader (`fp_device_close` refuses while
/// suspended) but forgets that it is open: every later claim fails with "already open" until
/// the daemon ends. The failures before the sleep must not slow down the attempts after it.
fn start_afresh_after_sleep(
    attempts: &Attempts,
    done: &mpsc::Receiver<()>,
    look: Duration,
    asleep: impl Fn() -> Duration,
) {
    let mut before = asleep();
    while done.recv_timeout(look) == Err(RecvTimeoutError::Timeout) {
        let now = asleep();
        if now.saturating_sub(before) >= Duration::from_secs(1) {
            attempts.woke.store(true, Ordering::Release);
            if let Ok(mut guard) = attempts.child.lock()
                && let Some(child) = guard.as_mut()
            {
                let _ = child.kill();
            }
        }
        before = now;
    }
}

/// Background `fprintd-verify` monitor killed automatically when the lock screen exits.
#[derive(Debug)]
pub struct FprintdWatcher {
    attempts: Arc<Attempts>,
    stop: Arc<AtomicBool>,
    reader_thread: Option<JoinHandle<()>>,
    /// Dropped to end the thread that looks for sleep.
    awake: Option<Sender<()>>,
    sleep_thread: Option<JoinHandle<()>>,
}

impl FprintdWatcher {
    /// Spawns `fprintd-verify` for `username`, streaming [`FprintEvent`] updates onto `tx`.
    ///
    /// Automatically re-arms `fprintd-verify` after a mismatch (`verify-no-match`) or reader
    /// timeout so users can keep trying fingerprint unlock alongside password entry. Returns
    /// cleanly when `fprintd-verify` is missing or no prints are enrolled, emitting
    /// [`FprintEvent::Unavailable`].
    #[must_use]
    pub fn spawn(username: &str, finger: Option<&str>, tx: &Sender<FprintEvent>) -> Self {
        let args = fprintd_verify_args(username, finger);
        Self::run("fprintd-verify".into(), args, tx, SLEEP_PACE, time_asleep)
    }

    fn run(
        program: PathBuf,
        args: Vec<String>,
        tx: &Sender<FprintEvent>,
        pace: SleepPace,
        asleep: impl Fn() -> Duration + Send + 'static,
    ) -> Self {
        let attempts = Arc::new(Attempts::default());
        let stop = Arc::new(AtomicBool::new(false));
        let worker = Arc::clone(&attempts);
        let worker_stop = Arc::clone(&stop);
        let worker_tx = tx.clone();

        let handle = thread::spawn(move || {
            let mut lost_in_row = 0_u32;
            while !worker_stop.load(Ordering::Acquire) {
                let started = Instant::now();
                let spawn_result = Command::new(&program)
                    .args(&args)
                    .stdin(Stdio::null())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::null())
                    .spawn();

                let Ok(mut child) = spawn_result else {
                    let _ = worker_tx.send(FprintEvent::Unavailable);
                    break;
                };

                let Some(stdout) = child.stdout.take() else {
                    let _ = child.kill();
                    let _ = child.wait();
                    let _ = worker_tx.send(FprintEvent::Unavailable);
                    break;
                };

                if let Ok(mut guard) = worker.child.lock() {
                    *guard = Some(child);
                } else {
                    let _ = child.kill();
                    let _ = child.wait();
                    break;
                }

                let (matched, saw_any_event, saw_unavailable, channel_open) =
                    stream_fprintd_attempt(stdout, &worker_tx, &worker_stop);

                let exit_ok = worker
                    .child
                    .lock()
                    .ok()
                    .and_then(|mut guard| guard.take().and_then(|mut proc| proc.wait().ok()))
                    .is_some_and(|status| status.success());

                if worker_stop.load(Ordering::Acquire) {
                    break;
                }
                let attempt = FprintAttempt {
                    matched,
                    saw_any_event,
                    saw_unavailable,
                    channel_open,
                    exit_ok,
                    fast: started.elapsed() < FAST_FAILURE,
                };
                let pause = match fprint_next(attempt, lost_in_row) {
                    FprintNext::Stop => break,
                    FprintNext::RetryAfter(pause) => {
                        lost_in_row = 0;
                        pause
                    }
                    FprintNext::ReaderLostRetryAfter(pause) => {
                        let notice = reader_lost_notice(lost_in_row);
                        lost_in_row = lost_in_row.saturating_add(1);
                        if notice.is_some_and(|n| worker_tx.send(n).is_err()) {
                            break;
                        }
                        pause
                    }
                };

                // Pause before re-arming, but not to stop, nor for a sleep that has just ended.
                let mut until = Instant::now() + pause;
                while !worker_stop.load(Ordering::Acquire) {
                    if worker.woke.swap(false, Ordering::AcqRel) {
                        lost_in_row = 0;
                        until = Instant::now() + pace.settle;
                    }
                    if Instant::now() >= until {
                        break;
                    }
                    thread::sleep(Duration::from_millis(50));
                }
            }
        });

        let (awake, done) = mpsc::channel();
        let watched = Arc::clone(&attempts);
        let sleep_thread =
            thread::spawn(move || start_afresh_after_sleep(&watched, &done, pace.look, asleep));

        Self {
            attempts,
            stop,
            reader_thread: Some(handle),
            awake: Some(awake),
            sleep_thread: Some(sleep_thread),
        }
    }
}

fn stream_fprintd_attempt(
    stdout: std::process::ChildStdout,
    worker_tx: &Sender<FprintEvent>,
    worker_stop: &AtomicBool,
) -> (bool, bool, bool, bool) {
    let reader = BufReader::new(stdout);
    let mut matched = false;
    let mut saw_any_event = false;
    let mut saw_unavailable = false;
    let mut channel_open = true;

    for line in reader.lines().map_while(Result::ok) {
        if worker_stop.load(Ordering::Acquire) {
            break;
        }
        if let Some(event) = parse_fprintd_line(&line) {
            // A daemon that starts and then crashes is still a lost reader.
            saw_any_event |= event != FprintEvent::Ready;
            match &event {
                FprintEvent::Matched => matched = true,
                FprintEvent::Unavailable => saw_unavailable = true,
                FprintEvent::Ready
                | FprintEvent::ReaderLost(_)
                | FprintEvent::Prompt(_)
                | FprintEvent::Retry(_)
                | FprintEvent::Failed(_) => {}
            }
            if worker_tx.send(event).is_err() {
                channel_open = false;
                break;
            }
            if matched || saw_unavailable {
                break;
            }
        }
    }

    (matched, saw_any_event, saw_unavailable, channel_open)
}

impl Drop for FprintdWatcher {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        drop(self.awake.take());
        if let Some(handle) = self.sleep_thread.take() {
            let _ = handle.join();
        }
        if let Ok(mut guard) = self.attempts.child.lock()
            && let Some(mut child) = guard.take()
        {
            let _ = child.kill();
            let _ = child.wait();
        }
        if let Some(handle) = self.reader_thread.take() {
            let _ = handle.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::{Arc, mpsc};
    use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

    use super::{
        FprintAttempt, FprintEvent, FprintNext, FprintdWatcher, REARM_PAUSE, SleepPace,
        fprint_next, fprintd_verify_args, parse_fprintd_line, reader_lost_notice,
        select_pam_service_in, zeroize_string,
    };

    #[test]
    fn a_dead_reader_is_mentioned_twice_not_at_every_retry() {
        let said: Vec<u32> = (0..50)
            .filter(|n| reader_lost_notice(*n).is_some())
            .collect();
        assert_eq!(said, [0, 3]);
        assert_ne!(reader_lost_notice(0), reader_lost_notice(3));
    }

    /// A watcher of a shell script that gets a folder of its own as `$1`, and the hours slept.
    fn watch_script(name: &str, script: &str) -> Result<Watched, Box<dyn std::error::Error>> {
        let nanos = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
        let dir = std::env::temp_dir().join(format!("trellis-fprint-{name}-{nanos}"));
        fs::create_dir_all(&dir)?;
        let path = dir.join("verify.sh");
        fs::write(&path, script)?;
        let args = [&path, &dir].map(|path| path.display().to_string());
        let slept = Arc::new(AtomicU64::new(5));
        let clock = Arc::clone(&slept);
        let (tx, events) = mpsc::channel();
        let pace = SleepPace {
            look: Duration::from_millis(10),
            settle: Duration::from_millis(20),
        };
        let watcher = FprintdWatcher::run("/bin/sh".into(), args.to_vec(), &tx, pace, move || {
            Duration::from_secs(3600 * clock.load(Ordering::Relaxed))
        });
        Ok(Watched {
            _watcher: watcher,
            events,
            slept,
            dir,
        })
    }

    struct Watched {
        _watcher: FprintdWatcher,
        events: mpsc::Receiver<FprintEvent>,
        slept: Arc<AtomicU64>,
        dir: PathBuf,
    }

    impl Drop for Watched {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.dir);
        }
    }

    #[test]
    fn a_check_that_hangs_over_a_sleep_is_started_again() -> Result<(), Box<dyn std::error::Error>>
    {
        let script = "if mkdir \"$1/hung\"; then echo 'Place your finger'; exec sleep 60; fi\n\
                      echo 'Verify result: verify-match (done)'\n";
        let watched = watch_script("hangs", script)?;
        let wait = Duration::from_secs(5);
        let first = watched.events.recv_timeout(wait)?;
        assert!(matches!(first, FprintEvent::Prompt(_)));
        // Without a sleep it is left alone: some readers wait for a finger for ever.
        let quiet = watched.events.recv_timeout(Duration::from_millis(900));
        assert!(quiet.is_err());
        watched.slept.fetch_add(1, Ordering::Relaxed);
        assert_eq!(watched.events.recv_timeout(wait)?, FprintEvent::Matched);
        Ok(())
    }

    /// The lines are those of `fprintd-verify` 1.94.5, which never asks for a finger.
    #[test]
    fn a_reader_that_comes_back_says_so() -> Result<(), Box<dyn std::error::Error>> {
        let script = "echo 'Using device /net/reactivated/Fprint/Device/0'\n\
                      if mkdir \"$1/lost\"; then echo 'failed to claim device: busy'; exit 1; fi\n\
                      echo 'Verify started!'; echo 'Verifying: right-index-finger'; exec sleep 60\n";
        let watched = watch_script("returns", script)?;
        let wait = Duration::from_secs(5);
        let lost = watched.events.recv_timeout(wait)?;
        assert!(matches!(lost, FprintEvent::ReaderLost(_)), "{lost:?}");
        assert_eq!(watched.events.recv_timeout(wait)?, FprintEvent::Ready);
        Ok(())
    }

    #[test]
    fn a_reader_that_starts_and_crashes_is_a_lost_reader() -> Result<(), Box<dyn std::error::Error>>
    {
        let watched = watch_script("crashes", "echo 'Verify started!'; exit 1\n")?;
        let wait = Duration::from_secs(5);
        assert_eq!(watched.events.recv_timeout(wait)?, FprintEvent::Ready);
        let lost = watched.events.recv_timeout(wait)?;
        assert!(matches!(lost, FprintEvent::ReaderLost(_)), "{lost:?}");
        Ok(())
    }

    /// The reader fails at once while the computer goes to sleep. Those failures lengthen the
    /// pauses; whoever opens the lid must not have to sit one out.
    #[test]
    fn failures_before_a_sleep_do_not_delay_the_check_after_it()
    -> Result<(), Box<dyn std::error::Error>> {
        let script = "if [ -e \"$1/awake\" ]; then echo 'Verify result: verify-match (done)'\n\
                      else echo x >> \"$1/tries\"; exit 1; fi\n";
        let watched = watch_script("fails", script)?;
        let tries = || {
            fs::read_to_string(watched.dir.join("tries")).map_or(0, |tries| tries.lines().count())
        };
        let deadline = Instant::now() + Duration::from_secs(10);
        while tries() < 3 && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(tries(), 3, "the next pause is four seconds");
        fs::write(watched.dir.join("awake"), "")?;
        watched.slept.fetch_add(1, Ordering::Relaxed);
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            if watched.events.recv_timeout(left)? == FprintEvent::Matched {
                return Ok(());
            }
        }
    }

    #[test]
    fn zeroize_string_clears_all_bytes_and_empties_length() {
        let mut secret = String::from("correct-horse-battery-staple");
        let cap = secret.capacity();
        assert!(cap >= secret.len());

        zeroize_string(&mut secret);

        assert_eq!(secret, "");
        assert_eq!(secret.capacity(), cap);
        // SAFETY: Reading `0..cap` bytes inside the existing allocation verifies zeroization.
        unsafe {
            let raw = std::slice::from_raw_parts(secret.as_ptr(), cap);
            assert!(raw.iter().all(|&byte| byte == 0));
        }
    }

    #[test]
    fn select_pam_service_in_prefers_trellis_lock_then_vlock_then_login() {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |dur| dur.as_nanos());
        let dir = std::env::temp_dir().join(format!("trellis-pam-test-{unique}"));
        let _ = fs::remove_dir_all(&dir);
        assert!(fs::create_dir_all(&dir).is_ok());

        assert_eq!(select_pam_service_in(&dir), "login");

        assert!(fs::write(dir.join("vlock"), "#%PAM-1.0\n").is_ok());
        assert_eq!(select_pam_service_in(&dir), "vlock");

        assert!(fs::write(dir.join("trellis-lock"), "#%PAM-1.0\n").is_ok());
        assert_eq!(select_pam_service_in(&dir), "trellis-lock");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_chosen_finger_is_passed_to_fprintd_verify() {
        assert_eq!(fprintd_verify_args("zj", None), ["--", "zj"]);
        assert_eq!(
            fprintd_verify_args("zj", Some("right-index-finger")),
            ["-f", "right-index-finger", "--", "zj"]
        );
        assert_eq!(fprintd_verify_args("-f", None), ["--", "-f"]);
    }

    #[test]
    fn a_crashed_reader_is_retried_with_backoff_not_abandoned() {
        let ordinary = FprintAttempt {
            matched: false,
            saw_any_event: true,
            saw_unavailable: false,
            channel_open: true,
            exit_ok: false,
            fast: false,
        };
        assert_eq!(
            fprint_next(ordinary, 3),
            FprintNext::RetryAfter(REARM_PAUSE)
        );

        // fprintd crashed: the next verify fails at once with no output.
        let lost = FprintAttempt {
            saw_any_event: false,
            fast: true,
            ..ordinary
        };
        let pauses: Vec<_> = (0..7).map(|n| fprint_next(lost, n)).collect();
        assert_eq!(
            pauses,
            [1, 2, 4, 8, 10, 10, 10]
                .map(|s| FprintNext::ReaderLostRetryAfter(Duration::from_secs(s)))
        );

        // Definite answers still stop it.
        for stop in [
            FprintAttempt {
                matched: true,
                ..lost
            },
            FprintAttempt {
                saw_unavailable: true,
                ..ordinary
            },
            FprintAttempt {
                channel_open: false,
                ..ordinary
            },
        ] {
            assert_eq!(fprint_next(stop, 0), FprintNext::Stop, "{stop:?}");
        }
        // A slow failure without output is an ordinary end (say, the reader timed out).
        assert_eq!(
            fprint_next(
                FprintAttempt {
                    fast: false,
                    ..lost
                },
                0
            ),
            FprintNext::RetryAfter(REARM_PAUSE)
        );
    }

    #[test]
    fn parse_fprintd_line_classifies_match_retry_failure_and_unavailable() {
        assert_eq!(
            parse_fprintd_line("Verify result: verify-match (done)"),
            Some(FprintEvent::Matched)
        );
        assert_eq!(
            parse_fprintd_line("Verify result: verify-no-match (done)"),
            Some(FprintEvent::Failed(String::from(
                "Fingerprint did not match - try again"
            )))
        );
        assert_eq!(
            parse_fprintd_line("Verify result: verify-retry-scan (not done)"),
            Some(FprintEvent::Retry(String::from("Retry fingerprint scan")))
        );
        assert_eq!(
            parse_fprintd_line("Place your right index finger on the sensor"),
            Some(FprintEvent::Prompt(String::from(
                "Place your right index finger on the sensor"
            )))
        );
        assert_eq!(
            parse_fprintd_line(
                "Impossible to verify: net.reactivated.Fprint.Error.NoEnrolledPrints"
            ),
            Some(FprintEvent::Unavailable)
        );
        assert_eq!(parse_fprintd_line("   "), None);
    }
}

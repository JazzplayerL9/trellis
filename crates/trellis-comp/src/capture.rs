//! Screen capture ("eyes" for the desktop assistant): policy and pixel handling.
//!
//! Trellis lets a trusted desktop tool (today `trellis-shot`) copy a window or the output into
//! a `wl_shm` buffer with the standard `ext-image-copy-capture-v1` protocol. Sources come from
//! `ext-image-capture-source-v1`: an output source for `wl_output`, and a toplevel source for
//! `ext-foreign-toplevel-list-v1` handles, whose identifiers encode the compositor window id
//! ([`trellis_proto::capture::toplevel_identifier`]).
//!
//! This file holds the parts that need no Wayland objects, so they can be unit- and
//! mutation-tested: who may capture right now, the frame request state machine, buffer
//! validation, and pixel encoding. The protocol handlers live in
//! `wayland_headless/capture_protocol.rs`; the GPU readback for the DRM backend lives in
//! `gles_composite`.
//!
//! ## Research notes (Rule #5)
//! Surveyed from source in December 2026 (details and links in `ATTRIBUTION.md`):
//!
//! - **wlroots / sway** expose `wlr-screencopy-unstable-v1` and (wlroots 0.19 / sway 1.11)
//!   `ext-image-copy-capture-v1` with output sources; toplevel sources came in wlroots 0.20.
//!   Every unsandboxed client may bind them. sway's global filter hides privileged globals
//!   only from clients that connected with a `wp_security_context_v1` context.
//! - **niri** exposes the same protocols (on Smithay's unreleased capture modules) and hides
//!   them from "restricted" clients: those with a security context, or those that connect to
//!   its `$WAYLAND_DISPLAY-restricted` socket. Its security-model page states the policy
//!   plainly: unsandboxed programs are trusted. A `block-out-from "screen-capture"` window
//!   rule paints chosen windows black in every capture.
//! - **COSMIC (cosmic-comp)** exposes `ext-image-copy-capture` with output, toplevel and
//!   workspace sources to every client without a security context (panel applets are let
//!   through by their sandbox-engine name).
//! - **Hyprland** exposes `wlr-screencopy`, `hyprland-toplevel-export-v1` and (0.54) the ext
//!   protocols. Sandboxed clients see only a whitelist of globals. An opt-in permission
//!   system (`ecosystem:enforce_permissions`) matches a regex against the client's
//!   `/proc/<pid>/exe` and then defaults screencopy to *ask*. Workspace capture refuses while
//!   the session is locked.
//! - **`KWin`** has no screencopy protocol; screenshots go over D-Bus (`org.kde.KWin.ScreenShot2`)
//!   and screencasts over `zkde_screencast_unstable_v1` for the portal. Plasma 6.8 *removed*
//!   the `X-KDE-DBUS-Restricted-Interfaces` desktop-file check because users can override
//!   desktop files, pointing to Flatpak-style sandboxes as the real boundary.
//! - **GNOME Shell** limits `org.gnome.Shell.Screenshot` to two well-known D-Bus names (GNOME
//!   41); the original proposal calls this an "artificial barrier", since any process can
//!   claim a name first. On the lock screen it calls `inhibit_remote_access()`, which closes
//!   every running screencast and refuses new ones.
//! - **Smithay**: 0.7.x has no capture handlers. `image_capture_source` and
//!   `image_copy_capture` were merged on master in February 2026 (PR #1902) and are used by
//!   niri and cosmic-comp, but are not released. 0.7's `foreign_toplevel_list` generates
//!   random identifiers, so a tool could not find a window by its id.
//!
//! The lesson: nobody treats an executable or desktop-file check as a real boundary any more.
//! The working model is "unsandboxed clients are trusted; sandboxed ones are filtered".
//! GNOME's lock-screen behaviour (stop running captures, refuse new ones) is the one we copy.
//!
//! ## What Trellis does
//! - **Own protocol handlers.** Trellis implements the three small protocols itself on the
//!   `wayland-protocols` bindings Smithay re-exports, so identifiers can carry window ids.
//! - **Deny by default.** Stricter than the compositors above: no client on the normal Wayland
//!   socket can see the capture globals, sandboxed or not. They are visible only to clients
//!   that connected through the compositor's dedicated capture socket
//!   (`$XDG_RUNTIME_DIR/trellis-capture-<display>`, mode `0600`). Each capture global has a
//!   `can_view` filter that checks the client data the compositor attached when it accepted
//!   the connection. Binding a hidden global by guessing its name is a protocol error.
//! - **When capture works:** never during Privacy Blackout, and never while the session is
//!   locked, even if the lock does not start a blackout ([`check_capture_allowed`]). The check
//!   runs when a session starts and again just before pixels are written. A blackout or lock
//!   stops every running session, and the toplevel list then shows no windows.
//!
//! **Honest limits.** The socket's protection is file permissions, so it separates *users*,
//! not programs. Any unsandboxed process running as the same user can connect to it and
//! capture, just as niri, sway and COSMIC let such processes capture. The socket keeps
//! capture away from ordinary Wayland clients, from Flatpak apps (they get only the main
//! Wayland socket), from `XWayland` clients, and from helpers started in `trellis-sandbox`
//! (Landlock denies connecting to sockets they were not granted, and seccomp denies creating
//! Unix sockets). Popup menus and the pointer are not part of window captures, and no window
//! can yet opt out of capture the way niri's `block-out-from` rule allows. Pointer-cursor
//! sessions are answered with a stopped session (not supported). Pixels keep the alpha the
//! clients drew with (`wl_shm` content is premultiplied), so translucent areas are not
//! un-premultiplied. The headless and nested backends render captures on the CPU and fail
//! a capture that shows `dmabuf` content; `--drm` renders on the GPU, and that path is
//! compile-checked but not yet verified on hardware.

use trellis_proto::ClientRole;

use crate::privacy::{GatedProtocol, PrivacyGate};

/// Role capture clients are treated as by the privacy gate.
///
/// Capture exists so the assistant can see the screen, so it is cut off whenever AI clients
/// are, during Privacy Blackout.
pub const CAPTURE_CLIENT_ROLE: ClientRole = ClientRole::AiAgent;

/// Largest capture side in pixels, matching the largest `wl_shm` buffer Trellis accepts.
pub const MAX_CAPTURE_SIDE: u32 = 16_384;

/// Largest capture area in pixels (an 8K frame with headroom).
pub const MAX_CAPTURE_PIXELS: u64 = 40_000_000;

/// Why capture is refused right now.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum CaptureRefusal {
    /// Privacy Blackout is active.
    #[error("Privacy Blackout is active")]
    PrivacyBlackout,
    /// The session is locked.
    #[error("the session is locked")]
    SessionLocked,
}

/// Decides whether a capture may run now.
///
/// # Errors
/// [`CaptureRefusal::PrivacyBlackout`] during blackout (checked first), otherwise
/// [`CaptureRefusal::SessionLocked`] while the session is locked.
pub const fn check_capture_allowed(
    gate: &PrivacyGate,
    session_locked: bool,
) -> Result<(), CaptureRefusal> {
    if !gate.allows_protocol(CAPTURE_CLIENT_ROLE, GatedProtocol::Screencopy) {
        return Err(CaptureRefusal::PrivacyBlackout);
    }
    if session_locked {
        return Err(CaptureRefusal::SessionLocked);
    }
    Ok(())
}

/// Whether the window list (`ext-foreign-toplevel-list-v1`) may show windows right now.
///
/// Titles and app ids are as private as pixels, so the list follows the same rule as capture.
#[must_use]
pub const fn toplevel_list_allowed(gate: &PrivacyGate, session_locked: bool) -> bool {
    gate.allows_protocol(CAPTURE_CLIENT_ROLE, GatedProtocol::ForeignToplevel) && !session_locked
}

/// Physical capture size of a region `logical` (width, height) at integer `scale`.
///
/// Returns `None` for an empty region or one larger than [`MAX_CAPTURE_SIDE`] /
/// [`MAX_CAPTURE_PIXELS`].
#[must_use]
pub fn capture_size(logical: (u32, u32), scale: u32) -> Option<(u32, u32)> {
    let scale = scale.max(1);
    let width = logical.0.checked_mul(scale)?;
    let height = logical.1.checked_mul(scale)?;
    if width == 0 || height == 0 || width > MAX_CAPTURE_SIDE || height > MAX_CAPTURE_SIDE {
        return None;
    }
    if u64::from(width) * u64::from(height) > MAX_CAPTURE_PIXELS {
        return None;
    }
    Some((width, height))
}

/// A finished capture: tightly packed RGBA8 rows, top row first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CapturedImage {
    width: u32,
    height: u32,
    rgba: Vec<u8>,
}

impl CapturedImage {
    /// Wraps `rgba` as a `width` x `height` image.
    ///
    /// Returns `None` unless `rgba` holds exactly `width * height * 4` bytes.
    #[must_use]
    pub fn new(width: u32, height: u32, rgba: Vec<u8>) -> Option<Self> {
        let expected = usize::try_from(width)
            .ok()?
            .checked_mul(usize::try_from(height).ok()?)?
            .checked_mul(4)?;
        (rgba.len() == expected).then_some(Self {
            width,
            height,
            rgba,
        })
    }

    /// Width in pixels.
    #[must_use]
    pub const fn width(&self) -> u32 {
        self.width
    }

    /// Height in pixels.
    #[must_use]
    pub const fn height(&self) -> u32 {
        self.height
    }

    /// The RGBA8 pixel bytes.
    #[must_use]
    pub fn rgba(&self) -> &[u8] {
        &self.rgba
    }
}

/// `wl_shm` formats a capture can be written in. Both are the formats every `wl_shm`
/// implementation must support; in memory each pixel is `B, G, R, A|X` (little-endian).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShmCaptureFormat {
    /// `ARGB8888`: alpha is written as captured.
    Argb8888,
    /// `XRGB8888`: the fourth byte is unused; Trellis writes `0xff`.
    Xrgb8888,
}

/// Re-encodes `image` as `format` rows, tightly packed (`width * 4` bytes per row).
#[must_use]
pub fn encode_for_shm(image: &CapturedImage, format: ShmCaptureFormat) -> Vec<u8> {
    let mut out = Vec::with_capacity(image.rgba.len());
    for &[r, g, b, a] in image.rgba.as_chunks::<4>().0 {
        let fourth = match format {
            ShmCaptureFormat::Argb8888 => a,
            ShmCaptureFormat::Xrgb8888 => 0xff,
        };
        out.extend_from_slice(&[b, g, r, fourth]);
    }
    out
}

/// Geometry of a client `wl_shm` buffer attached to a capture frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ShmBufferLayout {
    /// Width in pixels (as the client declared it).
    pub width: i32,
    /// Height in pixels.
    pub height: i32,
    /// Bytes per row.
    pub stride: i32,
    /// Byte offset of the first pixel inside the pool.
    pub offset: i32,
    /// Size of the whole pool in bytes.
    pub pool_len: usize,
}

/// Why an attached buffer cannot receive the capture.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum BufferMismatch {
    /// Not a `wl_shm` buffer (for example a `dmabuf`, which Trellis does not advertise).
    #[error("not a wl_shm buffer")]
    NotShm,
    /// A pixel format other than ARGB8888 / XRGB8888.
    #[error("unsupported wl_shm format")]
    Format,
    /// Width or height differs from the advertised `buffer_size`.
    #[error("buffer is {got:?}, the capture is {want:?}")]
    Size {
        /// The buffer's size.
        got: (i32, i32),
        /// The size the session advertised.
        want: (u32, u32),
    },
    /// Stride too small for a row, or the pixels run past the end of the pool.
    #[error("buffer stride or offset does not fit its pool")]
    Bounds,
}

/// Checks that `layout` can hold a `want` (width, height) capture and returns the byte
/// offset just past the last pixel.
///
/// # Errors
/// [`BufferMismatch::Size`] if the size differs, [`BufferMismatch::Bounds`] if a row does not
/// fit the stride, the offset is negative, or the pixels run past `pool_len`.
pub fn check_shm_layout(
    layout: ShmBufferLayout,
    want: (u32, u32),
) -> Result<usize, BufferMismatch> {
    let size_matches = u32::try_from(layout.width).ok() == Some(want.0)
        && u32::try_from(layout.height).ok() == Some(want.1);
    if !size_matches {
        return Err(BufferMismatch::Size {
            got: (layout.width, layout.height),
            want,
        });
    }
    let bounds = || -> Option<usize> {
        let row_bytes = usize::try_from(want.0).ok()?.checked_mul(4)?;
        let stride = usize::try_from(layout.stride).ok()?;
        let offset = usize::try_from(layout.offset).ok()?;
        let rows = usize::try_from(want.1).ok()?;
        if stride < row_bytes {
            return None;
        }
        let end = offset
            .checked_add(stride.checked_mul(rows.checked_sub(1)?)?)?
            .checked_add(row_bytes)?;
        (end <= layout.pool_len).then_some(end)
    };
    bounds().ok_or(BufferMismatch::Bounds)
}

/// A protocol error a client caused on an `ext_image_copy_capture_frame_v1`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum FrameRequestError {
    /// `capture` without `attach_buffer` (protocol error `no_buffer`).
    #[error("capture sent without attach_buffer")]
    NoBuffer,
    /// Negative origin or non-positive size (protocol error `invalid_buffer_damage`).
    #[error("invalid buffer damage")]
    InvalidDamage,
    /// A request after `capture` (protocol error `already_captured`).
    #[error("capture request has been sent")]
    AlreadyCaptured,
}

/// Request ordering rules for one capture frame, as the protocol defines them.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct FrameRequests {
    buffer_attached: bool,
    captured: bool,
}

impl FrameRequests {
    /// `attach_buffer`.
    ///
    /// # Errors
    /// [`FrameRequestError::AlreadyCaptured`] after `capture`.
    pub const fn attach_buffer(&mut self) -> Result<(), FrameRequestError> {
        if self.captured {
            return Err(FrameRequestError::AlreadyCaptured);
        }
        self.buffer_attached = true;
        Ok(())
    }

    /// `damage_buffer(x, y, width, height)`. Trellis always copies the whole buffer, so valid
    /// damage is only checked, not stored.
    ///
    /// # Errors
    /// [`FrameRequestError::AlreadyCaptured`] after `capture`, otherwise
    /// [`FrameRequestError::InvalidDamage`] for a negative origin or a non-positive size.
    pub const fn damage_buffer(
        &self,
        x: i32,
        y: i32,
        width: i32,
        height: i32,
    ) -> Result<(), FrameRequestError> {
        if self.captured {
            return Err(FrameRequestError::AlreadyCaptured);
        }
        if x < 0 || y < 0 || width <= 0 || height <= 0 {
            return Err(FrameRequestError::InvalidDamage);
        }
        Ok(())
    }

    /// `capture`.
    ///
    /// # Errors
    /// [`FrameRequestError::AlreadyCaptured`] if sent twice, otherwise
    /// [`FrameRequestError::NoBuffer`] if no buffer was attached.
    pub const fn capture(&mut self) -> Result<(), FrameRequestError> {
        if self.captured {
            return Err(FrameRequestError::AlreadyCaptured);
        }
        if !self.buffer_attached {
            return Err(FrameRequestError::NoBuffer);
        }
        self.captured = true;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn capture_is_refused_during_blackout_and_while_locked() {
        let mut gate = PrivacyGate::new(false, true);
        assert_eq!(check_capture_allowed(&gate, false), Ok(()));
        assert!(toplevel_list_allowed(&gate, false));

        // Locked without a blackout (blackout_on_screen_lock = false): still refused.
        let _ = gate.set_screen_locked(true);
        assert!(!gate.is_active());
        assert_eq!(
            check_capture_allowed(&gate, true),
            Err(CaptureRefusal::SessionLocked)
        );
        assert!(!toplevel_list_allowed(&gate, true));
        let _ = gate.set_screen_locked(false);

        // Hotkey blackout, unlocked.
        let _ = gate.toggle_user_hotkey();
        assert_eq!(
            check_capture_allowed(&gate, false),
            Err(CaptureRefusal::PrivacyBlackout)
        );
        assert!(!toplevel_list_allowed(&gate, false));
        // Blackout and lock together report the blackout.
        assert_eq!(
            check_capture_allowed(&gate, true),
            Err(CaptureRefusal::PrivacyBlackout)
        );
        let _ = gate.toggle_user_hotkey();
        assert_eq!(check_capture_allowed(&gate, false), Ok(()));

        // Lock-triggered blackout.
        let mut lock_gate = PrivacyGate::new(true, true);
        let _ = lock_gate.set_screen_locked(true);
        assert_eq!(
            check_capture_allowed(&lock_gate, true),
            Err(CaptureRefusal::PrivacyBlackout)
        );
    }

    #[test]
    fn the_clipboard_mask_after_blackout_does_not_block_capture() {
        // Leaving blackout keeps the clipboard masked; that rule is for data-control only.
        let mut gate = PrivacyGate::new(false, true);
        let _ = gate.toggle_user_hotkey();
        let _ = gate.toggle_user_hotkey();
        assert!(gate.state().clipboard_masked);
        assert_eq!(check_capture_allowed(&gate, false), Ok(()));
        assert!(toplevel_list_allowed(&gate, false));
    }

    #[test]
    fn capture_size_scales_and_rejects_empty_or_huge_regions() {
        assert_eq!(capture_size((300, 200), 1), Some((300, 200)));
        assert_eq!(capture_size((300, 200), 2), Some((600, 400)));
        assert_eq!(capture_size((300, 200), 0), Some((300, 200)));
        assert_eq!(capture_size((0, 200), 1), None);
        assert_eq!(capture_size((300, 0), 1), None);
        assert_eq!(capture_size((16_384, 1), 1), Some((16_384, 1)));
        assert_eq!(capture_size((16_385, 1), 1), None);
        assert_eq!(capture_size((1, 16_385), 1), None);
        assert_eq!(capture_size((1, 16_384), 1), Some((1, 16_384)));
        assert_eq!(capture_size((8_192, 1), 2), Some((16_384, 2)));
        assert_eq!(capture_size((u32::MAX, 1), 2), None);
        assert_eq!(capture_size((1, u32::MAX), 2), None);
        // 8000 x 5000 = the pixel limit exactly; one more row is over it.
        assert_eq!(capture_size((8_000, 5_000), 1), Some((8_000, 5_000)));
        assert_eq!(capture_size((8_000, 5_001), 1), None);
    }

    #[test]
    fn images_must_match_their_size() -> TestResult {
        assert!(CapturedImage::new(2, 1, vec![0; 8]).is_some());
        assert!(CapturedImage::new(2, 1, vec![0; 7]).is_none());
        assert!(CapturedImage::new(2, 1, vec![0; 9]).is_none());
        assert!(CapturedImage::new(0, 0, Vec::new()).is_some());
        let bytes: Vec<u8> = (0..24).collect();
        let image = CapturedImage::new(3, 2, bytes.clone()).ok_or("image")?;
        assert_eq!((image.width(), image.height()), (3, 2));
        assert_eq!(image.rgba(), bytes.as_slice());
        Ok(())
    }

    #[test]
    fn shm_encoding_swaps_to_bgra_and_fills_x() -> TestResult {
        let image = CapturedImage::new(2, 1, vec![0x11, 0x22, 0x33, 0x44, 0xa1, 0xb2, 0xc3, 0x00])
            .ok_or("image")?;
        assert_eq!(
            encode_for_shm(&image, ShmCaptureFormat::Argb8888),
            vec![0x33, 0x22, 0x11, 0x44, 0xc3, 0xb2, 0xa1, 0x00]
        );
        assert_eq!(
            encode_for_shm(&image, ShmCaptureFormat::Xrgb8888),
            vec![0x33, 0x22, 0x11, 0xff, 0xc3, 0xb2, 0xa1, 0xff]
        );
        Ok(())
    }

    const fn layout(
        width: i32,
        height: i32,
        stride: i32,
        offset: i32,
        pool_len: usize,
    ) -> ShmBufferLayout {
        ShmBufferLayout {
            width,
            height,
            stride,
            offset,
            pool_len,
        }
    }

    #[test]
    fn shm_layout_must_match_size_and_fit_its_pool() {
        let bounds = Err(BufferMismatch::Bounds);
        // 4x2 at stride 16: exactly 32 bytes.
        assert_eq!(check_shm_layout(layout(4, 2, 16, 0, 32), (4, 2)), Ok(32));
        assert_eq!(check_shm_layout(layout(4, 2, 16, 0, 31), (4, 2)), bounds);
        // Padded stride: the last row needs only width * 4 bytes.
        assert_eq!(check_shm_layout(layout(4, 2, 20, 0, 36), (4, 2)), Ok(36));
        assert_eq!(check_shm_layout(layout(4, 2, 20, 0, 35), (4, 2)), bounds);
        // Offset counts.
        assert_eq!(check_shm_layout(layout(4, 2, 16, 8, 40), (4, 2)), Ok(40));
        assert_eq!(check_shm_layout(layout(4, 2, 16, 8, 39), (4, 2)), bounds);
        // Stride smaller than a row, negative stride or offset.
        assert_eq!(check_shm_layout(layout(4, 2, 15, 0, 64), (4, 2)), bounds);
        assert_eq!(check_shm_layout(layout(4, 2, -16, 0, 64), (4, 2)), bounds);
        assert_eq!(check_shm_layout(layout(4, 2, 16, -1, 64), (4, 2)), bounds);
        // Wrong size, including negative sizes.
        let size_err = |w, h| {
            Err(BufferMismatch::Size {
                got: (w, h),
                want: (4, 2),
            })
        };
        assert_eq!(
            check_shm_layout(layout(5, 2, 20, 0, 64), (4, 2)),
            size_err(5, 2)
        );
        assert_eq!(
            check_shm_layout(layout(4, 3, 16, 0, 64), (4, 2)),
            size_err(4, 3)
        );
        assert_eq!(
            check_shm_layout(layout(-4, 2, 16, 0, 64), (4, 2)),
            size_err(-4, 2)
        );
        // One row: offset + width * 4.
        assert_eq!(check_shm_layout(layout(3, 1, 12, 4, 16), (3, 1)), Ok(16));
    }

    #[test]
    fn frame_requests_follow_the_protocol_order() {
        let invalid = Err(FrameRequestError::InvalidDamage);
        let mut frame = FrameRequests::default();
        assert_eq!(frame.capture(), Err(FrameRequestError::NoBuffer));
        assert_eq!(frame.damage_buffer(0, 0, 1, 1), Ok(()));
        assert_eq!(frame.damage_buffer(-1, 0, 1, 1), invalid);
        assert_eq!(frame.damage_buffer(0, -1, 1, 1), invalid);
        assert_eq!(frame.damage_buffer(0, 0, 0, 1), invalid);
        assert_eq!(frame.damage_buffer(0, 0, 1, 0), invalid);
        assert_eq!(frame.damage_buffer(0, 0, 1, -1), invalid);
        assert_eq!(frame.attach_buffer(), Ok(()));
        assert_eq!(frame.capture(), Ok(()));
        let already = Err(FrameRequestError::AlreadyCaptured);
        assert_eq!(frame.capture(), already);
        assert_eq!(frame.attach_buffer(), already);
        assert_eq!(frame.damage_buffer(0, 0, 1, 1), already);
        // A refused capture does not count as captured.
        let mut fresh = FrameRequests::default();
        let _ = fresh.capture();
        assert_eq!(fresh.attach_buffer(), Ok(()));
        assert_eq!(fresh.capture(), Ok(()));
    }
}

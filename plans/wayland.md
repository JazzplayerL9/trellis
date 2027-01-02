# Wayland protocols: what Trellis speaks, what is missing

What of this is still open: [PUNCHLIST.md](../PUNCHLIST.md).

Date: 2026-12-29, against dev 3c32fb7 (`wayland-info` in a running session, and the source). The list of protocols is from
wayland.app and the wayland-protocols mirror; the newest release number and what other compositors support were **not** checked.
"Ready" means that Smithay 0.7.0, which Trellis uses, already has a module for it, so the work is connecting it, not writing it.

## Works now
Core (`wl_compositor` 5, `wl_seat` 9, `wl_output` 4, `wl_shm` 2, clipboard and drag and drop 3), xdg-shell 6, viewporter,
linux-dmabuf 5, xdg-decoration, xdg-output, xdg-activation, layer-shell 4, session-lock, idle-inhibit, idle-notify 2,
cursor-shape 2, primary selection, relative pointer, pointer constraints, xwayland-shell.
Only on the trusted socket, on purpose: image-copy-capture, image-capture-source, foreign-toplevel-list.

## Missing, by what a person notices
| Step | Protocol | Without it | Smithay | Size |
|---|---|---|---|---|
| 1 | fractional-scale | text and windows are blurry or the wrong size at 125 % or 150 % | ready | large: the compositor must scale by fractions too |
| 1 | touch, pointer gestures, tablet (pen) | touch screen, pinch and pen do nothing in programs | ready | medium |
| 1 | presentation-time, fifo, commit-timing | video and games can stutter | ready | medium |
| 1 | linux-drm-syncobj | flicker or stalls with some graphics drivers | ready | medium, needs the real GPU |
| 2 | text-input v3, input-method v2, virtual-keyboard | no Chinese, Japanese or Korean input, no emoji picker, no on-screen keyboard | ready | medium; an input method sees all typing: security review |
| 2 | xdg-foreign | "Open file" windows of the portal do not belong to their program | ready | small |
| 2 | xdg-dialog | a modal dialog does not say that it blocks its window | ready | small |
| 2 | keyboard-shortcuts-inhibit | virtual machines and remote desktops never get Super shortcuts | ready | small; the user must always be able to get out |
| 2 | xdg-system-bell | no bell; belongs to the blinking workspace numbers | ready | small |
| 2 | xdg-toplevel-icon | generic icons in window lists | ready | small |
| 2 | xdg-toplevel-drag | tearing a browser tab off shows no window under the pointer | not there | medium |
| 3 | single-pixel-buffer, content-type, alpha-modifier, tearing-control | less efficient, or games cannot ask for tearing | ready, except tearing | small |
| 3 | security-context | sandboxed programs (Flatpak) cannot be told apart | ready | small, security review |
| 3 | ext-data-control | clipboard managers do not work | used by Trellis's own keeper; not offered to others | small; reads every copy: security review, permission |
| 3 | output-management, output-power (wlr) | screen settings tools of others do not work | not there | with several monitors |
| 3 | ext-workspace, foreign-toplevel-management (wlr) | bars and docks of others do not work | not there | small, trusted socket |
| 4 | color-management, color-representation | no HDR, no exact colours | not there | large |
| 4 | drm-lease | no VR headsets | ready | small |
| 4 | background-effect, pointer-warp, toplevel-tag, session-management, transient-seat | conveniences | toplevel-tag ready | small |

Not planned: fullscreen-shell, input-method v1, linux-explicit-synchronization (drm-syncobj covers it), wlr screencopy,
export-dmabuf and input-inhibitor (newer standard ones exist), and everything experimental (`xx-…`).

## How
- One protocol, one commit, one end-to-end test with a real client in a headless compositor.
- Announce a protocol only when it works: programs change what they do as soon as they see it.
- A test compares the announced list with this page, so that neither can drift.
- First the small "ready" ones of step 2 (foreign, dialog, bell, icon), then step 1.

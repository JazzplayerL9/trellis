# Plan: several monitors

State: wanted (2026-12-26), not started. A gap in the daily-driver basics, larger than the documents said.

## Today (dev 5d30b57, read in the code, never tried on hardware)
- The DRM backend finds a second screen, sets its mode and follows plugging and unplugging (`plan_output_hotplug`).
- But the Wayland side knows **one** output (`output_size`, one `Output::new`). `render_all_outputs` draws the same scene on every
  screen from the top left corner, at the scale of the main one: a copy, cut off or with an empty edge if the sizes differ.
- The core has tags per output and moves windows on docking and undocking (`CompositorCore`, tested), but the session never gives
  it a second output. No arrangement, no shortcuts between screens, no resolution or refresh rate to choose.

## Wanted
1. **Works on plugging in.** The new screen extends the desktop to the right, best resolution and refresh rate, scale from its
   size. The bar, the wallpaper, the lock and Privacy Blackout are on every screen.
2. **Each screen has its own nine tags.** Shortcuts: focus the other screen, send a window there; dragging across works too. A new
   window opens where the focus is. Chat panel, launcher, volume display and cards appear on the screen in use.
3. **Unplugging loses nothing.** Windows move to a remaining screen and go back when the monitor returns.
4. **Remembered per set of monitors** (home, office, projector), recognised by make, model and serial number, not by the socket.
5. **A page in the settings program:** drag the screens into place, resolution, refresh rate, scale, rotation, main screen, on or
   off, mirror. A change that isn't confirmed within 15 seconds goes back.
6. **Lid closed with an external screen:** the laptop goes on, the inner screen is off. The last screen unplugged with the lid
   closed: lock and sleep, unless stay-awake is on.
7. **Mixed scales,** fractional ones too (same work as fractional scaling). Brightness of external monitors (DDC/CI) later.
   Different refresh rates: each screen draws at its own pace, one slow screen never slows the other.

Standards: wl_output and xdg-output for each screen, `wlr-output-management` (wlr-randr, kanshi, wdisplays), ext-session-lock with
a surface for each screen.

## Order
A. Several outputs in the Wayland state, layout and input. Headless tests with two and three virtual screens. B. Drawing each one's
own part, with own damage and timing. C. Lock and Blackout on all, also for a screen plugged in while locked: black until its
lock surface is there. Security review. D. Bar and panels. E. Remembering, settings page, protocols. F. Scales.
A to C ship together, because a half-covered lock is worse than a copy. First hardware test with the owner and a real monitor.

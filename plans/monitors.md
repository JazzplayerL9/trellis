# Plan: several monitors

What of this is still open: [PUNCHLIST.md](../PUNCHLIST.md).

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
2. **Each screen has its own nine tags.** Shortcuts: focus the other screen, send a window there; dragging across works too, for tiles as well (outline: `landing_place`). A new
   window opens where the focus is. Chat panel, launcher, volume display and cards appear on the screen in use.
3. **Unplugging loses nothing.** Windows move to a remaining screen and go back when the monitor returns.
4. **Remembered per set of monitors** (home, office, projector), recognised by make, model and serial number, not by the socket.
5. **A page in the settings program:** drag the screens into place, resolution, refresh rate, scale, rotation, main screen, on or
   off, mirror. A change that isn't confirmed within 15 seconds goes back.
6. **Lid closed with an external screen:** the laptop goes on, the inner screen is off. The last screen unplugged with the lid
   closed: lock and sleep, unless stay-awake is on.
7. **Mixed scales,** fractional ones too (same work as fractional scaling). Brightness of external monitors (DDC/CI) later.
   Different refresh rates: each screen draws at its own pace, one slow screen never slows the other.

## Behaviour: as on Windows (decided 2026-12-26)
People know it, so it is the default wherever tiling doesn't say otherwise.
- **Super+P:** laptop only, duplicate, extend, external only. Again, arrows or a click choose; Enter takes it. Many laptops have a
  key that sends exactly this. "Laptop only" and "external only" always leave one screen on.
- **Super+Shift+Left and Right:** the window goes to the next screen, its size adapts.
- **First time with a monitor:** extend, and a small notice once: "Extended. Super+P for other ways."
- **Known monitor:** the arrangement chosen last for it, without asking. Windows go back to it when it returns.
- **The bar is on every screen,** each with its own tags; tray and clock on all or only the main one, a setting.
- **Main screen:** can be chosen. It gets notifications, and panels that belong to no window.
- **Duplicate:** the whole picture on both, scaled with black edges, never cut off as today.
- **Alignment, better than on Windows** (the one thing to do differently, 2026-12-26). There screens are lined up by pixels, so a
  dense laptop panel beside a coarse monitor never matches the desk.
  - The page draws the screens in their real size (from the monitor's own data, correctable; projectors often report none) and
    snaps top, middle and bottom.
  - **Line it up by eye:** a bright line runs across both screens; drag it, or press the arrow keys, until it is straight on the
    desk. Done, no numbers.
  - The pointer crosses at the same real height and keeps its real speed.
  - No dead corners: where one screen is taller, the pointer slides along to the nearest point of the other when pushed on.
  - Layout for programs stays in ordinary logical pixels; only the crossing of the pointer uses the real sizes.
  - Remembered per set of monitors.
- **Different on purpose:** each screen has its own tags, and a new tiled window opens on the screen in use. While presenting
  ("duplicate" or a full-screen show), notification cards wait; a setting.
- While locked Super+P does nothing, and a screen plugged in is black until its lock is there.

Standards: wl_output and xdg-output for each screen, `wlr-output-management` (wlr-randr, kanshi, wdisplays), ext-session-lock with
a surface for each screen.

## Order
A. Several outputs in the Wayland state, layout and input. Headless tests with two and three virtual screens. B. Drawing each one's
own part, with own damage and timing. C. Lock and Blackout on all, also for a screen plugged in while locked: black until its
lock surface is there. Security review. D. Bar and panels. E. Remembering, settings page, protocols. F. Scales.
A to C ship together, because a half-covered lock is worse than a copy. First hardware test with the owner and a real monitor.

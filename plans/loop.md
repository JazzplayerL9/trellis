# How the pieces run: one loop that never waits

What of this is still open: [PUNCHLIST.md](../PUNCHLIST.md).

Written 2026-12-29. Model: the real-time loop and model flow of NI VeriStand (behaviour only). Steps 1 to 3 are built, step 4 is measured.

- **The loop** is the compositor's: read input, publish values, start what is due, draw. Nothing outside it may delay a frame (16.7 ms at 60 Hz).
- **Pieces** are layouts, bar items, widgets, routines, the AI. They exchange data with the loop only through **named values**, and only
  between two ticks, so that nobody sees half a change. Each value carries the time at which it was made.
- Each piece has a rate (clock 1 Hz, animation every frame, most only when a value they read has changed) and one of three flows:

| Flow | The loop | Delay | For |
|---|---|---|---|
| In the tick | waits for it | none | built-in layouts, dragging an edge; only code of the base, measured |
| Parallel | takes the result at the next tick | one tick | short scripts: layouts, bar items |
| Async | never expects it at a certain time; uses the last finished result | any | the AI, network, printers, anything slow by nature |

- **Late** has a meaning only for the first two. It is counted per piece and can be seen. Late again and again: the piece is moved to async;
  if that makes no sense for it, it is switched off and the user is told. A layout falls back to a built-in one.
- **Old values and watchdogs:** the loop always goes on with the last value; it never waits and never judges. Beside it, each async piece
  has a watchdog, which the piece resets with every finished result. When it runs out, it does what the piece declared beforehand:
  | What it is | When the watchdog runs out |
  |---|---|
  | clock, weather, mail count | shown as old |
  | AI answer, download | says so, offers to stop or try again |
  | a widget or script that hangs | ended and started again; after a few times switched off, and the user is told |
  | printer temperature, battery | no longer shown as a number that looks valid; a warning. Trellis sends nothing to a machine by itself: its own firmware is responsible for safety |
  The watchdog runs outside the piece it watches. The time starts anew after waking from sleep, or everything would trip at once.
- **Results for another state:** a layout computed for windows that have changed since
  is thrown away, not applied; until the new one arrives a built-in layout places the new window.
- **Reloading:** a changed piece is started beside the old one and takes over between two ticks, after its first good result; if none comes,
  the old one stays. Pieces outside the compositor's process go on while it restarts. The named values are saved with the session, with
  their times, and count as old until renewed; permissions and secrets are never among them. The loop has a watchdog too, in
  `trellis-session`: a compositor that hangs is restarted like one that crashed (`best-of.md`, reloading), locked if it was locked.
  Not solved by this: a program that cannot reconnect loses its windows when the compositor restarts.
- **Only when something has changed**, at three levels:
  1. *Run*: a script runs when a value it has read changes, not by the clock, except if it asked for the time. The host sees which values it reads.
  2. *Draw*: the new list of shapes is compared with the last; only the areas of those that differ are painted and reported as damage.
     Today (c8d5fb1) only the whole card is compared: one new digit paints all of it.
  3. *Compose*: the compositor draws only the damaged part, and nothing for a widget that is covered.
  Values are rounded to what is shown before they are compared: 41.2 % and 41.4 % are both "41 %".
  egui builds its whole picture anew for each frame and does not fit this. The widgets do not use it; the settings program does, which is fine
  for a window that is open for a minute, as long as it draws only on input.
- An idle desktop stays idle: no tick without a reason, or the battery pays for it.

## Order of building (decided 2026-12-31: after the low battery warning, before more layouts, scenes and the settings program)
1. Measure where the time at rest goes; then run and draw only what changed. Goal: under 2 % of one core.
2. Named values with their times; the system status widget and the clock use them first.
3. Watchdogs, and a view that shows which pieces are late.
4. The other pieces move over; more cores for heavy work (wallpaper, screenshots).

**Measured 2026-12-31** (r716, laptop, share of one core, 10 to 15 s each, another program busy meanwhile):

| | Compositor | Widgets | Supervisor | Bar | All |
|---|---|---|---|---|---|
| screen still | 1.7 %, 37 waits/s | 0.8 % | 0.4 % | 0.2 % | 3.1 % |
| a terminal with a small animation | 4.1 %, 105 waits/s | 1.0 % | 0.1 % | 0.3 % | 5.5 % |

Order within step 1: (a) a widget paints and reports only what changed; (b) widgets wholly behind opaque windows neither run nor draw, as in
wlroots, which keeps the visible region of every surface (terminals are often translucent: a window counts only where it says it is opaque);
(c) fewer wake-ups per client frame.

**Measured 2027-01-01** with (a), (b) and (c) running (r721, screen on, a terminal redrawing about 20 times a second):

| | Compositor | Widgets | Bar | All |
|---|---|---|---|---|
| before, old compositor | 5.3 % | 0.4 % | 0.5 % | 6.4 % |
| after (other programs were compiling, so the processor ran faster) | 2.9 % | 0.3 % | 0.2 % | 3.5 % |
| after, hardly anything moving | 1.8 % | 0.4 % | 0.1 % | 2.4 % |

A small frame costs 0.6 to 1.2 ms of processor time, nearly all of it fixed: reading the client, the graphics driver, the page flip.
Painting fewer pixels spares the graphics chip, not that. Checked on the screen: no leftovers, clock and bar right after a dark screen and
after a fullscreen window. The goal of 2 % is not reached yet; the next gain has to come from fewer frames, not cheaper ones.

Layout scripts stay in the tick with their limit of 5 ms. The settings program, livelier widgets and the AI that changes Trellis are built on top of this.

**Measured 2027-01-01** (`trellis-pieces`, 51 min, builds running most of the time): 166 of 123,093 rounds of the compositor took longer than
16.7 ms, the longest 204 ms. An average round takes 0.9 ms. In the kernel's count (`/proc/PID/schedstat`) the compositor had waited 10.3 s for a
free core for 145 s of work. The wallpaper is decoded and scaled on its own thread; a screenshot takes the loop 0.06 ms at most and
`trellis-shot` 0.57 s, most of it for the PNG. So step 4 begins with priority (`trellis-comp/src/realtime.rs`), not with more cores. 
**With priority** (9f84973, 58 s, still screen, a build running, load 8.5): 0 of 553 rounds late, 0.53 s of work, no waiting for a core.
A short sample next to the long one above; the count over a working day is still to come.

## Using all cores: Rayon
Today (c8d5fb1): no Rayon; own threads for waiting work; windows are drawn by the GPU; all of Trellis used about 14 % of one core while hardly anything happened (2026-12-29, 40 s: widgets 9 %, compositor 4.6 %), which is too much.
Rayon (MIT or Apache-2.0) splits **computing** over the cores. It is not for **waiting** (network, printers, D-Bus, the AI): a waiting job
blocks one of its few threads. Waiting stays with threads or async code.

| Work | How |
|---|---|
| wallpaper: scale, fade pictures; previews for the wallpaper page and window switcher | `par_chunks` over rows, one job per picture |
| screenshots and recordings: convert, scale, compress | rows; strips for PNG |
| all widgets and bar items due in the same tick | one job per piece; each has its own script engine |
| layouts as pictures to choose from; an AI layout tried on many window counts and screen sizes before it is offered | one job per case |
| searching files, notes, settings | one job per part |
| software drawing without a GPU (tests, safe mode) | rows |

Rules:
- **The computer is there for the user's work; the desktop takes what is left.** Work that can wait runs at the lowest priority
  (`SCHED_IDLE`) and pauses while programs compete for the processor (Linux tells: `/proc/pressure/cpu`). Only input and the next frame go
  first. What Trellis uses, at rest and at work, processor and memory, is measured per version; more than before needs a reason.
- The loop never waits for a pool, with one exception: drawing in software. Results come between two ticks, as everything else.
- Own pools, never Rayon's global one: a small one for what the next frame wants, one with low priority for the rest, so that a big job
  cannot hold up a small one. At most the physical cores less one; half of that on battery or when hot.
- Small work stays on one thread: placing 20 windows takes less time than handing it out.
- Measured before and after (time, and energy for work that repeats). No gain: it goes out again. Results must not depend on the number of threads.
- Pools live in one small crate, so that a piece asks for "soon" or "whenever" and knows nothing of threads.

First: the wallpaper and screenshots, as they exist and can be measured.

This replaces "call the script in the loop with a time limit" (Hyprland's 50 ms) in `best-of.md`, row 2.

## Later, on the table: a real-time engine for physical things (2026-12-30)

Not being built; waits for a real device to drive. The desktop itself does not need it. What keeps it easy to add:

- It is a process of its own, so nothing in the compositor changes, and it goes on when the desktop reloads.
- It talks to the desktop only through named values with an age (the same ones as in this plan): widgets read the newest value and never block it.
- A model declares its rate, inputs, outputs and what is safe when a value is old or a deadline is missed. Compiled models only, no widget scripts.
- The same interface on every kernel: best effort on a normal one, real time where the kernel offers it; late count and worst jitter are always shown.
- The AI writes and deploys models with the user's approval and is never inside the loop. Danger to people needs a cutoff in hardware.

## The dark screen at a reload, ideas so far
The start takes a running screen over (7904bd5: 0.9 s, was 3.0 s). The old compositor still switches it off as it leaves: Smithay clears
the CRTC when a surface is dropped, and removing a framebuffer in use does the same. Ideas: pause the device before the drop,
`DRM_IOCTL_MODE_CLOSEFB`; the kernel console may step in between. First see how wlroots and KWin do it.

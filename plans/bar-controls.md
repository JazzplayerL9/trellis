# Plan: controls in the status bar

State: agreed as a to-do on 2026-12-26, not started. Nothing here is built.

## Today (dev cab265e)
- **Battery:** icon with charge, plugged-in mark and power mode. A click switches the mode (saver, balanced, performance).
  Without a battery the whole icon is gone (`layer_shell.rs`, `let pct = p.battery_pct?`), and with it the only way to switch
  the mode from the bar. It cannot be hidden where there is a battery.
- **Volume:** a click mutes, scrolling changes the volume. No slider, no menu, no choice of output or microphone.
- **Brightness:** keys only; no icon.
- **Network, Bluetooth, media:** nothing of our own; `nm-applet` in the tray works.
- `[bar] modules` turns some modules on and off, but not battery, volume, tools or cup, and it sets no order.

## Rules for all of them
- One reusable piece: icon, small panel, menu. Left click opens the panel, right click the menu, scrolling changes the value,
  middle click is the quick switch (mute). Start from the menu of the stay-awake cup.
- An icon appears only if the machine has the thing. Each can be set to automatic, always or never.
- Right click on an empty part of the bar: a list with a tick for each icon. The same settings in the settings program, in
  trellis.toml and for the AI, with undo.
- Panels open on a click only, close on Escape or a click elsewhere, and work by keyboard.
- Desktop standards only: UPower, power-profiles, PipeWire, NetworkManager, BlueZ, MPRIS, logind for brightness.

## Order
1. **Power.** No battery: a plug with the power mode, if the machine has modes; otherwise no icon. Panel: charge, time left,
   the three modes. Hidden never means silent: the low battery warning still appears.
   That warning has to be built first (see settings-map.md); today only the icon's colour changes.
2. **Volume.** Panel: slider, mute, output device. Menu: mute, microphone mute, output, input, sound settings. A click no longer
   mutes at once; middle click does.
3. **Brightness.** Slider, never down to black. Only with a backlight that can be set; external monitors (DDC/CI) later.
4. **"Configure status bar".** Right click on an empty part of the bar: the list with ticks, and "Configure status bar...".
   That opens a page in the settings program: every icon with automatic, always or never, dragged into order and between left,
   middle and right; also moved by keyboard. The bar changes at once; undo and "back to the original" are one click.
   Tray icons always stay one group (decided 2026-12-26). `[bar] modules` must then set the order as well (today it doesn't); an existing
   file keeps its look, and an icon added by a later version appears at its usual place.
5. **Microphone in use,** with the program that uses it, and mute.
6. **Network and Bluetooth.** Wi-Fi list, VPN state, paired devices. Passwords go to NetworkManager only, never to a log or the AI.
7. **Now playing** (the first bar plugin; decided 2026-12-26). Shows the current song. Left click: pause or play. Right click:
   the controls (previous, pause or play, next, position, which player). Like the cup, a left click acts at once here.
   Works with every player that speaks MPRIS, the standard behind the media keys; nothing to link or set up. With several
   players: the one playing, else the last one used, and the media keys act on the same one. No player: no icon.
   Long titles are cut, not scrolled.
   It follows the player's own change signals, not polling and not our own clicks: a media key, a headset button or the player's
   window updates it at once. Test: a stand-in player changed from outside shows in the bar without a click.
   **On the lock screen** (wanted, 2026-12-26): previous, pause or play, next, below the password field, only while a player is
   open. The media keys work there already. Titles are off there by default, one switch shows them. The locker must stay small
   and safe: a hanging player never delays the password or the finger, no covers or other files from a player are loaded, no
   way to anything else. Own security review, own install, lock tested by a person.
8. **Clock:** a month view on click; do not disturb. The calendar has its own row in the tracker.

## Bar plugins
Agreed as a goal on 2026-12-26: anyone can add something to the bar, for example a music plugin. Use the widgets that exist
instead of a second system.
- **A widget can also live in the bar.** A script gets a small bar view (icon, short text, a value) and may open its normal view
  as the panel, or run one of its buttons, on a click. "On the desktop", "in the tools" and "in the bar" are independent. In "Configure status bar" it is an
  icon like any other: show, hide, reorder. One file in the widgets folder, made by hand or by the AI, shared by copying it.
- **Same limits as today:** its own sealed process, no network, no files, no commands, a cap on time and size. A plugin that
  hangs or crashes shows a mark in its place and never holds up the bar.
- **Music needs new data:** title, artist, cover, position, and play, pause, next through MPRIS. Trellis talks to the player; the
  script sees only values and named buttons. The first use asks once per widget ("may see and control what is playing").
  Titles are private data: hidden during Privacy Blackout and, unless switched on, on the lock screen, and text from a player is never an instruction.
- **Bigger programs** use the tray standard (StatusNotifierItem), which works today in any language.
- **Built-in icons use the same interface where it fits.** The music control is the first example, with its source as a template.
- Order: after steps 1 to 4; the music part is step 7. The new data and controls need a security review.

The menu for the AI icon (own row in the tracker) uses the same piece.

## Checks
Machines without battery, backlight, sound card, Wi-Fi or Bluetooth, with stand-ins on a private bus. Devices that come and go
while a panel is open. Tests never change the real volume, brightness or network.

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
7. **Media:** title, play, pause, next.
8. **Clock:** a month view on click; do not disturb. The calendar has its own row in the tracker.

The menu for the AI icon (own row in the tracker) uses the same piece.

## Checks
Machines without battery, backlight, sound card, Wi-Fi or Bluetooth, with stand-ins on a private bus. Devices that come and go
while a panel is open. Tests never change the real volume, brightness or network.

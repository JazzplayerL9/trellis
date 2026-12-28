# What a complete desktop lets you set: KDE as a checklist

State: list made on 2026-12-26 from the roughly 90 pages of KDE's System Settings (`kcmshell6 --list`), compared with dev 406eb9f.
Ideas only, no code or texts taken. Marks: **have**, **plan** (already in a plan), **new**, **skip**.

## The lesson
KDE can set nearly everything, and people get lost in it. Trellis: about ten pages, a search box that finds a setting by everyday
words ("text too small"), good defaults, details behind "Advanced", undo everywhere, and the AI as another way to the same
settings. A page that needs a manual is a wrong page.

## First: missing and hurting now
| What | Today | Wanted |
|---|---|---|
| Sleep, then hibernate | the power menu's Sleep leaves it to logind (`SleepOperation=`: suspend-then-hibernate where possible). Closing the lid is logind's `HandleLidSwitch=`, plain suspend by default; the delay is `HibernateDelaySec=`; no setting for any of it | a settings page: what the lid, idle time and the menu do, separately for battery and mains (nothing, lock, sleep, sleep then hibernate, hibernate, off), and after how long it hibernates. Says so if hibernation isn't set up (swap, resume) instead of offering it |
| Low battery warning | only the icon's colour at 20 %; a message only while stay-awake blocks sleep. At 2 % UPower acts | message at 20 % and 10 %, sleep or hibernate at 5 %, amounts can be set; never twice for one descent. The charge can stand still for minutes after a resume or unplugging and then jump by 6 % (seen on one laptop), so compare with "at or below" and act on the lowest step passed |
| Sleep when idle | screen off and lock only; the laptop never sleeps by itself while open | after a time, separately for battery and mains; stay-awake and players respected |
| Power mode by source | by hand only | balanced or fast on mains, saver at low battery; what the lid does; charge limit where the firmware has one |
| USB sticks and disks | nothing happens | a card: open, or safely remove; never runs anything from it |
| Programs follow dark or light | not told | the appearance portal, so that GTK, Qt and browsers follow, by day and night too |
| Touch screen, pen, turning the screen | input not delivered to programs | touch and pen work, the picture turns with the laptop (iio-sensor-proxy), a screen keyboard when folded |
| Night light | colours of Trellis only | warmer picture from sunset, strength and times; same clock as the night wallpaper |
| Window switcher | next and previous only | Alt+Tab with pictures, last used first, and an overview of all tags |

## The pages
1. **Look.** Wallpaper, colours, day and night, corners, gaps, animations (all have, no page). New: ready-made themes to pick and
   share as one file, light theme, pointer theme and size, icon theme, font for programs too, text size in one slider, animation
   speed or none, transparency and blur. Wobbly windows: only for fun, last.
2. **Screens.** plan (monitors.md). New: night light, brightness.
3. **Sound.** plan (bar-controls.md). New: volume per program, test tone per speaker, Bluetooth headset mode, level meter for the
   microphone, sounds for notifications (off by default), equaliser: skip, EasyEffects does it.
4. **Keyboard.** plan (shortcuts.md). New: repeat speed (have), Num Lock at start, text snippets (later).
5. **Mouse, touchpad, touch, pen, game controller.** Tap, natural scrolling, click method (have). New: speed and acceleration,
   scroll speed, left-handed, tap and drag, off while typing, off with a mouse plugged in, middle click, each device by itself;
   gestures; screen corners (off by default); pen: buttons, pressure, which screen; controller test: later.
6. **Power.** The three rows above; battery health and energy use as a small chart.
7. **Network and Bluetooth.** plan. New: hotspot, VPN import, proxy. Firewall: show on or off, open its own program.
8. **Notifications.** Have: cards, bell, history. New: do not disturb with times and automatically in full screen, per program
   on, silent or off, hidden on the lock screen, where and how long.
9. **Windows and tags.** Rules (have, by file only). New: "Always open here" and "Always float" in a window's menu make the rule; names for tags; a
   layout per tag; what the title bar buttons and double click do; what happens with windows asking for attention.
10. **Programs.** New: default browser, mail, files, terminal, editor; which program opens which file type; startup programs with
    a switch (have, by file only); permissions of sandboxed programs (Flatpak portals); search words in the launcher (`w: rust`).
11. **Privacy and lock.** Times, finger, Blackout (have, no page). New: what is on the lock screen, clear recent files, which
    program used camera, microphone or screen and when, password store (KWallet, GNOME Keyring) unlocked at login.
12. **Language and time.** New: language, formats, first day of the week, 12 or 24 hours (have for the bar), time zone by itself when
    travelling, spelling languages.
13. **AI and voice.** Voice page (have). The rest: plan.
14. **Accessibility.** New, and to be thought of from the start rather than added: magnifier, large text, high contrast, reduced
    motion, sticky, slow and bounce keys, pointer finder, colour filters, visual bell, screen reader (AT-SPI, Orca), mono sound.
15. **About this computer.** One page for KDE's twenty: version, processor, memory, graphics, disks and their health, updates,
    "copy for a bug report" with names and serial numbers left out.

## More good ideas from KDE
- Clipboard history with search, images too; never from password managers, empty after Blackout and locking.
- Screen recording beside screenshots; text recognition in a screenshot; both on this computer.
- Reopen the windows from last time at login (terminals: have).
- A colour picker, a ruler. As widgets.
- Phone link (KDE Connect protocol): files, clipboard, notifications. Security review.
- "Highlight changed settings": show only what differs from the defaults. Take this one early, it helps with every fault.

## Leave to others, with a link that opens them
Printers for paper (CUPS), user accounts and passwords, software updates, backups, firewall rules, disks and partitions, Samba,
remote desktop, fonts installing, login screen. Offer to install what is missing, show whether it is there, don't rebuild it.

## Skip
Activities, splash screens, window decorations as plugins, desktop effects as plugins, scripts for the compositor (widgets and
rules cover it), telemetry settings (there is none), background service switches.

## Order
The first table from top to bottom, beside the bar controls and shortcuts. The settings pages grow with each feature: a feature
that can be set isn't finished without its page, its search words and its undo. Accessibility: high contrast, large text and
reduced motion come with the Look page, the rest as its own track.

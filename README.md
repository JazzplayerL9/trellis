# Trellis Desktop

Trellis is a small Wayland desktop for Linux, written in Rust. It tiles your windows, and it has
an AI built in that you can ask about what is on your screen and that can arrange windows, open
apps and change the volume for you. One key turns the AI off and keeps it off.

![A desktop with one terminal. The chat panel opens, "Make me a countdown to 5 PM, top left" is typed, and a running countdown appears on the desktop. "Make it orange" turns it orange. Then trellis-conjure, typed in the terminal, adds a widget with processor and memory use.](./docs/screenshots/trellis-ai-demo.gif)

*Asking for small desktop widgets, in the chat panel and in a terminal. The answers are Claude's own; waiting time is shortened.*

> **State: an experiment that is used every day, on one laptop** (Arch Linux).
> The tiling desktop, bar, launcher, lock screen and in-place upgrades work there. The AI
> features are new. Expect rough edges, and keep another desktop installed.
> [What works](#what-works-and-what-is-experimental) says which is which.

[Install](#install) · [First steps](#first-steps) · [Key bindings](#key-bindings) ·
[Security and privacy](#security-and-privacy) · [Configuration](./docs/CONFIGURATION.md) ·
[Status](./STATUS.md) · [Roadmap](./docs/ROADMAP.md)

**Continuing the work?** Status, priorities and unfinished pieces are in the [tracker](https://github.com/JazzplayerL9/trellis/tree/handoff).

## What you can do with it

- **Tile windows without a mouse.** Nine tags (workspaces), 21 layouts and your own as small
  scripts or fixed zones, windows that share a tile as tabs, scratchpads, window rules. The model is
  [`dwl`](https://codeberg.org/dwl/dwl), with rounded corners, shadows and short animations added.
- **Ask about your screen.** `Super+Space` opens a chat panel. "Which window has the error?",
  "Put the browser on tag 2 and turn it down a bit." `trellis-ai log` shows what the AI did and
  `trellis-ai undo` reverses the last step. Replies can be spoken by a voice that runs on your
  computer.
- **Let it remember.** Type "remember that I prefer dark mode" and later conversations know it. It
  keeps only what you tell it, in one file you can read and edit, and you decide what a cloud
  provider gets to see.
- **Say what bothers you and keep going.** `Super+N` takes a short note about the window you are
  in, and Trellis finds the project behind that window. `Enter` keeps the note in the project's
  folder. With `Ctrl+Enter` a coding agent (`trellis-workshop run`) works on it in a separate git
  branch, and you decide what to merge.
- **Upgrade without logging out.** `trellis-reload` swaps in a new version. Programs in
  terminals keep running (with `shpool`), Qt 6 apps reconnect, and other apps are opened again.
- **Go private.** `Super+Shift+P` starts Privacy Blackout: the AI is cut off and screen capture
  is refused until you press it again.
- **The everyday parts:** launcher, notifications, volume and brightness display, system tray,
  lock screen with fingerprint, idle lock, stay-awake, a list of what was copied, night light, a
  low battery warning, startup programs, X11 apps, and a wallpaper that changes at sunset.

**A scene opens all programs of a job, each on its workspace.** Here from the launcher:

![Super+R opens the launcher, "scene" is typed, and Enter starts the scene "3D printing": a slicer with a terminal on workspace 1, a browser on 2 and a CAD program on 3, looked at one after the other.](https://raw.githubusercontent.com/JazzplayerL9/trellis/media/clips/scenes.webp)

**The AI asks before it runs a command.** You see the exact command and its folder, and nothing
runs until you say yes. Proposing commands is off until you [allow it](./docs/CONFIGURATION.md):

![Super+Space opens the chat and "what is due today" is asked. A card shows the command "grep due today.txt" and its folder. Ctrl+Enter runs it in a new terminal, which shows the line about the lamp drawing.](https://raw.githubusercontent.com/JazzplayerL9/trellis/media/clips/card.webp)

**Layouts**, one after the other by keyboard, or chosen in the bar:

![Four windows change from one layout to the next with Super+]. Then a click on the picture of the layout in the bar opens a list of all layouts, and Tile is chosen.](https://raw.githubusercontent.com/JazzplayerL9/trellis/media/clips/layouts.webp)

<details>
<summary><b>More clips:</b> moving and resizing tiles, tabs, switching windows, showing the desktop, shortcuts, clipboard, widgets, night light, lock screen, Privacy Blackout</summary>

Tiles change places by keyboard and by mouse:

![Super and an arrow key moves the focus, with Shift the window changes places, Super+L makes the master area wider, and dragging with Super held puts a window in the place of another.](https://raw.githubusercontent.com/JazzplayerL9/trellis/media/clips/tiles.webp)

Tiles get larger and smaller by keyboard, and equal again:

![Super+Ctrl and an arrow key moves the border beside the window to the left, which makes it wider, and then the one above it down, which gives the window above more room. Super+Ctrl+E gives all windows of its column the same height, and pressed again puts the master area back to its usual width.](https://raw.githubusercontent.com/JazzplayerL9/trellis/media/clips/sizes.webp)

Windows share a tile as tabs:

![Super+G gives the browser a tab, and the slicer opened next becomes a second one. The CAD window is dragged onto the tabs with Super held, Super+Page Down goes from tab to tab, and the browser's tab is dragged off, which makes it a window of its own again.](https://raw.githubusercontent.com/JazzplayerL9/trellis/media/clips/tabs.webp)

From window to window:

![Super+Tab goes to the window used before, and back. With Super held, each Tab goes one window further.](https://raw.githubusercontent.com/JazzplayerL9/trellis/media/clips/switch.webp)

Show the desktop, and get everything back:

![Super+Ctrl+D hides all windows, and pressed again brings them back where they were.](https://raw.githubusercontent.com/JazzplayerL9/trellis/media/clips/desktop.webp)

All shortcuts, with a search:

![Super+S opens the list of shortcuts; typing "layout" leaves the four that are about layouts.](https://raw.githubusercontent.com/JazzplayerL9/trellis/media/clips/keys.webp)

Something copied earlier, from the list:

![Super+V opens a list of what was copied. The arrow key goes to an older entry, Enter takes it, and Ctrl+Shift+V pastes it in the terminal.](https://raw.githubusercontent.com/JazzplayerL9/trellis/media/clips/clipboard.webp)

Widgets, from ready-made ones or made by the AI:

![Super+Shift+D opens the drawer. A click puts the ready-made focus timer on the desktop, where it is dragged to another place. A right click opens its menu, "Keep in my tools" is chosen, and then the timer is started.](https://raw.githubusercontent.com/JazzplayerL9/trellis/media/clips/widgets.webp)

Warm light for the night:

![In a terminal, "trellis-night warm" makes the colours of the whole screen slowly warmer, and "trellis-night off" brings them back.](https://raw.githubusercontent.com/JazzplayerL9/trellis/media/clips/night.webp)

Power menu and Privacy Blackout:

![Super+Esc opens a menu with Lock, Sleep, Restart, Shut down and Log out. Then Super+Shift+P puts a red "Privacy Blackout" in the bar, and pressed again takes it away.](https://raw.githubusercontent.com/JazzplayerL9/trellis/media/clips/session.webp)

The lock screen:

![Super+Shift+L locks the screen. A wrong password makes the frame red, the right one brings the desktop back.](https://raw.githubusercontent.com/JazzplayerL9/trellis/media/clips/lock.webp)

</details>

*Recorded from Trellis itself by [a script](./scripts/record-demo.sh), in a desktop of its own. The slicer, the browser, the CAD program and the password are made up, and in the clip of the command a stand-in plays the AI.*

![Three terminals tiled by Trellis, with the bar on top](./docs/screenshots/trellis-desktop-tiling.png)

![The chat panel answering a question](./docs/screenshots/trellis-chat-panel.png)

## Install

There is no release yet, so for now you build from source. From the first one on, the
[releases page](https://github.com/JazzplayerL9/trellis/releases) has a package for each of these,
which brings the programs it needs along:

| System | Install the downloaded file with |
| :-- | :-- |
| Ubuntu 24.04 and 26.04 | `sudo apt install ./trellis-desktop_*.deb` |
| RHEL 10 and its rebuilds | `sudo dnf install epel-release`, then `sudo dnf install ./trellis-desktop-*.rpm` |
| Arch Linux | `sudo pacman -U trellis-desktop-*.pkg.tar.zst` |

They are built and installed on clean systems by [a workflow](./.github/workflows/release.yml), but
Trellis has only been run as a desktop on Arch Linux. RHEL has neither `foot` nor `bemenu`: there
the terminal is `kitty`, and `Super+R` is a plain list in it.

### From source

You need Rust 1.95 or newer. The build downloads crates and ONNX Runtime (for the built-in voice).

On Arch Linux:

```sh
sudo pacman -S --needed base-devel git rust dbus fontconfig libdrm libinput libxkbcommon \
    mesa pam pipewire seatd sqlite systemd-libs wayland noto-fonts
git clone https://github.com/JazzplayerL9/trellis.git
cd trellis
cargo build --release --locked --workspace
```

On other distributions, [the CI file](./.github/workflows/ci.yml) lists the Ubuntu packages the
build needs.

**Look at it first.** This opens Trellis in a window on your current desktop, with `Alt` in
place of `Super`:

```sh
./target/release/trellis-comp --nested
```

**Install it** so that your login screen (SDDM, GDM, greetd, Ly) offers "Trellis Desktop":

```sh
for bin in trellis-comp trellis-supervisor trellis-shell trellis-safe-shell trellis-awake \
    trellis-clip trellis-night trellis-scene trellis-pieces \
    trellis-lock trellis-shot trellis-ai trellis-conjure trellis-desktop-mcp trellis-speak trellis-workshop trellis-mcp \
    trellis-workbench-mcp trellis-printer-link trellis-settings \
    trellis-sandbox-exec trellis-web-text trellis-boot-guard trellis-rescue-tui; do
    sudo install -Dm755 "target/release/$bin" "/usr/bin/$bin"
done
sudo install -Dm755 -t /usr/bin systemd/trellis-session systemd/trellis-reload \
    scripts/trellis-voice-setup
sudo install -Dm644 -t /usr/share/applications systemd/trellis-settings.desktop
sudo install -Dm644 -t /usr/share/xdg-desktop-portal systemd/trellis-portals.conf
sudo install -Dm644 systemd/trellis-lock.pam /etc/pam.d/trellis-lock
sudo install -Dm644 -t /usr/share/wayland-sessions systemd/trellis.desktop
sudo install -Dm644 -t /usr/lib/systemd/user systemd/trellis-session.target \
    systemd/trellis-supervisor.service systemd/trellis-shell.service \
    systemd/trellis-conjure.service
```

**Optional programs**, and what is missing without them:

| Program | For |
| :-- | :-- |
| `foot` | The default terminal. Without it `kitty`, `alacritty`, `konsole` or `wezterm` is used; set `TERMINAL` to choose. |
| `bemenu-wayland`, `j4-dmenu-desktop` | The `Super+R` launcher; without them it is a plain list in a terminal. |
| `shpool` (AUR) | Programs in terminals survive `trellis-reload`. |
| `xorg-xwayland` | X11 apps. |
| `wireplumber`, `brightnessctl`, `playerctl` | Volume, brightness and media keys. |
| `upower`, `power-profiles-daemon` | Battery and power profile in the bar. |
| `curl` | Opening a web page for the AI whose address you typed. |
| `fprintd` | Unlocking with a fingerprint. |
| `whisper-cpp` | Talking to the AI. Run `trellis-voice-setup` once for the model. |
| A polkit agent of KDE, GNOME, LXQt or MATE | Programs that ask for the administrator's password. |
| `libnotify` | Messages from Trellis itself, such as the end of a widget's timer. |
| `xdg-desktop-portal-gtk` | File dialogs, links and dark mode for browsers and sandboxed programs. |
| `bubblewrap`, `socat` | The sandbox of the Workshop's worker, which does not run without it. |
| `claude`, `agy`, or a llama.cpp server | The AI: Claude Code, Google's Antigravity CLI, or a model of your own. |

## First steps

1. Choose "Trellis Desktop" on the login screen.
2. `Super+Enter` opens a terminal, `Super+R` the launcher, `Super+S` the list of all shortcuts. By mouse, it is at the end of the list behind the layout's picture in the bar.
3. `Super+2` shows tag 2; `Super+Shift+2` sends the window there.
4. For the AI, sign in to [Claude Code](https://claude.com/claude-code) once (run `claude` in a
   terminal), then press `Super+Space`. Read [Security and privacy](#security-and-privacy) first.
5. To choose the voice that reads replies aloud, open "Trellis Settings" from the launcher and
   click one; it offers to fetch the voice's files the first time.
6. `Super+Shift+E` logs out. If something breaks, `Super+Ctrl+Shift+R` opens safe mode, which
   can restore the default settings.

Settings go in `~/.config/trellis/trellis.toml` and most apply when you save. All keys are
optional; [docs/CONFIGURATION.md](./docs/CONFIGURATION.md) describes them.

```toml
[theme]
wallpaper = "~/Pictures/day.png"
wallpaper_night = "~/Pictures/night.png"   # from sunset to sunrise

[ai.voice]
enabled = true                             # speak replies; choose the voice in trellis-settings
```

## Key bindings

`Super+S` shows them on screen, as they are in effect. [Programs](./docs/CONFIGURATION.md#shortcuts-for-programs), [layouts](./docs/CONFIGURATION.md#shortcuts-for-layouts) and [scenes](./docs/CONFIGURATION.md#scenes) can have shortcuts of your own; the others cannot be changed yet. Letters are positions on a US keyboard.

| Keys | Action |
| :-- | :-- |
| **Windows** | |
| `Super+J` / `Super+K` | Focus the next / previous window |
| `Super+←/→/↑/↓` | Focus the window on that side; at the edge of the screen, the next screen |
| `Super+Shift+←/→/↑/↓` | Swap the window with the one on that side; at the edge of the screen, send it to the next screen |
| `Super+Shift+J` / `Super+Shift+K` | Swap the window with the next / previous one |
| `Super+Ctrl+Enter` | Make the window the master; on the master, bring the second one up |
| `Super+O` | Send the window to the next screen |
| `Super+Tab` / `Super+Shift+Tab` | The window used before; tap again to go back. Keep `Super` down and tap on to go through all windows on screen, most recently used first (with `Shift` backwards; `Escape` gives up) |
| `Super+U` | The window that asks for attention |
| `Super+C`, `Super+Shift+C` or `Super+Shift+Q` | Close the window |
| `Super+H` / `Super+L` | Make the master area narrower / wider |
| `Super+G` | Make the window a group: new windows open as tabs in its tile. Again: take the group apart |
| `Super+Page Down` / `Super+Page Up` | Next / previous tab of the group; or click a tab, or turn the wheel over the tabs. The middle button closes one. Drag a tab to put it elsewhere on the strip, or off it to take its window out; drag a window or a whole group with `Super` onto the tabs to add it |
| `Super+Ctrl+Shift+←/→/↑/↓` | Take the window out of its group on that side; or put it into the tile there |
| `Super+Ctrl+←/→/↑/↓` | Move the border beside the window the way the arrow points; the window on its other side takes or gives the room |
| `Super+Ctrl+E` | Make all tiles the same size again; once more for the size of the master area from the settings |
| `Super+Ctrl+T` | In the tree layout: turn the tile and the one beside it by a quarter |
| `Super+Alt+←/→/↑/↓` | In the tree layout: the next window opens on that side of this one; an outline shows where. Once more takes it back |
| `Super+T` / `Super+M` / `Super+F` | Tiled / one window at a time / floating layout |
| `Super+]` / `Super+[` | The next / previous layout of this workspace (21 layouts; `tiling.layout_cycle` chooses which). The bar shows the layout as a small picture beside the tags: click it for a list of all layouts, scroll on it for the next or previous one |
| `Super+Shift+F` | The window fullscreen, or back to its place |
| `Super+Shift+Space` | Float this window, or put it back into the tiling |
| `Super` + left drag | Move a floating window; swap a tiled one with the tile you drag it onto; in the tree layout, put it on that side of a tile. An outline shows where it goes |
| `Super` + right drag | Resize a floating window at the nearest corner or side; between tiles, move the borders there |
| `Super`, alone | Free the pointer from a game that holds it; click the game to give it back |
| `Super+Shift+Z` | Draw your own zones: fixed places for windows. Also at the end of the bar's list of layouts |
| `Super+Ctrl+D` | Show the desktop: the windows step out of view, and come back at the next press. Held, each further tap of `D` goes one step on: widgets only, wallpaper only, windows again |
| **Tags** | |
| `Super+1` … `9` | Show a tag |
| `Super+Ctrl+1` … `9` | Add a tag to the view, or remove it |
| `Super+Shift+1` … `9` | Send the window to a tag |
| `Super+Ctrl+Tab` | The tags shown before; again to go back |
| **Open** | |
| `Super+Enter` | Terminal |
| `Super+R` | Launcher |
| `Super+Space` | AI chat panel, open or close |
| `Super+Ctrl+Space`, held | Talk to the AI without a window; let go to send, tap to stop it |
| `Super+N` | Note about this window: `Enter` keeps it in the project, `Ctrl+Enter` gives it to the Workshop |
| `Super+Shift+D` | The drawer with your widgets, open or close |
| `Super+Shift+W` | Hide all widgets, or bring them back |
| `Super+Shift+Enter` | Scratchpad named `terminal` (needs a [window rule](./docs/CONFIGURATION.md#window-rules)) |
| `Super+S` / `Super+F1` | All these shortcuts as a list; type to search it, `Escape` closes it |
| `Super+V` | What was copied before, as a list: arrows or `Super+V` to move, `Enter` to take one, type to search, `Delete` to drop one, `Shift+Delete` for all. Held and tapped on: let go to take |
| `Super+Shift+V` | The same, from the oldest |
| **Session** | |
| `Super+Shift+P` | Privacy Blackout on or off |
| `Super+Shift+L` | Lock |
| `Super+Shift+A` | Stay awake: no idle lock |
| `Super+Ctrl+A` | Stay awake: also no suspend, even with the lid closed |
| `Super+Shift+B` | Screen off now |
| `Super+Shift+N` | Night light off until the morning, or on again (as a click on the moon in the bar) |
| `Super+Ctrl+R` | Reload Trellis (press twice if it warns that a program would end) |
| `Super+Ctrl+Shift+R` | Safe mode |
| Power button / `Super+Escape` | Power menu: lock, sleep, restart, shut down, log out |
| `Super+Shift+E` | Log out; asks first if programs would close. Pressed again: yes |
| `Ctrl+Alt+F1` … `F12` | Switch to another virtual terminal |
| Media keys | Volume, mute, microphone mute, brightness, play, next, previous, stop; also while locked |
| **On the cup in the bar** | |
| Click | Stay awake: no idle lock, then no sleep either, then the screen stays on too, then off |
| Right-click | Its menu: for 30 minutes, 1 hour, 2 hours or no end; screen off; lock |
| **On a widget** | |
| Drag / right-click | Move it / its menu: keep in your tools, float, take off the screen |
| **In the drawer** | |
| Type, `Enter` | Ask for something new |
| `Tab`, arrows, `Enter` or `Space` | Move between the buttons, press one |
| `Ctrl+Z` | Undo the last change, also deleting |
| `Esc` | Close it |
| **In the chat panel** | |
| `Enter` / `Shift+Enter` | Send / new line |
| `Ctrl+Space`, held | Talk instead of typing |
| `Ctrl+.` | Stop the reply |
| `Ctrl+N` | New conversation, and forget the ones before |
| `Ctrl+O` | The other conversation: go on with the old one after a break, or back to the one before |
| Drag, double or triple click | Select text, a word, a paragraph |
| `Ctrl+C` / `Ctrl+V` | Copy what is selected, or else the newest reply / paste |
| `Ctrl+Enter` | Approve what a card proposes, or accept the memory note on show |
| `Ctrl+Z` | Undo the last change of the AI's memory |
| `Ctrl+Home` / `Ctrl+End` | To the beginning or the end of the conversation |
| `Up` / `Down` | Move, or recall earlier messages |
| `Page Up` / `Page Down` | Scroll |
| `Escape` | Close the panel |

`Super+Shift+G` (change this app) is reserved and does nothing yet.

## What works, and what is experimental

"Used daily" means it runs on the author's laptop. "Tested" means automated tests cover it, but it
has not been confirmed in daily use. [STATUS.md](./STATUS.md) has the details and the open problems.

| Part | State |
| :-- | :-- |
| Tiling, tags, window rules, X11 apps, clipboard | Used daily |
| Choosing layouts by key and in the bar, list of shortcuts, show desktop | Seen working on hardware |
| Tree layout, windows as tabs, layouts of your own, sizes, places and slots in window rules | Tested; not confirmed on hardware; new |
| Password managers black in every picture of the screen | Tested; not confirmed on hardware; new |
| Bar, launcher, live settings, volume and brightness keys | Used daily |
| After a crash of the compositor another one starts, locked if the screen was locked; default settings after the second crash | Tested, not yet used on hardware; new |
| `trellis-reload`, terminals that survive it | Used daily |
| Lock screen with password and fingerprint, idle lock | Used daily |
| Low battery warning, and hibernating before it is empty | Only tested, with a made-up battery |
| Stay-awake (sleep block, dark screen) | Seen working on hardware; its battery limit, times, third level and the cup's clicks are only tested |
| System tray | Icons and a menu seen working on hardware; the other clicks only tested |
| `trellis-ai` with Claude (windows, screenshots) | Tried live; the other providers are not |
| Chat panel, AI desktop actions, undo | Used live with Claude; new |
| Widgets made by the AI (`trellis-conjure`) | Used live with Claude; new |
| Privacy Blackout, screenshots with `trellis-shot` | Checked on hardware |
| What was copied stays when its program closes (`trellis-clip`), and the list of earlier copies on `Super+V` | The first seen working on hardware, the list only tested; new |
| AI memory | Used live with Claude; new |
| Power menu | Opens on hardware; its entries are only tested; new |
| Spoken replies (`trellis-speak`) | Used on hardware |
| Voice profiles, robot effect, `trellis-settings` | Tested without sound or a screen; new |
| Push-to-talk (recognised on this computer) | Works; tried with one laptop microphone so far |
| Notifications | Cards and bell seen on hardware; buttons and history only tested; no sounds, no SVG icons |
| Volume and brightness overlay | Tested; not confirmed on hardware |
| Startup programs, polkit agent | Programs coming back after a reload seen on hardware; the rest only tested |
| Day and night wallpaper | Night picture and colours seen on hardware; the change at sunrise and sunset only tested |
| Night light (`[night_light]`, `trellis-night`, `Super+Shift+N`) | Warm and neutral by command seen on hardware; the change at sunset and sunrise only tested; off by default; new |
| Scenes: programs for one kind of work, each on its workspace (`trellis-scene`, a shortcut, or ask the AI); what is open can be saved as one | Works in daily use; scenes for a project (its files, folders and web pages, saved and opened) are tested only; new |
| Rounded corners, shadows, animations | Run on hardware; windows drawn by the GPU not checked separately |
| Partial redraws (only changed parts are copied to the GPU) | Runs on hardware |
| Workshop (`Super+N`) | Notes tried live; the worker was tried once in a test project |
| Drawer with your widgets (`Super+Shift+D`) | Used on hardware; new |
| Web lookups for the AI | A typed question tried live; typed addresses only tested; off by default; new |
| Workshop chats: the AI in one project folder, with SolidCraft | Tested, SolidCraft included, not yet used with a real model; new |
| 3D printers (Klipper with Moonraker) in workshop chats | Tested against a stand-in only; no real printer has been used yet |
| `trellis-mcp` with other sandboxed MCP servers | Command line only; the AI does not use them |
| `trellis-boot-guard` (falling back after a bad kernel update) | Library and commands only; not connected to booting |

**Not there yet:** fractional scaling, keyboard layouts in the settings, touchpad gestures,
changing the built-in keys, screenshots of an area, screen sharing (XDG portals), and Wi-Fi and
Bluetooth controls. A second screen only shows a copy of the first; extending the desktop is planned.

**In progress:** see the [roadmap](./docs/ROADMAP.md).

## Widgets made by the AI

![Three widgets: a day overview, a focus timer and a system monitor](./docs/screenshots/trellis-widgets.png)

Press `Super+Space` and type *"conjure me a widget with the battery and a countdown to 5 PM"*, or
run `trellis-conjure a battery widget with a countdown to 5 PM`. The AI writes a small script, tries
it out, looks at a picture of the result and puts it on your desktop, under your windows. Ask for
changes in the same conversation.

- `Super+Shift+D` opens the drawer: a box to ask for something new, all your widgets with small live
  pictures, the recently closed ones, and four ready-made ones to start with.
- Drag a widget to move it. Right-click it to keep it in your tools, float it above windows, or take
  it off the screen. Only you can keep, float or delete one; the AI cannot.
- A widget you keep is in your tools whether it is on the screen or not. Taking it off the screen
  keeps its place and what it stored; one click in the drawer puts it back.
- "Use here" opens a widget large inside the drawer, buttons and all, so one can be in your tools
  only and never on the screen. "Tools only" puts it there; `trellis-conjure --tools WHAT` asks
  for a new one that way. It is the same widget in both places: what you start in the drawer goes
  on when you put it on the screen.
- A timer ends with a notification that names the widget, also when the drawer is closed.
- `Super+Shift+W` hides all widgets and brings the same ones back. One you conjure meanwhile still
  appears. The drawer says that they are hidden and can bring them back too.
- Floating widgets step aside while a window covers the whole screen, and return after it.
- `Super+Ctrl+D` takes the windows out of the way, so the widgets can be seen and used, widgets
  you had hidden included; they are hidden again afterwards. Keep `Super+Ctrl` down and tap `D`
  again for the bare wallpaper.
- A widget you do not keep closes 24 hours after its last change. The drawer lists it under
  "Recently closed", where you can bring it back or keep it.
- Deleting is a button in the drawer, and can be undone for a day: deleted widgets are listed there
  with the time until when you can bring them back.
- Kept widgets are files in `~/.config/trellis/sprouts/` that you can edit. If the AI changes one
  later, its menu says so and can undo it.
- `trellis-conjure list`, `show`, `keep`, `close` and `restore` work without the AI. The
  ready-made ones are in
  [`examples/widgets`](./crates/trellis-rhai-host/examples/widgets).

Widgets can show the time, battery, volume, window counts, processor, memory, temperature, room on
the disk and the busiest programs, and have buttons and checkboxes. They cannot show network
traffic, web content or files. One that shows programs is left out of screenshots, cannot store
anything, and the AI that writes it sees made-up names.

## Security and privacy

Trellis has had no independent security audit. This section describes what the code does today.

**When the AI runs.** Only when you ask it something (chat panel or `trellis-ai ask`) or leave a
Workshop note while its worker is running. It does not watch the screen or listen in between.

**What the desktop AI can see.** For each question `claude` or `local` may look at the list of all open windows
(titles, app names, tags, positions) and take a screenshot of the screen or of any window, also
one on a tag you are not looking at. You do not confirm each look; the panel shows it. Windows of
[password managers](./docs/CONFIGURATION.md#private-windows), and of programs you add, have no title
there and are black in every picture.

**What it can do.** Focus, move and arrange windows, switch tags, start installed apps, open documents from
`~/Projects` and `~/TrellisWorkspace` (it asks before the first one, and before every office file), open
documents and folders elsewhere in your home folder (it asks first), set
volume and brightness, and put widgets on the desktop, change them and take them off the screen. The rest runs without
asking. Closing windows is off by default. It can ask how busy
the computer is, and gets the answer only after you have read it on a card and agreed. It has no way
to type or click, and no tool to read files, but it can open one of those documents and look at the
window. Leave `open` out of the list if it should not. `[ai.actions] allow = []` makes it read-only.
Actions are rate-limited and logged on your computer without window titles.

It cannot run commands. If you add `"terminal"` to `[ai.actions] allow`, it can propose one in the
chat panel, and you choose Run (click, or Ctrl+Enter) or Cancel each time. A command you run is **not sandboxed**: it has
all your rights, also over Trellis's settings and what the AI remembers. The warnings on the card
only look at the text, and no warning does not mean it is safe: reading the command is the
protection. The AI can look at the terminal it opens like at any other window.

**Workshop chats.** `/workshop ~/Projects/my-part` in the chat panel starts a separate conversation
about that folder (`/workshop` alone: the project of the [scene](./docs/CONFIGURATION.md#scenes) you
started); `/chat` goes back. The AI (Claude only) can read files there and make new ones.
Overwriting or deleting one shows a card first, with the first changed lines, and the old version is
kept for up to 30 days where the card says. Creating a file that build tools run by themselves
(`build.rs`, `package.json`) and every file that goes into or comes out of its SolidCraft ask too.
In a folder outside `~/Projects` and `~/TrellisWorkspace`, or one that looks synced, the AI starts
only after you agree. It has no web, screen or memory, and reaches nothing outside the folder. What it
reads goes to Anthropic. Hidden files and names like `secrets.txt` are kept from it, but only by
name. SolidCraft needs [an entry in `mcp.toml`](./docs/CONFIGURATION.md#mcp-servers).

With [`printers.toml`](./docs/CONFIGURATION.md#3d-printers) a workshop chat can also use your 3D
printers. Looking is free. Copying a file to one, printing, pausing, resuming, cancelling, heating,
moving, homing and restarting ask every time, on a card with the numbers. The first
**emergency stop** asks nobody, another one before your next message does; Trellis notifies you of each.
The AI never sees an address or key and cannot send G-code or macros. Limits on temperature
and moves hold even after your yes. A print file may hold only what slicers write and your printer's
own macros. Trellis does not check where a print file moves, or what your macros do: stay near.

`gemini` is a plain chat: it gets your words only, no window list, no screenshots and no actions.

**Looking things up on the web** is off by default ([`[ai.web]`](./docs/CONFIGURATION.md#web-lookups)). If you turn it on, the AI can
have Trellis search for what you typed in the chat panel, or open a page whose address you typed. It cannot choose the
words, so it cannot send away what it saw on your screen or remembers. The panel shows the words, where they went and the
pages. What comes back is marked for the AI as text from strangers, and from then on, for the rest of that conversation, more of what
it does asks you first and some is refused. That lowers the risk of a page that tries to steer it; it does not
remove it: it can still give you a wrong answer.

**What a widget can do.** The AI writes its script, so the script is treated as untrusted. It can
read what widgets show (see above) and its own few stored values, nothing else: no files, network,
programs, keyboard or window titles. Time, size and memory are limited. It could still show
something misleading; the pointer reveals its name and that it is a widget. Nothing runs or shows
during Privacy Blackout. Leave `"conjure"` out of `[ai.actions] allow` to stop the AI from making
widgets, or set `enabled = false` under `[conjure]` to hide them all.

**What leaves your computer.** Your question goes to the provider that answers: Anthropic for
`claude`, Google for `gemini`. What the AI looked at, the window list and screenshots, goes to
`claude` only. With web lookups on, your typed messages also go to the search you chose, and a site
whose address you type sees a visit from you. With `local`, everything goes to the server address you configured,
over plain HTTP. If the first provider is unavailable, the next in
your list is asked, so remove those you do not want: `providers = ["claude"]`. Spoken replies are
made on your computer. Trellis itself sends no usage data.

`claude` gets no other tools: no files, no web beyond those lookups, no commands of its own, none of your Claude Code settings.
If a Claude Code update adds a tool Trellis does not know, Trellis stops that run. The web search
of `gemini` cannot be turned off, which is why it is not shown the desktop.

**The Workshop is different.** You start its worker yourself (`trellis-workshop run`). The worker
is Claude Code, working in a copy of the project the note belongs to, on a branch of its own. It
gets your note and the name of the application, never the window's title. Its file tools reach
only its own copy of the project, and its commands run in a sandbox without network and without
your home folder. A picture of the window goes along only for projects you list under
`picture_projects` in [`workshop.toml`](./docs/CONFIGURATION.md#workshop); by default there are none.

**Privacy Blackout** (`Super+Shift+P`, and automatically while the screen is locked) disconnects
AI clients, stops a reply or Workshop batch that is running, refuses new questions and notes, and
refuses screen capture. A coloured border shows that it is on. The AI cannot turn it off.

It does **not** stop other programs that are already running: a coding agent in a terminal can
still read your files. It does not mute the microphone or cut the network, copy and paste between
your apps keeps working, and what was already sent stays sent. (No program but Trellis's own clipboard
keeper, `trellis-clip`, can watch the clipboard, and none can fake key presses, with or without
Blackout. The keeper holds the last 100 copies in memory, for the list on `Super+V`, and reads nothing
during Blackout; it writes nothing to disk or to a log and gives nothing to the AI. While the screen
is locked, copy and paste do not work at all.)

**Limits you should know:**

- *Text on your screen can mislead the AI.* A web page can contain instructions, and models
  sometimes follow them. The AI is told not to, but that is no guarantee. The short list of
  actions is what limits the damage.
- *Programs you run are trusted.* Any program running as your user, outside a sandbox, can take
  screenshots through Trellis's capture socket and can pretend to be part of Trellis. This is
  much like other Wayland compositors that allow capture.
- *The sandboxes differ.* `trellis-sandbox` (Landlock and seccomp) confines servers started with
  `trellis-mcp`. The Workshop worker's commands run in Claude Code's own sandbox. The AI programs
  themselves run with your user's rights, with their tools taken away.

Please report a security problem privately, through GitHub's "Report a vulnerability" if the
repository offers it, or by asking for a private contact in an issue without details.

## How it is built

| Crate | What it is |
| :-- | :-- |
| `trellis-comp` | The compositor: windows, input, drawing, lock, Privacy Blackout. Also `trellis-awake`, `trellis-night` and `trellis-scene`. |
| `trellis-supervisor` | Holds the desktop's state, checks and logs AI actions, asks for approvals, looks things up on the web, reads battery and audio. |
| `trellis-shell` | Everything you see besides windows: bar, chat panel, note popup, drawer, widgets, and what the crates in the next row draw or do. Also `trellis-safe-shell`. |
| `trellis-lock`, `trellis-tray`, `trellis-notify`, `trellis-draw` | The lock screen (also a program), the system tray, the notification service, and the drawing of text and shapes. Each works without the rest and has an example. |
| `trellis-ai` | Asks the AI providers, and gives them the desktop as tools (`trellis-desktop-mcp`). Also `trellis-conjure`. |
| `trellis-speak` | The built-in voice, its profiles, and the commands to choose and change them. |
| `trellis-settings` | The settings window. Its first page is the voice. |
| `trellis-workshop` | Notes and the background worker. |
| `trellis-workbench` | The tools of a workshop chat: one project folder, and SolidCraft. |
| `trellis-mcp`, `trellis-sandbox` | MCP client, and the sandbox its servers run in. |
| `trellis-web` | Checks web addresses and makes plain text of a page, for web lookups. Knows nothing of Trellis. |
| `trellis-shot` | Screenshots from the command line. |
| `trellis-clip` | The clipboard keeper: what was copied stays when its program closes. The session starts it; it also works on any compositor with `ext-data-control-v1`. |
| `trellis-machine` | What a Linux machine is busy with: its programs, how long they wait for memory, processor and disk, and ending one process without hitting another. Knows nothing of Trellis. |
| `trellis-values` | Named values with their age: whoever measures something sets it, whoever wants it reads the last one and can tell whether it is still good. Knows nothing of Trellis. |
| `trellis-watch` | Counts what each piece of a program takes and how often it was late (`trellis-pieces` shows it), and sends the service manager a sign of life (`sd_notify`) from a program's main loop, so that one that hangs is started again. Knows nothing of Trellis. |
| `trellis-pointer` | The arithmetic of moving, resizing and snapping windows, and of keeping a pointer in a region. Knows nothing of Trellis, so another window manager can use it. |
| `trellis-layout-script` | Layouts written as small scripts, from a folder: for `trellis-layout`, without widgets or a compositor. |
| `trellis-layout` | The tiling layouts: windows and an area go in, rectangles come out. With the list of layouts, the rule for gaps and an example that draws a layout as text. Works without the rest of Trellis. |
| `trellis-rhai-host` | The sandbox for widget scripts, and where widgets are stored. |
| `trellis-boot-guard` | Boot fallback and the rescue console `trellis-rescue-tui`. |
| `trellis-proto`, `trellis-client`, `trellis-test-support` | Shared types and settings, a small client, test helpers. |

The idea behind it: keep the compositor small and boring, so that everything on top can change
quickly, crash or be replaced without taking your windows down. The long-term goal is a desktop
that makes and adapts small tools for you, and forgets them when you are done.

## Contributing

```sh
./scripts/verify.sh     # format, strict Clippy, all tests, documentation; run before every commit
cargo doc --workspace --no-deps --open     # every crate is documented as a manual
```

Work happens on the `dev` branch, much of it by AI agents under the rules in
[AGENTS.md](./AGENTS.md).

- [STATUS.md](./STATUS.md): current state, open problems, recent changes
- [docs/ROADMAP.md](./docs/ROADMAP.md): what is done and what comes next
- [docs/CONFIGURATION.md](./docs/CONFIGURATION.md): every setting
- [docs/ARCHITECTURE.md](./docs/ARCHITECTURE.md): the design, including parts that are only planned
- [CONTRIBUTING.md](./CONTRIBUTING.md): standards for code and pull requests

## License

[MIT](./LICENSE). Projects that Trellis learned from are credited in
[ATTRIBUTION.md](./ATTRIBUTION.md).

# Trellis against Rule #12: easy by default

What of this is still open: [PUNCHLIST.md](../PUNCHLIST.md).

2026-12-25, `dev` at `9c6f903`. Read from the README, `docs/CONFIGURATION.md` and the code, as a
newcomer would meet them. Nothing was run: the counts are what the documents and code require,
not what a stopwatch showed. Comparisons marked † are from the vendor's own help pages (linked);
unmarked ones are common knowledge and not sourced.

## 1. The yardstick

A **journey** goes from wanting something to having it. It is written as counts of six things:

| Mark | A step is | Counts as one |
| :-- | :-- | :-- |
| **K** | a key chord | one chord, however many keys; typing a sentence to the AI is `1S` (say), not keys |
| **C** | a click or drag | each |
| **T** | a command typed in a terminal | each line; opening the terminal is its own K |
| **F** | a file opened and edited | each file, each time |
| **N** | a thing you must already know | every name, path, key or package the screen did not show you at that moment |
| **W** | a wait over 10 s | each, with its length |

**N is the one that matters.** Keys and clicks cost seconds; an N costs a search, or the feature
is never found. A journey with `0N` is discoverable by definition.

Written as `first: 2T 1F 3N 1W(60 MB)` and `after: 1K`. Start state is always the same: a new
user account, Trellis installed from the package, nothing configured, no README open.

**How it is repeated.** One file, `docs/EASE.md`, holds the table below with a date per row.
- *K, C and S are testable:* the end-to-end tests already drive a headless compositor with
  `simulate_key` and pointer events. A small `Journey` helper counts them and the test asserts
  a budget (`assert!(j.steps() <= 2)`), so a change that adds a step fails `verify.sh`.
- *T, F, N and W are walked:* once per milestone, by a builder in a fresh user account
  (`useradd`, or the nested compositor with an empty `XDG_CONFIG_HOME`), writing down every
  string typed that the screen had not offered. That list *is* the N count.
- The hand-over (AGENTS.md §3) gets one line per feature touched: `ease: first 1K 1S, after 1K`.

## 2. Twenty-five things people want

| # | Want | Trellis, first time | After | Best elsewhere |
| :-- | :-- | :-- | :-- | :-- |
| 1 | Install and log in | `~10T 2C 12N 1W(build)`: packages, clone, build, five `sudo install` lines, eight optional programs by name | - | GNOME/KDE: there with the distribution. Hyprland on Arch: `1T` |
| 2 | Open a program | `1K 1S`: `Super+R`, type. `1N` (the key). A plain terminal list if `bemenu` and `j4-dmenu-desktop` are missing | same | same everywhere |
| 3 | AI answers at all | `1T 3C 1K 3N`: know that it needs Claude Code, install it, run `claude` to sign in, then `Super+Space` | `1K 1S` | macOS: the assistant is signed in with the account |
| 4 | Talk to it | `2T 1W(60 MB) 1N`: the panel **tells you** the `pacman` line; `trellis-voice-setup` you must know | `1K` held | macOS dictation: one "Enable?" click |
| 5 | Hear it | `1F 2 downloads 4N`: `[ai.voice] enabled = true`, then two Kokoro files fetched by hand into `~/.cache/cadenzia/kokoro-v1.0` from another project's documentation | 0 | macOS: on, with a voice |
| 6 | Choose a voice | `1F 3N`: `~/.config/cadenzia/say.conf`, voice names from elsewhere, no way to hear one first | same | macOS: a list with a Play button |
| 7 | Workshop chat with SolidCraft | `1F 1S 3N`: copy an entry from `mcp.example.toml` into `mcp.toml`, know `/workshop FOLDER` (the panel hints at it) | `1S` | none to compare |
| 8 | Add a 3D printer (branch) | `1F 2N`: copy `printers.example.toml`, put in the IP address | 0 | slicers find printers on the network |
| 9 | Wallpaper | `1F 2N`: `[theme] wallpaper = "path"`; applies on save | same | GNOME: right-click a picture, "Set as Background" `2C`† |
| 10 | Second screen | `0` if it works (not confirmed on hardware); no way to arrange, mirror or scale per screen | - | GNOME/KDE: works, plus a settings page |
| 11 | Wi-Fi | not built in. `1T 2N`: install `network-manager-applet`, know it needs `--indicator`; or `nmtui` | `2C` in the tray | GNOME: `3-4C` from the bar† |
| 12 | Bluetooth | not built in; `blueman` by hand | tray | GNOME/KDE: in the bar |
| 13 | Screenshot | `1K 1T 2N`: a terminal, `trellis-shot -o x.png`. No key, no region, no clipboard | same | GNOME: `Print`, saved and on the clipboard `1K`†. macOS: `Shift-Cmd-3` `1K`† |
| 14 | Share a screen in a call | impossible (no portal) | - | works on all four |
| 15 | Find a shortcut | README only. `1N` each, about 45 of them | - | GNOME: searchable list in Settings†. macOS: shown beside every menu item |
| 16 | Change a shortcut | impossible ("fixed for now") | - | GNOME: 7 steps, Backspace resets† |
| 17 | Make a widget | `1K 1S 1W`: `Super+Shift+D`, say what you want. Four ready-made ones need no AI | - | nothing this short anywhere |
| 18 | Keep and find a widget | `2C` (right-click, keep); `1K` to find | `1K` | - |
| 19 | Default application | honours `mimeapps.list`; setting one is `1T 2N` (`xdg-mime default …`) or another desktop's settings program | - | GNOME/KDE: "Open with", tick "always" |
| 20 | Undo what the AI did | Undo in the panel (STATUS: used live; the click was not walked here), or `trellis-ai undo`. Last step only | same | none to compare |
| 21 | Startup programs | `0` for apps that install an autostart entry; else `1F 2N` (`[[autostart]]`) | - | KDE: a settings page with "Add" |
| 22 | Back after a broken setting | `0`: a bad file is refused whole and the last good one stays. Worse cases: `Super+Ctrl+Shift+R`, a numbered menu. `1K 1K 1N` | - | Hyprland: a red error bar. GNOME: cannot break it this way |
| 23 | Update Trellis | `~8T 1W(build) 1K`: pull, build, the install lines again, `Super+Ctrl+R`. Windows stay open | same | everything else: with the system update |
| 24 | Go private | `1K 1N`: `Super+Shift+P`, a coloured border confirms | `1K` | nothing comparable |
| 25 | Keyboard layout that is not US | `2N` and a file outside Trellis: `XKB_DEFAULT_LAYOUT` in the environment. `input.xkb_layout` **is accepted and does nothing** | - | all: asked at install, or a settings page |
| 26 | Lock, sleep, shut down | power button, a menu: `1K 1C 0N` | same | same |
| 27 | Let the AI run a command | `1F 2N` (`"terminal"` in `[ai.actions] allow`), then a card each time | `1C` | deliberate; see section 6 |

**What the table shows.** Where Trellis designed the journey (17, 18, 20, 22, 24, 26) it is as
short as anything, with `0N` or `1N`. Where it left the journey to a file (5, 6, 7, 8, 9, 25, 27)
the cost is always the same shape: one file and two or three things to know. And five everyday
things have no journey at all (11, 12, 13 as a key, 14, 16).

## 3. The ten worst, and the smallest help

1. **Installing (1, 23).** Twenty lines from the README, and again for each update. A person
   stumbles at the build (Rust 1.95, ONNX download) or forgets an install line. *Smallest
   help:* publish the PKGBUILD that already exists in `TrellisDesktop-pkgbuilds`; then it is
   `1T` and updates come with the system. Make `foot`, `bemenu-wayland`, `j4-dmenu-desktop`,
   `wireplumber`, `brightnessctl` dependencies, not a table to read.
2. **Hearing the AI (5).** The setting is one line; the two model files are a scavenger hunt in
   another project. *Help:* when replies are switched on (or the talk key is first held) and
   the files are missing, the panel asks once: "Speak replies? The voice is downloaded once
   (size) and then runs on this computer. [Download] [Not now]". `trellis-voice-setup` already
   does exactly this for listening, with checksums; do the same for Kokoro and call both from
   the panel.
3. **Wi-Fi and Bluetooth (11, 12).** A newcomer on a laptop has no network and no hint.
   *Help:* at session start, if NetworkManager answers on D-Bus and `nm-applet` is installed,
   start it with `--indicator`; the same for `blueman-applet`. No question needed. A pill of
   our own can come later.
4. **Keyboard layout (25).** A German or French user cannot type their password's symbols in the
   terminal, and the setting that looks right is silently ignored. *Help:* read the layout
   from `localectl` (what the login screen already uses) and apply it; make `input.xkb_layout`
   work or refuse it. Never accept a key that does nothing.
5. **Shortcuts: finding (15).** Forty-five chords live in the README. *Help:* one table of
   bindings in the code as data, and three readers of it: the launcher lists every action with
   its key ("Lock  Super+Shift+L"), so people learn keys while using the thing they already
   found; `Super+/` shows the sheet for as long as it is held; the AI answers "what is the key
   for…" from the same table.
6. **Shortcuts: changing (16).** Not possible. *Help:* the same table, overridable from
   `[keys]`; conflicts refused with the name of the other action; "reset to default" per key.
   This is daily-input's "configurable keys" and should be built on item 5's table.
7. **Screenshot (13).** *Help:* `Print` saves to `~/Pictures/Screenshots` and copies to the
   clipboard, as GNOME does†; `Shift+Print` a region. A quiet line in the bar says where it
   went. No dialog.
8. **Every setting is a file and names to know (6, 9, 21, 27).** *Help:* one schema, three
   doors: the file (stays), `trellis-settings` (a window generated from the schema, with
   "Advanced" folded and a reset arrow per value), and an AI tool that sets a value and can
   undo it. The schema with defaults and limits already exists (`config.rs`, `schemars`).
9. **Getting the AI to answer the first time (3).** The panel opens, you ask, and learn only
   then that a program is missing or signed out. *Help:* the empty panel looks first: `claude`
   present and signed in → nothing to say. Present, signed out → a "Sign in" button that opens
   a terminal running `claude`. Nothing installed → two lines naming the choices. And the
   fallback order is asked once, not assumed (section 6).
10. **Screen sharing (14).** Not possible; the browser's button does nothing and says nothing.
    *Help now:* install a `trellis-portals.conf` so file dialogs and dark-mode detection work.
    Screen sharing itself is the daily-driver track's.

Close behind: SolidCraft (7) and printers (8) each need a copied file. Both can be found
instead: SolidCraft by its installed program ("SolidCraft is installed. Use it in workshop
chats? [Yes] [No]"), printers by looking for Moonraker on the local network (check that
Moonraker announces itself; if not, a field for the address in the same card).

### A first start that sets itself up

**Finds out alone, no question:** keyboard layout (`localectl`); screen scale (already);
place for sunrise and sunset (already, from the time zone); which terminal and launcher are
installed; NetworkManager and BlueZ, and starts their applets; enrolled fingerprints; a
battery (laptop defaults for idle and sleep); the polkit agent (already); whether `claude`,
`agy` or a local model server is present and signed in; a microphone; SolidCraft.

**Asks, at most three times, each only when it first matters:**
1. On the first `Super+Space`: "Who may answer? [Claude: your questions and what the AI looks
   at go to Anthropic] [Only a model on this computer] [No AI]".
2. On the first held talk key or the first reply: "Listen and speak? Two downloads (sizes),
   then nothing leaves the computer. [Download] [Not now]".
3. On the first thing the AI wants to *do*: "May it arrange windows, open apps and change the
   volume without asking each time? [Yes] [Ask each time] [Never]". Commands and files stay on
   cards whatever is answered.

No wizard and no pop-up: the first login shows one welcome tile as an ordinary window (the
compositor already has placeholder windows that vanish when the first real one opens,
`wayland_headless.rs:577`) with five keys and nothing to click.

## 4. What the AI can simply do, and what must work without it

**On request, with undo:** set or reset any setting ("darker bar", "use this picture as
wallpaper", "start trayapp at login", "make the voice slower", "always float the calculator");
say which key does what; take a screenshot and say where it is; add SolidCraft or a printer it
found; set a default application; explain why something failed and offer the fix; put things
back ("undo that", "what did you change today?"). One rule makes this safe: the AI writes
settings only through the same checked schema the file uses, every change is logged with its
old value, and it can never touch `[ai.actions]`, the provider list, memory rules or Privacy
Blackout. Those it may *explain* and open the settings window at.

**Must work without it** (the AI may be signed out, out of quota, offline or blacked out):
installing, logging in, the keyboard layout, network, sound, locking and unlocking, power,
screenshots, the shortcut sheet, changing a shortcut, safe mode and recovery, updates, Privacy
Blackout itself, turning the AI off, and every setting through `trellis-settings`. The test:
unplug the network and walk the table in section 2; anything that stops is a bug.

## 5. Finding features without a manual, and without pop-ups

Nothing appears unasked except the welcome tile once and a plain line after a failure.
Everything else is found where the person is already looking:

- **The launcher is the index.** `Super+R` lists actions and settings beside programs, each
  with its key. Typing "screen", "lock", "voice" or "wifi" finds the thing whether it is a
  program, an action or a settings page.
- **The bar explains itself.** Hover texts exist (`status_icons/describe.rs`); add what a click
  does and the key. Right-click on a pill opens its settings.
- **Empty states teach.** The panel already says "Ask about what you are doing." and the drawer
  "Ask for something new…". Add one changing example line under each, in small print; typing
  `/` lists the slash commands (`/workshop`, `/workshops`, `/chat`; today only the first is hinted at).
- **Held help.** `Super+/` shows the keys while held and disappears on release: asked for,
  never arriving by itself.
- **The AI knows its own desktop.** A `help` tool fed from the same tables, so "can you…?" and
  "how do I…?" get true answers, including "no, not yet".
- **After an update,** one quiet line in the drawer ("New: screenshots with Print"), never a
  notification.
- **Failures offer the fix.** Today's best example is the panel's "Listening needs whisper.cpp.
  In a terminal, run: …". The worse ones name a file: "… to `allow` under [ai.actions] in
  trellis.toml". Every such message becomes a sentence plus a button.

## 6. Where easy would harm safety or privacy

| Tempting shortcut | Why not | The one clear question |
| :-- | :-- | :-- |
| Fallback providers by default (`providers = ["claude", "gemini", "local"]` today) | A question meant for one company silently goes to another when the first is out of quota | Asked once (first start, question 1); later additions name who receives what |
| Downloading models unasked | It leaves the computer and takes disk | Size, source, "runs here afterwards"; Download / Not now |
| The AI typing a Wi-Fi password, or any secret | It would pass through a cloud model | The AI opens the network prompt; the password goes into a local field only |
| "Always allow" on terminal commands | A command has all the user's rights | A card every time, as today. No "remember" |
| Starting a print | Heat up to 300 °C, material, hours, a machine nobody is watching | Printer, file, material, temperatures, time; Start / Cancel; never by voice |
| Screen sharing without choosing | Shows everything | The portal's picker, every time, with Privacy Blackout winning |
| Settings changed by the AI in the safety sections | It could widen its own rights | Refused; it opens the settings page there and the person clicks |
| One chord that destroys | `Super+Shift+E` logs out at once and loses unsaved work: easy in the wrong direction | Route it through the power menu's existing "this would end …" question |

The shape of every such question: what will happen in one line, what leaves the computer or
costs something in the next, two buttons named by their verb, the safe one the default, dead
for the first moment after it appears (the cards already do this), and no way to answer by
voice.

## 7. Order of work

Small steps, by the track that owns them. Each ends with its row in `docs/EASE.md` updated.

| Track | Steps, in order | Rows it fixes |
| :-- | :-- | :-- |
| **now, anyone** | `docs/EASE.md` with this table; the `Journey` counter in the test helpers; the `ease:` line in the hand-over | the yardstick |
| **pieces** | Publish the PKGBUILD (split packages); optional programs become dependencies; ship `trellis-portals.conf` | 1, 2, 23, part of 14 |
| **daily-input** | Layout from `localectl`, and `input.xkb_layout` working; the binding table as data; `Super+/`; launcher lists actions with keys; then configurable keys with reset; start `nm-applet --indicator` and `blueman-applet` when their services exist | 25, 15, 16, 11, 12 |
| **quiet-talk and screenshots** | `Print` and `Shift+Print` with file and clipboard; the "Speak and listen?" question with both downloads, from the panel; `Super+Shift+E` through the power menu | 13, 4, 5 |
| **voice-profiles** (starts `trellis-settings`) | The settings window generated from the schema, voice page first: profiles, a test sentence with Play, "Advanced" folded, reset per value; then wallpaper (with a file picker), startup programs, AI permissions | 6, 9, 21, 27 |
| **web-lookup, then settings by AI** | `set_setting` / `reset_setting` / `help` tools over the same schema, logged and undoable, safety sections refused; the first-`Super+Space` provider question and the sign-in button; error messages with a fix button | 3, 9, 15, 20 |
| **workshop-printers and slicing** | SolidCraft found and offered; printers found on the network or one address field; the start-a-print question | 7, 8 |
| **later** | Second-screen arrangement page; default applications page; "what's new" line; the welcome tile | 10, 19 |

## 8. The ten most important points, in plain words

1. **Count steps, and above all count what a person must already know.** Keys and clicks cost
   seconds; a name they have to know costs a search or the feature is never found.
2. **Where Trellis designed the path, it is already among the shortest anywhere:** widgets,
   undo, going private, recovering from a bad setting, the power menu.
3. **Where it left the path to a file, it always costs the same:** one file and two or three
   names to know. Voice, wallpaper, SolidCraft, printers, startup programs.
4. **Five everyday things have no path at all:** Wi-Fi, Bluetooth, a screenshot key, screen
   sharing, changing a shortcut.
5. **Installing is the worst journey** (about twenty lines, again for every update), and the
   cure already exists: publish the package.
6. **Do it for them:** find the keyboard layout, the network applet, SolidCraft, the printer,
   the signed-in AI. Trellis already does this for screen scale and sunrise.
7. **Ask three questions at most, each when it first matters:** who may answer, may it listen
   and speak, may it act without asking each time.
8. **One list of settings, three doors:** the file, a settings window, and the AI, all with
   undo and reset. The AI can then configure a complicated desktop for anyone, but it
   may never change its own permissions.
9. **Nothing pops up.** Features are found in the launcher, on the bar, in empty panels and on
   a help sheet that shows only while a key is held.
10. **Easy stops where privacy, money or a hot nozzle begin.** There, one clear question with
    the safe answer as the default, every time.

# Trellis Desktop: punch list

Everything that is still to be done or wished for, in one place. Written 2027-01-01 against `dev` at `e1aa86e`
and the work in progress on top of it. Each state below was read from the code and the git history, not from notes.

**The goal.** Trellis is a Wayland desktop written in Rust that tiles windows by default and has an assistant
(an AI) built in. It is meant to become a *living desktop*: a base that never breaks, and on top of it
everything can be added, changed, switched off and restored, by the user or by the AI
([plans/living-desktop.md](plans/living-desktop.md)). One person uses it every day.

**The yardstick.** For every item: does it give its user time back, or is it one more thing to look after?
An item that fails this test is dropped or parked, however interesting it is.

**How the order works.** Read from top to bottom. *Now* is what is being built. *Defects in daily use* come
before any new feature. *Next* is in the order agreed with the owner; within a block, from top to bottom.
*Wanted* has no order. *Waiting for the owner* blocks nothing else and can be done at
any time. *Before a first release* matters only once somebody else is to install Trellis.

**How to read a line.** What the user gets · size · what it needs first · plan.
Sizes: **S** about a day, **M** a few days, **L** a week or more. "Review" means an independent security review
before it ships, which every AI feature that touches permissions needs. "Partly" says what is missing.
Designs and reasons are in the plans; this list keeps only the what, the order and the state. What is done
is not here: see `docs/ROADMAP.md` and `STATUS.md` in the code, and git.

## Now

System access for the AI, with hard lines that no setting can lift ([plans/system-access.md](plans/system-access.md)).
Running today: readings for widgets (disk room, busiest programs), password managers black in every picture of
the screen, a paste marked as a password refused.

- [ ] **What is left from the security review of scenes is fixed** · M · partly: the card before the AI starts a scene is on `dev`; missing: see the plan · blocks every AI item under Scenes
- [ ] **Failed services, log lines, devices and network state**, with names and addresses masked, each on a card · M · review
- [ ] **The remaining hard lines**: places that are never readable, enforced by the kernel; a check of what leaves; tests that try each line from the AI's side · M · review · partly: the AI's programs start behind a shield (`trellis_sandbox::shield`, branch `packages`, which is now used for this), tried with the real programs, in review; missing: workshop chats, the check of what leaves
- [ ] **Release of system access**: final review of all of it; afterwards a quiet mark in the bar when something needs attention, before the user asks · S · needs all of the above

## Defects in daily use

- [ ] **The screen goes dark for about a second at a reload.** The new compositor takes the running screen over; the old one still switches it off as it leaves · M · read how others hand a screen over first · [plans/loop.md](plans/loop.md)
- [ ] **A reload loses programs that cannot reconnect**; tray programs started by hand are not started again · M
- [ ] **Every tick still copies the whole list of windows** for the bar and the AI · S to M · partly: the pointer no longer does, and who owns a window is asked once; missing: keep the last list and compare
- [ ] **Falling asleep always waits four seconds**: the message that the lock screen is drawn is never sent · S to M · review of the lock
- [ ] **Short hitches while a large window changes**: copying a full-screen picture takes 5 ms, now and then up to 37 ms · M · partly: the conversion is faster; missing: leave the order of the colours to the graphics card, find the 37 ms · [plans/performance.md](plans/performance.md)
- [ ] **Processor use at rest is 2.4 % of one core, the goal is 2 %.** The rest is the fixed cost of each frame, so it needs fewer frames · M · [plans/loop.md](plans/loop.md)
- [ ] **Resizing is not smooth with slow programs** (the border should follow the pointer, the picture catches up) · M · to be designed
- [ ] **Settings that are accepted but do nothing**: keyboard layout, three-finger swipe, hiding the bar. Each should work or be refused with a reason · S each; the keyboard layout is part of "Keyboard layouts" below · partly: focus policy and pointer warp are done
- [ ] **The AI may say a new widget is covered by windows when it is not** · S · a fix was begun; not found in the history
- [ ] **A browser started from a kept terminal could lose its sign-ins, and so could a switch to another desktop** · M · partly: terminals pass the session's environment on, and the launcher finds the password store; missing: one setting for the store, a warning when it is locked, the same for programs started by scenes and reloads · review · [plans/switching-desktops.md](plans/switching-desktops.md)
- [ ] **Some dialogs are drawn about 20 pixels cut off at the right and bottom** · S · cause not known
- [ ] **The note popup has no key repeat and no paste** · S
- [ ] **Menus do not follow a window while it animates; click order between floating windows of the two kinds can differ from what is drawn** · S
- [ ] **A dark screen with stay-awake on: windows keep the keyboard focus**, so programs may think somebody is there · S · read how others do it; games and videos may pause
- [ ] **If the AI program is ended while a provider is still starting, that provider can be left running** · S
- [ ] **Tests that crash on purpose leave lines in the developer's journal** · S · partly: core dumps are gone

## Release packages (asked for 2027-01-01)

On `dev`. A tag `v…` on `main` builds packages for Ubuntu 24.04 and 26.04 (`.deb`), RHEL 10 (`.rpm`)
and Arch (`.pkg.tar.zst`), installs each on a clean system, and publishes them. The trial runs pass.

- [ ] **Every part works with what those systems have**: a terminal other than `foot`, older versions of the menu programs, other places of the password prompt · S · partly: built and installed on clean systems by GitHub; missing: everything after the installation
- [ ] **Somebody has logged in to it on a real Ubuntu and a real RHEL** · S · a virtual machine will do; blocks the first release
- RHEL 9 and older are left out for now: the voice library wants a newer C library (not proven).

## Next, in the agreed order

### 1. Smarter layouts ([plans/layouts-with-memory.md](plans/layouts-with-memory.md))
In `dev`: a tree layout that remembers its shape, also over a reload, with dragging and outlines.

- [ ] **Commands and keys for the tree**: flip, swap, rotate, choose the side for the next window · S · partly: "make equal" and the main border exist · keys chosen in [plans/shortcuts.md](plans/shortcuts.md)
- [ ] **A scene keeps the shape of a tree**, at start and at save · S
- [ ] **Touchpad gestures**: three fingers change the workspace · S · makes the swipe setting work
- [ ] **Zones**: named sets of areas, windows are dropped into them · M
- [ ] **An editor for zones** on the screen · M · needs zones
- [ ] **Layout scripts can remember, resize and take commands** · M

### 2. Scenes, second half ([plans/scenes.md](plans/scenes.md))
In `dev`: start by command, launcher, shortcut or the AI; save what is open; projects with files, folders, pages and notes.

- [ ] **Save a scene by asking the AI, or from the launcher**; the card lists everything that will start · M · review
- [ ] **A scene the AI starts opens its files too** · S · review
- [ ] **Add a file to a scene by a command or from its window** · S
- [ ] **Two windows of one program on two workspaces** · S
- [ ] **One question after the start: "Something new, or one you have?"**, with a search in the scene's folders · M · review
- [ ] **New work from a template** (folder, first file, git) · M
- [ ] **Settings while a scene is on** (stay awake, notifications off, power mode), put back when it ends; one undo for a start · M
- [ ] **Files for programs that cannot take a file when they start** · S

### 3. Settings program with the AI, and a start menu
In `dev`: a small settings window with pages for voices and look.

- [ ] **The AI changes settings**: one card per change, undo, reset, history; the same by command. It never changes its own permissions · L · review · [notes/ai-actions.md](notes/ai-actions.md)
- [ ] **One settings program**: about ten pages, a search by everyday words, defaults, undo, "show only what I changed" · L, page by page · [plans/settings-map.md](plans/settings-map.md)
- [ ] **The AI inside the settings**: asked where something is, it opens the page and marks the control · M · needs the two above
- [ ] **A start menu**: a button in the bar with programs by category, search, favourites, power · M · [plans/best-of.md](plans/best-of.md)
- [ ] **A menu on the AI's mark in the bar**: mute, voice profile, stop talking, new conversation, who answers · S · needs the settings program

### 4. Spoken web search; widgets that take input
- [ ] **A spoken question may search the web**: the words are shown or read back, a tap of the same keys confirms, never a voice or a time-out · M · review · [notes/voice.md](notes/voice.md)
- [ ] **Text boxes in widgets** (keyboard only after a click, never while locked) · M · review
- [ ] **Icon buttons, and buttons that show only under the pointer** · S
- [ ] **Widgets that scroll**, with a scroll bar; hover and pressed states, small transitions · M · build with the two above

### 5. Fractional scaling
- [ ] **125 % and 150 %, sharp**, in programs, the bar and widgets; chosen in the settings with a countdown that goes back by itself · L · [plans/wayland.md](plans/wayland.md)

### 6. Safe sleep ([plans/safe-sleep.md](plans/safe-sleep.md))
- [ ] **Sleep when idle**, separately for battery and mains; today an open laptop never sleeps by itself · S
- [ ] **One ordered list that gets everything ready before sleep** (lock, fingerprint reader, microphone, AI requests, widgets) and undoes it after waking · L · review of lock and lid
- [ ] **The fingerprint reader works after waking on every computer**, by an own client that keeps its claim; unlocking in under a second · M · part of the list above
- [ ] **Settings for lid, idle time and the power menu**, with hibernation offered only where it is set up · M · needs the settings program

## Wanted, no fixed place

- [ ] **Night light in the bar**: a mark that shows whether it is on, a click switches it · S
- [ ] **A way into the list of shortcuts by mouse** · S
- [ ] **"Always open here" and "Always float" in a window's menu** write the rule · S
- [ ] **Screenshots of an area**, on the Print key, to a file and the clipboard · M
- [ ] **Controls in the bar**: power without a battery, volume and brightness panels, microphone in use, network and Bluetooth, now playing, a month view; a page to show, hide and reorder them · L, in eight steps · [plans/bar-controls.md](plans/bar-controls.md)
- [ ] **Widgets as bar plugins** · M · needs the bar page; review for player data
- [ ] **A workspace number that blinks when a window there wants attention** · M · partly: the colour exists; missing: blinking, and the sources (X11, notifications, terminal bell)
- [ ] **Several monitors**: extend instead of copy, own workspaces per screen, remembered sets, a settings page · L · review of lock on every screen · [plans/monitors.md](plans/monitors.md)
- [ ] **Changeable shortcuts and another main key** · L · partly: one table and the list exist · [plans/shortcuts.md](plans/shortcuts.md)
- [ ] **Keyboard layouts**: from the system at first start, several, a badge in the bar · M · [plans/shortcuts.md](plans/shortcuts.md)
- [ ] **Touch screen and pen** · M · [plans/wayland.md](plans/wayland.md)
- [ ] **Screen sharing and screen recording** · L
- [ ] **Small protocol gaps**: file dialogs that belong to their program, modal dialogs, bell, window icons, shortcuts passed to virtual machines · S each · [plans/wayland.md](plans/wayland.md)
- [ ] **Video timing and input methods** (Chinese, Japanese, Korean, on-screen keyboard) · M each · review for input methods
- [ ] **A window switcher with pictures, and an overview of all workspaces** · M · partly: hold and tap exists
- [ ] **USB sticks**: a card to open or remove safely · M
- [ ] **Dark or light for all programs from one switch** · S
- [ ] **Clipboard list, the rest**: pause, entries that expire, edit, QR code, actions by content · M · review for actions · [plans/clipboard.md](plans/clipboard.md)
- [ ] **Restore points over everything, and recovery by key** without the AI, network or a picture · L · review · [plans/living-desktop.md](plans/living-desktop.md)
- [ ] **Layouts, bar items and menus as pieces with a switch; the AI writes such pieces, with a preview and a trial** · L · review · needs restore points
- [ ] **"What I know about you"**: one page to read, correct and delete; suggestions from use, off until switched on · L · review
- [ ] **AI memory proposed by the model**, each behind a card · M · review
- [ ] **The AI speaks up first; long jobs in the background; routines** · L each · review
- [ ] **Labels on what the AI has read, files read-only, calendar, later mail** · L, in steps · review · [plans/ai-data-safety.md](plans/ai-data-safety.md)
- [ ] **Accounts**: calendar first, then mail and contacts · L · low priority
- [ ] **A wake word; reaching the AI from a phone** · L each · before a wake word: split the "keys are down" flag of talking
- [ ] **3D printers: guided set-up, then slicing with the user's own profiles** · M each · needs the first contact (below) · [notes/workshop-printers.md](notes/workshop-printers.md)
- [ ] **Workshop, second part**: remarks by voice, the worker as a service, review of its work in the shell · M
- [ ] **Web search, three small points** left from its review · S
- [ ] **Privacy Blackout, the rest**: microphone closed at the source, helpers frozen · M
- [ ] **The code stays easy to change** (review of 2027-01-01), in this order: one place for the environment of everything Trellis starts (S to M; applications done); one guarded way to change the windows, which then tells everybody (M); `wayland_headless.rs` cut into eight parts, each step green (L); one type for a window's picture, before the colours change (M); one test client and one temporary folder for all tests (M to L); leftovers and the two large settings files (S each)
- [ ] **Accessibility**: large text, high contrast and reduced motion with the look page; the rest as its own track · L
- [ ] **A moving picture of a reload for the README**; all clips made again for a release · S
- [ ] **On the table, not being built**: a scrolling layout (decided against for now); a real-time engine for physical devices; an application kit, a craft tool and a login screen of Trellis's own

## Waiting for the owner

- [ ] **Try what is new on `dev` (`e15e5d3`) after the next reload:** three windows in the tree layout come back where they were; the layout menu closes with `Super` + number; the first scene the AI starts shows a card; the AI ends a program that hangs, with a card, and a second one for force; `Super+Shift+E` asks first; "why did it stutter just now?" shows a card; a fullscreen window stays so over a second reload; windows that do not come back are named. Then `dev` goes to `main` if it is good · S

Tests on hardware:
- [ ] The shape of a tree over a reload, with several browser windows open
- [ ] A compositor that hangs is started again (needs a fresh login)
- [ ] Low battery: the countdown and hibernating near empty
- [ ] Built on 2026-12-31 and not yet tried: project scenes, notes into a project, notifications that wait for the user, do-not-disturb over a reload, own layouts from a folder
- [ ] A browser started from a terminal keeps its sign-ins; a real switch to another desktop and back
- [ ] A copied password is not in the clipboard list; a clock widget right after the lid
- [ ] A second monitor: what happens today when it is plugged in, before anything is built
- [ ] The first contact with a real 3D printer, with the owner beside it
- [ ] How the desktop feels under a heavy build since the compositor goes first; late rounds over a working day
- [ ] The list "Not yet confirmed on hardware" in `STATUS.md`, about forty lines, best in one sitting

Decisions:
- [ ] `dev` to `main`: agreed, once the next version has been tried on hardware
- [ ] Zones: where windows go when there are more than zones ([plan](plans/layouts-with-memory.md), section 7)
- [ ] Pieces: the version tag and publishing, once installing is one step
- [ ] AI and data: which search provider, and later a calendar ([plan](plans/ai-data-safety.md), section 9). Folders: `~/Projects` and `~/TrellisWorkspace`

## Before a first release

- [ ] **Installing in one step**: a published package with its real dependencies · M · [plans/easy-audit.md](plans/easy-audit.md)
- [ ] **A first start that sets itself up**: keyboard layout, network and Bluetooth applets, the question who may answer · M
- [ ] **`trellis-comp --no-default-features` builds**, and the release check tries it · S
- [ ] **The shell on other compositors and other bars on ours**: standard lists of workspaces and windows, a second source for the bar, the window manager as a crate, screenshots elsewhere, "Take a piece" in the README, a split package · L · [plans/pieces.md](plans/pieces.md), steps 9 and 11 to 14
- [ ] **The second package recipe installs every program** · S
- [ ] **A second monitor is at least never a cut-off copy** · part of "Several monitors"
- [ ] **Open security items are closed or decided**: the list "Security and AI" in `STATUS.md`, and the scenes review · L
- [ ] **Tests that were put off are run**: mutation tests and Miri on the newer parts, the prepared deliberate breaks · M · one heavy job at a time
- [ ] **Steps from wanting to having are counted** in the tests and kept in a table · S · [plans/easy-audit.md](plans/easy-audit.md)
- [ ] **A form for reports from other people**, later "Report a problem" that shows exactly what is sent · S
- [ ] **Old work branches and folders that are merged are removed**, each looked at first · S
- [ ] **`STATUS.md`, the roadmap and the tracker say what is true today**, and point here for what is open · S
- [ ] **A programs' test mode that sends frame callbacks** (`--headless`) · S

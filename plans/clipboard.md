# Clipboard history

Written 2026-12-29. Model: KDE's Klipper (plasma-workspace 6629d0d, GPL: behaviour only). Steps 1 and 2, and search and pictures of step 3, are built. Open: [PUNCHLIST.md](../PUNCHLIST.md).

Today (c8d5fb1): copy, paste, drag and middle click work between Wayland and X11 programs. Nothing is kept: data goes from program to
program, so there is no history, and **what was copied is gone when its program closes**.

## From Klipper
| | Klipper | Trellis |
|---|---|---|
| Open | Meta+V, at the pointer | Super+V (free today); see below |
| Kept | 20 entries; pictures only if switched on | 100 entries, pictures too, within a limit on memory |
| Program closed | the content stays | the same; first step |
| Pin | starred entries survive clearing | the same |
| Passwords | `x-kde-passwordManagerHint` = `secret`: never stored | the same; this has no off switch |
| Edit, QR code for the phone | yes | yes |
| Actions by content (link: open with …) | rules by pattern | later, as small scripts; the AI may propose one |
| After a restart | saved on disk by default | only pinned ones, unless switched on; readable by the user alone |
| Pause, clear, delete one | yes (clear, delete) | yes; pauses by itself in Privacy Blackout |

## Main use: cycle and clear
- **Cycle:** hold Super and tap V: each tap goes one entry back, Shift+V forward; letting go takes the entry. A short list at the pointer
  shows where you are. Klipper has cycling too, but without keys set. One tap leaves the list open, for arrows, mouse or typing to search.
- Taking an entry makes it the current copy; the user pastes it, as in Klipper. Trellis does not press Ctrl+V by itself: terminals
  use other keys, and a command must never run because of a wrong guess.
- **Clear:** one key in the open list, and a button; pinned entries stay; the current copy goes too. No question asked. Optional: clear when
  locking, or entries older than a chosen time.
- Commands are shown in a fixed-width font, with the number of lines if there is more than one. The same copy twice is one entry, moved up.

## Security
- The history lives in one own process. Only it may read every copy (ext-data-control on Trellis's private socket), not any program.
- Empty and closed while the screen is locked. Never in logs, reload files or restore points.
- **The AI does not see it.** An entry reaches it only when the user hands it over ("Ask about this" on the entry).
- Copies made in a password field cannot be recognised without the hint: the page says so, and an entry can expire.
Needs a security review before it ships.

## Order
1. Content stays when its program closes. 2. List, cycling, clearing. 3. Search, pictures, pin, pause.
4. Edit, QR code. 5. Actions.
Runs async (`loop.md`): a program that is slow to deliver its data never stops the desktop.

## How to build it (code read at c8d5fb1)
| Piece | Where | Note |
|---|---|---|
| Protocol | `trellis-comp`, `selections.rs` | Smithay 0.7 has `ext_data_control` with a filter per client: allow only Trellis's own keeper |
| Who is the keeper | `trellis-comp`, `capture.rs` | same trust decision as for screen capture: made when the connection is accepted, not by name or path |
| Keeper | new crate `trellis-clip`, one process per session, started like the bar | usable on other compositors that offer the protocol; holds the entries in memory |
| Rules for entries | the same crate, plain data without Wayland | add, merge equal ones, pin, clear, limits, expire: all testable without a desktop |
| Hold and tap | `trellis-comp`, `actions.rs` | new: nothing reacts to *letting go* of Super today. Build it once, for the window switcher too |
| The list | `trellis-shell`, own layer surface | drawn like the drawer and the widgets, only when something has changed |

Points that break if forgotten:
1. **When a program closes**, the keeper becomes the owner and offers the same types. That is not a copy by the user: it must not lift the
   mask that Privacy Blackout leaves on the clipboard (`notify_user_clipboard_copy`).
2. Read the password hint **first**; if it is there, read nothing else, store nothing, and do not take over when the program closes.
3. A program can deliver slowly, endlessly or never: a time limit and a size limit per copy (16 MB), reading beside the loop.
4. Many types per copy: keep text, HTML, links to files, one picture format; not all twenty that an office program offers.
5. Cut files (`x-special/gnome-copied-files`, KDE's cut mark): taking an old entry must not move files again; it becomes a copy.
6. X11 programs keep their rule: they read only while an X11 window has the keyboard. Entries from them count as well.
7. Cycling does not reorder the list while Super is held (Klipper does); only the entry taken moves up. Escape leaves all as it was.
8. A key grab must end when Super is released during a lock, a blackout or a crash of the list: the keyboard is never stuck.
9. Clearing overwrites the memory; core dumps of the keeper are off; its memory is not swapped to disk where the limit allows.
10. After a crash the keeper starts empty. A reload of the compositor keeps it.

### Steps, each a package of its own
1. **Stays after closing.** Keeper with one entry. Test: a real client copies, ends; another one pastes. The same from and to X11.
2. **Cycle and clear.** Hold and tap, list, clear. Tests: quick taps, both Super keys, Shift, focus change, lock while held.
3. **Search, pictures, pin, pause, expire;** settings for size and clear on lock.
4. **Edit, QR code** (a small crate, checked for license; nothing leaves the computer).
5. **Actions.** Own plan first: they start programs with copied text.
Security review after step 1 (who may read) and step 2 (keyboard grab), before each is installed. `ATTRIBUTION.md`: Klipper.

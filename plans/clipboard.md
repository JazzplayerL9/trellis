# Clipboard history

Written 2026-12-29. Model: KDE's Klipper (plasma-workspace 6629d0d, GPL: behaviour only). Not started.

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

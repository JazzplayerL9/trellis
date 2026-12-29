# Clipboard history

Written 2026-12-29. Model: KDE's Klipper (plasma-workspace 6629d0d, GPL: behaviour only). Not started.

Today (c8d5fb1): copy, paste, drag and middle click work between Wayland and X11 programs. Nothing is kept: data goes from program to
program, so there is no history, and **what was copied is gone when its program closes**.

## From Klipper
| | Klipper | Trellis |
|---|---|---|
| Open | Meta+V, at the pointer | Super+V (free today); type to search, Enter pastes |
| Kept | 20 entries; pictures only if switched on | 100 entries, pictures too, within a limit on memory |
| Program closed | the content stays | the same; first step |
| Pin | starred entries survive clearing | the same |
| Passwords | `x-kde-passwordManagerHint` = `secret`: never stored | the same; this has no off switch |
| Edit, QR code for the phone | yes | yes |
| Actions by content (link: open with …) | rules by pattern | later, as small scripts; the AI may propose one |
| After a restart | saved on disk by default | only pinned ones, unless switched on; readable by the user alone |
| Pause, clear, delete one | yes (clear, delete) | yes; pauses by itself in Privacy Blackout |

## Security
- The history lives in one own process. Only it may read every copy (ext-data-control on Trellis's private socket), not any program.
- Empty and closed while the screen is locked. Never in logs, reload files or restore points.
- **The AI does not see it.** An entry reaches it only when the user hands it over ("Ask about this" on the entry).
- Copies made in a password field cannot be recognised without the hint: the page says so, and an entry can expire.
Needs a security review before it ships.

## Order
1. Content stays when its program closes. 2. List with search, pictures, pin, delete, pause. 3. Edit, QR code. 4. Actions.
Runs async (`loop.md`): a program that is slow to deliver its data never stops the desktop.

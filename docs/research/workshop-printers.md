# Printers in workshop chats: design note

2026-12-25. Part of [workshop chats](workshop-chats.md): the AI can look at the user's 3D printers
and, with a yes for every step, use them. Everything here was built and tested against a stub on
the same machine. **No real printer has been contacted yet.** What Moonraker and Klipper do is
taken from their documentation.

## Decisions taken by the user

Looking (state, temperatures, files, history) is free. Uploading, printing, heating, moving and
changing settings each ask, every time; there is no "always".

## Shape

```text
trellis-workbench-mcp ── connects to the address in printers.toml, reads nothing
        │  hands over the connection (stdin) and one request (socket pair)
        └──> trellis-printer-link ── locks itself, speaks HTTP over that connection, ends
```

One link for each request.

### Why not an existing MCP server for printers

`mcp-3d-printer-server` 1.2.81 was read, not started. The model passes host, port and key in every
call, so it chooses the machine. It has about 60 tools, mostly for other printers, slicers and
Blender, on 162 packages, and no tool to move. An approval in Trellis could not be tied to what it
does afterwards. For Klipper it is a thin layer over Moonraker's HTTP interface, which Trellis now
speaks itself, with a closed list of requests (`printers::wire::Request`).

### What the system enforces and what our code does

| | Enforced by |
|---|---|
| The program that handles what a printer sends reaches nothing but the one connection it was given: no new socket of any kind, no other end for that one, no file, no program | the kernel (seccomp, Landlock), without root |
| It sees one request and one key, and ends | processes |
| The address connected to is the one in `printers.toml` | our code: `printers::dial`, before a byte of the printer is read |
| The gateway itself connects nowhere else | our code only. It could |

The last two lines are the honest limit. The gateway is a normal process of the user. Limiting a
whole process to certain **addresses** needs root: systemd's `IPAddressAllow=` works with cgroup
BPF, which a user's systemd may not load, and Landlock's TCP rules know ports only. A network
namespace needs a helper outside it that connects, which is what the gateway is here. If more is
wanted, a system service with `IPAddressAllow=` could do the connecting; it would need installing
as root.

## Tools

| Tool | Decision |
|---|---|
| `printer_list`, `printer_status`, `printer_files`, `printer_file_info`, `printer_history` | free |
| `printer_emergency_stop` | free |
| `printer_upload`, `printer_print`, `printer_pause`, `printer_resume`, `printer_cancel`, `printer_heat`, `printer_move`, `printer_home`, `printer_restart` | a card, every time |
| G-code, macros, settings, deleting, camera | not there |

**G-code and macros are always refused**, also with a card that shows the exact text. A yes is worth
something only if the card says what will happen. `SET_PIN PIN=x VALUE=1` or `PRINT_START` does not
say it, a macro is a program in the printer's own config, and no limit holds for a text that is not
understood. What is left out can be done on the printer's web page.

**The emergency stop has no card.** Motors and heaters go off; the worst result is a lost print. A
card could come too late. The risk that is accepted: text from outside could talk the model into it.
`printer_restart`, which is needed afterwards, has a card. During Privacy Blackout and the lock
nothing works, the emergency stop included.

## Rules

1. **Names only.** No schema has an address, port or key, and unknown arguments are refused. Address
   and key are cut out of everything a printer says, and are on no card and in no log.
2. **The yes is bound to the state.** Before the card and again after the yes the printer is asked:
   ready or not, print, file, wanted temperatures, position, homed axes. Any difference refuses. For
   a print the size and date of the file count too, for an upload those of the file it replaces.
3. **Only while idle:** printing, heating, moving, homing and, unless it has stopped with an error,
   restarting.
4. **Limits hold after a yes.** Defaults: nozzle 250 C, bed 100 C, 10 mm for a move on each axis, the
   nozzle never below 5 mm after a move except to go up. `printers.toml` can change them up to 320 C,
   130 C and 100 mm. The printer's own axis limits count as well.
5. **A print file is read whole**, before it is stored, and again on the printer before it is
   printed. Temperatures above the limits, also as arguments of macros, and commands that run
   programs, change settings, calibrate or move unchecked refuse it. The macros it uses are named on
   the card.
6. **Uploads** go to the folder `trellis/` on the printer, with a checksum, and never start a print.
7. **No hanging.** 3 seconds to connect, 10 to look, longer to act. If an act was sent and not
   confirmed, the answer says that it may have happened.

## Not covered

* The moves in a print file are not checked, nor what the printer's macros do with their arguments.
  The card says so.
* Between the last look and the act the state can still change, by a hand on the printer or its web
  page. Klipper then refuses most of what does not fit.
* The connection is plain HTTP, as Moonraker's is: who can listen in the network can read the key.
  Anyone in the network who can reach the printer can do more than this chat can.
* Stopping a reply does not stop what was already sent to the printer.
* Only the first extruder is known. Chambers and fans cannot be set.

## From a design to a print

1. SolidCraft exports an STL, STEP or 3MF to the project (a card). **There.**
2. Slicing. **Missing.** The user slices in OrcaSlicer and saves the `.gcode` in the project folder.
   A slicer for the AI would have to run without a window in `trellis-sandbox`, with copies of the
   user's printer, filament and process profiles, on one file at a time; which profile was used would
   have to be on the card for the print.
3. `printer_upload`, then `printer_print` (a card each). **There.**

## Before the first real use

To be tried together with the user, with somebody next to the printer: the answers of the real
Moonraker to every look; an upload; heating the bed a little; one short move; then a print. To watch
for: the answer to an upload (documented without the usual wrapping), what Klipper says after an
emergency stop, and how long homing takes.

## Sources

* Moonraker documentation, *External API* (printer, files, history, authorization). GPL-3.0; read
  only.
* Klipper documentation, *Status reference*, *G-Codes*, *Command templates*. GPL-3.0; read only.
* RFC 9112, *HTTP/1.1*.
* `connect(2)`, `tcp(7)`, `landlock(7)`, `seccomp(2)`, `systemd.resource-control(5)`.
* `mcp-3d-printer-server` 1.2.81 (GPL-2.0), read only.

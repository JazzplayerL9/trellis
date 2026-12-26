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
| The gateway, and all it starts, makes no internet connection but TCP to the printers' ports: no UDP, no raw socket, no listener, and no kind of socket but internet, Unix and netlink | the kernel (Landlock's TCP rules and seccomp, `trellis_sandbox::dialing`), if there are printers; without that there are none |
| Of the machines with that port open it connects only to the printers | our code only. It could connect to others |
| No other program reads the link's memory, and neither program leaves a core dump | the kernel (`PR_SET_DUMPABLE`, `RLIMIT_CORE`) |

The line about other machines is the honest limit: **the seal limits ports, not addresses.** It also
holds for what the gateway starts, SolidCraft with the AI's scripts included, and it does **not**
keep those scripts away from the printers' port, on the printers or on any other machine. Nor does
it close two ways out over Unix sockets: names still resolve through systemd-resolved's socket, so a
lookup can carry something out, and the session bus can be reached, with whatever listens there.

The gateway is a normal process of the user. Limiting a
whole process to certain **addresses** needs root: systemd's `IPAddressAllow=` works with cgroup
BPF, which a user's systemd may not load, and Landlock's TCP rules know ports only. A network
namespace needs a helper outside it that connects, which is what the gateway is here. If more is
wanted, a system service with `IPAddressAllow=` could do the connecting; it would need installing
as root.

The gateway keeps the keys while it answers one question; it needs them to take them out of what a
printer says. Their memory is cleared when it ends, and in the link as soon as the head of the
request is written. The gateway does not set `PR_SET_DUMPABLE`: the supervisor could then no longer
see which program asks for a card (`/proc/<pid>/exe`) and would refuse. A program of the user's that
could read its memory can read `printers.toml` just as well; SolidCraft in its sandbox can do neither.

## Tools

| Tool | Decision |
|---|---|
| `printer_list`, `printer_status`, `printer_files`, `printer_file_info`, `printer_history` | free |
| `printer_emergency_stop` | free once for each printer until the user's next message, then a card |
| `printer_upload`, `printer_print`, `printer_pause`, `printer_resume`, `printer_cancel`, `printer_heat`, `printer_move`, `printer_home`, `printer_restart` | a card, every time |
| G-code, macros, settings, deleting, camera | not there |

**G-code and macros are always refused**, also with a card that shows the exact text. A yes is worth
something only if the card says what will happen. `SET_PIN PIN=x VALUE=1` or `PRINT_START` does not
say it, a macro is a program in the printer's own config, and no limit holds for a text that is not
understood. What is left out can be done on the printer's web page.

**The first emergency stop has no card.** Motors and heaters go off; the worst result is a lost
print. A card could come too late. The risk that is accepted: text from outside could talk the model
into it, once for each printer and question. That first one is sent at once, without a look before it:
a printer that answers slowly is exactly when a stop matters. If it is not confirmed, Trellis looks
afterwards (1.5 seconds at most) whether the firmware is stopped. Another stop looks first, sends
nothing if the firmware is stopped, and otherwise needs a card. One that did not reach the printer is
not used up.

Trellis tells the user itself, whatever the AI says: a line in the chat panel when the stop is asked
for, and a notification with how it went, also if it failed, was declined, or the chat was ended
halfway or the gateway is asked to end with SIGTERM ("not known whether it worked"). There is one
notification for each printer and question, so repeats cannot flood the screen; another comes only if
more happened than the last one said, such as a second try that worked, or if the printer was
restarted in between. `printer_restart`, which is needed afterwards, has a card.
During Privacy Blackout and the lock nothing works, the emergency stop included; the notification
says that it was not done.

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
   printed. It is an allow list: see below.
6. **Uploads** go to the folder `trellis/` on the printer, with a checksum, and never start a print.
7. **No hanging.** 3 seconds to connect, 10 to look, longer to act. If an act was sent and not
   confirmed, the answer says that it may have happened.

8. **"Nothing was sent" is only said if that is certain**: no connection, a link that could not lock
   itself (it has an exit status of its own for that), or a request that was never written.
9. **A move that fails** can leave Klipper in relative mode, because it stops a script at the first
   error. Trellis looks at the mode afterwards and puts it back; if that fails, the answer says so.

## What may be in a print file

Klipper's own commands can switch pins, move without checks, shift the zero height, or put a button
that runs any G-code into the printer's web page. New ones come with each version. So a list of what
is forbidden is never complete, and a command that is not known must not pass as "a macro". Allowed is

* what is in `printers::known`, with its arguments and a range for each value: what slicers write
  for Klipper. It was compared with a file that OrcaSlicer 2.5.4 made from its own Voron profiles;
* names that the printer itself lists as macros (`gcode_macro` in `/printer/objects/list`). They are
  on the card.

A second list (`known::NEVER`) is refused even if the printer has a macro of that name. If the
printer's firmware is off, a file can still be stored, and the card says that its macros are
unchecked; printing it checks them.

Also refused: a value that looks like a temperature by its name and is not a plain number (`3_00`
is 300 in a macro), a height below zero, a step down from a height that is not known, a carriage
return that does not end a line, other control characters but tabs (both also in a comment), and
anything but plain ASCII outside comments and `M117`. A macro called like a classic command takes its
arguments as letters, so `M600 EXTRUDER300` counts as a temperature too.

The card says what the file itself asks for, and that macros run with values from the file and can
move, heat or switch whatever the printer's owner wrote them to. For each macro, 6 at most, it shows
how often it is called and the first call as it stands in the file, with one space for any run of
spaces and tabs, shortened if there is little room (`... +12`: 12 more characters). A file with a
macro call longer than 120 characters is refused. If later calls are not the same, the row says so and
how, and that part is never cut:

```text
2x SET_Z Z_ADJUST=0; later calls differ: Z_ADJUST from -2 to 0
```

An argument with other values than numbers is only named, `or none` means that some calls do not have
it. Such files are not refused, because macros called for each layer with its number are ordinary. The printing time is marked as what a
comment in the file says.

It also says "written by the AI" if there is a record of that (by checksum, so also under another
name). Without one it says just that, never "not by the AI": Moonraker can rewrite an upload
(`enable_object_processing`), the records are kept for each project, and older files have none. A file
in the printer's folder `trellis/` is said to be "in the AI's folder", because Trellis
copies there what the AI asks to copy; the user can put files there too.

*An idea, not there:* a list `print_macros` in `printers.toml` with the macros a print file may use,
instead of every macro the printer has.

## Not covered

* Of the moves in a print file only the height is checked, not whether they make sense or hit
  something, nor what the printer's macros do with their arguments.
  The card says so.
* A macro of the printer that calls something harmful is trusted: the user wrote or installed it.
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
emergency stop, how long homing takes, whether `/printer/objects/list` has all macros, and what the
mode is after a move that was refused.

## Sources

* Moonraker documentation, *External API* (printer, files, history, authorization). GPL-3.0; read
  only.
* Klipper documentation, *Status reference*, *G-Codes*, *Command templates*. GPL-3.0; read only.
* RFC 9112, *HTTP/1.1*.
* `connect(2)`, `tcp(7)`, `landlock(7)`, `seccomp(2)`, `systemd.resource-control(5)`.
* `mcp-3d-printer-server` 1.2.81 (GPL-2.0), read only.

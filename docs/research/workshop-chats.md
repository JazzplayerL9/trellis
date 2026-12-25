# Workshop chats: design note

2026-12-24. A **workshop chat** is a separate kind of conversation in which the AI can work with
SolidCraft, with the files of one project folder, and later with the printers. It has nothing
else: no web, calendar, memory, screen or desktop tools.

"Checked" below means tried on this machine; everything else is design. SolidCraft was tried as
version 0.70.0 in its own namespaces (empty network, throwaway home), never the user's instance.
The printer server's source was read; it was never started.

## Decisions taken by the user

1. Building, changing, measuring and rendering a design is free. Opening, overwriting and
   exporting a file asks.
2. Printers: looking is free. Uploading, printing, heating, moving and changing settings ask
   every time; there is no "always".
3. A workshop chat sees the files of its project folder and nothing outside it. Reading and
   creating is free; overwriting and deleting asks.

## Shape

```text
claude ──MCP──> trellis-workbench-mcp ──┬── project folder, through one directory handle
 (no other          (the gateway:       ├── solidcraft, in trellis-sandbox: no network,
  server, no         lists, policy,     │     no project folder, own scratch folder
  own tools)         approvals)         └── (later) a printer server
```

Claude is given one server, the gateway, with its tools named one by one. The gateway decides
about every call. SolidCraft never sees the project folder: the gateway carries single files
between the two, and that is where the approval sits.

### Why not decide by looking at SolidCraft's commands

* `call_command`, `batch` and `run_script` reach every SolidCraft command, file commands
  included (checked: `file.export` runs from a script). Scripts are programs, so reading them
  first cannot tell what they will do.
* SolidCraft has a folder limit of its own (`--allow-path`), but it grows: the folder of any
  design opened or saved is added. It is also that program's promise, not ours.
* When a SolidCraft window is open, the server joins it over loopback TCP, with a token file
  from the user's data folder. That window runs with all the user's rights.

So the server runs `--headless` inside `trellis-sandbox`: no network and another home, so it can
neither find nor reach the window, and the kernel refuses every path but its scratch folder.
Whatever a script does, it does there. Checked: SolidCraft builds, renders, exports and reopens
a design inside that sandbox; it starts in about 30 ms, so one per question is cheap. The design
is saved in the scratch folder after each change and reopened for the next question.

**The price:** the model does not appear live in an open SolidCraft window. The AI
looks at renders and describes them (the panel shows no pictures); the user opens the exported
file. Driving the live window would
need SolidCraft itself to offer a mode without file commands.

### How it is configured

A server in `mcp.toml` takes part when it says so: `workshop = "solidcraft"`. Trellis then sets
its arguments and sandbox; an entry that asks for network, extra folders, arguments or variables
is refused, except `read_exec`, for a program installed outside `/usr`. The user's `tools` table
can only take tools away. `docs/mcp.example.toml` is a complete example.

## Threats

| # | Threat | Answer |
| :-- | :-- | :-- |
| 1 | Text in a file, a design or a server's answer steers the model | It can only reach the tools below. Results are marked as data. No tool sends anything out. |
| 2 | A path leaves the folder: `..`, absolute, symbolic link, bind mount, swapped while in use | The kernel resolves every path under one directory handle with `openat2` (`BENEATH`, `NO_SYMLINKS`, `NO_MAGICLINKS`, `NO_XDEV`). No path is compared as text. |
| 3 | A hard link in the folder to a file outside | A file with more than one link is not read or overwritten. |
| 4 | A FIFO or device blocks or does something when opened | Opened non-blocking; only regular files of the user are read. |
| 5 | Secrets in the folder go to the cloud | See the rule below. |
| 6 | A new file makes another program act (git hook, editor task, `CLAUDE.md`) | Names starting with a dot, and the instruction files of AI tools, cannot be written. |
| 7 | A script in SolidCraft reads or writes the user's files | Kernel sandbox; the project folder is not granted either. |
| 8 | SolidCraft leaves a link in its scratch folder where an export should be | The gateway reads that folder through the same confined handle. |
| 9 | What was approved is not what happens | An approval is for one step on one path with one content (SHA-256), and for the exact file it replaces. The gateway carries out the call it stored, with the bytes it holds. An existing file that changed meanwhile is left alone. |
| 10 | A server adds, removes or changes tools | Only names on Trellis's list are offered. A tool whose definition differs from the one at the start is refused. |
| 11 | Privacy Blackout, lock, Stop, closed panel | Read before each call and every second during one; the gateway then ends, and SolidCraft with it. The end of its input ends it too. |
| 12 | A normal chat gets into a workshop chat or the other way round | Separate conversation store per folder. Claude only; no other provider is asked. |
| 13 | The wrong folder is bound (`/`, home, `~/.config`) | Refused: see "Which folders". The model has no tool to choose or change it. |

Not covered: a hostile program already running as the user (it has the files anyway); wrong or
manipulative answers; a created file that is harmful once the user runs or renders it; secrets
under ordinary names; a script that fills the disk or uses the processor (the sandbox has no
resource limits yet).

### The rule for secrets

Not listed, read or written, wherever they are in the folder, folders included:

* every name that starts with a dot (`.git`, `.env`, `.ssh`, `.envrc`, `.npmrc`, `.vscode`);
* endings `env`, `pem`, `key`, `p12`, `pfx`, `jks`, `keystore`, `kdbx`, `ppk`, `gpg`;
* `id_rsa`, `id_dsa`, `id_ecdsa`, `id_ed25519` with any ending;
* `secret(s)`, `credential(s)`, `password(s)`, `passwd`, `token(s)`, `netrc` with any ending.

A file that holds a PEM private key is not read whatever its name. Capitals make no difference.
Listings say how many names were left out. The rule is by name, so it is incomplete.

### Which folders

An existing folder of the user, given by its real path. Refused: `/`, the home folder and what
contains it, any path with a hidden folder in it, system folders, and Trellis's own folders.

## Tools

"Confirm" is an approval card, each time. A name that is not here is refused.

**Files** (built in)

| Tool | |
| :-- | :-- |
| `list_files`, `read_file` | allow |
| `write_file`, new name | allow |
| `write_file`, existing file | confirm |
| `delete_file` | confirm |

**SolidCraft** (`solidcraft_` + the server's name)

| Tool | |
| :-- | :-- |
| `find_commands`, `skill_reference` | allow |
| `call_command`, `batch`, `run_script` | allow, inside the sandbox |
| `inspect_design`, `measure`, `body_topology`, `screenshot` | allow |
| `open_file` (Trellis's own: project → scratch, then open) | confirm |
| `export_file` (Trellis's own: export to scratch, then → project) | confirm, new names too |
| `conjure_mode` (changes the tool list), `pending` (only for a live window), all others | deny |

**Printers** (next piece, not built; decided by the user as below)

| Tool | |
| :-- | :-- |
| `get_printer_status`, `list_printer_files` | allow |
| `upload_gcode`, `start_print`, `resume_print`, `pause_print`, `cancel_print`, `set_printer_temperature` | confirm |
| all others, `camera_snapshot` (takes a path to save to) and the slicer, CAD and bridge tools included | deny |

Every tool of that server takes `host`, `port` and `api_key` (read in its source). A free status
call with a model-chosen host would reach any machine, with text in the name. The gateway must
take those fields out of the schema and refuse calls that carry them. The sandbox can only turn
the network on or off, so it does not limit the server to the printer's address.

## Approval

The card is the one the chat panel shows for a proposed terminal command
(`trellis_proto::confirm`), with its rules: exact text or no button, a click or Ctrl+Enter, one
use, 60 seconds that also pass while the computer sleeps, and nothing else done by the AI
meanwhile.

1. The panel names each question with a random token. `trellis-ai` hands it to the gateway in the
   environment, by way of a 0600 file; it is never an argument. A workshop chat started in a
   terminal has no token, and every "confirm" above is refused there.
2. The gateway sends `AskUser` with a `WorkshopCall` (`trellis_proto::workshop_call`): project
   folder, path, step, sizes, SHA-256 of the content, and a digest of all that and of the exact
   file being replaced. Titles, labels and warnings are fixed text.
3. The connection stays open until the decision. The supervisor answers with the call that was
   approved, or with "no", which stands for declined, too late and withdrawn alike. If the
   gateway hangs up, the card goes, and the question gets no other: a press meant for one card
   must not find the next.
4. The gateway compares the approved call with the one it kept, reads lock and blackout again,
   and carries it out itself, because it holds the bytes. The supervisor does nothing to files.

It does not depend on `[ai.actions]`, which is about the desktop. A question gets at most three
cards, so three exports; after that the user asks again. Card text is one line of printable
ASCII, at most 200 characters. A file name with any other character is refused for "confirm"
tools with a sentence saying so; it is never shown altered.

The card shows sizes and the start of the checksum, not what is in a file. The user cannot see
from it what a new version would change.

### New and renamed tools

A tool that a server adds or renames later is not offered and not callable, and one whose
definition changes while a chat runs is refused. That is stricter than asking: a card for an
unknown tool could not say what it does.

## Sources

* `openat2(2)` and `path_resolution(7)`; the `RESOLVE_*` flags exist for this purpose.
* Flatpak's document portal: a sandboxed program gets single files, carried by a trusted part.
* MCP specification, *Tools*: annotations are untrusted unless the server is.
* Claude Code CLI reference: `--strict-mcp-config`, `--allowedTools`.

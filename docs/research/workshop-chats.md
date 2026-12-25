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
4. Folders in `~/Projects` and `~/TrellisWorkspace` are fine; Google Drive and others only by
   permission.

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
| 6 | A new file makes another program act (git hook, editor task, `CLAUDE.md`, `build.rs`) | Names starting with a dot, and the instruction files of AI tools, cannot be written. Files that build tools and others run by themselves need a card: see below. No file is created executable. |
| 7 | A script in SolidCraft reads or writes the user's files | Kernel sandbox; the project folder is not granted either. |
| 7a | A script leaves something in its home that the next start runs | Everything there but the design is deleted before each start, without following links. A design with a second name (hard link) is put away, not deleted. |
| 7b | A script loops or fills the memory | A systemd scope: two cores' worth of time, 4 GiB, no swap, 256 tasks. Without the scope SolidCraft does not start. |
| 7d | Something a script started outlives SolidCraft and writes to its folder after it was cleared | A process namespace of its own: the kernel ends everything in it with its first process, whatever signals it ignores, and the gateway waits for that. (A scope alone does not: checked.) |
| 7c | The model fills the disk or buries the project in files | At most 100 files and 16 MiB for each question without asking. |
| 8 | SolidCraft leaves a link in its scratch folder where an export should be | The gateway reads that folder through the same confined handle. |
| 9 | What was approved is not what happens | An approval is for one step on one path with one content (SHA-256), and for the exact file it replaces. The gateway carries out the call it stored, with the bytes it holds. An existing file that changed meanwhile is left alone. |
| 10 | A server adds, removes or changes tools | Only names on Trellis's list are offered. A tool whose definition differs from the one at the start is refused. |
| 11 | Privacy Blackout, lock, Stop, closed panel | Read before each call and every second during one; the gateway then ends, and SolidCraft with it. The end of its input ends it too, even while an answer is not being read, and so does the end of the program that started it, if something else still holds the pipe open. |
| 12 | A normal chat gets into a workshop chat or the other way round | Separate conversation store per folder. Claude only; no other provider is asked. |
| 12a | The user approves a replacement or deletion by mistake | The card shows the change, and the old version is kept: see below. |
| 13 | The wrong folder is bound (`/`, home, `~/.config`) | Refused: see "Which folders". The model has no tool to choose or change it. |

Not covered: a hostile program already running as the user (it has the files anyway); wrong or
manipulative answers; a created file that is harmful once the user runs or renders it; a Python
file named like a standard module (`json.py`), which the next script started in that folder
loads; secrets under ordinary names; a PDF or other document the AI wrote here and the normal
chat then opens: the user's standing yes for documents in the two trusted folders covers it, and
Trellis does not look inside a PDF, so what it shows or does is up to the viewer; a script that fills the disk while it runs (the next start
clears it).

### Files that run by themselves

A new file does nothing until somebody uses it, so creating is free. `build.rs`, `Cargo.toml`,
`Makefile`, `conftest.py`, `package.json`, `vite.config.js`, `Dockerfile` or `x.desktop` are used
by the next build, test or install without anybody deciding to. Creating one asks, with the
first lines on the card. The AI chooses which lines come first, so the card tells the user to read
the whole file before building. The list is in `trellis_workbench::runnable`; it goes by name, in any
folder and any capitals, and is generous, but cannot be complete.

### SolidCraft's home

Checked with version 0.72.0 in its own namespaces, by tracing its file system calls from the
start through a few tool calls: in its home it makes `.local/share/solidcraft/recovery` and
looks for **plugins** in `.local/share/solidcraft/plugins`. It opened no settings and no skills
there; `skill_reference` answers from the program itself. So a script could plant a plugin for
the next question. The sandbox still holds it, but it could change what the user is told about a
design, or what is exported.

### Old versions

Before a file is replaced or deleted it is copied to
`~/.local/state/trellis/workshop-kept/<project>-<id>/`, for the user alone. The card names the
folder and the answer the file. If the copy cannot be made, nothing is changed. Copies are
removed after 30 days, and earlier beyond 200 files or 256 MiB for a project, the oldest first.

A file with a private key in it is **not** copied, and the card says that it is lost: whoever
deletes or replaces a key wants it gone, and a second copy in a place they may not know would
outlive that. Files with secret names cannot be changed here at all.

### What Claude Code brings along

Checked on 2026-12-25 with version 2.1.358 in its own namespaces, against a scripted API and a
throwaway home. The home, the project folder and the folder Claude Code runs in held marked
`CLAUDE.md`, `CLAUDE.local.md` and rule files, an auto memory, user, project and local settings
with hooks and permissions, a plugin with a hook, a skill and a server, skills, commands, an
agent, an output style, and four MCP servers. Started plainly, Claude Code sent every kind of
mark to the API but the servers' tool descriptions, which it loads later, ran twelve hooks and
started all four servers. Started by
`trellis-ai ask --workshop`, it sent **no mark**, ran no hook and started none of them; the
request had only the workshop's tools and Claude Code's inert `DeferredToolPlaceholder`. It does
send the path of the folder it runs in, the shell's name, the kernel version and the date.

Not covered by that check: settings an administrator puts in `/etc/claude-code`.

### The rule for secrets

Not listed, read or written, wherever they are in the folder, folders included:

* every name that starts with a dot (`.git`, `.env`, `.ssh`, `.envrc`, `.npmrc`, `.vscode`);
* endings like `env`, `pem`, `key`, `p12`, `pfx`, `jks`, `keystore`, `kdbx`, `ppk`, `gpg`,
  `tfstate`, `tfvars`, also with `.bak`, `.old` and the like after them;
* the words `secret(s)`, `credential(s)`, `password(s)`, `passwd`, `token(s)`, `netrc`,
  `apikey`, and the pairs `id_rsa` (and its relatives), `api_key`, `private_key`,
  `service-account`, as whole parts between `_`, `-`, `.` and spaces: `api-token.txt`, but not
  `tokenizer.py`. `token.rs` is kept back too;
* `auth.json`.

A file that holds a PEM private key is not read whatever its name. Capitals make no difference.
Listings say how many names were left out. The rule is by name, so it is incomplete.

A name with characters that cannot be seen or that reorder text is refused everywhere.

### Which folders

An existing folder of the user, given by its real path. Refused: `/`, the home folder and what
contains it, any path with a hidden folder in it, system folders, and Trellis's own folders. Also
`~/Projects` and `~/TrellisWorkspace` themselves: that would be every project at once.

A folder in one of those two starts right away. For any other the panel shows a card first, with
the whole path; nothing has been sent to the model by then. The yes is remembered next to the
conversation, for the folder at that path (device and inode), and forgotten with it: **New** asks
again. It is one of the question's three cards. In a terminal there is no card, so such a folder
is refused there.

A folder that looks synced or shared over the network always asks, in the two trusted folders
too, and the card says so, by name for Google Drive. There is no way to ask the system, so this
goes by usual folder names, files that sync programs leave, and the kind of file system. A sync
folder with another name and none of these is not recognised; outside the two folders the card
comes anyway, without the hint.

`~/TrellisWorkspace` is created, for the user alone, when a folder in it is first named.

## Tools

"Confirm" is an approval card, each time. A name that is not here is refused.

**Files** (built in)

| Tool | |
| :-- | :-- |
| `list_files`, `read_file` | allow |
| `write_file`, new name | allow, up to a limit; confirm if other programs run it by themselves |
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

### What the card says about the content

Size, the start of the checksum, and for a text file that is written: how many lines are added
and removed, and up to four of the first changed ones. Only lines that look like what they are
are shown: printable ASCII, at most 100 characters, no tab, no gap, no space at the end. The list
stops at the first other one, and the card says how many are not shown. If it cannot say anything
(not text, too large, a private key in it, a design file) it says that.

Those lines are the file's text, so they may read like Trellis. They are drawn in a box of their
own, each behind a `+` or `-` in a column of its own, under a label saying whose text it is; they
never reach a title or a warning. If they do not fit, the card is shown without them and says so.
They are left out of the log of decisions.

### New and renamed tools

A tool that a server adds or renames later is not offered and not callable, and one whose
definition changes while a chat runs is refused. That is stricter than asking: a card for an
unknown tool could not say what it does.

## Sources

* `openat2(2)` and `path_resolution(7)`; the `RESOLVE_*` flags exist for this purpose.
* Flatpak's document portal: a sandboxed program gets single files, carried by a trusted part.
* MCP specification, *Tools*: annotations are untrusted unless the server is.
* Claude Code CLI reference: `--strict-mcp-config`, `--allowedTools`.
* `pid_namespaces(7)`, `unshare(1)`: ending everything a program started.
* `systemd-run(1)`, `systemd.resource-control(5)`: transient scopes and their limits.

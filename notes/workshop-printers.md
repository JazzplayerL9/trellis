# STATE (keep current; read this first)

Updated 2026-12-25, after the security review of `18982f8`.

**Goal, in order:** (1) review fixes F1-F9 on `workshop-printers`, hand back, reviewer looks at F1-F5 again;
(2) guided set-up for printers (Rule #12), with one question that offers SolidCraft if it is installed;
(3) slicing on `workshop-slicing` (branch exists at `18982f8`, no changes; bring the fixes in first).
Mock only throughout: no request to the real network, not even discovery.

**Commits:** `18982f8` = piece 2 as reviewed. `557dfeb` = with F1-F9 and dev, handed back.

**Done in code:** F1 allow list (`printers/known.rs`, `gcode.rs`, macros read from `/printer/objects/list`);
F2 plain numbers only; F3 card wording, `written.rs` (who wrote the file, by checksum), negative Z refused,
comment values marked; F4 lone CR; F5 one free stop per printer and question, then a card, `printers/tell.rs`
notifies in every case, "EMERGENCY STOP of X" line in the panel; F6 `Request::Settle`; F7 exit status 3;
F8 `is_file_name`; F9 link not dumpable, zeroize, no Debug of the key, `file` cut; follow-up
`trellis_sandbox::dialing` (gateway: TCP to the printers' ports only).
**Differs from the review:** the gateway does NOT set PR_SET_DUMPABLE: the supervisor reads its
`/proc/<pid>/exe` (role_verify) and would refuse its cards. It has RLIMIT_CORE 0 instead.

**Proved:** clippy clean; workbench, sandbox, proto, ai-workshop and card tests pass; all breaks for F1-F9 and the
seal caught; older printer breaks caught except p-listen (a second layer covers it); the real SolidCraft, isolated and
behind the seal, designs, exports and reopens. Full verify.sh on `557dfeb`: passed, 2006 tests, 0 failed (two
earlier runs each stopped at one timing test of trellis-shell under load; both pass alone).

**Round after the re-review of `557dfeb` (N1, N2, items 3-6), in work / see git log:** card says "written by the AI" or "no record
that the AI wrote it", never "not by"; a call of each macro on the card (6 macros at most, was 12: more do not fit a 900 px screen), warning about what macros
can do; letter arguments of classic macro names and TARGET checked; control characters in comments refused; first emergency
stop sent before any look, look afterwards if not confirmed; one notice per printer and question (another only if more
happened); SIGTERM ends the gateway in order, `--notifier PROGRAM` for tests; seal allows only UNIX, NETLINK, INET, INET6.
Breaks: `breaks.py round`. No full verify.sh for this round (coordinator's order): it runs once after dev with web-lookup is merged.

**To try before the first install (nobody has):**
- SolidCraft starts under no-new-privileges with the REAL systemd scope (only the pass-through scope was tested);
- whether SolidCraft needs any local TCP port: the seal would refuse it, also on 127.0.0.1;
- whether `notify-send` reaches the session bus from the gateway's environment (what Claude Code passes on to MCP servers).

**Known limits of the seal:** ports, not addresses; it does not keep SolidCraft scripts away from the printer's port; names
resolve through systemd-resolved's socket; the session bus can be reached.
**Idea, not built:** `print_macros` list in printers.toml with the macros a print file may use.

**Merged dev `cbc2750`** in `d3db020` (two parents). Full verify.sh passed on it: 2170 tests, 0 failed. After it one commit with only a test
in seccomp.rs (sandbox crate clippy and tests clean). Handed back for the last security look at seccomp.rs and N1. All breaks of the round caught.
Then: guided set-up, then slicing, both only when told.

**Handed back at `557dfeb`** for the re-review of F1-F5. `dev` has moved since (daily-input, bar-awake).
**Next step:** findings of the re-review; `web-lookup-dev` goes into dev first, then merge dev: `seccomp.rs` needs web's
socket rules AND `build_sealed_filter` + `build_dialing_filter`; run `tests/escapes.rs` and `tests/printer_lock.rs`.
Then the guided set-up, then slicing. `target/` is kept because work goes on.


---

# Printers in workshop chats (piece 2), branch `workshop-printers`, from 4c4233c + dev. MOCK ONLY.

## Design

**No third-party MCP server.** The one set up in opencode (mcp-3d-printer-server 1.2.81, read, never
started) is Node with 162 packages and about 60 tools, mostly for other printers, slicers and Blender. It
takes host and key in every call, uploads by path, has no move tool and reports state its own way. An
approval could not be tied to what it then does. For Klipper it wraps a small HTTP interface (Moonraker).
Trellis speaks that itself, with a fixed list of typed requests. So "a new or changed tool of the server"
cannot happen: the list is in Trellis's code.

**Two programs.**
- The gateway (`trellis-workbench-mcp`) has the tools, limits, cards and `printers.toml`. It connects a TCP
  socket to the one configured address and does nothing else on the network.
- `trellis-printer-link`: one process for each request. It gets that connected socket as stdin, locks
  itself (seccomp: no new sockets, no connect; Landlock: no files, no TCP), then takes one typed request
  from the gateway, speaks HTTP, and gives one typed answer back. Everything a printer sends is parsed there.

**Is the network limit enforced by the system? Yes, without root,** for the program that handles what the
printer sends: the kernel lets it use the one connection it was given and open no other. What stays with
our code: the gateway chooses the address it connects to, from the config, before any byte of the printer
is read. Limits by address for a whole process would need root (cgroup BPF; `IPAddressAllow=` does not
work in a user's systemd).

**Config** `~/.config/trellis/printers.toml` (own file: it holds keys; must be readable by the user only if
it has one). Name, `address` (an IP address in a private range, no host names, so no name can be redirected),
`port`, `api_key`, limits. The AI sees names only. Address and key are cut out of all text on its way out.

**Tools**

| Tool | Decision |
|---|---|
| printer_list, printer_status, printer_files, printer_file_info, printer_history | free |
| printer_emergency_stop | free, see below |
| printer_upload, printer_print, printer_pause, printer_resume, printer_cancel, printer_heat, printer_move, printer_home, printer_restart | card, every time |
| raw G-code, macros, settings, deleting files, camera addresses | do not exist |

**Raw G-code and macros: never, not with a card either.** A card is only worth something if a person can
tell from it what will happen. `PRINT_START` or `SET_PIN PIN=x VALUE=1` does not say that; macros are
programs in the printer's config; and no limit can hold for a text we cannot understand. The typed tools
cover the ordinary needs, and the printer's own web page the rest.

**Emergency stop without a card.** It switches heaters and motors off; the worst it can do is ruin a print.
A card could come too late, or not at all outside the panel. Risk accepted: text from outside could talk
the model into it. Starting again (`printer_restart`) needs a card. Pause and cancel need one: not urgent.

**The yes is bound to the state.** The state is read for the card (ready, job, file, temperatures wanted,
position, homed) and again right after the yes; any difference that matters refuses. For a print the file on
the printer is read and checked before the card, and its size and date again after the yes.

**Limits, also after a yes.** Temperatures and moves from the config, defaults low (nozzle 250, bed 100,
10 mm a move, nozzle never below 5 mm). A print file is scanned: temperatures above the limits and commands
that run programs, change the config or move without checks refuse the upload and the print. The printer's
own macros in it are named on the card.

**Never hanging.** 3 s to connect, 10 s for an answer, longer for uploads and moves. When an action was
sent and no answer came, it says so: it may have happened.

## Status

Done on 18982f8 Merge dev (CI) into workshop-printers. verify.sh passed on c84659a (1948 tests); after it only dev's CI commit was merged.
Changes against the plan above: nothing. Details: docs/research/workshop-printers.md.

# Design: guided set-up (step 2, not begun in code)

`trellis-workshop-setup` (bin in trellis-workbench, module `setup/`): one command, no arguments needed.
1. SolidCraft: if installed and not in mcp.toml, one question; appends the entry (keeps the file's text).
2. Printers that announce themselves: `avahi-browse --resolve --parsable --terminate _moonraker._tcp` (Moonraker's
   `[zeroconf]`; documentation names no service type, so check that at the first real run). No scan.
3. If OrcaSlicer has machine profiles: one question, then print_host from them (read only). `.local` names go through
   `avahi-resolve`, other names are refused as in printers.toml.
4. A numbered list by name; the user picks; one read-only request each through `trellis-printer-link` (new
   `Request::About`: the state query plus `configfile=settings` for max_temp). 401: ask for the key, not shown.
5. Limits suggested: hottest filament profile, never above the printer's own max_temp or our ceiling; Enter accepts.
   `--nozzle-max/--bed-max` set the suggestion.
6. Appends to printers.toml, checks the whole with `config::parse`, writes a new file 0600 and renames it.
Stand-ins in tests: scripts for the avahi programs, the stub printer, invented profiles. PROMPT of workshop chats
tells the user about the command when printer or SolidCraft tools are missing.
Steps before: 1F 2N (find IP, copy example, edit, chmod). Goal: 1T and Enters.

## Order from the coordinator, 2026-12-25 (after the round's commit)
Merge `dev` (cbc2750, has web-lookup) with a real merge commit (two parents). seccomp.rs: web's socket rules plus both
`build_sealed_filter` and `build_dialing_filter`. conversations.rs: `forget_all` takes the lock and can answer Busy; in workshop
chats the conversation is forgotten before the design is put away. Then tests/escapes.rs, tests/printer_lock.rs, the full
verify.sh once (TMPDIR not in a hidden folder), hand back.

## Last look at 897ad36 (coordinator, 2026-12-25): MERGE AFTER P1
P1 later calls of a macro compared over the whole file (`printers/calls.rs`), row says how they differ; runs of spaces collapsed,
calls over 120 characters refused; a restart lets the next failed stop be told again; comment in trellis_ai.rs corrected.
Breaks: `breaks.py last`. No full verify.sh: the coordinator runs it with the merge of several branches.
**For later (in dev too):** a question in a workshop chat holds no conversation lock (`conversation` is None there), so `--new`
does not wait for it. Reviewer's note: an answer still running can save its session after `--new`, which brings back a
conversation the user asked to forget. Fix: let the question hold the lock.
**P1 round done, handed back at 361d35f.** Clippy, touched crates' tests and all breaks clean.

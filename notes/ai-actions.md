# STATE NOW: `web-lookup-dev` (merge of dev c51d9b0 into web-lookup 69824de, which stays as it is for the review)
> State: web-lookup-dev at 7522337, lints clean, 1188 tests ok; 3 timing-dependent ones failed under load, pass alone twice. Running: turn34.sh (22 breaks, then verify.sh -> verify_web.log). Next: hand back, then STOP.
- **PAUSED by the coordinator (weekly usage): finish web-lookup-dev, hand back, STOP. `ai-settings` only when told; nothing of it exists but the design below. First step then: branch `ai-settings` from web-lookup-dev, take settings_field.rs from `voice-profiles`, build crate `trellis-configure`.**
- Done in the tree: conflicts resolved. The "has read the web" mark is now per conversation: the supervisor reads the number
  of the conversation under way from trellis-ai's folder (`ai_conversation::id`) and keeps the numbers that read the web in
  `consent/web-read`. So a fresh one after a break is clean, and going back (panel or terminal) is not. `ShowOffers.begins`
  is gone, and the panel's `beginning`. Typed turns are cleared when the conversation changes.
- verify.sh builds the programs for the real-sandbox test and sets TRELLIS_PROGRAMS_BUILT, so it can't be skipped.
- Review of 69824de: MERGE, with M1 and F1 to F6 to fix here first (all written, second commit on the branch):
  M1/F1/F6 = the numbers above (no clearing by the panel at all; New also waits up to 2 s for a run that is ending); F2 --no-session-persistence
  (seen with the real CLI and a mock API: no transcript, same output); F3 web_notes.rs; F4 saw_card, set_notice, look_at_replies; F5 OwnNetworks.
- Next: turn31.sh m1 (clippy, tests; queued as task), then turn33.sh (22 breaks in breaks_idle.py, verify.sh), short hand-back with the commit.
  The reviewer looks at M1/F1 again, the coordinator merges. Only THEN `ai-settings` (design below).
- PUBLIC: wip branches are uploaded. No names, quotes or opinions of the user in code, notes or commits.

# STATE NOW (2026-12-25; this session can end at any time, so keep this current)
- **Goal:** finish and hand back `web-lookup`, then "the AI configures Trellis" (below).
- **Branch** `web-lookup` in worktree agent-afa1daafad7c95db5, from 80c3fd9: f0ee36b (synced names, whole words), 8a50c3f
  (sandbox: one port), fc52366 (web lookups). Nothing uncommitted. Not pushed, not reviewed.
- **Proved:** clippy and tests of the nine touched packages; real curl + real sandbox against a server in an empty network
  namespace (curlprobe/: page, redirect, redirect to a private address, too large, bad certificate, too slow; no cookie sent back).
- **Breaks:** first round, breaks_web.log: survivors W19 W23 A6 A15 A16 C3 C5 got tests in the newest commit ("prove the last
  rules"); W12 and C4 are second lines of defence (lock/blackout closes the question; the worker ends when its reader leaves).
- **DONE:** HEAD 69824de, full verify.sh passed (1963 tests, real-sandbox test included). 64 of 66 breaks caught, W12 and C4 are second
  lines of defence. Handed back; target/ and the breaks worktree are deleted.
- **Not proved:** a real search (first one with the user), Gemini with a real agy, anything on the desktop.
- **Next:** security review of web-lookup, then merge. trellis-web-text must be packaged, curl is a dependency, the live
  config needs [ai.web] search = "claude", first real search with the user. Then the settings piece below.

# NEXT, after web-lookup is handed back: the AI configures Trellis (new branch; design first; security review before merge)
Planned, nothing built:
- `settings_read`: what can be set, its value now, its meaning, from the configuration's JSON schema and documentation; secrets hidden.
- `settings_propose`: one change or a few that belong together; card with old and new value in plain words; validated
  first, applied live, undo. Edits the file so that comments and order survive.
- Explain-only, never proposed: [ai.actions], web search on/off, lock, idle, privacy, capture rules, printer limits,
  commands that get run, paths to programs. Work from a list of what IS allowed; new settings are explain-only until decided.
- After reading the web or untrusted text: decide by the plan's rules whether proposing is still possible.
- ALSO IN THE FIRST VERSION:
  - Undo the last or a chosen earlier change, also after a restart. Value no longer the one that was set (edited by hand): say so and ask, never overwrite.
  - Reset to default: one setting, a group ("voice", "bar") or all comfort settings; the card lists what changes. Protecting settings are not touched, only mentioned if they differ.
  - "What have I changed?": differences from the defaults, and a short history (when, old, new, by whom: hand, AI, reset); local, bounded, no secrets.
  - A small command line for all of it, working without any AI provider.
  - Keep the previous good file (as the supervisor does for invalid ones) and make going back easy.
- FROM ~/.cache/trellis-agents/easy/AUDIT.md (read it first):
  - A help tool that answers "how do I ..." from the same tables as the settings.
  - First-use question about who may answer. Today the default provider list falls through from Claude to Gemini unasked, so
    a question can go to Google. New set-ups: only providers the user has allowed.
  - The AI may NEVER change the provider list, its permissions, memory rules or Privacy Blackout.
- Hooks in web-lookup to use: `ConfirmDesk::has_read_web`, `check_after_web`; any key file must stay out of `settings_read`.

## Design of `ai-settings` (2026-12-25, nothing built yet)
- **New crate `trellis-configure`** (library, works without the rest) with the program `trellis-config`: `list`, `show`, `set`, `reset`,
  `changed`, `history`, `undo [N]`, `restore` (last good file), `how WORDS`. For trellis.toml only.
- **voices.toml is off limits for the AI** and keeps its own store and undo (agent of voice-profiles: it will hold instructions for the AI).
- **One description of a setting:** `trellis_proto::settings_field` (branch voice-profiles, 8895f15; its author tells me of changes). I add titles
  and ranges to theme, bar, tiling, notifications, launcher and ai.voice; nobody else does. Its trellis-proto tests are linted, not run.
- **Editing:** toml_edit (already in Cargo.lock). Read under a lock, change only the value, validate the WHOLE result with
  `TrellisConfig::parse_and_validate`, write beside and rename. A file with a mistake is never overwritten. A link is followed, not replaced.
- **History:** state folder, JSON lines, 200 entries, 0600: number, time, who (hand, AI, reset, undo), path, old, new (none = not in the file).
  Hand edits are noticed by comparing with the last file seen. Protected settings: only "changed", never the value.
- **Undo:** any entry, also after a restart. If the value is not the one that entry set: refused with what it is now; `--anyway` / a card asks.
- **Standing list:** what may be proposed is a fixed list; everything else is explain-only with a reason. Explain-only also: bar.enabled and bar.modules
  (they show the microphone and the AI state), theme.privacy_indicator, input.xkb_layout and power_button_menu, ai.idle_minutes,
  ai.voice.listen and review, anything with a command or a path to a program. The command line (the user) may change more, but says so.
- **AI:** tools `settings_read {about}`, `settings_propose {changes | reset | undo}`, `how_do_i {words}`. Proposal::Settings: names, old and new value made by
  the supervisor, no text by the model. The supervisor writes after the click, compares old values again first.
- **After reading the web:** a card is still possible, but only for switches, numbers, choices and colours; no free text and no paths.
- **Who may answer:** default provider list becomes only what allowed to; asked in the panel on first use. Never by the AI.

# web-lookup: web search by the clean lane (branch `web-lookup`, from 80c3fd9)

## Answers first
1. **DuckDuckGo: no permitted way.** Its acceptable-use policy forbids showing "any portion of the services
   within another service"; robots.txt of api.duckduckgo.com disallows everything, duckduckgo.com disallows
   /html and /lite; the known API gives "instant answers", not results. Chosen: **Claude's built-in
   search**, and wants the search provider **swappable**.
2. **What 80c3fd9 already has:** whole-message typed proof (`Editor::is_typed`: paste, recall and voice are not
   typed), question and chat tokens on a verified panel connection, cards, isolation flags + `ToolCheck`, `Watch`,
   sandbox launcher with one network switch (never used in production). **Missing and needed:** typed turns at the
   supervisor, reply-shown numbers, "this conversation read the web", port rules, one-shot helpers.
   **Not built:** full label ledger, header chips, per-span provenance, worded lane, public profile, clean runs for calendar/notes.

## Seen with the real CLI 2.1.358 (network namespace, mock API, fake key: `webprobe/`)
- `--tools WebSearch` + isolation gives exactly WebSearch (and the inert placeholder); no CLAUDE.md, no settings.
- The CLI adds an environment block with the **working folder**: it must be neutral (`$XDG_RUNTIME_DIR/trellis/web-search`).
- WebSearch hands the words to a second model call that sees ONLY those words, and may search several times in
  its own wording. The stream has the words handed over and a `searchCount`, **not the inner wording**. The panel says so.

## Design
- **One setting:** `[ai.web] search = "off" | "claude"`, default off, read live. Unknown name: config error listing the known ones.
- **`web_lookup()`** without arguments, for every chat provider that has Trellis tools. MCP server -> supervisor.
- **The lane:** the panel (not trellis-ai, not the model) gives the supervisor the current message and up to two typed
  ones before it. Current message not wholly typed: no lookup. Number a reply showed first: message dropped.
- **Provider trait** (supervisor `web::search`): `about()` = name, where words go, words seen Before/After;
  `search(input, reports)`. Outside it, for every provider: what goes in, wording and showing words (Before kind),
  number and time limits, panel events, source clean-up, untrusted marking, stop/lock/blackout.
- **Addresses: own fetcher, not Claude's.** With Claude's a model would write the address, and nothing here could check
  it after DNS. Here the bytes typed are requested; https, port 443, name resolved by the supervisor, every address
  public, curl pinned to the checked one, sandbox allows TCP to 443 only (no UDP, so no DNS of its own), each redirect
  checked again. No cookies, generic client name, 5 MiB, 15 s, 5 redirects, 3 addresses.
- **After a lookup ("web-read") until a new conversation starts:** no close_window; only apps from system folders;
  six actions a question; arrange in tens; every document asks, "for this chat" and the standing yes don't count.
  Commands always ask anyway. Memory has no tool at all.
  Kept over a supervisor restart by the marker file `~/.local/state/trellis/consent/web-read`.
- **Keys:** none yet. When a provider needs one: `~/.config/trellis/keys/NAME`, 0600, read by the supervisor only.
- **Where:** supervisor `web.rs`, `web/{search,claude,fetch}.rs`, `confirm/web.rs`, `broker/web.rs`; crate `trellis-web`
  (addresses, page to text); trellis-ai `web_tool.rs`, `search_worker.rs`; shell `chat/{typed,web_notes}.rs`; proto `web.rs`, `ai_web_config.rs`.

# LATEST: `open-more` after the review (2026-12-25): merge of dev be01f2f (5b25231), L1/L2 (fbe98c9), two tests on top

- Merge: workshop steps never have "For this chat"; going to a workshop chat or back starts a new chat token
  (`ChatModel::switch` bumps `conversation`); protocol 0.1.6.
- `ChatScope` has `folder_stamp` (device:inode:0:birth time). Empty = no chat button.
- One list for "synced": `trellis_proto::synced_folders` (compositor `place.rs`, workshop `trust.rs`).
- idle-chats is NOT in be01f2f: its trap in `ChatModel::submit()` is still to be fixed when it merges.
- Scripts: turn11.sh (gate), turn12.sh (breaks + verify), breaks_l12.py.

# Level 2, "open more" (2026-12-25), branch `open-more` from f1b45c1. Needs a security review.

## Design
**Two tools, one way.** `open_document {path}` stays (default application). New `open_with {app_id, path,
options}` for a folder, or a document in a chosen application. Both go: supervisor asks the compositor to
*inspect*, decides, shows a card if needed, then says *open exactly this* (all checks again, stamp compared).

**What needs what** (`Document::permission`, decided from what the compositor found, never by the model):

| what | permission |
|---|---|
| plain document in ~/Projects, ~/TrellisWorkspace, default application | the one-time standing yes (as before) |
| plain document elsewhere below ~, or any folder or document with `open_with` | card: Open, or **For this chat** |
| anything in a synced folder; office files, formulas, remote pictures anywhere | card, each time, no chat button |

**Where.** Below the home folder only, resolved beneath it by the kernel (openat2), no other file system.
Never: hidden names, Trellis's own folders, names that sound like secrets (outside the two folders).
Synced = a component named like a known service, or a marker file (.stfolder, .dropbox, ...) in a folder on
the way. For places outside the two folders all refusals after the path check are ONE answer, so the AI
learns nothing about a file except that a card came up.

**What.** The same document kinds and content checks as before, everywhere. No programs, scripts, .desktop.

**Applications and options** (`trellis_proto::known_apps`): a short list, each entry with the exact command
line its desktop file must have, how it takes a folder, and fixed options without free values:
foot, kitty (folder), Dolphin (folder), Gwenview (folder, pictures). Only options whose documentation or
program on this machine confirms them. Anything else is refused; commands go through `run_in_terminal`.

**"For this chat"** = exactly (application, options, folder, way of opening). For documents: plain ones
directly in that folder, not below it. Held in the supervisor's memory only, under a random chat token the
panel makes for each conversation and sends with each question. Usable only through an open question of
that same chat. Gone with: New / a new conversation (new token; also when `trellis-ai` reports one),
lock, blackout, `open` turned off, end of the panel, supervisor restart, reload, login. **Idle end needs one
merge step:** `idle-chats` (5379186) starts the fresh conversation inside `ChatModel::submit()`, not through
`new_conversation()`. `model.rs` conflicts there anyway. After `let next = ...` in `submit()` add:
    if !matches!(next, Next::Same | Next::Continue) {
        self.conversation = self.conversation.wrapping_add(1);
    }
and assert it in `a_question_goes_where_the_thread_says_and_the_place_is_marked`. Without it a "for this
chat" yes OUTLIVES the idle end. (`App::send` calls `follow_conversation` after `submit`, so that is enough.)
A click only, never Ctrl+Enter. Kept only after the opening worked, and only if the chat is still the same.

## State
One commit, 2310807. Clippy and the tests of the touched crates pass. Deliberate breaks: 46/46 caught, two (D6
sibling folders, S12 launch limit) only after their tests were strengthened. A real bug the tests found:
approvals for the chat went to the proposals log. verify.sh: first run failed (7 microphone tests in chat_panel_e2e timed out, load 21),
second run passed, load 4-9. chat_panel_e2e alone: 1 of 3 runs failed (2 other tests, load 12).

**A path the user typed: left out.** That it was *typed* can be proven (as for memory), but not what was
*meant*: "never open ~/Documents/tax.pdf" names the path too. A card costs one key press.

# "open this" asks first (2026-12-25)
Branch `open-this`: c8be900, merge of dev 658f4f1, b6eba23 (F1-F5, focus, panel note), then "ask before
the first document, and before every office file". Not pushed. Reviewed; the points were done in 1d75d51.

- First plain document: card "Allow". A yes is kept in ~/.local/state/trellis/consent/open-documents.json
  (0600, read before every opening). Delete it to take the yes back.
- Office files and tables with formulas: card "Open", each time, never stored, whatever was agreed before.
- Macro-enabled endings, and office files in which macros are found: refused even with permission.
- Path: supervisor broker/documents.rs asks the compositor to Inspect (path, app, risk, stamp), decides,
  then Open(exactly that); the compositor repeats all checks and compares.
- Nothing opens while the user types in a window of the application that would show it.
- Limits: a program of the user can write the consent file or swap the document in the last moment; macros
  under unusual part names are not found; paths with accents cannot be put on a card, so they are refused
  until the standing yes, and always for office files; 3 launches per 30 s, 3 cards per question.
- Next level (card for other folders, Google Drive, apps with options) is not started.
- HEAD ae2288e, full verify passed (verify_open.log). Breaks: breaks_f.log (b6eba23), breaks_c.log, breaks_c2.log.

## After the review: HEAD 1d75d51 (on ecd47ef, the merge of dev 22dc89a), full verify passed
- Remote pictures in text files: one-time card (open_document/pictures.rs). Anything not plainly local counts.
- After a no or an expired standing card: one-time cards only, until the supervisor restarts.
- The yes is kept only after that document opened. Old doc/xls/ppt with macro directory entries are refused.
- Withdrawal on a config change goes by the proposal's own group (Proposal::group).
- Breaks: breaks_n.log, breaks_n2.log.
Everything below is history; where it disagrees, this is right.

# "open this", first level (2026-12-25)
Branch `open-this`, on top of 7fbf7bd (the review fixes, on worktree-agent-afa1daafad7c95db5). Not pushed.
**Needs its own security review before it ships.**

## Design
- Tool `open_document { path }`, group `open`, on by default, no card. Code:
  crates/trellis-comp/src/open_document/ (`place`, `kind`, `handler`), carried out in ai_actions.rs `open`.
- Where: ~/Projects and ~/TrellisWorkspace, fixed in code. The latter is made (0700) on first use. Each
  must be a real folder (no link) of the user's, not writable by others. Path resolved, must still be
  inside, then opened beneath the folder with openat2: no links, no other file system. Refused: `..`,
  hidden names, control characters, names like "Google Drive" or "My Drive", executable bit, second
  hard link, anything but a regular file. Outside paths get one answer, whether or not they exist.
- What counts as a document, by name AND content: txt text log, md markdown, csv tsv, pdf,
  png jpg jpeg gif webp bmp tif tiff. Text must be UTF-8 without control characters, and must not
  start as a script, desktop entry, XML, HTML or SVG.
- Applications that run content: we refuse the content, since we cannot know the application's settings.
  Office files (macros, remote templates), HTML, SVG, notebooks, source and project files (an editor may
  start a language server that runs build scripts), CMakeLists.txt and the like, Markdown with scripts,
  frames or event handlers or over 1 MiB. PDF scripts are left to the viewer.
- With what: the default from mimeapps.list, then mimeinfo.cache, read directly (no xdg-open). Path is one
  argument (%f/%F path, %u/%U file URL); entries with the code inside other text (sh -c "view %f") are
  skipped. Counts as an app launch for the rate limit. New window takes no focus.
- Same file: decided on the open file; the resolved path is opened again right before the start and must
  give the same unchanged file. The application then opens the path itself: a program of the same user can
  still swap it in that moment.
- Log: path only if it was opened.

## Limits to know
- With `open` and screenshots the AI can read these documents, and what it reads goes to its provider.
- A text file can address its editor (Vim modelines).
- The live trellis.toml has no `[ai.actions]`, so `open` is ON as soon as this version is installed.
- Next level (card for other folders, Google Drive, apps with options) is not started.

HEAD c8be900. Full verify passed (verify_open.log). 33 breaks, all caught (breaks_open.log, breaks_open2.log).
Everything below is history; where it disagrees, this is right.

# LATEST: review fixes done, waiting for the reviewer (2026-12-25)
HEAD 06bcd62, not pushed, dev 0dae947 merged, full verify passed (verify19.log). Breaks: breaks7.log, breaks8.log.
Next: the independent reviewer, then dev. After that "open this", only when told.
Everything below is history; where it disagrees, this is right.

# LATEST: security review fixes, WIP (2026-12-24, end of day)
HEAD a87febc (on top of 2a6ab05), not pushed. **WIP: do not merge or ship.** 2a6ab05 is the last verified commit.
Where this section and the ones below disagree, this one is right.

## State: all written, NOTHING proved
The last lint run stopped at compile errors in trellis-supervisor's tests/commands.rs (request is
called `UndoAction`); that is fixed but was not built again. No new or changed test has ever run, no
deliberate break was run, no verify. All findings are in this state:
- M1 panel above everything: chat/app.rs `draw` (set_layer), comp layer_shell.rs
  `free_layers_in_paint_order`. Exception by design: a surface with the exclusive keyboard (menu)
  is above it. Tests: layer_shell_e2e `nothing_covers_the_chat_panel...`, panel test
  `a_widget_made_later_is_below_the_card` (real widget process).
- M2 no AI action or undo while a card waits, no offer after a widget change for the question:
  supervisor confirm.rs `admit_action`, `Question.shut`; broker.rs `carry_out`; proposing takes the turn.
- M3 click or Ctrl+Enter only: chat/keys.rs `Approve`, app.rs `decide_by_key`. Ctrl+Enter with text in
  the box does not approve; without a card it does nothing (it used to send).
- Small ones: no offer after an expiry; last_key on focus; token by environment (Claude gets an
  0600 file in $XDG_RUNTIME_DIR/trellis, trellis-ai's new mcp_config.rs, since it starts the server);
  question ends with its run, but a card already waiting stays until decided or expired;
  more warnings and a fixed "cannot tell whether it is safe" line; MAX_ACTION_AGE 750 ms (+2 s for
  wpctl < 3 s ACTION_TIMEOUT); docs.
- Card interface (`Proposal`, `CardText`) unchanged. `CommandWarning` has two new variants.

## Next steps
1. `~/.cache/trellis-agents/ai-actions/check16.sh` (fmt, clippy, affected tests; uses trellis-heavy
   itself; log build16.log, read its "exit" lines). Fix what fails. Look at: does the longer hint
   "Ctrl+Enter: Run" fit beside the buttons, and does a 200-character command still fit the card.
2. Commit, recreate the breaks copy (see step 3 far below), then `MODE=--check python3 breaks4.py`,
   then `trellis-heavy python3 breaks4.py` with M1a-M1d M2a-M2d M3a-M3d E1-E3 T1-T6 A1 N1-N4 and the
   changed W1 V6 V7 Y5 Y6. breaks4.py replaces breaks3.py; its patches were never checked.
3. Merge dev (now e157658), full `trellis-heavy ./scripts/verify.sh`, hand back. Don't push.
Remaining limits, documented: older widget, web page or app beside the panel; text and speech from
before the card; a program posing as the panel; the refusal of trellis-ai's name is only a lint.

# UPDATE after the reboot
HEAD is 2a6ab05: dev 252fdac merged, U4 test added and proven with its break. Full verify.sh passed on it with Rust 1.101 (verify15.log).
Steps 1 and 2 below are done; the review is next. The check on command text is now `names_own_ai`.
The rest below describes 14dbbb0.

# Hand-off: run_in_terminal and the approval cards (2026-12-24)

Worktree: ~/Projects/TrellisDesktop/.claude/worktrees/agent-afa1daafad7c95db5
Branch: worktree-agent-afa1daafad7c95db5, HEAD 14dbbb0, clean, not pushed.
**Must not ship before an independent security review.**

## State
- run_in_terminal is code-complete. Group `terminal` in `[ai.actions]`, off by default.
- The card is general: `Proposal`, `CardText` (title, exact details, facts, warnings, approve
  word), `Offer`, `Origin`, log entries in crates/trellis-proto/src/confirm.rs; messages in
  ipc.rs; holding and deciding in crates/trellis-supervisor/src/confirm.rs and broker/confirm.rs;
  drawing in crates/trellis-shell/src/chat/{confirm,card}.rs. Unchanged since a9ed0ec.
- Design and limits: docs/ARCHITECTURE.md 3.4, "Proposing a command".
- `dev` is 45 commits ahead and NOT merged (told to wait for the word).

## Tested
- Full verify.sh passed on 14dbbb0 (without those 45 commits).
- 69 deliberate breaks on 14dbbb0: 68 caught, 1 survived. None exposed a bug in the feature.
  U4 survived: if the hidden reply never comes back after a decision, no test notices. It fails
  on the safe side; the test is missing. (Earlier feature: 86 breaks, all caught.)
- The panel test that failed in 2 of 12 repeats (supervisor hangs up in blackout) is fixed in the
  test; it has passed in every run since, but the repeats were not run again.

## Not tested
- A real AI proposing; the real panel on hardware; live shpool with the final wrapper in zsh/fish.

## Next steps
1. Merge dev (when told), resolve, run `trellis-heavy ~/.cache/trellis-agents/ai-actions/check12.sh`
   (lints, tests, then verify.sh; logs build12.log, verify12.log beside it).
2. Add a test for U4: after Cancel, the panel shows the reply again. Extend
   crates/trellis-shell/tests/chat_panel/commands.rs (the "go" file lets the fake reply arrive).
3. Breaks need a separate copy; it was removed to free disk. From the worktree:
   `git worktree add --detach ~/.cache/trellis-agents/ai-actions/breaks HEAD`, then
   `MODE=--check python3 ~/.cache/trellis-agents/ai-actions/breaks3.py` (patches still match?), then
   `trellis-heavy python3 ~/.cache/trellis-agents/ai-actions/breaks3.py [ids]`.
4. Security review, then ship. The user must add `terminal` to `[ai.actions] allow`, which
   replaces the default list.

## What a reviewer should attack first
1. An approved command acting as the user towards trellis-ai (open question below).
2. Panel identity: recognised by program name; a program of the same user can pose as the panel or
   read the question token from the process list (`--question`).
3. Exact-content binding, single use, expiry; withdrawal on lock, blackout, close, new question.
4. Timing: 1 s settle; Enter only with an empty box and a second without keys.
5. Quoting through `shpool --cmd` and the wrapper; a reload never running a command again.
6. Persuasion: earlier replies stay readable, and speech before the card was already heard.

## Open question: keeping commands away from trellis-ai and its state
Built: `terminal_command::check_command` refuses text naming trellis-ai, trellis-conjure,
trellis-workshop, trellis-mcp, trellis-desktop-mcp, ~/.config/trellis or ~/.local/state/trellis.
**Not a boundary**: a variable, pattern or script gets around it. Approved commands run
unsandboxed with all the user's rights.
bwrap was not used: it sets no_new_privs (checked), so sudo would stop working; and by reasoning, not
tried, a command could still get out through the session bus (`systemd-run --user`) or by editing
~/.bashrc.
Recommendation: trellis-ai itself must not take a call as coming from the user. `memory add` and
`ask --origin panel-typed` should need approval on a card of their own; `memory list` should keep
local-only notes out of anything a cloud model can see. Undecided; not built.

## Next job, separate commit: "open this" (nothing built)
- Opens a document in its default app without asking ONLY inside the trusted folders ~/Projects and
  ~/TrellisWorkspace (configurable; create ~/TrellisWorkspace on first use). Resolve symlinks before
  deciding. Never executables, scripts that would be run, or .desktop files.
- Any other folder, Google Drive included, and any app started with extra options: a card with the
  exact app, options and path, plus "allow for the rest of this chat" for that exact app and folder.
  Never offer that for deleting, sudo or anything online.
- Terminal commands: a card every time, as now.
- A path the user typed counts as permission only if it is provable that the text came from the
  user's typing and not the model; otherwise show the card and tell the coordinator.
- Needs: a new `Proposal` kind, and a third answer beside approve and cancel (`AnswerOffer.approve`
  is a bool today).

## For the MCP agent
A proposal tells the model only that it is shown, never the decision or result. Returning a result to
the model is not built. Proposals work only for a question open in the chat panel.

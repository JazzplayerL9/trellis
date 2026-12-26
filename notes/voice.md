# Push to talk: handoff
Worktree agent-aea512f7f52a6daae, branch worktree-agent-aea512f7f52a6daae. Contains dev 0dae947. Not pushed.

## Root cause of the empty text
whisper-cli 1.9.5 with `-f -` uses the input name `-` as output name, takes that for stdout and
turns its printing callback off (examples/cli/cli.cpp 1136-1141). `--output-txt` makes it write the
text to stdout, no file. The tests had a fake engine, so nothing noticed.

## Numbers (base.en-q5_1, 3 threads, CPU, 24 synthesized clips; asr.py, asr2.log, turn10.log)
Engine alone, words wrong of 240 / names right of 27:
no hints 2.34 s 25 / 14; hints 2.36 s 11 / 26; hints + audio-ctx 1024 1.72 s 13 / 25 (used, up to 17 s);
768: 1.36 s 14 / 25; 512 repeats sentence ends. Hints without a game and printer: 21 / 17.
Through the panel, key release to question: e2e-times.txt.
"Close Firefox" is misheard in every voice and configuration; adding Firefox to the hints did not help.

## Files
breaks.py b [start], turn7.sh (clippy + tests), turn9.sh (measurement + breaks), turn11.sh (breaks from 34 + verify)

## State
fb0d06f: dev merged (approval cards, drawer widgets, fullscreen), the five speech conditions done (chat/hold.rs).
Result of the full verify.sh: verify-final.log. Breaks: breaks.py b c d e (117 of 119 caught on fbf0d50), f and g rechecks.
Survivors that are second layers: undumpable cleared before send(), last_key set by talking (two places); see the hand-back.
Never tried: real microphone, real --drm session pause, trellis-voice-setup --check.

401880e: live settings, prompt, watch.rs gap, click notice; dev merged; breaks.py h 25/25 caught; result of verify in verify-final.log
3b6f1ce: idle_inhibit_e2e countdown flaw fixed; see verify-final.log

idle-chats: conversations end after 30 idle minutes (trellis_proto::ai_conversation, trellis_ai::conversations, chat/thread.rs). breaks.py i, j; verify in verify-final.log

## 2026-12-25: listening-release and idle-chats
- `listening-release` (from dev 2e8a302, HEAD 6bf3e25, tests only): full verify.sh clean. The CI failure was the test counting the question's own connection; the load failures were single presses/looks after fixed sleeps. Product unchanged.
- `idle-chats` (HEAD a2a2f29): contains listening-release and dev e833377; full verify.sh clean (`verify-final.log`).
- Load runs: `exp6.sh`, `turn43.sh` (copies pinned to two cores).

## quiet-talk: design (branch from late-tap)
**Home of the conversation:** the resident `trellis-shell --chat` process, as today. Its window is already optional (`App.panel: Option<Panel>`); the conversation, run, microphone and card live outside it. Not split into a second process: lock, blackout, one run at a time, undumpable, the peer-checked signal socket and "for this chat" are guarantees of ONE process, and a split would need each of them twice. For others (Rule #11) the front end works alone: `trellis-ai ask --events` is the brain, `--chat --talk` the voice front end without a window.

**Settings (trellis-proto, validated, live):** `[ai.workflow] profile = "quiet" | "standard" | "silent"` and per way of asking (`chord`, `panel`; later terminal, drawer, wake word) at most three questions, each overridable:
| | window | speak | approval |
| quiet (default) chord | no | yes | say |
| standard chord | yes | yes | open |
| silent chord | no | no | mark |
| panel | - | yes / yes / no | - |
`[ai.voice] enabled` stays the master switch for speech. Left out for lack of a use: how a waiting answer is told (always a bar mark: with speech off it is the only sign), sounds, notifications. NOT settings, and said so in the docs: visible microphone, seen and clicked approval, lock, blackout. A broken file means: no speech, no listening (as today).
Changing the profile by key or bar click: later, not in this piece.

**Quiet chord, panel closed:** no surface is made, so focus, layout and pointer cannot change. Compositor starts a missing process with `--chat --talk` (no window) instead of `--chat`.
- Spoken words go straight to a question of their own; a draft in the box stays untouched. Still `panel-pasted`, never typed.
- `review`, a cut-off recording, a waiting card or a running answer: the words go into the box, unsent; bar "Needs you", one sentence.
- Tap: stops speaking AND the run; with nothing to stop it only says "hold". (Escape cannot reach us without a window.)
- New conversation by idle time, or a newer one from elsewhere: said first, in one short sentence, and in the caption.
**Bar:** `AiStatusState.chat` = activity (thinking, speaking), needs_you, unseen, caption. Published by the panel over a held connection, gone with it. "Listening" stays the pill it is. The rest is a word in the place of the AI label; no animation; a click opens the chat. Caption = the recognised words for a few seconds; only to clients with the shell's role, never to the AI's; cleared by lock and blackout in the supervisor itself.
**Cards:** lifetime 5 min instead of 1. The settle time already starts when the card is drawn (check with a test). Expiry goes into the chat as a note. Closing the panel still withdraws.
**Errors:** one fixed sentence, or the mark if speech is off; the text is in the chat.

## STATE AND QUEUE (newest; read this first after a cut-off)
Worktree `agent-aea512f7f52a6daae`. Hand back with SubagentHandback; no push; local branches only.
1. **late-tap** (HEAD 7e34e1b = 9f1e444 + merge of dev 009da29): the 300 ms tap by event times; F1 a Ctrl+O choice names its conversation; F2 `conversation` event from trellis-ai; F3 wording. NOT YET PROVED: check and breaks run by `turn50.sh`, output in clippy.log, test.log, turn28.out and the task output. Targeted tests are enough for this one.
2. **quiet-talk** from late-tap: design above. Needs also: `trellis-speak` must say when it falls silent (new SpeechEvent), or "Speaking" in the bar never ends. One full verify.sh; security review before merge.
3. **Easy by default** (Rule #12, ~/.cache/trellis-agents/easy/AUDIT.md), after quiet-talk: (a) speech files or whisper missing -> one question "Listen and speak?", fetches both after a yes, sizes shown, checksums checked, pattern of scripts/trellis-voice-setup, ONE script shared with the voice-profiles builder (they do the button for the speaking files); (b) Super+Shift+E asks through the power menu before logging out. Count steps before and after in the hand-back.
4. **screenshots** from the same place: Print = area on a frozen picture (click = window, Esc cancels), Shift+Print = screen, Alt+Print = window, second binding (Super+Shift+S if free); file in xdg Pictures/Screenshots + clipboard image/png + notification with preview and "Open folder"; settings; never while locked or in blackout; today's capture rules; no AI tool. Picker = program of its own for any compositor (wlr-layer-shell + ext-image-copy-capture, fallback wlr-screencopy), selection apart from saving (screen sharing reuses it), built on trellis-shot; grim/slurp must work on ours; multi-output, HiDPI exact, no pointer by default. Another builder (daily-input) works in trellis-comp's input code: small changes there. Design first here, breaks, full verify.sh.

### quiet-talk, work in progress
Branch `quiet-talk`, first commit 08dec52 (WIP, on late-tap 0a180ec), in the second worktree `.claude/worktrees/quiet-talk` inside the agent's own worktree. Complete first draft; NEVER COMPILED, no test has run.
Next: merge dev e5a4bcd, build and fix, tests (chat_panel/quiet.rs, broker/presence.rs, chat/presence.rs, segments/tests.rs), breaks, full verify.sh, hand back; security review before merge.
late-tap: eaceff2 and 5a797c2 correct test expectations (no fault in the program); `turn50.sh` (clippy, tests, nine breaks) queued again. quiet-talk has it merged; `qt1.sh` checks quiet-talk.
quiet-talk now type-checks except possibly the shell binary/tests (qt1.sh queued). When its tests are clean: `qt-breaks.sh` (11 breaks), comp chat_panel tests, then a full verify.sh, then hand back late-tap + quiet-talk together.
late-tap also gets the guard for providers (coordinator's request: a killed trellis-ai left claude running); guard.sh checks it. quiet-talk must merge late-tap again after that.

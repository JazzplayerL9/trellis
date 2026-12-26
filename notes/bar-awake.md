# bar-awake: hand-off (keep current)
Worktree: ~/Projects/TrellisDesktop/.claude/worktrees/agent-a3c02f1e606141aba, branch `bar-awake`, based on dev 9c6f903.
Rules: ../RULES.md + AGENTS.md. Never touch the live desktop. Build only via `trellis-heavy`, TMPDIR=~/.cache/tm. No push/install/reload.

## Goal
Stay-awake cup always on the bar, right of Tools, left of volume (AI, tools, cup, volume, battery, bell, tray, clock), all 3 styles.
Left click: off -> no idle lock -> no sleep either -> off. Right click: menu (levels with mark; 30 min / 1 h / 2 h / until I turn it off,
remaining time; Screen off now; Lock now). Scroll does nothing. Tooltip: what is on + what the next click does; name the app.
Refused sleep block is said, never claimed. `trellis-awake on --for 1h`. Timer lives in the compositor, survives reload, ends safely.
Lock/Blackout rules unchanged. Then: README keys+table, CONFIGURATION, default docs, ATTRIBUTION; pictures (scale 1+2, all styles, menu)
in this folder; deliberate breaks; full ./scripts/verify.sh; delete own target/; hand back with step counts (Rule #12).

## Design decided
- proto stay_awake.rs: status gets the end time on CLOCK_BOOTTIME (survives suspend and clock changes);
  AwakeCommand gets "level until T"; trigger word e.g. `on until 12345`. A plain `on` clears the timer; toggles clear it; battery release clears it.
- comp StayAwake owns the timer; tick ends it (level off, restart idle countdown); hand_over/handed_over carries it; crash = not inherited.
- The bar sends absolute levels by writing awake.trigger beside the status file it reads (BarOptions.stay_awake_status), NOT by spawning
  trellis-awake: tests stay isolated. A click keeps a running timer. The bar shows only the compositor's real state.
- shell: status passed whole (not the label string); new pure module for icon/words/menu tree; new layer_shell/awake_menu.rs reuses tray MenuUi.
- Icons: Off = cold cup (no steam), muted; Idle = steaming empty; NoSleep = full, only when the inhibitor is really held;
  App = window badge; Refused = warning mark, urgent colour.

## Commits
Three `wip:` commits (proto+comp, shell, tests). Squash into clean ones at the end (git reset --soft dev).
Extra decisions: trigger file is read every compositor tick (no 250 ms wait), the bar commits its surface after writing it, which wakes
the compositor; trigger word `lock` for "Lock now" (goes through spawn_screen_locker); tooltip can have several lines and stays open
over the cup after a click; cup has a tooltip in the text style too.
New files: shell/src/stay_awake.rs + stay_awake/tests.rs (pure), layer_shell/awake_menu.rs, tests/bar_awake_e2e.rs.
Pictures: TRELLIS_AWAKE_SHOTS=<dir> cargo test -p trellis-shell --lib -- --ignored awake_pictures
## Proved
nothing compiled yet at the time of writing
## Not proved / open
clippy, tests, pictures, deliberate breaks, docs, screenshot docs/screenshots/trellis-bar-icons.png, verify.sh
## Next step
comp1.log (clippy+tests of proto/comp), then clippy+tests of trellis-shell
Queued: turn1.sh (clippy, tests, pictures in one turn); log turn1.log. Queue is long.
comp+proto tests pass (turn1.log). turn2.sh queued: clippy, shell tests, pictures, then breaks.py -> breaks.log
Fixed: off cup centred, a done request no longer counts for the next click. dev merged. turn3.sh queued: all checks, breaks, docs screenshot, verify.sh -> turn3.log breaks.log verify.log. Then squash onto dev (reset --soft dev), delete target/, hand back.
Squashed into 3 commits on dev (git log dev..bar-awake).
turn3: shell tests + 5 cup e2e pass, one clippy lint fixed. turn4.sh queued: clippy, breaks.log, verify.log
turn4: clippy clean, first 10 breaks caught; verify.sh runs next in the same turn. Commits f95d6a7 226b445 7d269b2.
15/15 breaks caught. verify failed only in trellis-ai providers_e2e because TMPDIR was under a hidden folder. Rebased on dev 5c7e995 (589b4cf 90ff31c be1623d); turn5.sh queued: verify without TMPDIR -> turn5.log
DONE: handed back at be1623d. Own full verify stopped at the coordinator's request (clippy passed after the rebase, tests not finished); target/ deleted.

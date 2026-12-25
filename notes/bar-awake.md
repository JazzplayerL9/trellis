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
none yet
## Proved
nothing yet
## Not proved / open
everything
## Next step
write proto + comp part, then shell

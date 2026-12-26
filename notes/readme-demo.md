# README demo GIF: hand-off

## Goal
A real, looping GIF near the top of README.md: the chat panel makes a countdown to 5 PM, "Make it
orange" changes it, then `trellis-conjure ...` in a terminal makes a second widget. 15-25 s,
under 5 MB, max ~1000 px wide, 12.5 fps, first frame good. Caption says waiting time is shortened.
The coordinator looks at the GIF before it is merged. Do not push, install or reload.

## Where
- Worktree: ~/Projects/TrellisDesktop/.claude/worktrees/agent-a620fa6ebcb9a1524, branch `readme-demo` (from dev e833377)
- Recorder: crates/trellis-shell/examples/readme_demo/ (storyboard.rs = what happens and timing;
  desk.rs = desktop, keys, waiting; reel.rs = pictures and time; stand_in.rs = fake claude for rehearsals; main.rs = isolation)
- scripts/record-demo.sh [--rehearse] = build, record, ffmpeg, docs/screenshots/trellis-ai-demo.gif
- This folder: take.sh OUT [--rehearse] (same through trellis-heavy, result OUT/demo.gif), gif.sh OUT GIF, r.log = log of the last run

## How it is made
The example restarts itself with an empty environment in /tmp/trellis-demo-PID (own home, XDG
folders, no D-Bus). Compositor and supervisor run in-process, frame callbacks are sent there
(`trellis-comp --headless` sends none). Bar, chat panel, widgets, trellis-ai, desktop-mcp and
conjure are the built programs. Only `claude` gets the real HOME, for its login. Frames come from
the CPU renderer at 1000x640; waits for the AI are shown faster.

## Rules that bind
Real answers only, at most ~10 real AI requests in all (one take = 3), harmless text. Nothing
private in the picture. Heavy builds only through ~/.local/bin/trellis-heavy.

## Takes
- rehearsal (stand-in): target/readme-demo/demo.gif, 32.6 s, 314 KB; good, but too slow. Timing tightened since.
- take 1 (REAL, up to 3 requests): target/take1/demo.gif; started 2026-12-25, see r.log for the outcome

  Outcome: real, 3 requests, 26.9 s (final.gif trimmed to 25.7 s), 535 KB, usable fallback. Flaw: the AI's first
  version of the timer shows "Starting 1798242213" for a second.
- take 2 (REAL, 3 requests, total 6): target/take2/demo.gif; "countdown to 5 PM" instead of the timer

## Left
1. Look at take 1 as frames: sharp, nothing private, orange really visible, widgets not overlapping, 15-25 s
2. Retake if needed; copy the chosen one to docs/screenshots/trellis-ai-demo.gif
3. README: GIF near the top with alt text and caption; widget row of the state table; mention the script
4. STATUS.md log line; clippy and tests for trellis-shell; commit; report through SubagentHandback
5. Report: ~/.claude/projects has transcripts of the takes under the /tmp/trellis-demo-PID name

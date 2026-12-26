# Hand-off: making Trellis usable in pieces

**Goal.** Steps 1, 3, 4, 5, 6, 7, 8, 10 of PLAN.md (section 7), one commit each, on branch `pieces` (base dev 009da29);
plus `systemd/trellis-portals.conf`; plus, last, a package recipe in the repository that builds from a git tag with the
everyday programs as real dependencies (from ~/.cache/trellis-agents/easy/AUDIT.md; propose them, publish nothing).
Two reports: after steps 1-5 with a full verify.sh, and at the end. No push, install, reload; don't edit STATUS.md.

**Worktree.** .claude/worktrees/agent-a3f3ab937a69d520c. Builds run in copies: ~/.cache/tm/base (before), ~/.cache/tm/v
(synced from the worktree). Delete both at the end. Scripts: bin/ here (commit.sh, sync.sh, before.sh, verify1.sh, dump.sh).

**Commits.** `git log --oneline dev..pieces`; hashes change while fixups are squashed in. The first merge point is
"feat(shell): build the preview window only when asked for" (steps 1-5); the package recipe is the last.

**Base.** Rebased on dev cbc2750 (the first version, on 009da29, is branch `pieces-before-rebase`; delete it at the end).

**Proved (on the version before the rebase; steps 1-5).** check-deps.sh refuses three forbidden edges. Portal behaviour with and
without the file (portal/). Sandbox: 240 environments give identical rules, 6 real launcher runs make identical landlock/seccomp calls
(before/, after/). Same-method crate counts: sandbox 44 -> 16, shell 264 -> 208; trellis-shell 44.3 -> 28.8 MB, safe-shell 11.34 -> 11.27 MB.
Examples run_confined, spell_out, list_tools do what they say. Clippy clean for the whole branch, with and without features.

**Proved after the rebase.** Steps 1-5 = commit 4eb3cb0 (base dev cbc2750): verify.sh exit 0, 2121 tests, 0 failed (verify-a.log). Sandbox rules
and kernel calls identical to dev cbc2750, with connect:PORT (sandbox2.log). same_directories fails when broken, twice (break1.log).
4eb3cb0 and the tip merge into dev a210121 without conflict; the merged tree passes check-deps and fmt (not compiled).
First report handed back at this point.

**First report accepted.** The coordinator merges 4eb3cb0 with voice-profiles-clean and workshop-printers. DO NOT rebase or merge dev until told;
then take dev over by a real merge and add rows for new crates in scripts/check-deps.sh (and programs in the recipe).
The recipe stays unbuilt: tag, dependency list and publishing are the user's decision. No new steps after the second report.

**Steps 6-10 (tip b12e125).** On 94632d8 every test passed except my own killed_locker_e2e, whose extra assumption was wrong (the compositor counts
a dead locker's surface until the next lock); fixed. Each new test was broken once and noticed it (breaks.log). pam.rs and wayland_connect.rs
moved as identical files; lock_screen.rs differs in imports only.

**Done.** verify.sh exit 0 on the tip b12e125, 2127 tests, 0 failed (verify-b.log); the four new examples work, tray and notify on a private bus (examples.log). Second report handed back.

**Finished.** Merge c569590 (b12e125 + dev f4d00ed): verify.sh exit 0, 2267 tests, 0 failed (verify-c.log). Third and last report handed back; build copies deleted. Open: user decides tag, dependency list, publishing of packaging/arch; the lock comes in an install of its own; plan steps 2, 9, 11-14 not begun.
TMPDIR must not be in a hidden folder: /tmp/pc. chat_panel_e2e and a tray stress test sometimes fail under load; the chat ones on the base too.

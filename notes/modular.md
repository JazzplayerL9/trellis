# Hand-off: making Trellis usable in pieces

**Goal.** Steps 1, 3, 4, 5, 6, 7, 8, 10 of PLAN.md (section 7), one commit each, on branch `pieces` (base dev 009da29);
plus `systemd/trellis-portals.conf`; plus, last, a package recipe in the repository that builds from a git tag with the
everyday programs as real dependencies (from ~/.cache/trellis-agents/easy/AUDIT.md; propose them, publish nothing).
Two reports: after steps 1-5 with a full verify.sh, and at the end. No push, install, reload; don't edit STATUS.md.

**Worktree.** .claude/worktrees/agent-a3f3ab937a69d520c. Builds run in copies: ~/.cache/tm/base (before), ~/.cache/tm/v
(synced from the worktree). Delete both at the end. Scripts: bin/ here (commit.sh, sync.sh, before.sh, verify1.sh, dump.sh).

**Commits.** `git log --oneline dev..pieces`; hashes change while fixups are squashed in. The first merge point is
"feat(shell): build the preview window only when asked for" (steps 1-5); the package recipe is the last.

**Base.** Rebased on dev 9675c62 (the first version, on 009da29, is branch `pieces-before-rebase`; delete it at the end).

**Proved (on the version before the rebase; steps 1-5).** check-deps.sh refuses three forbidden edges. Portal behaviour with and
without the file (portal/). Sandbox: 240 environments give identical rules, 6 real launcher runs make identical landlock/seccomp calls
(before/, after/). Same-method crate counts: sandbox 44 -> 16, shell 264 -> 208; trellis-shell 44.3 -> 28.8 MB, safe-shell 11.34 -> 11.27 MB.
Examples run_confined, spell_out, list_tools do what they say. Clippy clean for the whole branch, with and without features.

**NOT proved.** A green verify.sh. chat_panel_e2e failed on the branch in 4 of 5 runs, each time in other timing tests, and passed
3 of 3 on the base: alternate.sh (-> alternate.log) runs both in turn to tell load from fault. Nothing after the rebase is compiled.
Tests of steps 6-10 have not run.
Note: TMPDIR must not be in a hidden folder (workshop tests refuse projects there): /tmp/pc is used.

**Next.** 1. Read alternate.log. 2. verify_at.sh on "preview window only", first report. 3. verify_at.sh on the tip; break each new
test once. 4. Build the package once from a local clone with a local tag (tags are shared: never tag here). 5. Second report; delete
~/.cache/tm/{v,base}, /tmp/pc, the branch pieces-before-rebase.

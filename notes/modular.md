# Hand-off: making Trellis usable in pieces

**Goal.** Steps 1, 3, 4, 5, 6, 7, 8, 10 of PLAN.md (section 7), one commit each, on branch `pieces` (base dev 009da29);
plus `systemd/trellis-portals.conf`; plus, last, a package recipe in the repository that builds from a git tag with the
everyday programs as real dependencies (from ~/.cache/trellis-agents/easy/AUDIT.md; propose them, publish nothing).
Two reports: after steps 1-5 with a full verify.sh, and at the end. No push, install, reload; don't edit STATUS.md.

**Worktree.** .claude/worktrees/agent-a3f3ab937a69d520c. Builds run in copies: ~/.cache/tm/base (before), ~/.cache/tm/v
(synced from the worktree). Delete both at the end. Scripts: bin/ here (commit.sh, sync.sh, before.sh, verify1.sh, dump.sh).

**Commits.** `git log --oneline 009da29..pieces`; hashes change while fixups are squashed in. The first merge point is
"feat(shell): build the preview window only when asked for" (steps 1-5); the package recipe is the last.

**Proved.** check-deps.sh refuses three forbidden edges; portal behaviour with and without the file (portal/none.txt, conf.txt).

**NOT proved.** Nothing after b4df509 has been compiled or tested yet. That the sandbox rules are the same is claimed in
the sandbox commit and still has to be shown (dump.sh before/after). No sizes or crate counts measured except cargo tree (before/tree.txt).

**Queue.** Before: done (before/: 264 crates, 44.3 MB). after.sh (-> after/, after.log) and clippy.sh (-> clippy.log) wait or run.

**Next.** 1. When the queue is done: after-numbers, sandbox diff, fix what verify finds for e1ac323, first report.
2. Compile and test everything above e1ac323 (sync.sh, then verify.sh in ~/.cache/tm/v), break each new test once.
3. Build the package once from a local clone with a local tag (never tag in this repository: tags are shared).
4. Second report; delete ~/.cache/tm/{v,base} and any target/.

# Hand-off: making Trellis usable in pieces

**Goal.** Steps 1, 3, 4, 5, 6, 7, 8, 10 of PLAN.md (section 7), one commit each, on branch `pieces` (base dev 009da29);
plus `systemd/trellis-portals.conf`; plus, last, a package recipe in the repository that builds from a git tag with the
everyday programs as real dependencies (from ~/.cache/trellis-agents/easy/AUDIT.md; propose them, publish nothing).
Two reports: after steps 1-5 with a full verify.sh, and at the end. No push, install, reload; don't edit STATUS.md.

**Worktree.** .claude/worktrees/agent-a3f3ab937a69d520c. Builds run in copies: ~/.cache/tm/base (before), ~/.cache/tm/v
(state e1ac323 = steps 1-5). Delete both at the end. Scripts: bin/ here (commit.sh, sync.sh, before.sh, verify1.sh, dump.sh).

**Commits.** b0681b2 dependency test | b4df509 portals.conf | 4858720 sandbox without proto | 0a5f2ec features of speak, mcp |
e1ac323 preview feature  <- first merge point | 918c870 trellis-draw | a8a775d trellis-tray | 37253ff trellis-notify |
d726c20 trellis-lock | d1cf9ae DesktopSource | then packaging/arch/PKGBUILD + scripts/check-package.sh (see git log)

**Proved.** check-deps.sh refuses three forbidden edges; portal behaviour with and without the file (portal/none.txt, conf.txt).

**NOT proved.** Nothing after b4df509 has been compiled or tested yet. That the sandbox rules are the same is claimed in
4858720 and still has to be shown (dump.sh before/after). No sizes or crate counts measured except cargo tree (before/tree.txt).

**Running in the queue.** before.sh (-> before/), verify1.sh (-> verify1.log, last line "verify exit N").

**Next.** 1. When the queue is done: after-numbers, sandbox diff, fix what verify finds for e1ac323, first report.
2. Compile and test everything above e1ac323 (sync.sh, then verify.sh in ~/.cache/tm/v), break each new test once.
3. Build the package once from a local clone with a local tag (never tag in this repository: tags are shared).
4. Second report; delete ~/.cache/tm/{v,base} and any target/.

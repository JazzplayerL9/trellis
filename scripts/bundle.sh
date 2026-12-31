#!/bin/bash
# Full check of the release candidate, then dev + push, then the package. Never installs.
S=/tmp/claude-1000/s/638389799137/scratchpad; R=~/Projects/TrellisDesktop; W=$R/.claude/worktrees/step0
export CARGO_BUILD_JOBS=4; cd $W || exit 1
[ "$(df --output=avail -BG / | tail -1 | tr -dc 0-9)" -ge 80 ] || { echo "DISK LOW: cargo clean in old worktrees first"; exit 1; }
[ -z "$(git status --short)" ] && [ -z "$(git -C $R status --short | grep -v '^??')" ] || { echo "TREE NOT CLEAN"; exit 1; }
H=$(git rev-parse HEAD); RUSTDOCFLAGS="-D warnings" cargo doc -q --workspace --no-deps --offline > $S/doc-bundle.log 2>&1 || { echo "DOCS FAILED"; grep -A6 "^error" $S/doc-bundle.log | head -30; exit 1; }
./scripts/verify.sh > $S/verify-bundle.log 2>&1 || { echo "CHECK FAILED"; grep -nE "^error|FAILED|panicked" $S/verify-bundle.log | head -12; exit 1; }
[ "$(git rev-parse HEAD)" = "$H" ] && [ -z "$(git status --short)" ] || { echo "CHANGED MEANWHILE"; exit 1; }
echo "check passed $(date +%T)"; git -C $R merge -q --ff-only $H && git -C $R push -q origin dev && echo "pushed $(git -C $R log --oneline -1)" || exit 1
[ -n "$NOPKG" ] || $S/pkg.sh | tail -4; date +%T

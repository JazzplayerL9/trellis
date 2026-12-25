#!/bin/sh
# Canonical TrellisDesktop verification gate. Run before every commit and at every handoff.
# Exits non-zero on the first failure. Pass --online to allow cargo network fetches.
set -eu

cd "$(dirname "$0")/.."

OFFLINE="--offline"
if [ "${1:-}" = "--online" ]; then
    OFFLINE=""
fi

echo "==> crate boundaries"
./scripts/check-deps.sh

echo "==> cargo fmt --check"
cargo fmt --all --check

echo "==> cargo clippy (all targets, all features, -D warnings)"
cargo clippy --workspace --all-targets --all-features $OFFLINE -- -D warnings

# One package's tests cannot have cargo build another one's programs. With the variable set, a
# test that needs them fails instead of being skipped.
echo "==> cargo build (programs that tests run)"
cargo build $OFFLINE -p trellis-sandbox -p trellis-web --bins

echo "==> cargo test"
TRELLIS_PROGRAMS_BUILT=1 cargo test --workspace $OFFLINE

echo "==> cargo doc (-D warnings)"
RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps $OFFLINE

echo "==> all checks passed"

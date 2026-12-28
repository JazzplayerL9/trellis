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

echo "==> package recipe"
./scripts/check-package.sh

echo "==> cargo fmt --check"
cargo fmt --all --check

echo "==> cargo clippy (all targets, all features, -D warnings)"
cargo clippy --workspace --all-targets --all-features $OFFLINE -- -D warnings

# What `--all-features` and the default build do not cover: each piece without its features.
echo "==> cargo clippy (pieces without their features)"
for piece in "trellis-draw" "trellis-speak" "trellis-speak --features profiles" \
    "trellis-mcp" "trellis-mcp --features launch"; do
    # shellcheck disable=SC2086
    cargo clippy -p $piece --no-default-features --all-targets $OFFLINE -- -D warnings
done

# One package's tests cannot have cargo build another one's programs. With the variable set, a
# test that needs them fails instead of being skipped.
echo "==> cargo build (programs that tests run)"
cargo build $OFFLINE -p trellis-sandbox -p trellis-web --bins

echo "==> cargo test (build)"
cargo test --workspace --no-run $OFFLINE

# A test must never reach the desktop it is run from. Should one start a program without giving
# it a display of its own, that program finds neither a display nor the session bus here.
echo "==> cargo test"
NOWHERE="$(mktemp -d)"
trap 'rm -rf "$NOWHERE"' EXIT
env -u DISPLAY -u WAYLAND_SOCKET WAYLAND_DISPLAY="$NOWHERE/no-display" \
    DBUS_SESSION_BUS_ADDRESS="unix:path=$NOWHERE/no-bus" XDG_RUNTIME_DIR="$NOWHERE" \
    TRELLIS_PROGRAMS_BUILT=1 cargo test --workspace $OFFLINE

echo "==> cargo doc (-D warnings)"
RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps $OFFLINE

echo "==> all checks passed"

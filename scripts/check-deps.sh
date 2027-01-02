#!/bin/sh
# Fails when a crate gains a dependency its row does not allow (AGENTS.md, Rule #11: every piece
# stays usable without the rest). Run by verify.sh; offline and under a second.
#
# Only normal dependencies count, optional ones included: what tests and build scripts use never
# reaches the person who takes one piece. To add an edge on purpose, add it to the table here, in
# the same commit, and say why there.
set -eu

cd "$(dirname "$0")/.."

# Own name for the program text, so that python reads the metadata from stdin.
RULES='
import json, sys

# Workspace crate: the workspace crates it may depend on. Tools first, then libraries, then
# programs. Nothing depends on a program.
ALLOW = {
    # Tools: nothing of ours.
    "trellis-draw": set(),
    "trellis-sandbox": set(),  # a security boundary, meant to be read as a whole
    "trellis-test-support": set(),
    # The common crate.
    "trellis-proto": set(),
    # Libraries.
    "trellis-notify": {"trellis-draw"},
    "trellis-tray": {"trellis-draw"},
    "trellis-client": {"trellis-proto"},
    "trellis-clip": {"trellis-proto", "trellis-sandbox"},  # a program as well; it confines itself
    "trellis-pointer": {"trellis-proto"},
    "trellis-layout": {"trellis-proto"},
    "trellis-layout-script": {"trellis-layout", "trellis-proto"},
    "trellis-mcp": {"trellis-client", "trellis-proto", "trellis-sandbox"},
    "trellis-rhai-host": {"trellis-proto", "trellis-values"},
    "trellis-shot": {"trellis-client", "trellis-proto"},
    "trellis-speak": {"trellis-proto"},
    "trellis-machine": set(),
    "trellis-values": set(),
    "trellis-watch": set(),
    "trellis-web": set(),
    "trellis-workbench": {"trellis-client", "trellis-mcp", "trellis-proto", "trellis-sandbox"},
    "trellis-lock": {"trellis-draw", "trellis-proto"},  # a program as well
    # Programs.
    "trellis-ai": {
        "trellis-client", "trellis-mcp", "trellis-proto",
        "trellis-sandbox",  # the shield of the programs it starts
        "trellis-shot",
        "trellis-speak",  # the note on tone of the chosen voice; not the speech model
        "trellis-workbench",
    },
    "trellis-boot-guard": {"trellis-proto"},
    "trellis-comp": {
        "trellis-draw",  # the titles in the tabs above a window group
        "trellis-layout", "trellis-layout-script", "trellis-pointer", "trellis-proto", "trellis-watch",
    },
    "trellis-settings": {"trellis-proto", "trellis-speak"},
    "trellis-shell": {
        "trellis-draw", "trellis-layout", "trellis-layout-script", "trellis-lock", "trellis-notify", "trellis-proto",
        "trellis-machine", "trellis-rhai-host", "trellis-tray", "trellis-values", "trellis-watch",
        "trellis-sandbox",  # the clipboard window protects itself like the keeper
    },
    "trellis-supervisor": {"trellis-machine", "trellis-proto", "trellis-sandbox", "trellis-watch", "trellis-web"},
    "trellis-workshop": {"trellis-client", "trellis-proto", "trellis-shot"},
}

# External crate: the only workspace crates that may name it. Heavy ones, and ones that tie a
# piece to a compositor, a toolkit or a model.
ONLY = {
    "cadenzia": {"trellis-speak"},
    "eframe": {"trellis-settings", "trellis-shell"},
    "egui": {"trellis-settings", "trellis-shell"},
    "harfrust": {"trellis-draw"},
    "landlock": {"trellis-sandbox"},
    "rhai": {"trellis-layout-script", "trellis-rhai-host"},  # layouts need no widgets, database or clock
    "rusqlite": {"trellis-rhai-host"},
    "seccompiler": {"trellis-sandbox"},
    "skrifa": {"trellis-draw"},
    "smithay": {"trellis-comp"},
    "smithay-client-toolkit": {"trellis-lock", "trellis-shell"},
}

packages = json.load(sys.stdin)["packages"]
ours = {package["name"] for package in packages}
bad = []
for package in packages:
    name = package["name"]
    if name not in ALLOW:
        bad.append(f"{name} has no row in scripts/check-deps.sh")
        continue
    for dependency in package["dependencies"]:
        if dependency["kind"] is not None:  # "dev" or "build"
            continue
        other = dependency["name"]
        if other in ours and other not in ALLOW[name]:
            bad.append(f"{name} must not depend on {other}")
        if name not in ONLY.get(other, {name}):
            bad.append(f"{name} must not depend on {other}")
for line in sorted(set(bad)):
    print(f"boundary: {line}", file=sys.stderr)
sys.exit(1 if bad else 0)
'

metadata=$(cargo metadata --offline --format-version 1 --no-deps)
printf '%s\n' "$metadata" | python3 -c "$RULES"

#!/bin/sh
# Fails when the list of packaged programs forgets a program the workspace builds, or names one it does not.
# Run by verify.sh; offline and under a second.
set -eu

cd "$(dirname "$0")/.."

built=$(cargo metadata --no-deps --offline --format-version 1 | python3 -c '
import json, sys
for package in json.load(sys.stdin)["packages"]:
    for target in package["targets"]:
        if target["kind"] == ["bin"]:
            print(target["name"])
' | sort)
packaged=$(sort packaging/programs.txt)

if [ "$built" != "$packaged" ]; then
    printf 'built by the workspace:\n%s\n\nin packaging/programs.txt:\n%s\n' "$built" "$packaged"
    echo 'check-package: packaging/programs.txt is out of date' >&2
    exit 1
fi

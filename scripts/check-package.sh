#!/bin/sh
# Fails when the package recipe forgets a program the workspace builds, or names one it does not.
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
packaged=$(sed -n '/^_programs=(/,/^)/s/^    //p' packaging/arch/PKGBUILD | sort)

if [ "$built" != "$packaged" ]; then
    printf 'built by the workspace:\n%s\n\nin packaging/arch/PKGBUILD:\n%s\n' "$built" "$packaged"
    echo 'check-package: _programs in packaging/arch/PKGBUILD is out of date' >&2
    exit 1
fi

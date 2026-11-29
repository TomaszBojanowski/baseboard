#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
#
# Which programs have the code that writes to sysfs: the feature `write` of
# the core crate as cargo resolves it when it builds one program alone, as
# meson does (docs/PROJEKT.md §4, B1). Only the helper has it.
#
# Usage: write_code.py SOURCE_ROOT CARGO PACKAGE=yes|no…

import pathlib
import subprocess
import sys

CORE = "baseboard-core"
FEATURE = f'{CORE} feature "write"'


def features(root, cargo, package):
    """The tree from the core up to `package`, with the features used."""
    done = subprocess.run(
        [cargo, "tree", "--offline", "--manifest-path", root / "Cargo.toml",
         "--package", package, "--edges", "normal,build,features", "--invert", CORE],
        capture_output=True, text=True,
    )
    if done.returncode or CORE not in done.stdout:
        sys.exit(f"cargo tree of {package} failed:\n{done.stdout}{done.stderr}")
    return done.stdout


def main():
    root = pathlib.Path(sys.argv[1])
    cargo = sys.argv[2]
    failed = False
    for wanted in sys.argv[3:]:
        package, _, expected = wanted.partition("=")
        tree = features(root, cargo, package)
        found = "yes" if FEATURE in tree else "no"
        if found != expected:
            print(f"{package}: code that writes to sysfs: {found}, not {expected} (B1)")
            print(tree)
            failed = True
    if failed or len(sys.argv) < 4:
        return 1
    print(f"the code that writes to sysfs is where it belongs: {' '.join(sys.argv[3:])}")
    return 0


sys.exit(main())

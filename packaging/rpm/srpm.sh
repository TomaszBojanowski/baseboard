#!/bin/sh
# SPDX-License-Identifier: GPL-3.0-or-later
#
# The source package of baseboard-helper from the commit that is checked
# out: the sources (Source0), the Rust crates of the helper from crates.io
# in the versions of Cargo.lock (Source1), and baseboard-helper.spec with
# the version of meson.build. Only this step needs the network; the package
# is built without it.
#
#   sh packaging/rpm/srpm.sh OUTDIR
#
# Needs git, cargo, tar, xz and rpmbuild.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
repo=$(cd "$here/../.." && pwd)
out=$(cd "$1" && pwd)

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

# COPR runs this as root in a clone of another user, which git refuses
# without safe.directory.
git="git -c safe.directory=$repo -C $repo"

# From the commit, as the sources are.
version=$($git show HEAD:meson.build | sed -n "s/^  version: '\(.*\)',\$/\1/p")
case $version in
    '' | *[!0-9.]*)
        echo "meson.build: no single version of the project found" >&2
        exit 1
        ;;
esac
spec=$work/baseboard-helper.spec
sed "s/^Version:.*/Version:        $version/" "$here/baseboard-helper.spec" > "$spec"
if [ "$(rpmspec -q --srpm --queryformat '%{version}' "$spec")" != "$version" ]; then
    echo "baseboard-helper.spec: the version $version did not get into it" >&2
    exit 1
fi

$git archive --prefix="baseboard-$version/" --output="$work/baseboard-$version.tar.gz" HEAD
date=$($git log -1 --format=%ct HEAD)

tar -xzf "$work/baseboard-$version.tar.gz" -C "$work"
cd "$work/baseboard-$version"
# A lock file that does not match Cargo.toml must not be completed silently.
cargo metadata --locked --format-version 1 > /dev/null
sed -i -f packaging/rpm/helper-only.sed Cargo.toml
cargo vendor --versioned-dirs vendor > /dev/null
# The same commit gives the same archive.
XZ_OPT=-9 tar --sort=name --mtime="@$date" --owner=0 --group=0 --numeric-owner \
    -cJf "$work/baseboard-helper-$version-vendor.tar.xz" vendor

rpmbuild -bs --define "_topdir $work/rpmbuild" --define "_sourcedir $work" \
    --define "_srcrpmdir $out" "$spec"

#!/bin/sh
# SPDX-License-Identifier: GPL-3.0-or-later
#
# The source package of baseboard-helper from the commit that is checked
# out: the sources (Source0), the Rust crates of the helper from crates.io
# in the versions of Cargo.lock (Source1), and baseboard-helper.spec with
# the version of meson.build. Only this step needs the network; the package
# is built without it.
#
#   sh packaging/rpm/srpm.sh [--test N] OUTDIR
#
# Without an option the release is that of the spec, for the tag of a
# release, whose entry in %changelog is written by hand. With --test N it
# is a package for tests, never for the COPR project of the releases:
# release 0.N.git<commit>, below the release of the same version, and an
# entry in %changelog that names it. Needs git, cargo, tar, xz and rpmbuild.
set -eu
test=
if [ "${1-}" = --test ]; then
    test=${2-}
    shift 2 || true
    case $test in
        '' | *[!0-9]*)
            echo "usage: sh packaging/rpm/srpm.sh [--test N] OUTDIR" >&2
            exit 2
            ;;
    esac
fi
[ $# -eq 1 ] || { echo "usage: sh packaging/rpm/srpm.sh [--test N] OUTDIR" >&2; exit 2; }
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
date=$($git log -1 --format=%ct HEAD)
spec=$work/baseboard-helper.spec
sed "s/^Version:.*/Version:        $version/" "$here/baseboard-helper.spec" > "$spec"
if [ -n "$test" ]; then
    commit=$($git rev-parse --short=7 HEAD)
    release=0.$test.git$commit
    # The packager of the last entry, and the day of the commit.
    packager=$(sed -n '/^%changelog/{n;s/^\* ... ... .. .... \(.*>\).*/\1/p;q}' "$spec")
    day=$(LC_ALL=C date -u -d "@$date" '+%a %b %d %Y')
    sed -i -e "s/^Release:.*/Release:        $release%{?dist}/" \
        -e "/^%changelog/a * $day $packager - $version-$release\\
- Package for tests of commit $commit, not a release\\
" "$spec"
    if [ "$(rpmspec -q --srpm --queryformat '%{release}' --undefine dist "$spec")" != "$release" ]; then
        echo "baseboard-helper.spec: the release $release did not get into it" >&2
        exit 1
    fi
fi
if [ "$(rpmspec -q --srpm --queryformat '%{version}' "$spec")" != "$version" ]; then
    echo "baseboard-helper.spec: the version $version did not get into it" >&2
    exit 1
fi

$git archive --prefix="baseboard-$version/" --output="$work/baseboard-$version.tar.gz" HEAD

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

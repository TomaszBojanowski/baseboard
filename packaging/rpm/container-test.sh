#!/bin/sh
# SPDX-License-Identifier: GPL-3.0-or-later
#
# The package of the helper in containers of Fedora, without changing the
# computer that runs this (docs/PROJEKT.md §7, M2.3 step 9; D86). Two
# packages for tests of the commit that is checked out, releases 0.1 and
# 0.2 (srpm.sh --test), are built without the network; then a container
# that runs systemd, the system bus and polkit installs the first,
# upgrades to the second and removes it. There is no motherboard in it:
# what the helper does with fans is for the tests and the trial on the
# hardware.
#
#   sh packaging/rpm/container-test.sh WORKDIR
#
# WORKDIR gets the packages and the logs. Needs podman, and what srpm.sh
# needs. srpm.sh and the two images get the network, for the crates and
# the packages of Fedora; the images stay for the next run (remove them
# with `podman rmi` after a change of BuildRequires). The builds and the
# test run without the network. Each check prints OK or FAILED; the exit
# code is the number of checks that failed.
set -u
release=45
base=registry.fedoraproject.org/fedora:$release
build_image=localhost/baseboard-rpmbuild:f$release
test_image=localhost/baseboard-systemd:f$release
container=baseboard-package-test

[ $# -eq 1 ] || { echo "usage: $0 WORKDIR" >&2; exit 2; }
mkdir -p "$1"
work=$(realpath "$1")
rm -rf "$work/srpms" "$work/rpmbuild" "$work/rpms"
mkdir -p "$work/srpms" "$work/rpms"

echo "== two source packages for tests"
for n in 1 2; do
    sh "$(dirname "$0")/srpm.sh" --test "$n" "$work/srpms" > "$work/srpm-$n.log" 2>&1 ||
        { echo "FAILED, see $work/srpm-$n.log"; exit 1; }
done
srpm1=$(cd "$work/srpms" && ls ./*-0.1.git*.src.rpm)
srpm2=$(cd "$work/srpms" && ls ./*-0.2.git*.src.rpm)

image() {
    name=$1
    shift
    podman image exists "$name" && return 0
    echo "== the image $name"
    podman rm -f baseboard-image > /dev/null 2>&1
    podman run --name baseboard-image -v "$work/srpms:/srpms:Z,ro" "$base" \
        sh -c "$*" > "$work/image.log" 2>&1 || { echo "FAILED, see $work/image.log"; exit 1; }
    podman commit -q baseboard-image "$name" > /dev/null
    podman rm baseboard-image > /dev/null
}

image "$build_image" "dnf -y install rpm-build rpmlint 'dnf-command(builddep)' &&
    dnf -y builddep /srpms/$srpm1"
image "$test_image" "dnf -y install systemd dbus-broker dbus-common polkit findutils"

# %check once is enough: the second is the same code.
echo "== two packages, without the network"
podman run --rm --network=none -v "$work:/work:Z" "$build_image" sh -c "
    rpmbuild --rebuild --define '_topdir /work/rpmbuild' /work/srpms/$srpm1 &&
    rpmbuild --rebuild --nocheck --define '_topdir /work/rpmbuild' /work/srpms/$srpm2
" > "$work/build.log" 2>&1 || { echo "FAILED, see $work/build.log"; exit 1; }
for rpm in "$work"/rpmbuild/RPMS/x86_64/baseboard-helper-[0-9]*.rpm; do
    cp "$rpm" "$work/rpms/"
done
first=$(cd "$work/rpms" && ls | grep -- '-0\.1\.git')
second=$(cd "$work/rpms" && ls | grep -- '-0\.2\.git')
[ -n "$first" ] && [ -n "$second" ] || { echo "FAILED: not two packages"; exit 1; }
echo "   $first"
echo "   $second"
# Its findings are for the one who reads them; the test goes on.
podman run --rm --network=none -v "$work:/work:Z" "$build_image" sh -c "
    rpmlint /work/srpms/$srpm2 /work/rpmbuild/RPMS/x86_64/*-0.2.git*.rpm
" > "$work/rpmlint.log" 2>&1
echo "   rpmlint: $(tail -n 1 "$work/rpmlint.log"), see $work/rpmlint.log"

echo "== install, upgrade and remove, without the network"
podman rm -f "$container" > /dev/null 2>&1
# The helper in it must not see the hardware of this computer: no board,
# no hwmon device, no DMI.
podman run -d --name "$container" --systemd=always --network=none \
    --security-opt mask=/sys/devices/platform:/sys/class/hwmon:/sys/devices/virtual/dmi:/sys/class/dmi \
    -v "$work/rpms:/rpms:Z,ro" "$test_image" /usr/sbin/init > /dev/null
trap 'podman rm -f "$container" > /dev/null 2>&1' EXIT

failed=0
inside() {
    podman exec "$container" sh -c "$1"
}
check() {
    if out=$(inside "$2" 2>&1); then
        echo "OK      $1"
    else
        echo "FAILED  $1"
        printf '%s\n' "$out" | sed 's/^/        /'
        failed=$((failed + 1))
    fi
}

dbus=me.bojanowski.Baseboard.Helper
property="busctl --system get-property $dbus /me/bojanowski/Baseboard/Helper me.bojanowski.Baseboard.Fans1 ApiVersion"
dnf="dnf -y -q --disablerepo='*'"

check "systemd has started" "for i in \$(seq 60); do
    case \$(systemctl is-system-running 2>/dev/null) in running | degraded) exit 0 ;; esac
    sleep 1
done; exit 1"
# Without root on the computer the container cannot give polkitd its user
# and capabilities; as root it reads the actions the same way.
inside "mkdir -p /etc/systemd/system/polkit.service.d &&
    printf '[Service]\nUser=\nGroup=\nAmbientCapabilities=\n' > /etc/systemd/system/polkit.service.d/container.conf &&
    systemctl daemon-reload"
# The bus and polkit run before the package comes, as on a desktop.
check "the bus and polkit run" "busctl --system list > /dev/null && systemctl start polkit.service"
check "polkit does not know the actions yet" \
    "pkaction --action-id org.freedesktop.policykit.exec > /dev/null && ! pkaction --action-id me.bojanowski.Baseboard.fans.control"

check "install $first" "$dnf install /rpms/$first"
check "the files are as packaged" "rpm -V baseboard-helper"
check "systemd knows the unit" "systemctl cat baseboard-helper.service > /dev/null"
check "polkit knows both actions, without a reload" \
    "sleep 2; pkaction --action-id me.bojanowski.Baseboard.fans.control && pkaction --action-id me.bojanowski.Baseboard.fans.restore-auto"
check "the bus starts the helper, without a reload" "$property | grep -qx 'u 2'"
check "the service runs" "systemctl is-active baseboard-helper.service"
check "the helper sees no board" \
    "journalctl -u baseboard-helper.service --no-pager | grep -q 'no board profile'"
inside "systemd-analyze security baseboard-helper.service --no-pager | tail -n 1" | sed 's/^/        /'

before=$(inside "systemctl show -P MainPID baseboard-helper.service")
check "upgrade to $second" "$dnf upgrade /rpms/$second"
check "the upgrade has started the helper again" \
    "[ \"\$(systemctl show -P MainPID baseboard-helper.service)\" != $before ] && systemctl is-active baseboard-helper.service"
check "the upgraded helper answers" "$property | grep -qx 'u 2'"

# A lock that the removal must not clear first and that goes with the
# package (D149); a file that cannot be read locks all the same.
inside "echo '{' > /run/baseboard/emergency"
inside "journalctl -u baseboard-helper.service --no-pager" > "$work/journal.log" 2>&1
check "remove the package, which says that the lock stays" \
    "$dnf remove baseboard-helper 2>&1 | tee /dev/stderr | grep -q 'the emergency lock stays'"
check "the service is gone" "! systemctl cat baseboard-helper.service > /dev/null 2>&1"
check "/run/baseboard is gone" "! test -e /run/baseboard"
check "no file of Baseboard is left" \
    "! find / -xdev -iname '*baseboard*' -not -path '/var/log/*' -not -path '/var/lib/dnf/*' -print | grep ."
check "polkit does not know the actions any more" "! pkaction --action-id me.bojanowski.Baseboard.fans.control"
check "the bus does not start the helper any more" \
    "! busctl --system call org.freedesktop.DBus /org/freedesktop/DBus org.freedesktop.DBus ListActivatableNames | grep -q $dbus"

echo "== $failed failed"
exit "$failed"

#!/bin/sh
# SPDX-License-Identifier: GPL-3.0-or-later
#
# The package of the helper in containers of Fedora, without changing the
# computer that runs this (docs/PROJEKT.md §7, M2.3 step 9; D86). The RPM
# is built from a source package without the network, twice with
# different releases; then a container that runs systemd, the system bus
# and polkit installs the first, upgrades to the second and removes it.
# There is no motherboard in it: what the helper does with fans is for the
# tests and the trial on the hardware.
#
#   sh packaging/rpm/container-test.sh SRPM WORKDIR
#
# WORKDIR gets the packages and the logs. Needs podman. Only the two images
# get the network, for the packages of Fedora; they stay for the next run
# (remove them with `podman rmi` after a change of BuildRequires). The
# builds and the test run without the network. Each check prints OK or
# FAILED; the exit code is the number of checks that failed.
set -u
release=45
base=registry.fedoraproject.org/fedora:$release
build_image=localhost/baseboard-rpmbuild:f$release
test_image=localhost/baseboard-systemd:f$release
container=baseboard-package-test

[ $# -eq 2 ] || { echo "usage: $0 SRPM WORKDIR" >&2; exit 2; }
srpm=$(realpath "$1")
mkdir -p "$2"
work=$(realpath "$2")
rm -rf "$work/rpmbuild" "$work/rpms"
mkdir -p "$work/rpms"

image() {
    name=$1
    shift
    podman image exists "$name" && return 0
    echo "== the image $name"
    podman rm -f baseboard-image > /dev/null 2>&1
    podman run --name baseboard-image -v "$(dirname "$srpm"):/srpm:Z,ro" "$base" \
        sh -c "$*" > "$work/image.log" 2>&1 || { echo "FAILED, see $work/image.log"; exit 1; }
    podman commit -q baseboard-image "$name" > /dev/null
    podman rm baseboard-image > /dev/null
}

image "$build_image" "dnf -y install rpm-build 'dnf-command(builddep)' &&
    dnf -y builddep /srpm/$(basename "$srpm")"
image "$test_image" "dnf -y install systemd dbus-broker dbus-common polkit findutils"

# The second package is the same with a higher release: %%dist gets ".1".
echo "== two packages, without the network"
podman run --rm --network=none -v "$srpm:/in.src.rpm:Z,ro" -v "$work:/work:Z" "$build_image" sh -c "
    rpmbuild --rebuild --define '_topdir /work/rpmbuild' /in.src.rpm &&
    rpmbuild --rebuild --nocheck --define '_topdir /work/rpmbuild' --define 'dist .fc$release.1' /in.src.rpm
" > "$work/build.log" 2>&1 || { echo "FAILED, see $work/build.log"; exit 1; }
for rpm in "$work"/rpmbuild/RPMS/x86_64/baseboard-helper-[0-9]*.rpm; do
    cp "$rpm" "$work/rpms/"
done
second=$(cd "$work/rpms" && ls | grep "\.fc$release\.1\.")
first=$(cd "$work/rpms" && ls | grep -v "\.fc$release\.1\.")
[ -n "$first" ] && [ -n "$second" ] || { echo "FAILED: not two packages"; exit 1; }
echo "   $first"
echo "   $second"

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

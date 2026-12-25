#!/bin/sh
# SPDX-License-Identifier: GPL-3.0-or-later
#
# The package of the helper from COPR in a clean container of Fedora, with
# the commands of the website: enable the repository, install, look at the
# files, remove, remove the repository. Run it after the build in COPR has
# ended and before `main` is pushed (docs/PROJEKT.md §10.7, D164). The
# computer that runs this is not changed.
#
#   sh packaging/rpm/copr-test.sh OWNER/PROJECT [FEDORA]
#
# FEDORA is the release of the container: 44, 45 (the default) or rawhide.
# Needs podman and the network. Each check prints OK or FAILED; the exit
# code is the number of checks that failed. What the installed helper does
# on the bus is for container-test.sh.
set -u
case ${1-} in
    */*) project=$1 ;;
    *) echo "usage: sh packaging/rpm/copr-test.sh OWNER/PROJECT [FEDORA]" >&2; exit 2 ;;
esac
release=${2-45}
container=baseboard-copr-test

podman rm -f "$container" > /dev/null 2>&1
trap 'podman rm -f "$container" > /dev/null 2>&1' EXIT
# The helper in it must not see the hardware of this computer: its removal
# runs --restore-all.
podman run -d --name "$container" --pull=newer \
    --security-opt mask=/sys/devices/platform:/sys/class/hwmon:/sys/devices/virtual/dmi:/sys/class/dmi \
    "registry.fedoraproject.org/fedora:$release" sleep infinity > /dev/null || exit 1

failed=0
inside() {
    podman exec "$container" sh -c "$1"
}
check() {
    if out=$(inside "$2" 2>&1); then
        echo "OK      $1"
    else
        echo "FAILED  $1"
        printf '%s\n' "$out" | tail -n 20 | sed 's/^/        /'
        failed=$((failed + 1))
    fi
}

repo="/etc/yum.repos.d/_copr:*.repo"
# Everything of the package and of the project, without what dnf keeps for
# itself (cache, logs, history).
traces="find / -xdev \( -path /proc -o -path /sys -o -path /var/cache -o -path /var/log -o -path /var/lib/dnf -o -path /usr/lib/sysimage \) -prune -o -iname '*baseboard*' -print"

echo "== $project on Fedora $release"
check "dnf has the copr command" "dnf -y install 'dnf-command(copr)'"
check "nothing of Baseboard is there before" "test -z \"\$($traces)\""

check "dnf copr enable" "dnf -y copr enable $project"
check "the repository checks the signatures" "grep -qx 'gpgcheck=1' $repo"
check "dnf install" "dnf -y install baseboard-helper"
[ "$failed" -eq 0 ] || { echo "== stopped: $failed failed"; exit "$failed"; }
echo "   $(inside "rpm -q baseboard-helper")"
check "it comes from this project" "dnf -q repoquery --installed --queryformat '%{from_repo}\n' baseboard-helper |
    grep -qi \"^copr:.*:\$(echo $project | sed 's/^@/group_/; s,/,:,')\$\""
check "it is signed" "rpm -q --queryformat '%{RSAHEADER:pgpsig}%{OPENPGP:pgpsig}\n' baseboard-helper | grep -qi 'key id\|key fingerprint'"
check "the files are as in the package" "rpm -V baseboard-helper"
check "the helper, its unit, bus, polkit and profile files are there" "for file in \
    /usr/libexec/baseboard-helper \
    /usr/lib/systemd/system/baseboard-helper.service \
    /usr/share/dbus-1/system-services/me.bojanowski.Baseboard.Helper.service \
    /usr/share/dbus-1/system.d/me.bojanowski.Baseboard.Helper.conf \
    /usr/share/polkit-1/actions/me.bojanowski.Baseboard.policy \
    /usr/share/baseboard/boards/ms-7e61.toml; do
    test -s \$file || { echo \"\$file is missing\"; exit 1; }
done"
check "the libraries of the helper are there" "! ldd /usr/libexec/baseboard-helper | grep 'not found'"

check "dnf remove" "dnf -y remove baseboard-helper && ! rpm -q baseboard-helper"
check "dnf copr remove" "dnf -y copr remove $project"
check "the repository is gone" "! ls $repo"
check "no file is left" "left=\$($traces); echo \"\$left\"; test -z \"\$left\""
echo "   left, as the website says: $(inside "rpm -qa 'gpg-pubkey*' --queryformat '%{summary}\n'" | grep -i copr || echo "no key of COPR")"

echo "== $failed failed"
exit "$failed"

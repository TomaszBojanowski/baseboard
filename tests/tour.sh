#!/bin/sh
# SPDX-License-Identifier: GPL-3.0-or-later
#
# The tour of the app (crates/app/src/tour.rs, debug builds) from the fake
# sysfs trees in tests/fixtures, on an invisible X server: every page and
# subpage, every large number and clickable row, the main menu and its
# dialogs, the clipboard. Fails when a check of the tour fails (also when
# something expected is missing), when the app does not finish it, or when
# GTK or GLib print any warning or error.
#
# The app runs on a private session bus on which nothing can be activated
# (no second document portal), which is also its system bus, so that it
# never reaches a system helper that is installed here (some scenarios have
# a fake one there, which writes to a copy of a fake tree), with its own
# runtime, configuration and cache folders and the settings in memory: it
# touches neither the session nor the files of the user who runs the tests.
#
# With BASEBOARD_TOUR_GDB=1 (set in CI) the app runs under gdb with GLib
# criticals fatal: at the first critical or crash the log of the scenario
# gets the backtraces of every thread, and a scenario that stops on the
# race in the icon cache of GTK runs once more (gtk_icon_race). A failed
# scenario ends with its name and the last step of the tour it printed.
#
# Usage: tour.sh BINARY. `meson test` sets GSETTINGS_SCHEMA_DIR,
# BASEBOARD_BOARDS_DIR and BASEBOARD_LOCALEDIR.
set -eu
binary=$1
fixtures=$(cd "$(dirname "$0")" && pwd)/fixtures
gdb=${BASEBOARD_TOUR_GDB:-}

# Without a tool the tour is skipped (77), but never under
# BASEBOARD_TESTS_STRICT=1, which `meson test` sets (docs/PROJEKT.md §8).
for tool in xvfb-run dbus-run-session timeout; do
    if ! command -v "$tool" > /dev/null; then
        echo "$tool not found: the tour cannot run"
        [ "${BASEBOARD_TESTS_STRICT:-}" = 1 ] && exit 1
        exit 77
    fi
done
if ! python3 -c 'import dbus.mainloop.glib, gi.repository.GLib' 2> /dev/null; then
    echo "dbus-python or PyGObject not found: the fake helper cannot run"
    [ "${BASEBOARD_TESTS_STRICT:-}" = 1 ] && exit 1
    exit 77
fi
if [ "$gdb" = 1 ] && ! command -v gdb > /dev/null; then
    echo "gdb not found: BASEBOARD_TOUR_GDB=1 needs it"
    exit 1
fi

work=$(mktemp -d)

# xvfb-run does not wait for the end of its Xvfb, which writes the cache of
# Mesa to the folder of the scenario as it ends: up to ten seconds for every
# process that has the folder in its environment. A folder that stays is no
# failure of the tour.
clean_up() {
    for _ in $(seq 100); do
        grep -qsF "$work" /proc/[0-9]*/environ || break
        sleep 0.1
    done
    rm -rf "$work" || echo "== WARNING: $work could not be removed"
}
trap clean_up EXIT
printf '%s\n' \
    '<busconfig>' \
    '  <type>session</type>' \
    '  <listen>unix:tmpdir=/tmp</listen>' \
    '  <auth>EXTERNAL</auth>' \
    '  <policy context="default">' \
    '    <allow send_destination="*" eavesdrop="true"/>' \
    '    <allow eavesdrop="true"/>' \
    '    <allow own="*"/>' \
    '  </policy>' \
    '</busconfig>' > "$work/bus.conf"
# The system bus of the app is the private bus too. With a helper
# (BASEBOARD_TOUR_HELPER) the fake one of tests/fake_helper.py is on it
# first, for the tree of the scenario.
# shellcheck disable=SC2016 # the variables of that script, not of this one
printf '%s\n' \
    'export DBUS_SYSTEM_BUS_ADDRESS="$DBUS_SESSION_BUS_ADDRESS"' \
    '[ -n "$BASEBOARD_TOUR_HELPER" ] || exec "$@"' \
    'ready=$XDG_RUNTIME_DIR/helper' \
    'python3 "$BASEBOARD_TOUR_HELPER" "$BASEBOARD_SYSFS_ROOT" \' \
    '    "$BASEBOARD_BOARDS_DIR/ms-7e61.toml" > "$ready" &' \
    'helper=$!' \
    'for _ in $(seq 100); do grep -q ready "$ready" && break; sleep 0.1; done' \
    'status=0' \
    '"$@" || status=$?' \
    'kill "$helper"' \
    'exit "$status"' > "$work/system-bus.sh"

# For BASEBOARD_TOUR_GDB=1: when the app stops on a signal (a fatal
# critical, a crash) gdb prints the backtraces of every thread and ends with
# status 1; otherwise it ends with the status of the app. No symbols are
# downloaded during the tour.
if [ "$gdb" = 1 ]; then
    # shellcheck disable=SC2016 # gdb's own variables, not the shell's
    printf '%s\n' \
        'set debuginfod enabled off' \
        'set pagination off' \
        'set print thread-events off' \
        'handle SIGPIPE nostop noprint pass' \
        'run' \
        'if $_isvoid($_exitcode)' \
        '  echo == the app stopped; the backtraces of every thread:\n' \
        '  thread apply all bt' \
        '  kill' \
        '  quit 1' \
        'end' \
        'quit $_exitcode' > "$work/gdb.cmd"
fi

failed=0
retried=

# The one crash that is not the app's own: a race in the icon cache of GTK
# 4.24 (https://gitlab.gnome.org/GNOME/gtk/-/work_items/8286). The main
# thread takes a reference on an icon in icon_cache_lookup() while another
# thread finalizes the same icon. Under gdb a scenario whose log shows
# exactly this runs once more, with a warning; every other failure, and
# this one a second time, fails the tour. `gtk_icon_race LOG` holds when the
# only warning in LOG is this critical, no check of the tour failed before
# it, and the backtraces have the same icon in g_object_ref() under
# icon_cache_lookup() in the main thread and in
# gtk_icon_paintable_finalize() in another thread.
gtk_icon_race() {
    [ "$gdb" = 1 ] || return 1
    grep -q '^baseboard: tour: FAILED' "$1" && return 1
    [ "$(grep -Ec -- '-(WARNING|CRITICAL|ERROR) \*\*' "$1")" = 1 ] || return 1
    grep -Fq "GLib-GObject-CRITICAL **" "$1" || return 1
    grep -Fq "object_ref: assertion '!object_already_finalized' failed" "$1" || return 1
    awk '
        /^Thread [0-9]+ \(Thread / { main = ($2 == 1) }
        main && / icon_cache_lookup \(/ { lookup = 1 }
        main && match($0, / g_object_ref \(_object=0x[0-9a-f]+/) {
            taken = substr($0, RSTART + 23, RLENGTH - 23)
        }
        !main && match($0, / gtk_icon_paintable_finalize \(object=0x[0-9a-f]+/) {
            finalized = substr($0, RSTART + 37, RLENGTH - 37)
        }
        END { exit !(lookup && taken != "" && taken == finalized) }
    ' "$1"
}

# The v1 tree with the processor at 93 °C, close to its limit of 95 °C in
# the profile: the status sentence warns of it (docs/PROJEKT.md §5.1).
cp -RP "$fixtures/sysfs-ms7e61-v1" "$work/sysfs-ms7e61-hot"
echo 93000 > "$work/sysfs-ms7e61-hot/devices/platform/nct6683.2592/hwmon/hwmon7/temp1_input"

# tour TREE LANGUAGE LOCALE SIZE CURVES; CURVES is how many fans of the
# tree open their curve.
tour() {
    tree=$1 language=$2 locale=$3 size=$4 curves=$5
    name=$tree-$language-$size
    home=$work/$name
    root=$fixtures/sysfs-ms7e61-$tree
    [ -d "$root" ] || root=$work/sysfs-ms7e61-$tree
    # The same for every run of a scenario with a helper.
    [ "$tree" = helper ] && root=$work/sysfs-ms7e61-helper
    hot=
    [ "$tree" = hot ] && hot=1
    helper=
    [ "$tree" = helper ] && helper=$(dirname "$fixtures")/fake_helper.py
    # Under gdb the app is slower.
    if [ "$gdb" = 1 ]; then
        set -- env G_DEBUG=fatal-criticals timeout 300 \
            gdb -q -batch -nx -iex 'set auto-load python-scripts off' \
            -iex 'set auto-load gdb-scripts off' -x "$work/gdb.cmd" --args "$binary"
    else
        set -- timeout 120 "$binary"
    fi
    try=1
    while :; do
        tour_once "$@"
        if [ -n "$problems" ] && [ "$try" = 1 ] && gtk_icon_race "$home/log"; then
            echo "== $name RETRIED: the race in the icon cache of GTK" \
                "(https://gitlab.gnome.org/GNOME/gtk/-/work_items/8286); the scenario runs once more"
            retried="$retried $name"
            try=2
            continue
        fi
        break
    done
    if [ -n "$problems" ]; then
        # The step that failed is the one after the last printed.
        last=$(grep '^baseboard: tour' "$home/log" | tail -n 1)
        echo "== $name FAILED:$problems last step of the tour: ${last:-none}"
        failed=1
    fi
}

# One run of the scenario of `tour` with the command "$@", in a home of its
# own; prints its log and sets `problems`.
tour_once() {
    # The fake helper writes to a tree of its own.
    if [ -n "$helper" ]; then
        rm -rf "$root"
        cp -RP "$fixtures/sysfs-ms7e61-v1" "$root"
        chmod u+w "$root"/devices/platform/nct6683.2592/hwmon/hwmon7/pwm* \
            "$root"/devices/platform/nct6683.2592/hwmon/hwmon7/temp1_input
    fi
    rm -rf "$home"
    mkdir -p "$home/runtime" "$home/config/gtk-4.0" "$home/data" "$home/cache" "$home/state"
    chmod 700 "$home/runtime"
    # The font of a GNOME session (its default, Adwaita Sans 11, with
    # grayscale antialiasing and slight hinting): without a session GTK on
    # X11 takes "Sans 10", and texts that break or are cut on the desktop
    # would fit here.
    printf '%s\n' '[Settings]' 'gtk-font-name=Adwaita Sans 11' 'gtk-xft-antialias=1' \
        'gtk-xft-hinting=1' 'gtk-xft-hintstyle=hintslight' 'gtk-xft-rgba=none' \
        > "$home/config/gtk-4.0/settings.ini"
    status=0
    env -u WAYLAND_DISPLAY -u DBUS_SESSION_BUS_ADDRESS \
        GDK_BACKEND=x11 GTK_A11Y=none NO_AT_BRIDGE=1 \
        ADW_DISABLE_PORTAL=1 GDK_DEBUG=no-portals GSETTINGS_BACKEND=memory \
        XDG_RUNTIME_DIR="$home/runtime" XDG_CONFIG_HOME="$home/config" \
        XDG_DATA_HOME="$home/data" XDG_CACHE_HOME="$home/cache" \
        XDG_STATE_HOME="$home/state" \
        LC_ALL="$locale" LANGUAGE="$language" \
        BASEBOARD_SYSFS_ROOT="$root" \
        BASEBOARD_DEBUG_SIZE="$size" BASEBOARD_DEBUG_SHOW_CONTENT=1 \
        BASEBOARD_DEBUG_TOUR=1 BASEBOARD_TOUR_CURVES="$curves" BASEBOARD_TOUR_HOT="$hot" \
        BASEBOARD_TOUR_HELPER="$helper" \
        xvfb-run -a -s "-screen 0 1920x1200x24" \
        dbus-run-session --config-file="$work/bus.conf" -- \
        sh "$work/system-bus.sh" "$@" > "$home/log" 2>&1 || status=$?
    echo "== $name"
    cat "$home/log"
    problems=
    [ "$status" -eq 0 ] || problems="$problems exit status $status;"
    grep -Eq -- '-(WARNING|CRITICAL|ERROR) \*\*' "$home/log" &&
        problems="$problems warnings of GTK or GLib;"
    grep -q '^baseboard: tour done$' "$home/log" ||
        problems="$problems the tour did not pass;"
}

# Every width of the pages (D67: one card a row at 1024 px, denser at
# 1200 px, the narrowest of 360 px; on X11 the window has 10 px more for
# its shadow) in both languages, on the three drivers (§5.5.2); the
# warning in the widest window.
tour v1 en C.UTF-8 1200x800 6
tour v1 en C.UTF-8 1034x800 6
tour v1 en C.UTF-8 370x720 6
tour hot en C.UTF-8 1850x1100 6
tour hwmon-next en C.UTF-8 1200x800 6
tour fedora-7.3.3 en C.UTF-8 1200x800 0
# With a helper that lets two fans be set.
tour helper en C.UTF-8 1200x800 6
tour helper en C.UTF-8 370x720 6
if locale -a | grep -qx 'pl_PL.utf8'; then
    tour v1 pl pl_PL.UTF-8 1200x800 6
    tour v1 pl pl_PL.UTF-8 1034x800 6
    tour v1 pl pl_PL.UTF-8 370x720 6
    tour hot pl pl_PL.UTF-8 1850x1100 6
    tour helper pl pl_PL.UTF-8 1034x800 6
    tour helper pl pl_PL.UTF-8 370x720 6
else
    echo "== no Polish locale (pl_PL.UTF-8): the tour runs in English only"
    [ "${BASEBOARD_TESTS_STRICT:-}" = 1 ] && failed=1
fi
if [ -n "$retried" ]; then
    echo "== WARNING: run twice for the race in the icon cache of GTK:$retried"
fi
exit $failed

#!/bin/sh
# SPDX-License-Identifier: GPL-3.0-or-later
#
# Runs a command, the tests of the app with widgets (`cargo test` of the
# package baseboard, test meson `cargo-test-app`), on an invisible X server
# (D145): GTK never opens a window on the desktop of whoever runs the
# tests, and they do not reach its session either: no Wayland, no session
# bus, no portals, no accessibility bus, settings in memory.
# crates/app/src/gtk_test.rs starts GTK only under this script
# (BASEBOARD_TEST_DISPLAY), so a plain `cargo test` skips the tests with
# widgets instead of opening windows.
#
# Without xvfb-run the tests with widgets cannot run: under
# BASEBOARD_TESTS_STRICT=1, which `meson test` sets, that fails
# (docs/PROJEKT.md §8, Z12); otherwise they are skipped (77).
#
# Usage: gtk-tests.sh COMMAND [ARGUMENT...]
set -eu
if ! command -v xvfb-run > /dev/null; then
    echo "xvfb-run not found: the tests with widgets run only on an invisible" \
        "X server; install xvfb-run and xauth (Fedora: xorg-x11-server-Xvfb" \
        "and xorg-x11-xauth)"
    [ "${BASEBOARD_TESTS_STRICT:-}" = 1 ] && exit 1
    exit 77
fi
# A runtime folder of its own: without a session bus GLib would look for
# one in the runtime folder of the user.
runtime=$(mktemp -d)
trap 'rm -rf "$runtime"' EXIT
chmod 700 "$runtime"
status=0
env -u WAYLAND_DISPLAY -u DBUS_SESSION_BUS_ADDRESS \
    XDG_RUNTIME_DIR="$runtime" \
    GDK_BACKEND=x11 GTK_A11Y=none NO_AT_BRIDGE=1 \
    ADW_DISABLE_PORTAL=1 GDK_DEBUG=no-portals GSETTINGS_BACKEND=memory \
    BASEBOARD_TEST_DISPLAY=xvfb \
    xvfb-run -a -s "-screen 0 1920x1200x24" "$@" || status=$?
exit "$status"

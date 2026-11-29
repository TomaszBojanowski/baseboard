// SPDX-License-Identifier: GPL-3.0-or-later

//! How long the helper runs (docs/PROJEKT.md §3.5.5): until nobody has
//! called it for a while, the bus is gone, or it panics.

use std::pin::Pin;
use std::task::{Context, Waker};
use std::time::{Duration, Instant};

use baseboard_core::helper::NAME;
use zbus::Connection;

use crate::watchdog::Watchdog;

/// For calls that came in just before the name was released: they were
/// meant for this process and get their answers.
const SETTLE: Duration = Duration::from_millis(200);

/// From now on a panic in any thread ends the process (B3 b). The runtime
/// of zbus would catch it in the task of a call and go on without an
/// answer. A hook and not `panic = "abort"` of a cargo profile, which would
/// be for the app too and which `cargo test` ignores (D126).
pub fn abort_on_panic() {
    let report = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        report(info);
        std::process::abort();
    }));
}

/// Returns when the connection had no traffic for `idle`, after releasing
/// the name, or when the bus closed the connection.
pub fn run(connection: Connection, idle: Duration, tick: Duration, watchdog: &Watchdog) {
    let mut used = Instant::now();
    let mut activity = connection.monitor_activity();
    while used.elapsed() < idle && !connection.is_closed() {
        watchdog.ping();
        std::thread::sleep(tick);
        // Every call and every reply counts, also introspection.
        if is_ready(Pin::new(&mut activity)) {
            used = Instant::now();
            activity = connection.monitor_activity();
        }
    }
    if connection.is_closed() {
        return;
    }
    // The bus sends later calls to a new process.
    if let Err(error) = zbus::block_on(connection.release_name(NAME)) {
        eprintln!("cannot release {NAME}: {error}");
    }
    std::thread::sleep(SETTLE);
    zbus::block_on(connection.graceful_shutdown());
}

fn is_ready(future: Pin<&mut impl Future<Output = ()>>) -> bool {
    future
        .poll(&mut Context::from_waker(Waker::noop()))
        .is_ready()
}

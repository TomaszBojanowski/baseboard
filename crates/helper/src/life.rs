// SPDX-License-Identifier: GPL-3.0-or-later

//! How long the helper runs (docs/PROJEKT.md §3.5.5): until nobody has
//! called it for a while, systemd stops it, the bus is gone, or it panics.

use std::fmt;
use std::pin::Pin;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::task::{Context, Waker};
use std::time::{Duration, Instant};

use baseboard_core::helper::NAME;
use zbus::Connection;
use zruntime::SharedRuntime;
use zruntime::signal::{Signal, Signals};

use crate::calls::Calls;

/// For calls that came in between the decision to end and the release of
/// the name: they are refused, which the caller can be told.
const SETTLE: Duration = Duration::from_millis(200);
/// How long an answer may hold up the end, e.g. that of a call which waits
/// for a password. Less than `TimeoutStopSec` of the unit.
const LAST_ANSWERS: Duration = Duration::from_secs(2);

/// What ends the helper, if nothing goes wrong.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum End {
    Idle,
    /// SIGTERM, e.g. from `systemctl stop`.
    Terminated,
    /// The bus closed the connection.
    BusGone,
}

impl fmt::Display for End {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Idle => "nobody called for a while",
            Self::Terminated => "SIGTERM",
            Self::BusGone => "the bus is gone",
        })
    }
}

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

/// Tells of SIGTERM, which does not end the process any more as long as
/// somebody listens.
pub fn terminated() -> std::io::Result<mpsc::Receiver<()>> {
    let runtime = SharedRuntime::current()?;
    let mut signals = Signals::new(&runtime, [Signal::Terminate])?;
    let (tell, told) = mpsc::channel();
    let listen = async move { while signals.recv().await.is_ok() && tell.send(()).is_ok() {} };
    runtime.spawn("SIGTERM", listen).detach();
    Ok(told)
}

/// Returns once the helper has to end: the connection had no traffic and
/// `calls` no call for `idle`, or something else ends it. No call begins
/// any more then.
pub fn wait(
    connection: &Connection,
    calls: &Calls,
    terminated: &mpsc::Receiver<()>,
    idle: Duration,
    tick: Duration,
) -> End {
    let mut used = Instant::now();
    let mut activity = connection.monitor_activity();
    loop {
        match terminated.recv_timeout(tick) {
            Ok(()) => {
                calls.end();
                return End::Terminated;
            }
            Err(RecvTimeoutError::Timeout) => {}
            // Nobody listens for it any more.
            Err(RecvTimeoutError::Disconnected) => std::thread::sleep(tick),
        }
        if connection.is_closed() {
            calls.end();
            return End::BusGone;
        }
        // Every call and every reply counts, also introspection. A call
        // that waits has no traffic; `calls` count it.
        if is_ready(Pin::new(&mut activity)) {
            used = Instant::now();
            activity = connection.monitor_activity();
        }
        if used.elapsed() >= idle && calls.end_if_idle(idle) {
            return End::Idle;
        }
    }
}

/// Leaves the bus, after the last answers.
pub fn leave(connection: Connection) {
    if connection.is_closed() {
        return;
    }
    // The bus sends later calls to a new process. There is no way back from
    // here: without its name a unit of Type=dbus is stopped by systemd.
    if let Err(error) = zbus::block_on(connection.release_name(NAME)) {
        eprintln!("cannot release {NAME}: {error}");
    }
    std::thread::sleep(SETTLE);
    let left = SharedRuntime::current().map(|runtime| {
        zbus::block_on(runtime.timeout(LAST_ANSWERS, connection.graceful_shutdown()))
    });
    if !matches!(left, Ok(Ok(()))) {
        eprintln!("a call had no answer when the helper ended");
    }
}

fn is_ready(future: Pin<&mut impl Future<Output = ()>>) -> bool {
    future
        .poll(&mut Context::from_waker(Waker::noop()))
        .is_ready()
}

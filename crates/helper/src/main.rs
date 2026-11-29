// SPDX-License-Identifier: GPL-3.0-or-later

//! `baseboard-helper`: the system service of Baseboard, started over D-Bus
//! and run as root (docs/PROJEKT.md §3.3, §3.5). It sets the fan channels
//! that the board profile and the driver give, and supervises what it set.
//! With an option it gives back the channels that a service before it left,
//! and ends.

// Every dependency is used (docs/PROJEKT.md §8, Z4).
#![warn(unused_crate_dependencies)]

mod board;
mod calls;
mod control;
mod hardware;
mod life;
mod logind;
mod output;
mod polkit;
mod reads;
mod restore;
mod run;
mod service;
#[cfg(test)]
mod tests;
mod watchdog;

use std::ffi::OsString;
use std::process::ExitCode;
use std::time::Duration;

use baseboard_core::fans::driver;
use baseboard_core::helper::NAME;
use board::Roots;
use calls::Calls;
use control::Control;
use hardware::Hardware;
use watchdog::Watchdog;
use zbus::connection::Builder;

const _: () = assert!(driver::WRITES, "the helper is the one that writes (B1)");

/// How long the helper stays without a call (§3.5.5).
const IDLE: Duration = Duration::from_secs(30);
/// How often the loop has a step, which tells systemd it is alive, and how
/// often the helper looks whether it is idle.
const TICK: Duration = Duration::from_secs(1);

/// What the program is started for (§3.5.4).
#[derive(Debug, PartialEq, Eq)]
enum Task {
    /// To be the service: systemd starts it, over D-Bus.
    Serve,
    /// To give the channels back; with `all` before Baseboard is removed.
    Restore { all: bool },
}

impl Task {
    fn from_args(args: &[OsString]) -> Option<Self> {
        match args {
            [] => Some(Self::Serve),
            [option] if option == "--restore-auto" => Some(Self::Restore { all: false }),
            [option] if option == "--restore-all" => Some(Self::Restore { all: true }),
            _ => None,
        }
    }
}

fn main() -> ExitCode {
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    let roots = Roots::system();
    match Task::from_args(&args) {
        Some(Task::Serve) => run(&roots, Builder::system(), IDLE, TICK, Watchdog::from_env()),
        Some(Task::Restore { all }) => restore(&roots, all),
        None => {
            eprintln!("usage: baseboard-helper [--restore-auto | --restore-all]");
            ExitCode::from(2)
        }
    }
}

fn restore(roots: &Roots, all: bool) -> ExitCode {
    match restore::restore(roots, all) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}

/// The whole life of the service, on `bus`.
fn run(
    roots: &Roots,
    bus: Builder<'_>,
    idle: Duration,
    tick: Duration,
    watchdog: Watchdog,
) -> ExitCode {
    life::abort_on_panic();
    let terminated = match life::terminated() {
        Ok(terminated) => terminated,
        Err(error) => {
            eprintln!("cannot listen for SIGTERM: {error}");
            return ExitCode::FAILURE;
        }
    };
    // With it what a service before this one left, before anybody can call.
    let control = Control::load(roots);
    eprintln!("{}", control.board().summary());
    let calls = Calls::default();
    let started = Hardware::start(control, calls.clone(), tick, watchdog);
    let (hardware, news, owner) = match started {
        Ok(started) => started,
        Err(error) => {
            eprintln!("cannot start the loop: {error}");
            return ExitCode::FAILURE;
        }
    };
    let served = zbus::block_on(service::serve(bus, hardware.clone(), calls.clone()));
    let mut following = None;
    let mut announcing = None;
    if let Ok(connection) = &served {
        announcing = Some(zruntime::spawn(service::announce(connection.clone(), news)));
        let follow = logind::follow(connection, &hardware, &calls);
        match zbus::block_on(follow) {
            Ok(logind) => following = Some(logind),
            Err(error) => eprintln!("cannot listen to logind: {error}"),
        }
        let end = life::wait(connection, &calls, &terminated, idle, tick);
        eprintln!("ending: {end}");
    }
    // First the fans, then the bus.
    hardware.end();
    // A panic of the owner has ended the process.
    let _ = owner.join();
    if let Some(logind) = following {
        logind.stop();
    }
    // The owner has ended the news; the last ones are still to be told.
    if let Some(announcing) = announcing {
        let _ = zbus::block_on(announcing);
    }
    match served {
        Ok(connection) => {
            life::leave(connection);
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("cannot serve {NAME} on the bus: {error}");
            ExitCode::FAILURE
        }
    }
}

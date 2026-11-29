// SPDX-License-Identifier: GPL-3.0-or-later

//! `baseboard-helper`: the system service of Baseboard, started over D-Bus
//! and run as root (docs/PROJEKT.md §3.3, §3.5). It only reads: which fan
//! channels the board profile and the driver give, and their state. There
//! is no code here that writes to the hardware.

// Every dependency is used (docs/PROJEKT.md §8, Z4).
#![warn(unused_crate_dependencies)]

mod board;
mod calls;
mod hardware;
mod life;
mod reads;
mod service;
#[cfg(test)]
mod tests;
mod watchdog;

use std::process::ExitCode;
use std::time::Duration;

use baseboard_core::fans::driver;
use baseboard_core::helper::NAME;
use board::{Board, Roots};
use calls::Calls;
use hardware::Hardware;
use watchdog::Watchdog;
use zbus::connection::Builder;

const _: () = assert!(driver::WRITES, "the helper is the one that writes (B1)");

/// How long the helper stays without a call (§3.5.5).
const IDLE: Duration = Duration::from_secs(30);
/// How often the loop has a step, which tells systemd it is alive, and how
/// often the helper looks whether it is idle.
const TICK: Duration = Duration::from_secs(1);

fn main() -> ExitCode {
    if std::env::args_os().len() > 1 {
        eprintln!("baseboard-helper takes no arguments; systemd starts it over D-Bus");
        return ExitCode::from(2);
    }
    let bus = Builder::system();
    run(&Roots::system(), bus, IDLE, TICK, Watchdog::from_env())
}

/// The whole life of the process, on `bus`.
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
    let board = Board::load(roots);
    eprintln!("{}", board.summary());
    let (hardware, owner) = match Hardware::start(board, tick, watchdog) {
        Ok(started) => started,
        Err(error) => {
            eprintln!("cannot start the loop: {error}");
            return ExitCode::FAILURE;
        }
    };
    let calls = Calls::default();
    let served = zbus::block_on(service::serve(bus, hardware.clone(), calls.clone()));
    if let Ok(connection) = &served {
        let end = life::wait(connection, &calls, &terminated, idle, tick);
        eprintln!("ending: {end}");
    }
    // First the fans, then the bus.
    hardware.end();
    // A panic of the owner has ended the process.
    let _ = owner.join();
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

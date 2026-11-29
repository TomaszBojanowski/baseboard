// SPDX-License-Identifier: GPL-3.0-or-later

//! `baseboard-helper`: the system service of Baseboard, started over D-Bus
//! and run as root (docs/PROJEKT.md §3.3, §3.5). It only reads: which fan
//! channels the board profile and the driver give, and their state. There
//! is no code here that writes to the hardware.

// Every dependency is used (docs/PROJEKT.md §8, Z4).
#![warn(unused_crate_dependencies)]

mod board;
mod hardware;
mod life;
mod service;
#[cfg(test)]
mod tests;
mod watchdog;

use std::process::ExitCode;
use std::time::Duration;

use baseboard_core::helper::NAME;
use board::{Board, Roots};
use watchdog::Watchdog;
use zbus::connection::Builder;

/// How long the helper stays without a call (§3.5.5).
const IDLE: Duration = Duration::from_secs(30);
/// How often it looks whether it is idle and tells systemd it is alive.
const TICK: Duration = Duration::from_secs(1);

fn main() -> ExitCode {
    if std::env::args_os().len() > 1 {
        eprintln!("baseboard-helper takes no arguments; systemd starts it over D-Bus");
        return ExitCode::from(2);
    }
    let bus = Builder::system();
    run(&Roots::system(), bus, IDLE, TICK, &Watchdog::from_env())
}

/// The whole life of the process, on `bus`.
fn run(
    roots: &Roots,
    bus: Builder<'_>,
    idle: Duration,
    tick: Duration,
    watchdog: &Watchdog,
) -> ExitCode {
    life::abort_on_panic();
    let board = Board::load(roots);
    eprintln!("{}", board.summary());
    let connection = match zbus::block_on(service::serve(bus, board)) {
        Ok(connection) => connection,
        Err(error) => {
            eprintln!("cannot serve {NAME} on the bus: {error}");
            return ExitCode::FAILURE;
        }
    };
    life::run(connection, idle, tick, watchdog);
    ExitCode::SUCCESS
}

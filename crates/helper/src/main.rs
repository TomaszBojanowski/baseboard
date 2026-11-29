// SPDX-License-Identifier: GPL-3.0-or-later

//! `baseboard-helper`: the system service of Baseboard, started over D-Bus
//! and run as root (docs/PROJEKT.md §3.3, §3.5). It only reads: which fan
//! channels the board profile and the driver give, and their state. There
//! is no code here that writes to the hardware.

// Every dependency is used (docs/PROJEKT.md §8, Z4).
#![warn(unused_crate_dependencies)]

mod board;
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

/// How long the helper stays without a call (§3.5.5).
const IDLE: Duration = Duration::from_secs(30);
/// How often it looks whether it is idle and tells systemd it is alive.
const TICK: Duration = Duration::from_secs(1);

fn main() -> ExitCode {
    if std::env::args_os().len() > 1 {
        eprintln!("baseboard-helper takes no arguments; systemd starts it over D-Bus");
        return ExitCode::from(2);
    }
    let board = Board::load(&Roots::system());
    eprintln!("{}", board.summary());
    let served = service::serve(zbus::connection::Builder::system(), board);
    let connection = match zbus::block_on(served) {
        Ok(connection) => connection,
        Err(error) => {
            eprintln!("cannot serve {NAME} on the system bus: {error}");
            return ExitCode::FAILURE;
        }
    };
    life::run(connection, IDLE, TICK, &Watchdog::from_env());
    ExitCode::SUCCESS
}

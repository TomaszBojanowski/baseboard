// SPDX-License-Identifier: GPL-3.0-or-later

//! `--restore-auto` and `--restore-all` (docs/PROJEKT.md §3.5.4): every
//! channel of `/run/baseboard/claimed` goes back to automatic, without
//! D-Bus and, as long as that file can be read, without the board profile.
//! systemd runs the first one after each end of the service (B3 b).

use baseboard_core::fans::driver::SysfsDriver;
use baseboard_core::profile::Hwmon;
use baseboard_core::system::board_hwmon;

use crate::board::{Board, Roots};
use crate::output;
use crate::run::{Claimed, Run, Stored};

/// Restores the channels; the error is for stderr. With `all` the state of
/// Baseboard goes too, once every channel is back.
pub fn restore(roots: &Roots, all: bool) -> Result<(), String> {
    let run = Run::at(roots.run.clone());
    match run.claimed() {
        Stored::Nothing => return Ok(()),
        Stored::Is(claimed) => known(roots, &run, claimed)?,
        Stored::Unreadable => unknown(roots)?,
    }
    let removed = run.remove_claimed().and_then(|()| {
        if all {
            run.remove_emergency()?;
        }
        Ok(())
    });
    let folder = roots.run.display();
    removed.map_err(|error| format!("cannot remove the files of {folder}: {error}"))
}

/// The channels of the file, on the device of the file.
fn known(roots: &Roots, run: &Run, mut claimed: Claimed) -> Result<(), String> {
    let hwmon = Hwmon {
        name: claimed.name.clone(),
        device: Some(claimed.device.clone()),
    };
    let device = board_hwmon(&roots.sysfs, &hwmon);
    let channels = claimed.channels.iter().map(|c| (c.key.clone(), c.pwm));
    let left = to_auto(device.map(SysfsDriver::new), channels.collect());
    claimed.channels.retain(|c| left.contains(&c.key));
    if left.is_empty() {
        return Ok(());
    }
    if let Err(error) = run.save_claimed(&claimed) {
        eprintln!("cannot write {}: {error}", roots.run.display());
    }
    Err(not_restored(&left))
}

/// Without the file every channel that Baseboard can take may be one that
/// it has (D110).
fn unknown(roots: &Roots) -> Result<(), String> {
    let board = Board::load(roots);
    let device = board.hwmon().ok_or("no hwmon device of a board profile")?;
    let driver = SysfsDriver::new(device);
    let channels = board
        .channels(Some(&driver))
        .iter()
        .filter(|channel| channel.read_only.is_none())
        .filter_map(|channel| Some((channel.fan.key.clone(), channel.fan.pwm_index?)))
        .collect();
    let left = to_auto(Some(driver), channels);
    if left.is_empty() {
        Ok(())
    } else {
        Err(not_restored(&left))
    }
}

/// The keys of the channels that are not back.
fn to_auto(driver: Option<SysfsDriver>, channels: Vec<(String, u8)>) -> Vec<String> {
    let Some(mut driver) = driver else {
        eprintln!("no hwmon device to restore the fans on");
        return channels.into_iter().map(|(key, _)| key).collect();
    };
    channels
        .into_iter()
        .filter_map(|(key, pwm)| match output::to_auto(&mut driver, pwm) {
            Ok(()) => {
                eprintln!("{key}: back in automatic mode");
                None
            }
            Err(error) => {
                eprintln!("{key}: not back in automatic mode: {error}");
                Some(key)
            }
        })
        .collect()
}

fn not_restored(keys: &[String]) -> String {
    format!("not restored: {}", keys.join(", "))
}

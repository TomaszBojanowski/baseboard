// SPDX-License-Identifier: GPL-3.0-or-later

//! The unit file, as far as the helper depends on it (docs/PROJEKT.md
//! §3.5.5).

use std::path::Path;
use std::time::Duration;

use baseboard_core::board::Profiles;

use super::{DATA, shipped_profiles};
use crate::board::Roots;

/// The values of a directive in the unit file.
fn values(name: &str) -> Vec<String> {
    let unit = Path::new(DATA).join("systemd/baseboard-helper.service.in");
    std::fs::read_to_string(unit)
        .unwrap()
        .lines()
        .filter_map(|line| line.split_once('='))
        .filter(|(directive, _)| *directive == name)
        .map(|(_, value)| value.to_owned())
        .collect()
}

/// A loop that is silent for several steps is started again.
#[test]
fn watchdog() {
    assert_eq!(values("Restart"), ["on-watchdog"]);
    assert_eq!(values("NotifyAccess"), ["main"]);
    let watchdog = Duration::from_secs(values("WatchdogSec")[0].parse().unwrap());
    assert!(watchdog >= crate::TICK * 5, "{watchdog:?}");
}

/// Whatever ends the service, the fans go back (B3 b), and what it keeps for
/// that outlives it.
#[test]
fn restores_after_each_end() {
    let start = values("ExecStart");
    assert_eq!(start.len(), 1);
    assert_eq!(
        values("ExecStopPost"),
        [format!("{} --restore-auto", start[0])]
    );
    assert_eq!(values("RuntimeDirectory"), ["baseboard"]);
    assert_eq!(values("RuntimeDirectoryPreserve"), ["yes"]);
    assert_eq!(
        Roots::system().run,
        Path::new("/run").join(&values("RuntimeDirectory")[0])
    );
}

/// The only path of /sys that can be written is the folder above the device
/// of every profile: a bind mount of the device's own folder would be gone
/// with it when its driver is loaded again, and the fans could not be given
/// back then (B3 g).
#[test]
fn access_to_sysfs() {
    assert_eq!(values("ProtectKernelTunables"), ["yes"]);
    assert_eq!(values("ProtectSystem"), ["strict"]);
    for directive in ["BindPaths", "TemporaryFileSystem"] {
        assert!(values(directive).is_empty(), "{directive}");
    }
    let writable = values("ReadWritePaths");
    assert_eq!(writable.len(), 1);
    let profiles = Profiles::load(&[shipped_profiles()]).profiles;
    assert!(!profiles.is_empty());
    for profile in profiles {
        let device = Path::new("/sys").join(profile.hwmon.device.unwrap());
        assert_eq!(
            device.parent(),
            Some(Path::new(&writable[0])),
            "{}",
            profile.id
        );
    }
}

// SPDX-License-Identifier: GPL-3.0-or-later

//! The unit file, as far as the helper depends on it (docs/PROJEKT.md
//! §3.5.5).

use std::path::Path;
use std::time::Duration;

use baseboard_core::board::Profiles;

use super::{DATA, shipped_profiles};

/// The values of a directive in the unit file. A planned one is behind `#`.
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

/// Nothing under /sys can be written yet. The path that is planned for it
/// is the folder above the device of every profile: a bind mount of the
/// device's own folder would be gone with it when its driver is loaded
/// again, and the fans could not be given back then (B3 g).
#[test]
fn access_to_sysfs() {
    assert_eq!(values("ProtectKernelTunables"), ["yes"]);
    assert_eq!(values("ProtectSystem"), ["strict"]);
    for directive in ["ReadWritePaths", "BindPaths", "TemporaryFileSystem"] {
        assert!(values(directive).is_empty(), "{directive}");
    }
    let planned = values("#ReadWritePaths");
    assert_eq!(planned.len(), 1);
    let profiles = Profiles::load(&[shipped_profiles()]).profiles;
    assert!(!profiles.is_empty());
    for profile in profiles {
        let device = Path::new("/sys").join(profile.hwmon.device.unwrap());
        assert_eq!(
            device.parent(),
            Some(Path::new(&planned[0])),
            "{}",
            profile.id
        );
    }
}

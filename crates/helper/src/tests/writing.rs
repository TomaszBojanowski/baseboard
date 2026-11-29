// SPDX-License-Identifier: GPL-3.0-or-later

//! The writes of the driver layer, on the fake sysfs trees: the tests of
//! the helper are the ones that are built with them (B1).

use std::path::Path;

use baseboard_core::fans::driver::{FanDriver, FanWriter, Mode, SysfsDriver, WriteError};

use super::{Tree, V1, hwmon, snapshot};

/// The files of `tree` that are not as in `before`, by their names.
fn changed(tree: &Tree, before: &super::Snapshot) -> Vec<String> {
    let name = |path: &Path| path.file_name().unwrap().to_str().unwrap().to_owned();
    let after = snapshot(&tree.root);
    assert_eq!(after.len(), before.len(), "a file came or went");
    let changed = after.iter().filter(|(path, now)| before[*path].3 != now.3);
    changed.map(|(path, _)| name(path)).collect()
}

/// A write changes its own attribute and nothing else.
#[test]
fn only_the_attribute() {
    let tree = Tree::new(V1, &[]);
    let dir = hwmon(&tree);
    let mut driver = SysfsDriver::new(&dir);
    let text = |name: &str| std::fs::read_to_string(dir.join(name)).unwrap();
    let before = snapshot(&tree.root);
    driver.set_mode(16, Mode::Manual).unwrap();
    assert_eq!(changed(&tree, &before), ["pwm16_enable"]);
    assert_eq!(text("pwm16_enable"), "1\n");
    // Shorter than what was there: 98.
    driver.set_duty(16, 0).unwrap();
    assert_eq!(changed(&tree, &before), ["pwm16", "pwm16_enable"]);
    assert_eq!(text("pwm16"), "0\n");
    driver.set_duty(16, 255).unwrap();
    assert_eq!(driver.mode(16), Ok(Mode::Manual));
    assert_eq!(driver.duty(16), Ok(255));
    driver.set_mode(16, Mode::Auto).unwrap();
    assert_eq!(text("pwm16_enable"), "2\n");
}

/// Nothing is made where the driver has nothing, and a file that may not be
/// written stays as it is.
#[test]
fn no_attribute() {
    let tree = Tree::new(V1, &[]);
    let mut driver = SysfsDriver::new(hwmon(&tree));
    let before = snapshot(&tree.root);
    // EZ Conn has no mode, channel 7 is not there.
    for pwm in [4, 7] {
        assert_eq!(driver.set_mode(pwm, Mode::Manual), Err(WriteError::Missing));
    }
    assert_eq!(driver.set_duty(7, 100), Err(WriteError::Missing));
    // Read-only; only root would write it all the same.
    if driver.set_duty(3, 100).is_ok() {
        return;
    }
    assert!(changed(&tree, &before).is_empty());
}

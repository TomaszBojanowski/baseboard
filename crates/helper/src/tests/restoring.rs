// SPDX-License-Identifier: GPL-3.0-or-later

//! `--restore-auto` and `--restore-all` (docs/PROJEKT.md §3.5.4) on the fake
//! sysfs trees, and the only place that writes.

use std::ffi::OsString;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use super::{DEVICE, Folder, Snapshot, Tree, V1, changed, hwmon, replace, roots, snapshot};
use crate::Task;
use crate::board::Roots;
use crate::control::Control;
use crate::restore::{lock_stays, restore};
use crate::run::{Claim, Claimed, Emergency, Kind, Run, Stored};

#[test]
fn arguments() {
    let task = |args: &[&str]| {
        let args: Vec<OsString> = args.iter().map(Into::into).collect();
        Task::from_args(&args)
    };
    assert_eq!(task(&[]), Some(Task::Serve));
    assert_eq!(task(&["--restore-auto"]), Some(Task::Restore));
    assert_eq!(task(&["--restore-all"]), Some(Task::Restore));
    for args in [
        &["--restore"][..],
        &["--help"],
        &[""],
        &["--restore-auto", "--restore-all"],
        &["--restore-auto", "sys1"],
    ] {
        assert_eq!(task(args), None, "{args:?}");
    }
}

/// A tree with some channels in manual mode, and the files of a service
/// that is gone.
struct Left {
    tree: Tree,
    run: Folder,
}

impl Left {
    fn new(test: &str, manual: &[u8]) -> Self {
        let tree = Tree::new(V1, &[]);
        for pwm in manual {
            replace(&hwmon(&tree).join(format!("pwm{pwm}_enable")), "1\n");
        }
        let run = Folder::new(test);
        Self { tree, run }
    }

    fn roots(&self) -> Roots {
        Roots {
            run: self.run.0.clone(),
            ..roots(&self.tree)
        }
    }

    fn run(&self) -> Run {
        Run::at(self.run.0.clone())
    }

    fn claim(&self, channels: &[(&str, u8)]) {
        self.claim_on(DEVICE, "nct6687", channels);
    }

    fn claim_on(&self, device: &str, name: &str, channels: &[(&str, u8)]) {
        let channels = channels
            .iter()
            .map(|(key, pwm)| Claim {
                key: (*key).into(),
                pwm: *pwm,
                kinds: vec![Kind::Manual],
            })
            .collect();
        let claimed = Claimed::new(device.into(), name.into(), channels);
        self.run().save_claimed(&claimed).unwrap();
    }

    fn emergency(&self) {
        let emergency = Emergency::new("cpu".into(), 96.0, 95.0, vec!["sys1".into()]);
        self.run().save_emergency(&emergency).unwrap();
    }

    fn snapshot(&self) -> Snapshot {
        snapshot(&self.tree.root)
    }

    fn changed(&self, before: &Snapshot) -> Vec<String> {
        changed(&self.tree, before)
    }

    /// The files in the run folder.
    fn files(&self) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(&self.run.0)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort_unstable();
        names
    }
}

/// Without the file nothing is done, whatever mode the channels are in: it
/// is not the helper's. The lock stays, and is told about (D149).
#[test]
fn nothing_claimed() {
    let left = Left::new("nothing_claimed", &[15, 16]);
    left.emergency();
    let before = left.snapshot();
    assert_eq!(restore(&left.roots()), Ok(()));
    assert!(left.changed(&before).is_empty());
    assert_eq!(left.files(), ["emergency"]);
    assert!(lock_stays(&left.roots()));
    // One that cannot be read locks all the same (§3.5.7).
    std::fs::write(left.run.0.join("emergency"), "{").unwrap();
    assert!(lock_stays(&left.roots()));
    let missing = Roots {
        run: left.run.0.join("missing"),
        ..left.roots()
    };
    assert_eq!(restore(&missing), Ok(()));
    assert!(left.changed(&before).is_empty());
    assert!(!lock_stays(&missing));
}

/// The channels of the file and no others; the lock stays (D149).
#[test]
fn channels_of_the_file() {
    let left = Left::new("channels_of_the_file", &[14, 15, 16]);
    // The curve of the board has the last one already.
    left.claim(&[("sys1", 16), ("sys2", 15), ("sys4", 13)]);
    left.emergency();
    let before = left.snapshot();
    assert_eq!(restore(&left.roots()), Ok(()));
    assert_eq!(left.changed(&before), ["pwm15_enable", "pwm16_enable"]);
    let mode = |pwm: u8| {
        std::fs::read_to_string(hwmon(&left.tree).join(format!("pwm{pwm}_enable"))).unwrap()
    };
    assert_eq!((mode(16), mode(15)), ("2\n".into(), "2\n".into()));
    assert_eq!(left.files(), ["emergency"]);
    assert!(lock_stays(&left.roots()));
}

/// One that fails holds up no other, and stays in the file.
#[test]
fn one_that_fails() {
    let left = Left::new("one_that_fails", &[15, 16]);
    left.claim(&[("sys1", 16), ("sys2", 15), ("gone", 9)]);
    left.emergency();
    // A write that fails with EINVAL at the beginning of the address space.
    let mode = hwmon(&left.tree).join("pwm16_enable");
    std::fs::remove_file(&mode).unwrap();
    std::os::unix::fs::symlink("/proc/self/mem", &mode).unwrap();
    assert_eq!(
        restore(&left.roots()),
        Err("not restored: sys1, gone".to_owned())
    );
    let sys2 = std::fs::read_to_string(hwmon(&left.tree).join("pwm15_enable"));
    assert_eq!(sys2.unwrap(), "2\n");
    let Stored::Is(claimed) = left.run().claimed() else {
        panic!("no file");
    };
    let keys: Vec<&str> = claimed.channels.iter().map(|c| c.key.as_str()).collect();
    assert_eq!(keys, ["sys1", "gone"]);
    assert_eq!(left.files(), ["claimed", "emergency"]);

    // The next one succeeds.
    std::fs::remove_file(&mode).unwrap();
    std::fs::write(&mode, "1\n").unwrap();
    left.claim(&[("sys1", 16)]);
    assert_eq!(restore(&left.roots()), Ok(()));
    assert_eq!(std::fs::read_to_string(&mode).unwrap(), "2\n");
    assert_eq!(left.files(), ["emergency"]);
}

/// Only on the device of the file: not on another one of the same name, and
/// not on one of another name in its place.
#[test]
fn another_device() {
    let left = Left::new("another_device", &[16]);
    let before = left.snapshot();
    for (device, name) in [
        ("devices/platform/other.1", "nct6687"),
        (DEVICE, "other"),
        ("devices/platform", "nct6687"),
    ] {
        left.claim_on(device, name, &[("sys1", 16)]);
        assert_eq!(
            restore(&left.roots()),
            Err("not restored: sys1".to_owned()),
            "{device} {name}"
        );
        assert!(left.changed(&before).is_empty(), "{device} {name}");
        assert_eq!(left.files(), ["claimed"]);
    }
}

/// The board profile is not needed: an update may have changed it.
#[test]
fn without_a_profile() {
    let left = Left::new("restore_without_a_profile", &[16]);
    left.claim(&[("sys1", 16)]);
    let roots = Roots {
        boards: Vec::new(),
        ..left.roots()
    };
    let before = left.snapshot();
    assert_eq!(restore(&roots), Ok(()));
    assert_eq!(left.changed(&before), ["pwm16_enable"]);
    assert!(left.files().is_empty());
}

/// Without a file that can be read, the channels that Baseboard can take
/// and that are in manual mode (D110), never the processor's fan and the
/// pump.
#[test]
fn unreadable_file() {
    let left = Left::new("unreadable_file", &[1, 2, 13, 14, 15, 16]);
    let claimed = left.run.0.join("claimed");
    std::fs::write(&claimed, "{").unwrap();
    left.emergency();
    let before = left.snapshot();
    assert_eq!(restore(&left.roots()), Ok(()));
    let system_fans = [13, 14, 15, 16].map(|n| format!("pwm{n}_enable"));
    assert_eq!(left.changed(&before), system_fans);
    assert_eq!(left.files(), ["emergency"]);

    // Without the device there is nothing to tell the channels by.
    let left = Left::new("unreadable_file", &[16]);
    std::fs::write(left.run.0.join("claimed"), "{").unwrap();
    replace(&hwmon(&left.tree).join("name"), "other\n");
    let before = left.snapshot();
    assert!(restore(&left.roots()).is_err());
    assert!(left.changed(&before).is_empty());
    assert_eq!(left.files(), ["claimed"]);
}

/// The service does the same before it can be called: what it loads has
/// nothing to supervise any more.
#[test]
fn at_the_start_of_the_service() {
    let left = Left::new("at_the_start_of_the_service", &[16]);
    left.claim(&[("sys1", 16)]);
    let control = Control::load(&left.roots());
    let mode = hwmon(&left.tree).join("pwm16_enable");
    assert_eq!(std::fs::read_to_string(mode).unwrap(), "2\n");
    assert!(left.files().is_empty());
    assert!(!control.works());
}

/// The sources of the helper, without the tests.
fn sources() -> Vec<(PathBuf, String)> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut sources = Vec::new();
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_file() && path.file_name().unwrap() != "tests.rs" {
            let text = std::fs::read_to_string(&path).unwrap();
            let code = text.split("#[cfg(test)]\nmod tests {").next().unwrap();
            sources.push((path, code.to_owned()));
        }
    }
    assert!(sources.len() > 8, "{}", sources.len());
    sources
}

/// Every write to the hardware goes through one module (D127).
#[test]
fn one_place_writes() {
    for (path, code) in sources() {
        let writes = [".set_mode(", ".set_duty(", "FanWriter::"]
            .iter()
            .any(|call| code.contains(call));
        let name = path.file_name().unwrap().to_str().unwrap();
        assert_eq!(writes, name == "output.rs", "{name}");
        // Files are written in the run folder only, and by one module too.
        let files = ["fs::write(", "OpenOptions", "File::create", "File::options"]
            .iter()
            .any(|call| code.contains(call));
        assert_eq!(files, name == "run.rs", "{name}");
    }
}

/// A file that only root may write stays as it is for everybody else.
#[test]
fn without_the_right_to_write() {
    let left = Left::new("without_the_right_to_write", &[16]);
    left.claim(&[("sys1", 16)]);
    let mode = hwmon(&left.tree).join("pwm16_enable");
    std::fs::set_permissions(&mode, std::fs::Permissions::from_mode(0o444)).unwrap();
    if std::fs::OpenOptions::new().write(true).open(&mode).is_ok() {
        // Root.
        return;
    }
    assert!(restore(&left.roots()).is_err());
    assert_eq!(left.files(), ["claimed"]);
    assert_eq!(std::fs::read_to_string(mode).unwrap(), "1\n");
}

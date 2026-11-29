// SPDX-License-Identifier: GPL-3.0-or-later

//! What has to outlive the process, in `/run/baseboard` (docs/PROJEKT.md
//! §3.5.7): which channels Baseboard has taken from the BIOS (B2) and the
//! emergency that locks manual mode (B4). The folder is made by systemd and
//! gone after a restart of the computer.

use std::io::{ErrorKind, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::PathBuf;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

const CLAIMED: &str = "claimed";
const EMERGENCY: &str = "emergency";
const SCHEMA: u32 = 1;

/// The channels taken from the BIOS, with all that is needed to give them
/// back without the board profile.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Claimed {
    schema: u32,
    /// The device relative to `/sys`, as in the profile.
    pub device: String,
    /// Its hwmon name.
    pub name: String,
    pub channels: Vec<Claim>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Claim {
    /// The key of the channel in the profile.
    pub key: String,
    /// N of `pwmN`.
    pub pwm: u8,
    /// What was changed.
    pub kinds: Vec<Kind>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    /// The mode: a fixed duty cycle.
    Manual,
}

/// Why manual mode is locked.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(not(test), expect(dead_code, reason = "nothing locks it yet"))]
pub struct Emergency {
    schema: u32,
    /// The key of the temperature in the profile.
    pub sensor: String,
    /// °C, as measured.
    pub value: f64,
    /// °C.
    pub threshold: f64,
    /// Seconds since 1970.
    pub since: u64,
    /// The keys of the channels at full speed.
    pub channels: Vec<String>,
}

#[cfg_attr(not(test), expect(dead_code, reason = "nothing takes a channel yet"))]
impl Claimed {
    pub fn new(device: String, name: String, channels: Vec<Claim>) -> Self {
        Self {
            schema: SCHEMA,
            device,
            name,
            channels,
        }
    }
}

#[cfg_attr(not(test), expect(dead_code, reason = "nothing locks it yet"))]
impl Emergency {
    pub fn new(sensor: String, value: f64, threshold: f64, channels: Vec<String>) -> Self {
        let now = std::time::UNIX_EPOCH.elapsed().unwrap_or_default();
        Self {
            schema: SCHEMA,
            sensor,
            value,
            threshold,
            since: now.as_secs(),
            channels,
        }
    }
}

/// A file as it is now.
#[derive(Debug, Clone, PartialEq)]
pub enum Stored<T> {
    Nothing,
    Is(T),
    /// There, but not to be understood.
    Unreadable,
}

/// The folder.
#[derive(Debug, Clone)]
pub struct Run {
    dir: PathBuf,
}

impl Run {
    pub fn at(dir: PathBuf) -> Self {
        Self { dir }
    }

    pub fn claimed(&self) -> Stored<Claimed> {
        self.read(CLAIMED, |claimed: &Claimed| claimed.schema)
    }

    #[cfg_attr(not(test), expect(dead_code, reason = "nothing locks it yet"))]
    pub fn emergency(&self) -> Stored<Emergency> {
        self.read(EMERGENCY, |emergency: &Emergency| emergency.schema)
    }

    /// Without a channel there is no file.
    pub fn save_claimed(&self, claimed: &Claimed) -> std::io::Result<()> {
        if claimed.channels.is_empty() {
            return self.remove(CLAIMED);
        }
        self.write(CLAIMED, claimed)
    }

    #[cfg_attr(not(test), expect(dead_code, reason = "nothing locks it yet"))]
    pub fn save_emergency(&self, emergency: &Emergency) -> std::io::Result<()> {
        self.write(EMERGENCY, emergency)
    }

    pub fn remove_claimed(&self) -> std::io::Result<()> {
        self.remove(CLAIMED)
    }

    pub fn remove_emergency(&self) -> std::io::Result<()> {
        self.remove(EMERGENCY)
    }

    fn read<T: DeserializeOwned>(&self, name: &str, schema: fn(&T) -> u32) -> Stored<T> {
        let path = self.dir.join(name);
        let content = match std::fs::read(&path) {
            Ok(content) => content,
            Err(error) if error.kind() == ErrorKind::NotFound => return Stored::Nothing,
            Err(error) => {
                eprintln!("cannot read {}: {error}", path.display());
                return Stored::Unreadable;
            }
        };
        match serde_json::from_slice(&content) {
            Ok(value) if schema(&value) == SCHEMA => Stored::Is(value),
            Ok(_) => {
                eprintln!("{} has another schema", path.display());
                Stored::Unreadable
            }
            Err(error) => {
                eprintln!("{}: {error}", path.display());
                Stored::Unreadable
            }
        }
    }

    /// Whole or not at all: a new file in the place of the old one.
    fn write<T: Serialize>(&self, name: &str, value: &T) -> std::io::Result<()> {
        let new = self.dir.join(format!(".{name}.new"));
        let mut content = serde_json::to_vec(value)?;
        content.push(b'\n');
        std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o644)
            .open(&new)?
            .write_all(&content)?;
        std::fs::rename(new, self.dir.join(name))
    }

    fn remove(&self, name: &str) -> std::io::Result<()> {
        match std::fs::remove_file(self.dir.join(name)) {
            Err(error) if error.kind() != ErrorKind::NotFound => Err(error),
            _ => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use super::*;
    use crate::tests::Folder;

    fn claimed() -> Claimed {
        let channel = |key: &str, pwm| Claim {
            key: key.into(),
            pwm,
            kinds: vec![Kind::Manual],
        };
        Claimed::new(
            "devices/platform/nct6683.2592".into(),
            "nct6687".into(),
            vec![channel("sys1", 16), channel("sys2", 15)],
        )
    }

    fn emergency() -> Emergency {
        Emergency::new("cpu".into(), 96.5, 95.0, vec!["sys1".into()])
    }

    #[test]
    fn written_and_read() {
        let folder = Folder::new("run");
        let run = Run::at(folder.0.clone());
        assert_eq!(run.claimed(), Stored::Nothing);
        assert_eq!(run.emergency(), Stored::Nothing);
        run.save_claimed(&claimed()).unwrap();
        let emergency = emergency();
        run.save_emergency(&emergency).unwrap();
        assert_eq!(run.claimed(), Stored::Is(claimed()));
        assert_eq!(run.emergency(), Stored::Is(emergency.clone()));
        // As §3.5.7 has it, also for another version of the helper.
        let text = |name| std::fs::read_to_string(folder.0.join(name)).unwrap();
        assert_eq!(
            text("claimed"),
            "{\"schema\":1,\"device\":\"devices/platform/nct6683.2592\",\"name\":\"nct6687\",\
             \"channels\":[{\"key\":\"sys1\",\"pwm\":16,\"kinds\":[\"manual\"]},\
             {\"key\":\"sys2\",\"pwm\":15,\"kinds\":[\"manual\"]}]}\n"
        );
        assert_eq!(
            text("emergency"),
            format!(
                "{{\"schema\":1,\"sensor\":\"cpu\",\"value\":96.5,\"threshold\":95.0,\
                 \"since\":{},\"channels\":[\"sys1\"]}}\n",
                emergency.since
            )
        );
        let now = std::time::UNIX_EPOCH.elapsed().unwrap().as_secs();
        assert!(now - emergency.since < 60);
        for name in ["claimed", "emergency"] {
            let meta = std::fs::metadata(folder.0.join(name)).unwrap();
            assert_eq!(meta.permissions().mode() & 0o777, 0o644, "{name}");
        }
        // No trace of how they were written.
        assert_eq!(std::fs::read_dir(&folder.0).unwrap().count(), 2);

        let none = Claimed {
            channels: Vec::new(),
            ..claimed()
        };
        run.save_claimed(&none).unwrap();
        run.remove_emergency().unwrap();
        assert_eq!(std::fs::read_dir(&folder.0).unwrap().count(), 0);
        // What is not there is removed.
        run.remove_claimed().unwrap();
        run.remove_emergency().unwrap();
    }

    #[test]
    fn unreadable() {
        let folder = Folder::new("run-unreadable");
        let run = Run::at(folder.0.clone());
        for text in [
            "",
            "{}",
            "not JSON",
            "{\"schema\":1}",
            "{\"schema\":2,\"device\":\"d\",\"name\":\"n\",\"channels\":[],\"sensor\":\"cpu\",\
             \"value\":1.0,\"threshold\":1.0,\"since\":1}",
            "{\"schema\":1,\"device\":\"d\",\"name\":\"n\",\
             \"channels\":[{\"key\":\"sys1\",\"pwm\":16,\"kinds\":[\"other\"]}]}",
        ] {
            for name in ["claimed", "emergency"] {
                std::fs::write(folder.0.join(name), text).unwrap();
            }
            assert_eq!(run.claimed(), Stored::Unreadable, "{text}");
            assert_eq!(run.emergency(), Stored::Unreadable, "{text}");
        }
        // Something is there that cannot even be opened as a file.
        std::fs::remove_file(folder.0.join("claimed")).unwrap();
        std::fs::create_dir(folder.0.join("claimed")).unwrap();
        assert_eq!(run.claimed(), Stored::Unreadable);
    }

    /// Without the folder nothing is claimed, and a file that cannot be
    /// replaced stays whole.
    #[test]
    fn not_written() {
        let folder = Folder::new("run-missing");
        let missing = Run::at(folder.0.join("baseboard"));
        assert!(missing.save_claimed(&claimed()).is_err());
        assert!(missing.save_emergency(&emergency()).is_err());
        assert!(!folder.0.join("baseboard").exists());

        let run = Run::at(folder.0.clone());
        run.save_claimed(&claimed()).unwrap();
        std::fs::create_dir(folder.0.join(".claimed.new")).unwrap();
        let other = Claimed {
            device: "other".into(),
            ..claimed()
        };
        assert!(run.save_claimed(&other).is_err());
        assert_eq!(run.claimed(), Stored::Is(claimed()));
    }
}

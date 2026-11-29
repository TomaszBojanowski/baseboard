// SPDX-License-Identifier: GPL-3.0-or-later

//! The board the helper runs on: its profile, and what the driver gives for
//! each fan of it (docs/PROJEKT.md §3.5.3, §5.5.2, §6.1). Reads only.

use std::path::PathBuf;

use baseboard_core::board::{self, Detection, Dmi, Profiles};
use baseboard_core::fans::driver::{
    self, Capabilities, Capability, DriverLevel, FanDriver, Mode, ReadError, SysfsDriver,
};
use baseboard_core::profile::{Fan, Profile, TestedWrite};
use baseboard_core::system::board_hwmon;

use crate::reads::Reads;

/// Where the helper reads from. The service always uses
/// [`Roots::system`]; no option or variable changes it, and only the tests
/// give it a fake tree.
pub struct Roots {
    pub sysfs: PathBuf,
    /// Profile folders, the later ones replacing the earlier (§6.2).
    pub boards: Vec<PathBuf>,
    /// What outlives the process (§3.5.7).
    pub run: PathBuf,
}

impl Roots {
    pub fn system() -> Self {
        Self {
            sysfs: "/sys".into(),
            boards: vec![
                "/usr/share/baseboard/boards".into(),
                "/etc/baseboard/boards".into(),
            ],
            run: "/run/baseboard".into(),
        }
    }
}

/// Why manual mode cannot be set on a channel, in the order the reasons
/// count.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadOnly {
    /// The PCB revision of the board is not one the profile lists (B9).
    Revision,
    /// No hwmon device, or the driver does not control the channel.
    Driver,
    /// The profile does not mark the channel controllable.
    Profile,
    /// Writing was not checked on this board (D16).
    Untested,
}

impl ReadOnly {
    /// The name over D-Bus.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Revision => "revision",
            Self::Driver => "driver",
            Self::Profile => "profile",
            Self::Untested => "untested",
        }
    }
}

/// A fan of the profile with what the driver allows on it.
pub struct Channel<'a> {
    pub fan: &'a Fan,
    pub capabilities: Capabilities,
    /// The profile marks the channel controllable and it has a mode (D33).
    pub controllable: bool,
    /// `None`: manual mode may be set.
    pub read_only: Option<ReadOnly>,
}

/// What a channel reports now; `None` without the device or a `pwm`.
pub struct State {
    pub key: String,
    pub mode: Option<Result<Mode, ReadError>>,
    pub duty: Option<Result<u8, ReadError>>,
}

/// The board, found once: a new profile needs a new start of the helper.
pub struct Board {
    sysfs: PathBuf,
    detection: Detection,
    digest: String,
    skipped: Vec<String>,
    reads: Reads,
}

impl Board {
    pub fn load(roots: &Roots) -> Self {
        let profiles = Profiles::load(&roots.boards);
        let detection = board::detect(&Dmi::read(&roots.sysfs), &profiles.profiles);
        let digest = board::profile_digest(&roots.boards, detection.profile());
        Self {
            sysfs: roots.sysfs.clone(),
            detection,
            digest,
            skipped: profiles
                .errors
                .iter()
                .map(|(path, error)| format!("{}: {error}", path.display()))
                .collect(),
            reads: Reads::default(),
        }
    }

    /// What was found, for the journal.
    pub fn summary(&self) -> String {
        let mut lines: Vec<String> = self
            .skipped
            .iter()
            .map(|file| format!("skipping board profile {file}"))
            .collect();
        lines.push(match &self.detection {
            Detection::Supported(profile) => format!("board profile {}", profile.id),
            Detection::UnverifiedRevision { profile, .. } => format!(
                "board profile {}, PCB revision not verified: read only",
                profile.id
            ),
            Detection::OtherModel { code, .. } => {
                format!("the profiles for MS-{code} are for other models")
            }
            Detection::Generic => "no board profile".to_owned(),
        });
        if let Some(profile) = self.profile()
            && self.hwmon().is_none()
        {
            let device = profile.hwmon.device.as_deref().unwrap_or("?");
            lines.push(format!(
                "no hwmon device {} at {device}: read only",
                profile.hwmon.name
            ));
        }
        lines.push(format!("driver level {}", self.level().as_str()));
        lines.join("\n")
    }

    /// The id of the profile; empty without one.
    pub fn id(&self) -> &str {
        self.profile().map_or("", |profile| profile.id.as_str())
    }

    /// The SHA-256 of the profile file; empty without one.
    pub fn digest(&self) -> &str {
        &self.digest
    }

    pub fn level(&self) -> DriverLevel {
        match (self.profile(), self.hwmon()) {
            (Some(profile), Some(hwmon)) => {
                driver::driver_level(&driver::channels(profile, &hwmon))
            }
            _ => DriverLevel::ReadOnly,
        }
    }

    /// The fans of the profile, in its order.
    pub fn channels(&self) -> Vec<Channel<'_>> {
        let hwmon = self.hwmon();
        self.fans()
            .iter()
            .map(|fan| {
                let capabilities = match (&hwmon, fan.pwm_index) {
                    (Some(hwmon), Some(pwm)) => Capabilities::detect(hwmon, pwm),
                    _ => Capabilities::default(),
                };
                Channel {
                    fan,
                    capabilities,
                    controllable: fan.controllable && capabilities.contains(Capability::Mode),
                    read_only: self.read_only(fan, capabilities),
                }
            })
            .collect()
    }

    /// The state of the fans of the profile, in its order, read now. The
    /// journal gets every read that failed.
    pub fn state(&mut self) -> Vec<State> {
        let driver = self.hwmon().map(SysfsDriver::new);
        let states: Vec<State> = self
            .fans()
            .iter()
            .map(|fan| {
                let read = driver.as_ref().zip(fan.pwm_index);
                State {
                    key: fan.key.clone(),
                    mode: read.map(|(driver, pwm)| driver.mode(pwm)),
                    duty: read.map(|(driver, pwm)| driver.duty(pwm)),
                }
            })
            .collect();
        for line in self.reads.journal(&states) {
            eprintln!("{line}");
        }
        states
    }

    /// The last thing before the process ends, whatever ends it but a crash:
    /// the place where every channel that the helper controls goes back to
    /// automatic (B3 a). It controls none, so it has none to give back.
    pub fn give_back(&self) {
        eprintln!(
            "giving back the fans of board profile {:?}: none is controlled",
            self.id()
        );
    }

    fn read_only(&self, fan: &Fan, capabilities: Capabilities) -> Option<ReadOnly> {
        if !self.detection.allows_control() {
            Some(ReadOnly::Revision)
        } else if !capabilities.contains(Capability::DutyWrite) {
            // DutyWrite includes Mode.
            Some(ReadOnly::Driver)
        } else if !fan.controllable {
            Some(ReadOnly::Profile)
        } else if !fan.tested_writes.contains(&TestedWrite::Manual) {
            Some(ReadOnly::Untested)
        } else {
            None
        }
    }

    fn profile(&self) -> Option<&Profile> {
        self.detection.profile()
    }

    fn fans(&self) -> &[Fan] {
        self.profile().map_or(&[], |profile| &profile.fans)
    }

    /// The folder of the hwmon device of the profile, which has to say not
    /// only its name but which device it is (B9).
    pub fn hwmon(&self) -> Option<PathBuf> {
        let hwmon = &self.profile()?.hwmon;
        hwmon.device.as_ref()?;
        board_hwmon(&self.sysfs, hwmon)
    }
}

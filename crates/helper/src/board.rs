// SPDX-License-Identifier: GPL-3.0-or-later

//! The board the helper runs on: its profile, and what the driver gives for
//! each fan of it (docs/PROJEKT.md §3.5.3, §5.5.2, §6.1). Reads only.

use std::path::PathBuf;

use baseboard_core::board::{self, Detection, Dmi, Profiles};
use baseboard_core::fans::driver::{self, Capabilities, Capability, DriverLevel, FanDriver};
use baseboard_core::fans::rules::{self, Threshold};
use baseboard_core::profile::{Fan, Profile, TestedWrite};
use baseboard_core::system::board_hwmon;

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

/// The board, found once: a new profile needs a new start of the helper.
pub struct Board {
    sysfs: PathBuf,
    detection: Detection,
    digest: String,
    thresholds: Vec<Threshold>,
    /// What of the profile files was left out, for the journal.
    ignored: Vec<String>,
}

impl Board {
    pub fn load(roots: &Roots) -> Self {
        let dmi = Dmi::read(&roots.sysfs);
        let profiles = Profiles::load(&roots.boards);
        let detection = board::detect(&dmi, &profiles.profiles);
        let digest = board::profile_digest(&roots.boards, detection.profile());
        // What the administrator may only lower (D109).
        let shipped = Profiles::load(roots.boards.get(..1).unwrap_or_default());
        let shipped = board::detect(&dmi, &shipped.profiles);
        let (thresholds, higher) = detection
            .profile()
            .map(|profile| rules::thresholds(profile, shipped.profile()))
            .unwrap_or_default();
        let skipped = profiles
            .errors
            .iter()
            .map(|(path, error)| format!("skipping board profile {}: {error}", path.display()));
        let ignored = skipped.chain(higher).collect();
        Self {
            sysfs: roots.sysfs.clone(),
            detection,
            digest,
            thresholds,
            ignored,
        }
    }

    /// What was found, for the journal.
    pub fn summary(&self) -> String {
        let mut lines = self.ignored.clone();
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

    /// The temperatures that can be an emergency (B4).
    pub fn thresholds(&self) -> &[Threshold] {
        &self.thresholds
    }

    pub fn level(&self) -> DriverLevel {
        match (self.profile(), self.hwmon()) {
            (Some(profile), Some(hwmon)) => {
                driver::driver_level(&driver::channels(profile, &hwmon))
            }
            _ => DriverLevel::ReadOnly,
        }
    }

    /// The fans of the profile, in its order, with what `driver` of its
    /// device allows; without the device nothing is allowed.
    pub fn channels(&self, driver: Option<&dyn FanDriver>) -> Vec<Channel<'_>> {
        self.fans()
            .iter()
            .map(|fan| {
                let capabilities = match (driver, fan.pwm_index) {
                    (Some(driver), Some(pwm)) => driver.capabilities(pwm),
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

    pub fn fans(&self) -> &[Fan] {
        self.profile().map_or(&[], |profile| &profile.fans)
    }

    pub fn fan(&self, key: &str) -> Option<&Fan> {
        self.fans().iter().find(|fan| fan.key == key)
    }

    /// The device of the profile relative to `/sys`, and its hwmon name.
    pub fn device(&self) -> Option<(&str, &str)> {
        let hwmon = &self.profile()?.hwmon;
        Some((hwmon.device.as_deref()?, &hwmon.name))
    }

    /// The folder of the hwmon device of the profile, which has to say not
    /// only its name but which device it is (B9).
    pub fn hwmon(&self) -> Option<PathBuf> {
        let hwmon = &self.profile()?.hwmon;
        hwmon.device.as_ref()?;
        board_hwmon(&self.sysfs, hwmon)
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
}

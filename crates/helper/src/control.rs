// SPDX-License-Identifier: GPL-3.0-or-later

//! Manual mode (docs/PROJEKT.md §3.5.3, §3.5.6, §4): which channels the
//! helper has taken from the board, what it set on them, and how they go
//! back. All of it belongs to the owner of the hardware; nothing here waits
//! for anything but the driver, and the time is an argument.

mod emergency;
mod sleep;
#[cfg(test)]
mod tests;
mod watch;

use std::collections::BTreeMap;
use std::fmt;
use std::os::unix::fs::MetadataExt;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use baseboard_core::fans::driver::{FanWriter, Mode, ReadError, SysfsDriver, WriteError};
use baseboard_core::fans::reads::FailedReads;
use baseboard_core::fans::rules::{PumpStops, accepted_duty, next_duty};
pub use baseboard_core::helper::control::Lost;
use baseboard_core::profile::Fan;
pub use emergency::Reason;
use emergency::{Lock, Sensor};
use sleep::Rest;

use crate::board::{Board, Channel, ReadOnly, Roots};
use crate::output::{self, Failed};
use crate::reads::Reads;
use crate::restore;
use crate::run::{self, Run, Stored};

/// A channel gets a new duty cycle at most this often (B8).
const WRITE_EVERY: Duration = Duration::from_secs(1);

const AWAY: Refusal = Refusal::NotSupported(ReadOnly::Driver);

/// The hwmon folder and its inode: a driver loaded again has another one,
/// also under the same name (D49).
pub type DeviceId = (PathBuf, u64);

/// The hwmon device of the board, as it is now.
pub struct Device {
    pub id: DeviceId,
    pub driver: Box<dyn FanWriter>,
}

/// Where the device comes from: sysfs, or a model in the tests.
pub trait Devices: Send {
    fn find(&self, board: &Board) -> Option<Device>;
}

/// The device in sysfs, looked for each time.
pub struct Sysfs;

impl Devices for Sysfs {
    fn find(&self, board: &Board) -> Option<Device> {
        let folder = board.hwmon()?;
        let inode = std::fs::metadata(&folder).ok()?.ino();
        Some(Device {
            id: (folder.clone(), inode),
            driver: Box::new(SysfsDriver::new(folder)),
        })
    }
}

/// Why a call changed nothing, or not what it was for (§3.5.3).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    UnknownChannel(String),
    /// To stop a pump (B6).
    PumpStops,
    NotSupported(ReadOnly),
    /// Manual mode is locked (B4), or it is too early to clear that.
    EmergencyActive,
    /// The driver refused (EIO), or the channel is not in manual mode any
    /// more (EBUSY).
    DriverRejected(String),
    /// The controller did not answer.
    TimedOut(String),
    Hardware(String),
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownChannel(key) => write!(f, "no channel {key:?}"),
            Self::PumpStops => write!(f, "a pump is never stopped"),
            Self::NotSupported(reason) => write!(f, "read only: {}", reason.as_str()),
            Self::EmergencyActive => write!(f, "it is too hot, or was and nobody cleared that"),
            Self::DriverRejected(what) | Self::TimedOut(what) | Self::Hardware(what) => {
                f.write_str(what)
            }
        }
    }
}

/// What the bus has to be told.
#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    /// The key of the channel.
    Changed(String),
    Lost(String, Lost),
    EmergencyEntered {
        /// The key of the temperature.
        sensor: String,
        value: f64,
        threshold: f64,
    },
    EmergencyCleared,
    /// What is said of the emergency is another thing now.
    Emergency,
    /// The device came or went, or is another one.
    DriverLevel,
}

/// What a channel reports now.
#[derive(Debug, Clone)]
pub struct State {
    pub key: String,
    /// `None` without the device or a `pwm`.
    pub mode: Option<Result<Mode, ReadError>>,
    pub duty: Option<Result<u8, ReadError>>,
    /// The duty cycle asked for, while the helper controls the channel.
    pub target: Option<u8>,
    /// At full speed because of the emergency.
    pub emergency: bool,
    /// Why it stopped, and what was asked for then, until the channel is
    /// set again.
    pub lost: Option<(Lost, u8)>,
}

/// A channel taken from the board: one entry of `/run/baseboard/claimed`.
struct Claim {
    key: String,
    /// N of `pwmN`.
    pwm: u8,
    /// `None`: it did not go back to automatic, which every step tries
    /// again.
    hold: Option<Hold>,
}

/// What the helper set on a channel it controls.
struct Hold {
    fan: Fan,
    /// Asked for.
    target: u8,
    /// Written last.
    written: u8,
    written_at: Instant,
    /// The driver gave back what was written last.
    verified: bool,
    /// Set again after sleep, and not verified since.
    resumed: bool,
    /// The steps in a row in which it gave something else.
    foreign: u8,
    mode_reads: FailedReads,
    duty_reads: FailedReads,
    speed_reads: FailedReads,
    /// The fan has turned since the channel was taken.
    turned: bool,
    /// Since when it stands still.
    still: Option<Instant>,
    /// At full speed because of the emergency: the rounds lost to another
    /// program.
    rounds: Option<u8>,
}

impl Hold {
    fn new(fan: Fan, target: u8, written: u8, now: Instant) -> Self {
        Self {
            fan,
            target,
            written,
            written_at: now,
            verified: false,
            resumed: false,
            foreign: 0,
            mode_reads: FailedReads::default(),
            duty_reads: FailedReads::default(),
            speed_reads: FailedReads::default(),
            turned: false,
            still: None,
            rounds: None,
        }
    }

    fn wrote(&mut self, duty: u8, now: Instant) {
        self.written = duty;
        self.written_at = now;
        self.verified = false;
        self.foreign = 0;
    }

    /// The driver gives what was written.
    fn verify(&mut self) {
        self.verified = true;
        self.resumed = false;
        self.foreign = 0;
    }
}

pub struct Control {
    board: Board,
    devices: Box<dyn Devices>,
    run: Run,
    /// The device as it was found last.
    device: Option<DeviceId>,
    /// The same, and nothing while it is away.
    here: Option<DeviceId>,
    claims: Vec<Claim>,
    /// `claimed` could not be written after a channel went back.
    stale: bool,
    lost: BTreeMap<String, (Lost, u8)>,
    sensors: Vec<Sensor>,
    lock: Option<Lock>,
    rest: Rest,
    events: Vec<Event>,
    reads: Reads,
}

impl Control {
    /// The board of `roots`, after the channels that a service before this
    /// one left went back to automatic.
    pub fn load(roots: &Roots) -> Self {
        if let Err(error) = restore::restore(roots) {
            eprintln!("{error}");
        }
        let board = Board::load(roots);
        Self::new(board, Box::new(Sysfs), Run::at(roots.run.clone()))
    }

    pub fn new(board: Board, devices: Box<dyn Devices>, run: Run) -> Self {
        let thresholds = board.thresholds().iter().cloned();
        let mut control = Self {
            sensors: thresholds.map(Sensor::new).collect(),
            lock: Lock::left(run.emergency()),
            here: devices.find(&board).map(|device| device.id),
            board,
            devices,
            run,
            device: None,
            claims: Vec::new(),
            stale: false,
            lost: BTreeMap::new(),
            rest: Rest::Awake,
            events: Vec::new(),
            reads: Reads::default(),
        };
        if let Stored::Is(left) = control.run.claimed() {
            control.adopt(left);
        }
        control
    }

    /// What did not go back at the start is tried again in every step.
    fn adopt(&mut self, left: run::Claimed) {
        let here = self.board.device();
        if here != Some((left.device.as_str(), left.name.as_str())) {
            eprintln!("claimed channels of another device: {}", left.device);
            return;
        }
        self.claims = left
            .channels
            .into_iter()
            .map(|channel| Claim {
                key: channel.key,
                pwm: channel.pwm,
                hold: None,
            })
            .collect();
    }

    pub fn board(&self) -> &Board {
        &self.board
    }

    /// The fans of the profile with what the driver allows now.
    pub fn channels(&self) -> Vec<Channel<'_>> {
        let device = self.devices.find(&self.board);
        self.board
            .channels(device.as_ref().map(|device| &*device.driver as _))
    }

    /// Whether there is something to supervise (D91), so that the loop has
    /// work and the process does not end for want of calls.
    pub fn works(&self) -> bool {
        !self.claims.is_empty() || self.lock.is_some()
    }

    /// What has happened since the last time.
    pub fn take_events(&mut self) -> Vec<Event> {
        std::mem::take(&mut self.events)
    }

    /// The state of the fans of the profile, in its order, read now. The
    /// journal gets every read that failed.
    pub fn states(&mut self) -> Vec<State> {
        self.look();
        let device = self.devices.find(&self.board);
        let fans = self.board.fans();
        let keys: Vec<(String, Option<u8>)> =
            fans.iter().map(|f| (f.key.clone(), f.pwm_index)).collect();
        let states: Vec<State> = keys
            .into_iter()
            .map(|(key, pwm)| self.state_on(device.as_ref(), key, pwm))
            .collect();
        for line in self.reads.journal(&states) {
            eprintln!("{line}");
        }
        states
    }

    /// The state of one channel of the profile.
    pub fn state(&self, key: &str) -> Option<State> {
        let pwm = self.board.fan(key)?.pwm_index;
        let device = self.devices.find(&self.board);
        Some(self.state_on(device.as_ref(), key.to_owned(), pwm))
    }

    fn state_on(&self, device: Option<&Device>, key: String, pwm: Option<u8>) -> State {
        let read = device.zip(pwm);
        State {
            mode: read.map(|(device, pwm)| device.driver.mode(pwm)),
            duty: read.map(|(device, pwm)| device.driver.duty(pwm)),
            target: self.hold(&key).map(|hold| hold.target),
            emergency: self.hold(&key).is_some_and(|hold| hold.rounds.is_some()),
            lost: self.lost.get(&key).copied(),
            key,
        }
    }

    /// Whether `SetManual` would be accepted, and the duty cycle it would
    /// go for (§3.5.3, steps 1–4). Reads only.
    pub fn check_manual(&self, key: &str, duty: u8) -> Result<u8, Refusal> {
        let channels = self.channels();
        let channel = find(&channels, key)?;
        let target = accepted_duty(channel.fan, duty).map_err(|PumpStops| Refusal::PumpStops)?;
        supported(channel)?;
        self.unlocked()?;
        Ok(target)
    }

    /// Whether `SetAuto` would be accepted. Reads only.
    pub fn check_auto(&self, key: &str) -> Result<(), Refusal> {
        let channels = self.channels();
        supported(find(&channels, key)?)?;
        self.unlocked()
    }

    /// Whether `SetAllAuto` would be accepted (D103).
    pub fn check_all_auto(&self) -> Result<(), Refusal> {
        self.unlocked()
    }

    /// `SetManual`: gives the duty cycle the channel goes to.
    pub fn set_manual(&mut self, key: &str, duty: u8, now: Instant) -> Result<u8, Refusal> {
        self.look();
        let target = self.check_manual(key, duty)?;
        // Another program's change is over with this one, also when it
        // fails: the app tells by it why (§3.5.3).
        let external = matches!(self.lost.get(key), Some((Lost::ExternalChange, _)));
        if external {
            self.lost.remove(key);
        }
        let done = self.go_for(key, target, now);
        match &done {
            Ok(()) => {
                eprintln!("{key}: manual mode, {target} of 255");
                self.lost.remove(key);
                self.events.push(Event::Changed(key.to_owned()));
            }
            Err(_) if external && !self.lost.contains_key(key) => {
                self.events.push(Event::Changed(key.to_owned()));
            }
            Err(_) => {}
        }
        done.map(|()| target)
    }

    /// The channel on its way to `target`, taken from the board or not yet.
    fn go_for(&mut self, key: &str, target: u8, now: Instant) -> Result<(), Refusal> {
        let mut device = self.find_device().ok_or(AWAY)?;
        match self.claims.iter_mut().find(|claim| claim.key == key) {
            Some(Claim {
                hold: Some(hold), ..
            }) => {
                hold.target = target;
                self.advance(&mut device, key, now)
            }
            _ => self.take(&mut device, key, target, now),
        }
    }

    /// `SetAuto`: also for a channel that another program has in manual
    /// mode (D101).
    pub fn set_auto(&mut self, key: &str) -> Result<(), Refusal> {
        self.look();
        self.check_auto(key)?;
        let mut device = self.find_device().ok_or(AWAY)?;
        let pwm = self.pwm(key)?;
        self.back(&mut device, key, pwm, "asked for")
            .map_err(|error| Refusal::Hardware(format!("{key}: {error}")))?;
        self.lost.remove(key);
        self.events.push(Event::Changed(key.to_owned()));
        Ok(())
    }

    /// `SetAllAuto`: every channel that the helper has taken. One that
    /// fails holds up no other.
    pub fn set_all_auto(&mut self) -> Result<(), Refusal> {
        self.look();
        self.check_all_auto()?;
        let left = self.back_all("asked for");
        if left.is_empty() {
            Ok(())
        } else {
            let left = left.join(", ");
            Err(Refusal::Hardware(format!("not in automatic mode: {left}")))
        }
    }

    /// The last thing before the process ends, whatever ends it but a
    /// crash: every channel that the helper has goes back (B3 a).
    /// Without a channel there may be no profile either, so that line names
    /// none; the journal has it from the start.
    pub fn give_back(&mut self) {
        if self.claims.is_empty() {
            eprintln!("giving back the fans: none is controlled");
            return;
        }
        let id = self.board.id();
        let keys = keys(&self.claims).join(", ");
        eprintln!("giving back the fans of board profile {id:?}: {keys}");
        self.back_all("the helper ends");
    }

    /// One step of the supervision.
    pub fn step(&mut self, now: Instant) {
        if !self.rested(now) || !self.works() {
            return;
        }
        // Without the device there is nothing to read (D113).
        let Some(mut device) = self.find_device() else {
            return;
        };
        self.retry(&mut device);
        self.watch_modes(&mut device);
        self.watch_temps(&mut device, now);
        self.watch_full_speed(&mut device, now);
        self.watch_duties(&mut device, now);
        self.watch_speeds(&mut device, now);
    }

    /// Takes the channel for the first time, or one that should have gone
    /// back. In the file first (B2): without it nothing is written.
    fn take(
        &mut self,
        device: &mut Device,
        key: &str,
        target: u8,
        now: Instant,
    ) -> Result<(), Refusal> {
        let fan = self.board.fan(key).ok_or(AWAY)?.clone();
        let pwm = fan.pwm_index.ok_or(AWAY)?;
        if self.held().is_empty() {
            self.forget_readings();
        }
        let new_claim = !self.claims.iter().any(|claim| claim.key == key);
        if new_claim {
            self.claims.push(Claim {
                key: key.to_owned(),
                pwm,
                hold: None,
            });
            if let Err(error) = self.save() {
                self.claims.pop();
                // What is in the file is not known now.
                self.stale = true;
                let what = format!("{key}: cannot write down that it is taken: {error}");
                eprintln!("{what}");
                return Err(Refusal::Hardware(what));
            }
        }
        match output::take(&mut *device.driver, pwm, target) {
            Ok(written) => {
                eprintln!("{key}: taken from the board at {written} of 255");
                let hold = Hold::new(fan, target, written, now);
                if let Some(claim) = self.claims.iter_mut().find(|claim| claim.key == key) {
                    claim.hold = Some(hold);
                }
                Ok(())
            }
            // Out of manual mode right after it was found or put there.
            Err(error @ Failed::Write(WriteError::Busy)) => {
                self.release(key, target);
                Err(refusal(key, &error))
            }
            // Nothing was written (D144): a claim made for this call goes
            // again, and one that waits to go back stays.
            Err(error @ Failed::NotRead(_)) => {
                eprintln!("{key}: not taken: {error}");
                if new_claim {
                    self.claims.retain(|claim| claim.key != key);
                    self.save_rest();
                }
                Err(refusal(key, &error))
            }
            Err(error) => {
                eprintln!("{key}: not taken: {error}");
                // The claim stays when this fails too.
                let _ = self.back(device, key, pwm, "it could not be taken");
                Err(refusal(key, &error))
            }
        }
    }

    /// The next duty cycle on the way to the target, if there is one and
    /// the last one is old enough (B8).
    fn advance(&mut self, device: &mut Device, key: &str, now: Instant) -> Result<(), Refusal> {
        let Some((pwm, hold)) = self.hold_mut(key) else {
            return Ok(());
        };
        if hold.written == hold.target || now < hold.written_at + WRITE_EVERY {
            return Ok(());
        }
        let duty = next_duty(hold.written, hold.target);
        match output::set_duty(&mut *device.driver, pwm, duty) {
            Ok(()) => {
                hold.wrote(duty, now);
                Ok(())
            }
            Err(error) => {
                let refusal = refusal(key, &error);
                if error == Failed::Write(WriteError::Busy) {
                    let target = hold.target;
                    self.release(key, target);
                } else {
                    self.lose(device, key, Lost::DriverError);
                }
                Err(refusal)
            }
        }
    }

    /// The helper stops controlling the channel for `reason`: it goes back
    /// to automatic.
    fn lose(&mut self, device: &mut Device, key: &str, reason: Lost) {
        let Some((pwm, hold)) = self.hold_mut(key) else {
            return;
        };
        let target = hold.target;
        // The claim stays when it fails.
        let _ = self.back(device, key, pwm, reason.as_str());
        self.say_lost(key, reason, target);
    }

    /// The helper stops controlling the channel because another program
    /// changed it: nothing is written (B10).
    fn release(&mut self, key: &str, target: u8) {
        self.claims.retain(|claim| claim.key != key);
        self.save_rest();
        self.say_lost(key, Lost::ExternalChange, target);
    }

    fn say_lost(&mut self, key: &str, reason: Lost, target: u8) {
        eprintln!("{key}: not controlled any more: {}", reason.as_str());
        self.lost.insert(key.to_owned(), (reason, target));
        self.events.push(Event::Changed(key.to_owned()));
        self.events.push(Event::Lost(key.to_owned(), reason));
    }

    /// Puts the channel into automatic mode, taken or not. When that fails
    /// a claim stays, with nothing to hold any more.
    fn back(&mut self, device: &mut Device, key: &str, pwm: u8, why: &str) -> Result<(), Failed> {
        let done = output::to_auto(&mut *device.driver, pwm);
        match &done {
            Ok(()) => {
                eprintln!("{key}: in automatic mode: {why}");
                self.claims.retain(|claim| claim.key != key);
                self.save_rest();
            }
            Err(error) => {
                eprintln!("{key}: not in automatic mode: {error}");
                if let Some(claim) = self.claims.iter_mut().find(|claim| claim.key == key) {
                    claim.hold = None;
                }
            }
        }
        done
    }

    /// Puts every claimed channel into automatic mode and gives the keys of
    /// those that are not there.
    fn back_all(&mut self, why: &str) -> Vec<String> {
        let device = self.find_device();
        let claims = self.claims.iter();
        let all: Vec<(String, u8)> = claims.map(|c| (c.key.clone(), c.pwm)).collect();
        let Some(mut device) = device else {
            for claim in &mut self.claims {
                claim.hold = None;
            }
            return all.into_iter().map(|(key, _)| key).collect();
        };
        let mut left = Vec::new();
        for (key, pwm) in all {
            let done = self.back(&mut device, &key, pwm, why);
            self.lost.remove(&key);
            self.events.push(Event::Changed(key.clone()));
            if done.is_err() {
                left.push(key);
            }
        }
        left
    }

    /// What did not go back, or is not written down, is tried again.
    fn retry(&mut self, device: &mut Device) {
        let left: Vec<(String, u8)> = self
            .claims
            .iter()
            .filter(|claim| claim.hold.is_none())
            .map(|claim| (claim.key.clone(), claim.pwm))
            .collect();
        for (key, pwm) in left {
            if self.back(device, &key, pwm, "tried again").is_ok() {
                self.events.push(Event::Changed(key));
            }
        }
        if self.stale {
            self.save_rest();
        }
    }

    /// Writes down what is still taken. A channel that is written down and
    /// not taken any more does no harm, so this is tried again later.
    fn save_rest(&mut self) {
        self.stale = match self.save() {
            Ok(()) => false,
            Err(error) => {
                eprintln!("cannot write down what is taken: {error}");
                true
            }
        };
    }

    fn save(&self) -> std::io::Result<()> {
        let (device, name) = self.board.device().unwrap_or_default();
        let channels = self
            .claims
            .iter()
            .map(|claim| run::Claim {
                key: claim.key.clone(),
                pwm: claim.pwm,
                kinds: vec![run::Kind::Manual],
            })
            .collect();
        self.run
            .save_claimed(&run::Claimed::new(device.into(), name.into(), channels))
    }

    /// The device of the board; a driver that was loaded again has given
    /// every channel back, or it does so now (B3 g).
    fn find_device(&mut self) -> Option<Device> {
        let found = self.devices.find(&self.board);
        let here = found.as_ref().map(|device| device.id.clone());
        if here != self.here {
            self.here = here;
            self.events.push(Event::DriverLevel);
        }
        let mut device = found?;
        let before = self.device.replace(device.id.clone());
        if before.is_some_and(|before| before != device.id) {
            self.lose_all(&mut device, Lost::DriverReloaded);
        }
        Some(device)
    }

    fn pwm(&self, key: &str) -> Result<u8, Refusal> {
        self.board
            .fan(key)
            .and_then(|fan| fan.pwm_index)
            .ok_or(AWAY)
    }

    /// The keys of the channels that the helper controls.
    fn held(&self) -> Vec<String> {
        keys(self.claims.iter().filter(|claim| claim.hold.is_some()))
    }

    fn hold(&self, key: &str) -> Option<&Hold> {
        let claim = self.claims.iter().find(|claim| claim.key == key)?;
        claim.hold.as_ref()
    }

    fn hold_mut(&mut self, key: &str) -> Option<(u8, &mut Hold)> {
        let claim = self.claims.iter_mut().find(|claim| claim.key == key)?;
        Some((claim.pwm, claim.hold.as_mut()?))
    }
}

fn keys<'a>(claims: impl IntoIterator<Item = &'a Claim>) -> Vec<String> {
    let keys = claims.into_iter().map(|claim| claim.key.clone());
    keys.collect()
}

fn find<'a, 'b>(channels: &'a [Channel<'b>], key: &str) -> Result<&'a Channel<'b>, Refusal> {
    channels
        .iter()
        .find(|channel| channel.fan.key == key)
        .ok_or_else(|| Refusal::UnknownChannel(key.to_owned()))
}

fn supported<'a, 'b>(channel: &'a Channel<'b>) -> Result<&'a Channel<'b>, Refusal> {
    match channel.read_only {
        Some(reason) => Err(Refusal::NotSupported(reason)),
        None => Ok(channel),
    }
}

/// The error of a write as §3.5.3 names it.
fn refusal(key: &str, error: &Failed) -> Refusal {
    let what = format!("{key}: {error}");
    match error {
        Failed::Write(WriteError::Io | WriteError::Busy) => Refusal::DriverRejected(what),
        Failed::Write(WriteError::TimedOut) => Refusal::TimedOut(what),
        Failed::Write(WriteError::Missing | WriteError::Os(_))
        | Failed::Read(_)
        | Failed::NotRead(_)
        | Failed::Mode(_) => Refusal::Hardware(what),
    }
}

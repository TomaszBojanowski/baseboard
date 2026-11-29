// SPDX-License-Identifier: GPL-3.0-or-later

//! Temperatures (docs/PROJEKT.md §3.5.6, B4, B3 f): what is too hot runs
//! the channels in manual mode at full speed and locks manual mode until
//! somebody clears it; what cannot be read gives them back.

use std::time::{Duration, Instant};

use baseboard_core::fans::driver::{Mode, WriteError};
use baseboard_core::fans::reads::FailedReads;
use baseboard_core::fans::rules::{Overruns, Threshold, clear_below};

use super::watch::{READ_BACK_FROM, RESUMED_UNTIL, journal};
use super::{Control, Device, Event, Lost, Refusal, keys};
use crate::output::{self, Failed};
use crate::run::{Emergency, Stored};

const FULL: u8 = 255;
/// After this many rounds lost to another program a channel goes back
/// (D117).
const ROUNDS: u8 = 3;
/// How often such a channel is put into automatic mode again while it is
/// too hot.
const INSIST_EVERY: Duration = Duration::from_secs(10);

/// A temperature with a threshold.
pub(super) struct Sensor {
    threshold: Threshold,
    overruns: Overruns,
    reads: FailedReads,
    /// The last good reading has reached the threshold.
    over: bool,
    /// The last three readings failed.
    lost: bool,
}

impl Sensor {
    pub(super) fn new(threshold: Threshold) -> Self {
        Self {
            threshold,
            overruns: Overruns::default(),
            reads: FailedReads::default(),
            over: false,
            lost: false,
        }
    }
}

/// Manual mode is locked.
pub(super) struct Lock {
    /// `None`: the file says nothing.
    reason: Option<Emergency>,
    /// Channels that another program has taken from the emergency: the key
    /// and N of `pwmN`.
    overridden: Vec<(String, u8)>,
    /// When they are looked at again.
    insist: Option<Instant>,
}

impl Lock {
    /// What an earlier service left (D48, D108).
    pub(super) fn left(stored: Stored<Emergency>) -> Option<Self> {
        let reason = match stored {
            Stored::Nothing => return None,
            Stored::Is(emergency) => Some(emergency),
            Stored::Unreadable => None,
        };
        Some(Self {
            reason,
            overridden: Vec::new(),
            insist: None,
        })
    }
}

/// Why manual mode is locked (`EmergencyReason`).
#[derive(Debug, Clone, PartialEq)]
pub struct Reason {
    /// `None`: the file cannot be read.
    pub cause: Option<Cause>,
    /// The keys of the temperatures that cannot be read (D118).
    pub unreadable: Vec<String>,
}

/// The temperature that was too high.
#[derive(Debug, Clone, PartialEq)]
pub struct Cause {
    pub sensor: String,
    pub value: f64,
    pub threshold: f64,
    pub clear_below: f64,
}

impl Control {
    /// `None` while manual mode is not locked.
    pub fn emergency(&self) -> Option<Reason> {
        let lock = self.lock.as_ref()?;
        let cause = lock.reason.as_ref().map(|emergency| Cause {
            sensor: emergency.sensor.clone(),
            value: emergency.value,
            threshold: emergency.threshold,
            clear_below: clear_below(emergency.threshold),
        });
        let lost = self.sensors.iter().filter(|sensor| sensor.lost);
        let unreadable = lost.map(|sensor| sensor.threshold.key.clone());
        Some(Reason {
            cause,
            unreadable: unreadable.collect(),
        })
    }

    pub(super) fn unlocked(&self) -> Result<(), Refusal> {
        match self.lock {
            Some(_) => Err(Refusal::EmergencyActive),
            None => Ok(()),
        }
    }

    /// Whether `AcknowledgeEmergency` would be accepted: every temperature
    /// with a threshold can be read and has cooled down (D102). Reads only.
    pub fn check_acknowledge(&self) -> Result<(), Refusal> {
        if self.lock.is_none() || self.sensors.is_empty() {
            return Ok(());
        }
        let device = self.devices.find(&self.board);
        let device = device.ok_or(Refusal::EmergencyActive)?;
        let cooled = self.sensors.iter().all(|sensor| {
            let temp = device.driver.temp(sensor.threshold.input);
            temp.is_ok_and(|celsius| sensor.threshold.cooled(celsius))
        });
        if cooled {
            Ok(())
        } else {
            Err(Refusal::EmergencyActive)
        }
    }

    /// `AcknowledgeEmergency`: the channels go back to automatic, and
    /// nothing brings back what they were set to (D91).
    pub fn acknowledge(&mut self) -> Result<(), Refusal> {
        self.look();
        self.check_acknowledge()?;
        if self.lock.is_none() {
            return Ok(());
        }
        let left = self.back_all("the emergency was cleared");
        if !left.is_empty() {
            let left = left.join(", ");
            return Err(Refusal::Hardware(format!("not in automatic mode: {left}")));
        }
        if let Err(error) = self.run.remove_emergency() {
            let what = format!("the emergency cannot be removed: {error}");
            eprintln!("{what}");
            return Err(Refusal::Hardware(what));
        }
        eprintln!("the emergency was cleared");
        self.lock = None;
        self.events.push(Event::EmergencyCleared);
        self.events.push(Event::Emergency);
        Ok(())
    }

    /// Nothing that was counted before the supervision began means
    /// anything.
    pub(super) fn forget_readings(&mut self) {
        for sensor in &mut self.sensors {
            *sensor = Sensor::new(sensor.threshold.clone());
        }
    }

    /// The temperatures with a threshold, once in a step.
    pub(super) fn watch_temps(&mut self, device: &mut Device, now: Instant) {
        let unreadable = |sensors: &[Sensor]| -> Vec<bool> {
            sensors.iter().map(|sensor| sensor.lost).collect()
        };
        let before = unreadable(&self.sensors);
        let mut too_hot = None;
        for sensor in &mut self.sensors {
            let temp = device.driver.temp(sensor.threshold.input);
            journal(&sensor.threshold.key, "temperature", &temp);
            sensor.lost = sensor.reads.count_step(&temp);
            if let Ok(celsius) = temp {
                sensor.over = sensor.threshold.reached(celsius);
                if sensor.overruns.count(&sensor.threshold, celsius) {
                    too_hot.get_or_insert((sensor.threshold.clone(), celsius));
                }
            }
        }
        if let Some((threshold, celsius)) = too_hot
            && self.lock.is_none()
        {
            self.enter(device, &threshold, celsius, now);
        }
        // Nobody knows how hot it is then, so the curve of the board has
        // the channels (D116); an emergency stays.
        if self.sensors.iter().any(|sensor| sensor.lost) {
            self.lose_all(device, Lost::SensorError);
        }
        if self.lock.is_some() && unreadable(&self.sensors) != before {
            self.events.push(Event::Emergency);
        }
    }

    /// An emergency begins (B4): in the file first, then every channel the
    /// helper controls at full speed, at once.
    fn enter(&mut self, device: &mut Device, threshold: &Threshold, celsius: f64, now: Instant) {
        let limit = f64::from(threshold.limit);
        eprintln!(
            "emergency: {} has {celsius} °C, the threshold is {limit} °C",
            threshold.key
        );
        let channels = self.held();
        let emergency = Emergency::new(threshold.key.clone(), celsius, limit, channels.clone());
        if let Err(error) = self.run.save_emergency(&emergency) {
            // The fans are what matters now.
            eprintln!("the emergency cannot be written down: {error}");
        }
        self.lock = Some(Lock {
            reason: Some(emergency),
            overridden: Vec::new(),
            insist: None,
        });
        self.events.push(Event::EmergencyEntered {
            sensor: threshold.key.clone(),
            value: celsius,
            threshold: limit,
        });
        self.events.push(Event::Emergency);
        for key in channels {
            self.full_speed(device, &key, now);
        }
    }

    fn full_speed(&mut self, device: &mut Device, key: &str, now: Instant) {
        let Some((pwm, hold)) = self.hold_mut(key) else {
            return;
        };
        hold.target = FULL;
        hold.rounds = Some(0);
        hold.wrote(FULL, now);
        match output::set_duty(&mut *device.driver, pwm, FULL) {
            // What is another program's, the rest of the step sees.
            Ok(()) | Err(Failed::Write(WriteError::Busy)) => {
                eprintln!("{key}: full speed");
                self.events.push(Event::Changed(key.to_owned()));
            }
            Err(error) => {
                eprintln!("{key}: not at full speed: {error}");
                self.lose(device, key, Lost::DriverError);
            }
        }
    }

    /// The channels at full speed: still so, or another program has changed
    /// them, which an emergency does not accept at first (D117).
    pub(super) fn watch_full_speed(&mut self, device: &mut Device, now: Instant) {
        for key in self.held() {
            let Some((pwm, hold)) = self.hold_mut(&key) else {
                continue;
            };
            if hold.rounds.is_none() {
                continue;
            }
            let mode = device.driver.mode(pwm);
            let duty = device.driver.duty(pwm);
            journal(&key, "mode", &mode);
            journal(&key, "duty", &duty);
            let since = now.saturating_duration_since(hold.written_at);
            let there = if hold.resumed {
                RESUMED_UNTIL
            } else {
                READ_BACK_FROM
            };
            if since >= READ_BACK_FROM && duty == Ok(FULL) {
                hold.verify();
            }
            let other_duty = duty.is_ok_and(|duty| duty != FULL) && since >= there;
            if mode == Ok(Mode::Auto) || other_duty {
                self.lost_round(device, &key, now);
            }
        }
        self.insist(device, now);
    }

    fn lost_round(&mut self, device: &mut Device, key: &str, now: Instant) {
        let Some((pwm, hold)) = self.hold_mut(key) else {
            return;
        };
        let rounds = hold.rounds.unwrap_or_default() + 1;
        hold.rounds = Some(rounds);
        eprintln!("{key}: another program changed it during the emergency, {rounds} times");
        if rounds >= ROUNDS {
            self.lose(device, key, Lost::EmergencyOverridden);
            if let Some(lock) = &mut self.lock {
                lock.overridden.push((key.to_owned(), pwm));
                lock.insist.get_or_insert(now + INSIST_EVERY);
            }
            return;
        }
        hold.wrote(FULL, now);
        match output::take(&mut *device.driver, pwm, FULL) {
            // What is another program's again, the next step sees.
            Ok(_) | Err(Failed::Write(WriteError::Busy) | Failed::Mode(_)) => {}
            Err(error) => {
                eprintln!("{key}: not at full speed: {error}");
                self.lose(device, key, Lost::DriverError);
            }
        }
    }

    /// A channel that another program has taken from the emergency is left
    /// to the board, as long as it is too hot.
    fn insist(&mut self, device: &mut Device, now: Instant) {
        let over = self.sensors.iter().any(|sensor| sensor.over);
        let lost = self.sensors.iter().any(|sensor| sensor.lost);
        let Some(lock) = &mut self.lock else {
            return;
        };
        if lost || lock.overridden.is_empty() {
            return;
        }
        if !over {
            lock.insist = None;
            return;
        }
        if lock.insist.is_some_and(|at| now < at) {
            return;
        }
        lock.insist = Some(now + INSIST_EVERY);
        for (key, pwm) in lock.overridden.clone() {
            if device.driver.mode(pwm) != Ok(Mode::Manual) {
                continue;
            }
            match output::to_auto(&mut *device.driver, pwm) {
                Ok(()) => eprintln!("{key}: in automatic mode: it is too hot"),
                Err(error) => eprintln!("{key}: not in automatic mode: {error}"),
            }
            self.events.push(Event::Changed(key));
        }
    }

    /// The helper stops controlling every channel.
    pub(super) fn lose_all(&mut self, device: &mut Device, reason: Lost) {
        for key in keys(&self.claims) {
            self.lose(device, &key, reason);
        }
    }
}

// SPDX-License-Identifier: GPL-3.0-or-later

//! What the supervision sees on the channels the helper controls
//! (docs/PROJEKT.md §3.5.6, B8, B10, B11): whether they still are as it set
//! them, whether they turn, and the next duty cycle on the way to the one
//! asked for.

use std::time::{Duration, Instant};

use baseboard_core::fans::driver::{Mode, ReadError};
use baseboard_core::fans::rules::min_duty;
use baseboard_core::profile::FanRole;

use super::{Control, Device, Lost};

/// Before this the driver gives the value just written, from its cache
/// (D106).
pub(super) const READ_BACK_FROM: Duration = Duration::from_millis(1100);
/// How long the duty cycle may take to get there.
const READ_BACK_UNTIL: Duration = Duration::from_secs(5);
/// The same for one that was set again after sleep: measured, it was not
/// there at once, but 10 s after the computer woke up.
pub(super) const RESUMED_UNTIL: Duration = Duration::from_secs(10);
/// The steps in a row with another duty cycle that mean another program
/// (D107).
const FOREIGN: u8 = 2;
/// How long a fan that has to turn may stand still (B11).
const STILL: Duration = Duration::from_secs(5);

impl Control {
    /// At each call: whether another program has changed the mode of a
    /// channel (B10).
    pub(super) fn look(&mut self) {
        // Around sleep a difference is nobody's change.
        if self.rests() || self.held().is_empty() {
            return;
        }
        let Some(device) = self.find_device() else {
            return;
        };
        for key in self.held() {
            if let Some((pwm, hold)) = self.hold_mut(&key)
                && hold.rounds.is_none()
                && device.driver.mode(pwm) == Ok(Mode::Auto)
            {
                self.lose_to_another(&key);
            }
        }
    }

    /// The same in a step, where failed reads count.
    pub(super) fn watch_modes(&mut self, device: &mut Device) {
        for key in self.held() {
            let Some((pwm, hold)) = self.hold_mut(&key) else {
                continue;
            };
            if hold.rounds.is_some() {
                continue;
            }
            let mode = device.driver.mode(pwm);
            let unknown = hold.mode_reads.count_step(&mode);
            journal(&key, "mode", &mode);
            if mode == Ok(Mode::Auto) {
                self.lose_to_another(&key);
            } else if unknown {
                self.lose(device, &key, Lost::DriverError);
            }
        }
    }

    /// The duty cycle of each channel: as written, or on its way.
    pub(super) fn watch_duties(&mut self, device: &mut Device, now: Instant) {
        for key in self.held() {
            // A channel at full speed has its own rules.
            if self.hold(&key).is_some_and(|hold| hold.rounds.is_some()) {
                continue;
            }
            match self.watch_duty(device, &key, now) {
                None => {
                    // Says itself what goes wrong.
                    let _ = self.advance(device, &key, now);
                }
                Some(Lost::ExternalChange) => self.lose_to_another(&key),
                Some(reason) => self.lose(device, &key, reason),
            }
        }
    }

    fn watch_duty(&mut self, device: &Device, key: &str, now: Instant) -> Option<Lost> {
        let (pwm, hold) = self.hold_mut(key)?;
        let duty = device.driver.duty(pwm);
        journal(key, "duty", &duty);
        if hold.duty_reads.count_step(&duty) {
            return Some(Lost::DriverError);
        }
        let since = now.saturating_duration_since(hold.written_at);
        if since < READ_BACK_FROM {
            return None;
        }
        let duty = duty.ok()?;
        if duty == hold.written {
            hold.verify();
            None
        } else if hold.verified {
            hold.foreign += 1;
            (hold.foreign >= FOREIGN).then_some(Lost::ExternalChange)
        } else if hold.resumed {
            (since >= RESUMED_UNTIL).then_some(Lost::ResumeFailed)
        } else {
            (since >= READ_BACK_UNTIL).then_some(Lost::ReadBackFailed)
        }
    }

    /// The speed of each channel. One that cannot be read (B3 f) or stands
    /// still when it may not (B11) gives back all of them; an emergency is
    /// not left for it.
    pub(super) fn watch_speeds(&mut self, device: &mut Device, now: Instant) {
        if self.lock.is_some() {
            return;
        }
        let lost: Vec<Lost> = self
            .held()
            .iter()
            .filter_map(|key| self.watch_speed(device, key, now))
            .collect();
        if let Some(reason) = lost.first() {
            self.lose_all(device, *reason);
        }
    }

    fn watch_speed(&mut self, device: &Device, key: &str, now: Instant) -> Option<Lost> {
        let (pwm, hold) = self.hold_mut(key)?;
        if hold.fan.fan_index == 0 {
            return None;
        }
        let speed = device.driver.speed(hold.fan.fan_index);
        journal(key, "speed", &speed);
        if hold.speed_reads.count_step(&speed) {
            return Some(Lost::SpeedError);
        }
        // A reading that failed is no standstill, and not the end of one.
        let speed = speed.ok()?;
        let has_to_turn = matches!(hold.fan.role, FanRole::Cpu | FanRole::Pump);
        if speed > 0 {
            hold.turned = true;
            hold.still = None;
            return None;
        }
        let duty = device.driver.duty(pwm).ok()?;
        if !has_to_turn || !hold.turned || duty < min_duty(&hold.fan) {
            hold.still = None;
            return None;
        }
        let since = *hold.still.get_or_insert(now);
        (now.saturating_duration_since(since) >= STILL).then_some(Lost::Stall)
    }

    fn lose_to_another(&mut self, key: &str) {
        if let Some(target) = self.hold(key).map(|hold| hold.target) {
            self.release(key, target);
        }
    }
}

/// Every read of a step that failed is in the journal (B15).
pub(super) fn journal<T>(key: &str, what: &str, read: &Result<T, ReadError>) {
    if let Err(error) = read {
        eprintln!("cannot read the {what} of {key}: {error}");
    }
}

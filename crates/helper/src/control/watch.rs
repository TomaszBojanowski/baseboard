// SPDX-License-Identifier: GPL-3.0-or-later

//! What the supervision sees on the channels the helper controls
//! (docs/PROJEKT.md §3.5.6, B8, B10): whether they still are as it set
//! them, and the next duty cycle on the way to the one asked for.

use std::time::{Duration, Instant};

use baseboard_core::fans::driver::{Mode, ReadError};

use super::{Control, Device, Lost};

/// Before this the driver gives the value just written, from its cache
/// (D106).
const READ_BACK_FROM: Duration = Duration::from_millis(1100);
/// How long the duty cycle may take to get there.
const READ_BACK_UNTIL: Duration = Duration::from_secs(5);
/// The steps in a row with another duty cycle that mean another program
/// (D107).
const FOREIGN: u8 = 2;

impl Control {
    /// At each call: whether another program has changed the mode of a
    /// channel (B10).
    pub(super) fn look(&mut self) {
        if self.claims.iter().all(|claim| claim.hold.is_none()) {
            return;
        }
        let Some(device) = self.find_device() else {
            return;
        };
        for key in self.held() {
            if let Some((pwm, _)) = self.hold_mut(&key)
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
            hold.verified = true;
            hold.foreign = 0;
            None
        } else if hold.verified {
            hold.foreign += 1;
            (hold.foreign >= FOREIGN).then_some(Lost::ExternalChange)
        } else {
            (since >= READ_BACK_UNTIL).then_some(Lost::ReadBackFailed)
        }
    }

    fn lose_to_another(&mut self, key: &str) {
        if let Some(target) = self.hold(key).map(|hold| hold.target) {
            self.release(key, target);
        }
    }

    /// The keys of the channels that the helper controls.
    pub(super) fn held(&self) -> Vec<String> {
        let held = self.claims.iter().filter(|claim| claim.hold.is_some());
        held.map(|claim| claim.key.clone()).collect()
    }
}

/// Every read of a step that failed is in the journal (B15).
pub(super) fn journal<T>(key: &str, what: &str, read: &Result<T, ReadError>) {
    if let Err(error) = read {
        eprintln!("cannot read the {what} of {key}: {error}");
    }
}

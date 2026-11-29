// SPDX-License-Identifier: GPL-3.0-or-later

//! Sleep (docs/PROJEKT.md §3.5.6, B12, D13, D115): the supervision stops,
//! nothing is written before it, and afterwards the channels are compared
//! with what was set on them, whoever may have restored it.

use std::time::{Duration, Instant};

use baseboard_core::fans::driver::Mode;

use super::{Control, Device, Lost};
use crate::output;

/// How long the firmware and the driver have for themselves after sleep.
const SETTLE: Duration = Duration::from_secs(5);
/// How long the helper believes that the computer is about to sleep. The
/// time stands still while it sleeps.
const ABOUT_TO_SLEEP: Duration = Duration::from_secs(30);

/// Whether the supervision rests.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Rest {
    Awake,
    /// Since when.
    Asleep(Instant),
    /// Until when nothing is touched.
    Waking(Instant),
}

impl Control {
    /// The computer is about to sleep: no step and no change from now on.
    pub fn sleep(&mut self, now: Instant) {
        eprintln!("the computer is about to sleep");
        self.rest = Rest::Asleep(now);
    }

    /// The computer has slept.
    pub fn wake(&mut self, now: Instant) {
        eprintln!("the computer is awake");
        self.rest = Rest::Waking(now + SETTLE);
    }

    /// Calls that change something wait as long as this is true (D115).
    pub fn rests(&self) -> bool {
        self.rest != Rest::Awake
    }

    /// Whether a step of the supervision may do its work at `now`; the first
    /// one after sleep only compares.
    pub(super) fn rested(&mut self, now: Instant) -> bool {
        match self.rest {
            Rest::Awake => return true,
            Rest::Asleep(since) => {
                if now.saturating_duration_since(since) >= ABOUT_TO_SLEEP {
                    eprintln!("nobody has said that the computer is awake");
                    self.wake(now);
                }
            }
            Rest::Waking(until) => {
                if now >= until {
                    self.resume(now);
                }
            }
        }
        false
    }

    /// The computer is about to be off: everything goes back (B3 d).
    pub fn shut_down(&mut self) {
        self.back_all("the computer is shut down");
    }

    /// Compares each channel with what was set on it. What differs is set
    /// again, or goes back.
    fn resume(&mut self, now: Instant) {
        if self.claims.is_empty() {
            self.rest = Rest::Awake;
            return;
        }
        // Without the device there is nothing to compare yet.
        let Some(mut device) = self.find_device() else {
            return;
        };
        self.rest = Rest::Awake;
        for key in self.held() {
            self.compare(&mut device, &key, now);
        }
    }

    fn compare(&mut self, device: &mut Device, key: &str, now: Instant) {
        let Some((pwm, hold)) = self.hold_mut(key) else {
            return;
        };
        let mode = device.driver.mode(pwm);
        let duty = device.driver.duty(pwm);
        if mode == Ok(Mode::Manual) && duty == Ok(hold.written) {
            eprintln!("{key}: after sleep as it was");
            return;
        }
        match output::take(&mut *device.driver, pwm, hold.target) {
            Ok(written) => {
                eprintln!("{key}: set again after sleep, to {written} of 255");
                hold.wrote(written, now);
                hold.resumed = true;
            }
            Err(error) => {
                eprintln!("{key}: not set again after sleep: {error}");
                self.lose(device, key, Lost::ResumeFailed);
            }
        }
    }
}

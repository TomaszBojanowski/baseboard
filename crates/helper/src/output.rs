// SPDX-License-Identifier: GPL-3.0-or-later

//! The only writes to the hardware (docs/PROJEKT.md §3.5.5, D127). A mode
//! is read back at once (B10); a duty cycle by the supervision, because the
//! driver gives the value just written for a second (D106). Nothing else in
//! the helper calls [`FanWriter`]; a test looks for it.

use std::fmt;

use baseboard_core::fans::driver::{FanWriter, Mode, ReadError, WriteError};
use baseboard_core::fans::rules::next_duty;

/// Why a channel is not as it should be.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Failed {
    Write(WriteError),
    Read(ReadError),
    /// The mode is another one than the one just written.
    Mode(Mode),
    /// The mode could not be read before anything was written, so nothing
    /// was (D144).
    NotRead(ReadError),
}

impl fmt::Display for Failed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Write(error) => write!(f, "{error}"),
            Self::Read(error) => write!(f, "not read back: {error}"),
            Self::NotRead(error) => write!(f, "mode not read, nothing written: {error}"),
            Self::Mode(Mode::Auto) => write!(f, "still in automatic mode"),
            Self::Mode(Mode::Manual) => write!(f, "still in manual mode"),
        }
    }
}

/// Gives the channel back to the curve of the board. Nothing is written to
/// one that has it already.
pub fn to_auto(driver: &mut dyn FanWriter, pwm: u8) -> Result<(), Failed> {
    if driver.mode(pwm) == Ok(Mode::Auto) {
        return Ok(());
    }
    set_mode(driver, pwm, Mode::Auto)
}

/// Takes the channel from the board: manual mode, in which the driver keeps
/// the duty cycle of the moment, and the first step to `target` (B2, B8).
/// Manual mode is written only when the driver says another one (D144): a
/// second write of it can make the driver restore a wrong duty cycle after
/// resume. When the mode cannot be read nothing is written. Gives the duty
/// cycle it has written, which it always does: what it goes by can be a
/// second old.
pub fn take(driver: &mut dyn FanWriter, pwm: u8, target: u8) -> Result<u8, Failed> {
    match driver.mode(pwm).map_err(Failed::NotRead)? {
        Mode::Manual => {}
        Mode::Auto => set_mode(driver, pwm, Mode::Manual)?,
    }
    let now = driver.duty(pwm).map_err(Failed::Read)?;
    let first = next_duty(now, target);
    set_duty(driver, pwm, first)?;
    Ok(first)
}

/// Sets the duty cycle of a channel in manual mode.
pub fn set_duty(driver: &mut dyn FanWriter, pwm: u8, duty: u8) -> Result<(), Failed> {
    driver.set_duty(pwm, duty).map_err(Failed::Write)
}

fn set_mode(driver: &mut dyn FanWriter, pwm: u8, mode: Mode) -> Result<(), Failed> {
    driver.set_mode(pwm, mode).map_err(Failed::Write)?;
    match driver.mode(pwm).map_err(Failed::Read)? {
        now if now == mode => Ok(()),
        other => Err(Failed::Mode(other)),
    }
}

#[cfg(test)]
mod tests {
    use baseboard_core::fans::driver::FanDriver;
    use baseboard_core::fans::driver::model::{Attribute, ModelChannel, ModelDriver};

    use super::*;

    fn model(mode: Mode, channel: ModelChannel) -> ModelDriver {
        let channel = ModelChannel {
            mode: Some(mode),
            duty: Some(98),
            ..channel
        };
        ModelDriver::new().with_channel(16, channel)
    }

    fn manual(channel: ModelChannel) -> ModelDriver {
        model(Mode::Manual, channel)
    }

    /// Back in automatic mode only when the driver says so.
    #[test]
    fn automatic_mode_is_read_back() {
        let mut driver = manual(ModelChannel::default());
        assert_eq!(to_auto(&mut driver, 16), Ok(()));
        assert_eq!(driver.mode(16), Ok(Mode::Auto));
        let mut deaf = manual(ModelChannel {
            ignored_writes: vec![Attribute::Mode],
            ..ModelChannel::default()
        });
        assert_eq!(to_auto(&mut deaf, 16), Err(Failed::Mode(Mode::Manual)));
        let mut blind = manual(ModelChannel {
            failing: vec![(Attribute::Mode, 5)],
            ..ModelChannel::default()
        });
        assert_eq!(to_auto(&mut blind, 16), Err(Failed::Read(ReadError::Io)));
        let mut refusing = manual(ModelChannel {
            failing_writes: vec![(Attribute::Mode, 110)],
            ..ModelChannel::default()
        });
        assert_eq!(
            to_auto(&mut refusing, 16),
            Err(Failed::Write(WriteError::TimedOut))
        );
        // One that cannot be written is fine when it has nothing to do.
        refusing.channel_mut(16).unwrap().mode = Some(Mode::Auto);
        assert_eq!(to_auto(&mut refusing, 16), Ok(()));
        assert_eq!(
            to_auto(&mut refusing, 3),
            Err(Failed::Write(WriteError::Missing))
        );
    }

    /// Manual mode first, then the duty cycle: down by 10 % at most, up at
    /// once (B8).
    #[test]
    fn taken_from_the_board() {
        for (target, first) in [(0, 73), (80, 80), (98, 98), (200, 200), (255, 255)] {
            let mut driver = model(Mode::Auto, ModelChannel::default());
            assert_eq!(take(&mut driver, 16, target), Ok(first));
            assert_eq!(driver.mode(16), Ok(Mode::Manual));
            assert_eq!(driver.duty(16), Ok(first));
        }
        let mut deaf = model(
            Mode::Auto,
            ModelChannel {
                ignored_writes: vec![Attribute::Mode],
                ..ModelChannel::default()
            },
        );
        assert_eq!(take(&mut deaf, 16, 0), Err(Failed::Mode(Mode::Auto)));
        // Without the duty cycle of the moment nothing says how far down it
        // may go.
        let mut blind = model(
            Mode::Auto,
            ModelChannel {
                failing: vec![(Attribute::Duty, 5)],
                ..ModelChannel::default()
            },
        );
        assert_eq!(take(&mut blind, 16, 0), Err(Failed::Read(ReadError::Io)));
        let mut refusing = model(
            Mode::Auto,
            ModelChannel {
                failing_writes: vec![(Attribute::Duty, 5)],
                ..ModelChannel::default()
            },
        );
        assert_eq!(
            take(&mut refusing, 16, 98),
            Err(Failed::Write(WriteError::Io)),
            "also for the duty cycle it has"
        );
    }

    /// Manual mode only when the channel is in another one (D144); a write
    /// of the mode that would be refused shows that none is made. Without
    /// its mode nothing is written.
    #[test]
    fn manual_mode_only_when_it_is_not() {
        let mut manual_already = manual(ModelChannel {
            failing_writes: vec![(Attribute::Mode, 5)],
            ..ModelChannel::default()
        });
        assert_eq!(take(&mut manual_already, 16, 120), Ok(120));
        assert_eq!(manual_already.duty(16), Ok(120));
        let mut unread = model(
            Mode::Auto,
            ModelChannel {
                failing: vec![(Attribute::Mode, 5)],
                failing_writes: vec![(Attribute::Mode, 5), (Attribute::Duty, 5)],
                ..ModelChannel::default()
            },
        );
        assert_eq!(
            take(&mut unread, 16, 120),
            Err(Failed::NotRead(ReadError::Io))
        );
        assert_eq!(unread.duty(16), Ok(98));
    }
}

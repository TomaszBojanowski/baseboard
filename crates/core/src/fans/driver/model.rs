// SPDX-License-Identifier: GPL-3.0-or-later

//! A model of the `nct6683` driver in memory, for tests of everything that
//! sits on [`FanDriver`] (docs/PROJEKT.md §3.7): which attributes exist,
//! their values, their write bits, failing reads and writes, and what a
//! write does. Manual mode keeps the duty cycle of the moment, and a duty
//! cycle is taken only in manual mode. Writing curves, with the driver's
//! clamping, comes with the curve editor.

use std::collections::BTreeMap;

use super::{
    Capabilities, Capability, CurvePoint, FanDriver, FanWriter, Mode, ReadError, Source, WriteError,
};

/// An attribute of a channel, for failing reads and writes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Attribute {
    Mode,
    Duty,
    Curve,
    Source,
}

/// One channel of the model. An attribute exists when it is `Some`; the
/// write bits decide the capabilities the same way as the file modes do in
/// sysfs (§5.5.2).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ModelChannel {
    pub mode: Option<Mode>,
    pub duty: Option<u8>,
    pub curve: Option<Vec<CurvePoint>>,
    pub source: Option<Source>,
    /// `pwmN_enable` and `pwmN` have the owner write bit.
    pub manual_writable: bool,
    /// Every curve point has the owner write bit.
    pub curve_writable: bool,
    /// `pwmN_auto_channels_temp` has the owner write bit.
    pub source_writable: bool,
    /// Reads of these attributes fail with the errno.
    pub failing: Vec<(Attribute, i32)>,
    /// Writes of these attributes fail with the errno and change nothing.
    pub failing_writes: Vec<(Attribute, i32)>,
    /// Writes of these attributes are taken and change nothing.
    pub ignored_writes: Vec<Attribute>,
    /// The duty cycle that the controller goes to in automatic mode; the
    /// one of the moment without it.
    pub auto_duty: Option<u8>,
}

/// A driver in memory: channels by N of `pwmN`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ModelDriver {
    channels: BTreeMap<u8, ModelChannel>,
    /// °C by N of `tempN_input`; a failing read without one.
    pub temps: BTreeMap<u8, f64>,
    /// rpm by N of `fanN_input`; a failing read without one.
    pub speeds: BTreeMap<u8, u32>,
}

impl ModelDriver {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_channel(mut self, pwm: u8, channel: ModelChannel) -> Self {
        self.channels.insert(pwm, channel);
        self
    }

    pub fn channel_mut(&mut self, pwm: u8) -> Option<&mut ModelChannel> {
        self.channels.get_mut(&pwm)
    }

    /// The channel, unless a read of `attribute` is set to fail.
    fn get(&self, pwm: u8, attribute: Attribute) -> Result<&ModelChannel, ReadError> {
        let channel = self.channels.get(&pwm).ok_or(ReadError::Missing)?;
        match channel.failing.iter().find(|(a, _)| *a == attribute) {
            Some((_, errno)) => Err(ReadError::from_os(&std::io::Error::from_raw_os_error(
                *errno,
            ))),
            None => Ok(channel),
        }
    }

    /// The channel for a write of `attribute`, unless it is set to fail.
    fn get_for_write(
        &mut self,
        pwm: u8,
        attribute: Attribute,
    ) -> Result<&mut ModelChannel, WriteError> {
        let channel = self.channels.get_mut(&pwm).ok_or(WriteError::Missing)?;
        match channel.failing_writes.iter().find(|(a, _)| *a == attribute) {
            Some((_, errno)) => Err(WriteError::from_os(&std::io::Error::from_raw_os_error(
                *errno,
            ))),
            None => Ok(channel),
        }
    }
}

impl FanWriter for ModelDriver {
    fn set_mode(&mut self, pwm: u8, mode: Mode) -> Result<(), WriteError> {
        let channel = self.get_for_write(pwm, Attribute::Mode)?;
        if channel.mode.is_none() {
            return Err(WriteError::Missing);
        }
        if channel.ignored_writes.contains(&Attribute::Mode) {
            return Ok(());
        }
        channel.mode = Some(mode);
        if mode == Mode::Auto {
            channel.duty = channel.auto_duty.or(channel.duty);
        }
        Ok(())
    }

    fn set_duty(&mut self, pwm: u8, duty: u8) -> Result<(), WriteError> {
        let channel = self.get_for_write(pwm, Attribute::Duty)?;
        if channel.mode != Some(Mode::Manual) {
            return Err(WriteError::Busy);
        }
        if channel.ignored_writes.contains(&Attribute::Duty) {
            return Ok(());
        }
        channel.duty = Some(duty);
        Ok(())
    }
}

impl FanDriver for ModelDriver {
    fn capabilities(&self, pwm: u8) -> Capabilities {
        let mut caps = Capabilities::default();
        let Some(c) = self.channels.get(&pwm) else {
            return caps;
        };
        let manual = c.mode.is_some() && c.manual_writable;
        caps.insert_if(Capability::DutyRead, c.duty.is_some());
        caps.insert_if(Capability::Mode, manual);
        caps.insert_if(Capability::DutyWrite, manual && c.duty.is_some());
        let points = c
            .curve
            .as_ref()
            .and_then(|curve| u8::try_from(curve.len()).ok())
            .unwrap_or(0);
        if points > 0 {
            caps.curve_points = points;
            caps.insert(Capability::CurveRead);
            caps.insert_if(Capability::CurveWrite, c.curve_writable);
        }
        caps.insert_if(Capability::SourceRead, c.source.is_some());
        caps.insert_if(
            Capability::SourceWrite,
            c.source.is_some() && c.source_writable,
        );
        caps
    }

    fn mode(&self, pwm: u8) -> Result<Mode, ReadError> {
        self.get(pwm, Attribute::Mode)?
            .mode
            .ok_or(ReadError::Missing)
    }

    fn duty(&self, pwm: u8) -> Result<u8, ReadError> {
        self.get(pwm, Attribute::Duty)?
            .duty
            .ok_or(ReadError::Missing)
    }

    fn curve(&self, pwm: u8) -> Result<Vec<CurvePoint>, ReadError> {
        match &self.get(pwm, Attribute::Curve)?.curve {
            Some(curve) if !curve.is_empty() => Ok(curve.clone()),
            _ => Err(ReadError::Missing),
        }
    }

    fn source(&self, pwm: u8) -> Result<Source, ReadError> {
        self.get(pwm, Attribute::Source)?
            .source
            .ok_or(ReadError::Missing)
    }

    fn temp(&self, input: u8) -> Result<f64, ReadError> {
        self.temps.get(&input).copied().ok_or(ReadError::Io)
    }

    fn speed(&self, fan: u8) -> Result<u32, ReadError> {
        self.speeds.get(&fan).copied().ok_or(ReadError::Io)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fans::driver::DriverLevel;

    fn curve(points: &[(u8, u8)]) -> Vec<CurvePoint> {
        points
            .iter()
            .map(|&(temp, duty)| CurvePoint { temp, duty })
            .collect()
    }

    /// A channel as `hwmon-next` shows it: manual mode, a curve to read.
    fn hwmon_next() -> ModelChannel {
        ModelChannel {
            mode: Some(Mode::Auto),
            duty: Some(98),
            curve: Some(curve(&[
                (0, 94),
                (5, 96),
                (84, 99),
                (85, 255),
                (85, 255),
                (85, 255),
                (85, 255),
            ])),
            source: Some(Source::Temp(1)),
            manual_writable: true,
            ..ModelChannel::default()
        }
    }

    #[test]
    fn capabilities_follow_the_write_bits_as_in_sysfs() {
        let driver = ModelDriver::new()
            // Fedora 7.3.3: a duty cycle, nothing else.
            .with_channel(
                1,
                ModelChannel {
                    duty: Some(124),
                    ..ModelChannel::default()
                },
            )
            .with_channel(16, hwmon_next())
            .with_channel(
                15,
                ModelChannel {
                    curve_writable: true,
                    ..hwmon_next()
                },
            )
            .with_channel(
                14,
                ModelChannel {
                    curve_writable: true,
                    source_writable: true,
                    ..hwmon_next()
                },
            );
        assert_eq!(driver.capabilities(1).level(), DriverLevel::ReadOnly);
        assert_eq!(
            driver.capabilities(16).level(),
            DriverLevel::ManualCurveView
        );
        assert_eq!(driver.capabilities(16).curve_points(), 7);
        assert_eq!(driver.capabilities(15).level(), DriverLevel::Curves);
        assert_eq!(driver.capabilities(14).level(), DriverLevel::CurvesSource);
        // A channel the model does not have.
        assert_eq!(driver.capabilities(2), Capabilities::default());
    }

    #[test]
    fn reads_what_the_channel_has() {
        let driver = ModelDriver::new()
            .with_channel(
                1,
                ModelChannel {
                    duty: Some(124),
                    ..ModelChannel::default()
                },
            )
            .with_channel(16, hwmon_next());
        // As with Fedora's driver.
        assert_eq!(driver.duty(1), Ok(124));
        assert_eq!(driver.mode(1), Err(ReadError::Missing));
        assert_eq!(driver.curve(1), Err(ReadError::Missing));
        assert_eq!(driver.source(1), Err(ReadError::Missing));

        assert_eq!(driver.mode(16), Ok(Mode::Auto));
        assert_eq!(
            driver.curve(16).unwrap()[2],
            CurvePoint { temp: 84, duty: 99 }
        );
        assert_eq!(driver.source(16), Ok(Source::Temp(1)));
    }

    /// Manual mode keeps the duty cycle, a duty cycle needs manual mode, and
    /// automatic mode goes back to the curve.
    #[test]
    fn writes() {
        let channel = ModelChannel {
            auto_duty: Some(98),
            ..hwmon_next()
        };
        let mut driver = ModelDriver::new().with_channel(16, channel);
        assert_eq!(driver.set_duty(16, 150), Err(WriteError::Busy));
        driver.set_mode(16, Mode::Manual).unwrap();
        assert_eq!(driver.mode(16), Ok(Mode::Manual));
        assert_eq!(driver.duty(16), Ok(98));
        driver.set_duty(16, 150).unwrap();
        assert_eq!(driver.duty(16), Ok(150));
        driver.set_mode(16, Mode::Auto).unwrap();
        assert_eq!((driver.mode(16), driver.duty(16)), (Ok(Mode::Auto), Ok(98)));
        assert_eq!(driver.set_mode(1, Mode::Auto), Err(WriteError::Missing));

        driver.channel_mut(16).unwrap().failing_writes =
            vec![(Attribute::Mode, 5), (Attribute::Duty, 110)];
        assert_eq!(driver.set_mode(16, Mode::Manual), Err(WriteError::Io));
        assert_eq!(driver.set_duty(16, 1), Err(WriteError::TimedOut));
        assert_eq!((driver.mode(16), driver.duty(16)), (Ok(Mode::Auto), Ok(98)));

        let channel = driver.channel_mut(16).unwrap();
        channel.failing_writes.clear();
        channel.ignored_writes = vec![Attribute::Mode, Attribute::Duty];
        driver.set_mode(16, Mode::Manual).unwrap();
        assert_eq!(driver.mode(16), Ok(Mode::Auto));
        driver.channel_mut(16).unwrap().mode = Some(Mode::Manual);
        driver.set_duty(16, 1).unwrap();
        assert_eq!(driver.duty(16), Ok(98));
    }

    #[test]
    fn failing_reads() {
        let mut driver = ModelDriver::new().with_channel(16, hwmon_next());
        driver.channel_mut(16).unwrap().failing =
            vec![(Attribute::Curve, 5), (Attribute::Duty, 110)];
        assert_eq!(driver.curve(16), Err(ReadError::Io));
        assert_eq!(driver.duty(16), Err(ReadError::TimedOut));
        // Other attributes still read.
        assert_eq!(driver.mode(16), Ok(Mode::Auto));
        // A failing read does not change the capabilities.
        assert_eq!(driver.capabilities(16).curve_points(), 7);
    }
}

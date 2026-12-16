// SPDX-License-Identifier: GPL-3.0-or-later

//! The safety rules that need no hardware (docs/PROJEKT.md §4): what duty
//! cycle a channel may get (B5, B6), how fast it goes there (B8), and what
//! temperature is an emergency (B4). The helper decides by them; the app
//! shows the same limits.

use crate::profile::{Fan, FanRole, Profile, TempRole};
use crate::units::duty_from_percent;

/// A pump is never stopped (B6).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PumpStops;

/// The lowest duty cycle of manual mode, 0–255 (B5).
pub fn min_duty(fan: &Fan) -> u8 {
    duty_from_percent(fan.min_duty())
}

/// The duty cycle a channel gets when somebody asks for `wanted`: never
/// below its minimum (B5). To stop a pump is refused instead of raised, so
/// that nobody believes it can be stopped (B6).
pub fn accepted_duty(fan: &Fan, wanted: u8) -> Result<u8, PumpStops> {
    if fan.role == FanRole::Pump && wanted == 0 {
        return Err(PumpStops);
    }
    Ok(wanted.max(min_duty(fan)))
}

/// How far a duty cycle goes down in one second: 10 % (B8, D114).
pub const STEP_DOWN: u8 = 25;

/// What to write next on the way from `now` to `target` (B8): up at once,
/// down by [`STEP_DOWN`] at most.
pub fn next_duty(now: u8, target: u8) -> u8 {
    target.max(now.saturating_sub(STEP_DOWN))
}

/// Above this a reading is an emergency whatever the threshold, °C (B4).
const IMPLAUSIBLE: f64 = 125.0;
/// How far below its threshold a sensor has to be before an emergency may
/// be cleared, °C (D102).
const HYSTERESIS: f64 = 10.0;
/// How many readings in a row have to reach a threshold (B4), and to be
/// above [`IMPLAUSIBLE`] whatever the sensor.
const READINGS: u8 = 3;
/// The same for the processor: under load it reaches its own limit for some
/// seconds, until its fan has caught up with the curve (D148).
const PROCESSOR_READINGS: u8 = 60;

/// A temperature that can be an emergency (B4).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Threshold {
    /// The key of the temperature in the profile.
    pub key: String,
    pub role: TempRole,
    /// N of `tempN_input`.
    pub input: u8,
    /// °C.
    pub limit: u8,
}

impl Threshold {
    /// The processor holds its temperature at its own limit, so reaching
    /// the threshold is enough there; elsewhere it has to be passed.
    pub fn reached(&self, celsius: f64) -> bool {
        let limit = f64::from(self.limit);
        celsius > IMPLAUSIBLE
            || match self.role {
                TempRole::Cpu => celsius >= limit,
                TempRole::System | TempRole::Vrm | TempRole::Chipset => celsius > limit,
            }
    }

    /// Whether the sensor has cooled down enough to clear an emergency.
    pub fn cooled(&self, celsius: f64) -> bool {
        celsius <= clear_below(f64::from(self.limit))
    }

    /// How many readings in a row have to reach the threshold.
    fn readings(&self) -> u8 {
        match self.role {
            TempRole::Cpu => PROCESSOR_READINGS,
            TempRole::System | TempRole::Vrm | TempRole::Chipset => READINGS,
        }
    }
}

/// At or below this an emergency of the threshold `limit` may be cleared,
/// °C (D102).
pub fn clear_below(limit: f64) -> f64 {
    limit - HYSTERESIS
}

/// The readings of one sensor with a threshold, one for each step of the
/// supervision. Only good ones count: a failed reading neither adds to them
/// nor begins again (D116).
#[derive(Debug, Clone, Default)]
pub struct Overruns {
    in_a_row: u8,
    implausible_in_a_row: u8,
}

impl Overruns {
    /// Counts a good reading and says whether it is an emergency now.
    pub fn count(&mut self, threshold: &Threshold, celsius: f64) -> bool {
        let next = |count: u8, more: bool| if more { count.saturating_add(1) } else { 0 };
        self.in_a_row = next(self.in_a_row, threshold.reached(celsius));
        self.implausible_in_a_row = next(self.implausible_in_a_row, celsius > IMPLAUSIBLE);
        self.in_a_row >= threshold.readings() || self.implausible_in_a_row >= READINGS
    }
}

/// The thresholds in force: those of `profile`, but never higher than in
/// the `shipped` one of the same board, and none that it has is left out
/// (D109). With them, what of `profile` was ignored, for the journal.
pub fn thresholds(profile: &Profile, shipped: Option<&Profile>) -> (Vec<Threshold>, Vec<String>) {
    let of = |profile: &Profile| -> Vec<Threshold> {
        profile
            .temps
            .iter()
            .filter_map(|temp| {
                Some(Threshold {
                    key: temp.key.clone(),
                    role: temp.role,
                    input: temp.input,
                    limit: temp.emergency_c?,
                })
            })
            .collect()
    };
    let mut all = of(profile);
    let mut ignored = Vec::new();
    for own in shipped.map(of).unwrap_or_default() {
        match all.iter_mut().find(|t| t.input == own.input) {
            Some(threshold) if threshold.limit > own.limit => {
                ignored.push(format!(
                    "the emergency threshold of {} stays at {} °C, not {} °C",
                    threshold.key, own.limit, threshold.limit
                ));
                threshold.limit = own.limit;
            }
            Some(_) => {}
            None => {
                ignored.push(format!(
                    "the emergency threshold of {} stays at {} °C",
                    own.key, own.limit
                ));
                all.push(own);
            }
        }
    }
    (all, ignored)
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS_7E61: &str = include_str!("../../../../data/boards/ms-7e61.toml");

    fn profile(changes: &[(&str, &str)]) -> Profile {
        let mut text = MS_7E61.to_owned();
        for (old, new) in changes {
            assert!(text.contains(old), "{old}");
            text = text.replace(old, new);
        }
        crate::profile::parse(&text).unwrap()
    }

    fn fan(profile: &Profile, key: &str) -> Fan {
        profile.fans.iter().find(|f| f.key == key).unwrap().clone()
    }

    /// Every request (B5, B6): at least 30 % for the processor's fan, 50 %
    /// for the pump, and the fixed floors whatever a profile says.
    #[test]
    fn accepted_duty_of_every_request() {
        let board = profile(&[]);
        let low = profile(&[("min_duty = 30", ""), ("min_duty = 50", "")]);
        for wanted in 0..=255u8 {
            let cpu = |profile| accepted_duty(&fan(profile, "cpu1"), wanted);
            assert_eq!(cpu(&board), Ok(wanted.max(76)));
            assert_eq!(cpu(&low), Ok(wanted.max(51)));
            assert_eq!(accepted_duty(&fan(&board, "sys1"), wanted), Ok(wanted));
            let pump = |profile| accepted_duty(&fan(profile, "pump1"), wanted);
            if wanted == 0 {
                assert_eq!((pump(&board), pump(&low)), (Err(PumpStops), Err(PumpStops)));
            } else {
                assert_eq!(pump(&board), Ok(wanted.max(127)));
                assert_eq!(pump(&low), Ok(wanted.max(102)));
            }
        }
    }

    /// From any duty cycle to any other: up at once, down by 25 at most,
    /// never past the target, and there after a limited number of steps.
    #[test]
    fn every_way_to_a_target() {
        for start in 0..=255u8 {
            for target in 0..=255u8 {
                let mut now = start;
                let mut steps = 0;
                while now != target {
                    let next = next_duty(now, target);
                    if target > now {
                        assert_eq!(next, target);
                    } else {
                        assert!(next >= target && now - next <= STEP_DOWN && next < now);
                    }
                    now = next;
                    steps += 1;
                }
                assert!(steps <= 11, "{start} to {target}: {steps}");
            }
        }
        assert_eq!(next_duty(98, 98), 98);
    }

    fn threshold(role: TempRole, limit: u8) -> Threshold {
        Threshold {
            key: "x".into(),
            role,
            input: 1,
            limit,
        }
    }

    #[test]
    fn when_a_threshold_is_reached() {
        let cpu = threshold(TempRole::Cpu, 95);
        assert!(!cpu.reached(94.9));
        assert!(cpu.reached(95.0));
        for role in [TempRole::System, TempRole::Vrm, TempRole::Chipset] {
            let other = threshold(role, 80);
            assert!(!other.reached(80.0), "{role:?}");
            assert!(other.reached(80.5), "{role:?}");
        }
        // Whatever the threshold; a profile has none above 125.
        let high = threshold(TempRole::Vrm, 200);
        assert!(!high.reached(125.0));
        assert!(high.reached(126.0));
        assert!(cpu.cooled(85.0) && !cpu.cooled(85.5));
        assert_eq!(clear_below(95.0), 85.0);
    }

    /// Readings in a row, and only good ones: three of most sensors, 60 of
    /// the processor (D148), and three above 125 °C of any.
    #[test]
    fn readings_in_a_row() {
        let first = |threshold: &Threshold, readings: &[f64]| {
            let mut overruns = Overruns::default();
            let counts: Vec<bool> = readings
                .iter()
                .map(|t| overruns.count(threshold, *t))
                .collect();
            counts.iter().position(|emergency| *emergency)
        };
        let vrm = threshold(TempRole::Vrm, 90);
        assert_eq!(first(&vrm, &[91.0, 91.0, 89.0, 91.0, 91.0, 91.0]), Some(5));

        let cpu = threshold(TempRole::Cpu, 95);
        let mut hot = vec![95.0; 59];
        assert_eq!(first(&cpu, &hot), None);
        hot.push(96.0);
        assert_eq!(first(&cpu, &hot), Some(59));
        hot[30] = 94.0;
        assert_eq!(first(&cpu, &hot), None);
        assert_eq!(first(&cpu, &[95.0, 126.0, 126.0, 126.0]), Some(3));
        assert_eq!(first(&cpu, &[126.0, 126.0, 99.0, 126.0]), None);

        let mut overruns = Overruns::default();
        for _ in 0..300 {
            overruns.count(&cpu, 99.0);
        }
        assert!(overruns.count(&cpu, 99.0));
    }

    /// The lower threshold counts, and none of the shipped profile is lost
    /// (D109).
    #[test]
    fn thresholds_of_the_administrator() {
        let shipped = profile(&[]);
        let limits = |profile: &Profile| -> Vec<(String, u8)> {
            let (all, _) = thresholds(profile, Some(&shipped));
            all.into_iter().map(|t| (t.key, t.limit)).collect()
        };
        let own = [("cpu", 95), ("system", 80), ("vrm", 90), ("chipset", 80)]
            .map(|(key, limit)| (key.to_owned(), limit));
        assert_eq!(limits(&shipped), own);
        assert!(thresholds(&shipped, Some(&shipped)).1.is_empty());
        assert!(thresholds(&shipped, None).1.is_empty());

        let lower = profile(&[("emergency_c = 95", "emergency_c = 50")]);
        assert_eq!(limits(&lower)[0], ("cpu".to_owned(), 50));
        assert!(thresholds(&lower, Some(&shipped)).1.is_empty());

        let higher = profile(&[("emergency_c = 95", "emergency_c = 110")]);
        assert_eq!(limits(&higher), own);
        assert_eq!(
            thresholds(&higher, Some(&shipped)).1,
            ["the emergency threshold of cpu stays at 95 °C, not 110 °C"]
        );
        // Without the other profile its own counts.
        assert_eq!(thresholds(&higher, None).0[0].limit, 110);

        // Left out, or under another name.
        let none = profile(&[("emergency_c = 95\n", "")]);
        assert!(limits(&none).contains(&("cpu".to_owned(), 95)));
        assert_eq!(thresholds(&none, Some(&shipped)).1.len(), 1);
        let renamed = profile(&[("key = \"vrm\"", "key = \"mos\""), ("= 90", "= 99")]);
        assert!(limits(&renamed).contains(&("mos".to_owned(), 90)));
        assert_eq!(limits(&renamed).len(), 4);
    }
}

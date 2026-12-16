// SPDX-License-Identifier: GPL-3.0-or-later

//! Too hot, not to be read, and standing still (docs/PROJEKT.md §3.5.6, B3
//! f, B4, B11).

use baseboard_core::fans::driver::model::Attribute;

use super::super::emergency::{Cause, Reason};
use super::*;

const EIO: i32 = 5;
const EBUSY: i32 = 16;
/// `tempN_input` of the processor, and of the sensor of the power stage.
const T_CPU: u8 = 1;
const T_VRM: u8 = 3;

impl Bench {
    /// sys1 and sys2 at some speed, and too hot for long enough.
    fn hot(test: &str) -> Self {
        let mut bench = Self::new(test);
        bench.settled("sys1", 120);
        bench.settled("sys2", 40);
        bench.temp(T_CPU, 96.0);
        bench.steps(CPU_READINGS);
        assert!(bench.control.emergency().is_some());
        bench.writes();
        bench.events();
        bench
    }

    fn stored(&self) -> Stored<run::Emergency> {
        Run::at(self.files()).emergency()
    }
}

/// At the 60th reading of the processor (D148): in the file first, then
/// every channel that the helper controls at once at full speed, and no
/// other (D85).
#[test]
fn full_speed() {
    let mut bench = Bench::new("full_speed");
    bench.settled("sys1", 120);
    bench.settled("sys2", 40);
    // Not the helper's.
    for pwm in [CPU, PUMP, 14] {
        bench.channel(pwm, |c| c.mode = Some(Mode::Manual));
    }
    bench.temp(T_CPU, 95.0);
    bench.steps(CPU_READINGS - 1);
    assert!(bench.writes().is_empty() && bench.events().is_empty());
    assert_eq!(bench.control.emergency(), None);
    bench.step();
    assert_eq!(bench.writes(), ["pwm16=255!", "pwm15=255!"]);
    assert_eq!(
        bench.events(),
        [
            "emergency: cpu 95 of 95",
            "emergency",
            "sys1 changed",
            "sys2 changed"
        ]
    );
    let cause = Cause {
        sensor: "cpu".into(),
        value: 95.0,
        threshold: 95.0,
        clear_below: 85.0,
    };
    let reason = Reason {
        cause: Some(cause),
        unreadable: Vec::new(),
    };
    assert_eq!(bench.control.emergency(), Some(reason));
    let Stored::Is(stored) = bench.stored() else {
        panic!("no file");
    };
    assert_eq!(stored.channels, ["sys1", "sys2"]);
    assert_eq!((stored.value, stored.threshold), (95.0, 95.0));
    for key in ["sys1", "sys2"] {
        let state = bench.state(key);
        assert!(state.emergency, "{key}");
        assert_eq!(state.target, Some(255));
    }
    for key in ["cpu1", "pump1", "sys3", "sys4"] {
        assert!(!bench.state(key).emergency, "{key}");
    }
    // It stays so, also when it is cool again: nobody has cleared it.
    bench.temp(T_CPU, 40.0);
    bench.steps(500);
    assert!(bench.writes().is_empty() && bench.events().is_empty());
    assert_eq!([bench.duty(SYS1), bench.duty(SYS2)], [255, 255]);
    for pwm in [CPU, PUMP, 14] {
        assert_eq!((bench.mode(pwm), bench.duty(pwm)), (Mode::Manual, BOARD));
    }
    assert!(bench.control.works());
}

/// Every sensor of the profile, by its own threshold and number of readings
/// (D148); above 125 °C whatever it is, at the third.
#[test]
fn each_sensor() {
    for (input, key, below, above, readings) in [
        (1, "cpu", 94.5, 95.0, CPU_READINGS),
        (1, "cpu", 94.5, 126.0, 3),
        (2, "system", 80.0, 80.5, 3),
        (3, "vrm", 90.0, 90.5, 3),
        (4, "chipset", 80.0, 126.0, 3),
    ] {
        let mut bench = Bench::new("each_sensor");
        bench.settled("sys1", 120);
        bench.temp(input, below);
        bench.steps(100);
        assert_eq!(bench.control.emergency(), None, "{key}");
        bench.temp(input, above);
        bench.steps(readings - 1);
        assert_eq!(bench.control.emergency(), None, "{key} {above}");
        bench.step();
        let reason = bench.control.emergency().unwrap();
        assert_eq!(reason.cause.unwrap().sensor, key);
    }
}

/// A failed reading neither counts nor begins again; a low one does (D116).
#[test]
fn readings_in_a_row() {
    let mut bench = Bench::new("readings_in_a_row");
    bench.settled("sys1", 120);
    let mut readings = |readings: &[Option<f64>]| {
        for reading in readings {
            match reading {
                Some(celsius) => bench.temp(T_CPU, *celsius),
                None => bench.no_temp(T_CPU),
            }
            bench.step();
        }
        bench.control.emergency().is_some()
    };
    let hot = [Some(96.0); CPU_READINGS - 1];
    assert!(!readings(&hot));
    assert!(!readings(&[Some(94.0)]));
    assert!(!readings(&hot));
    assert!(!readings(&[None, None]));
    assert!(readings(&hot[..1]));
}

/// What was read before the helper controlled anything does not count.
#[test]
fn readings_before() {
    let mut bench = Bench::new("readings_before");
    bench.settled("sys1", 120);
    bench.temp(T_CPU, 96.0);
    bench.steps(CPU_READINGS - 1);
    assert_eq!(bench.control.set_auto("sys1"), Ok(()));
    bench.steps(2);
    assert_eq!(bench.set("sys1", 120), Ok(120));
    bench.steps(CPU_READINGS - 1);
    assert_eq!(bench.control.emergency(), None);
    // Another channel begins nothing.
    assert_eq!(bench.set("sys2", 120), Ok(120));
    bench.step();
    assert!(bench.control.emergency().is_some());
}

/// Nothing but clearing it: manual mode and automatic mode are refused, and
/// nothing is written for that (D103).
#[test]
fn locked() {
    let mut bench = Bench::hot("locked");
    let active = || Err(Refusal::EmergencyActive);
    for key in ["sys1", "sys2", "sys3"] {
        assert_eq!(bench.set(key, 100), active());
        assert_eq!(bench.control.set_auto(key), Err(Refusal::EmergencyActive));
    }
    assert_eq!(bench.control.set_all_auto(), Err(Refusal::EmergencyActive));
    // What is never supported is said first.
    let untested = Err(Refusal::NotSupported(ReadOnly::Untested));
    assert_eq!(bench.set("cpu1", 100), untested);
    assert!(bench.writes().is_empty() && bench.events().is_empty());
}

/// Every sensor has to be read and 10 °C below its threshold (D102); then
/// the channels are automatic, and stay so (D91).
#[test]
fn cleared() {
    let mut bench = Bench::hot("cleared");
    let too_early = |bench: &mut Bench| {
        assert_eq!(bench.control.acknowledge(), Err(Refusal::EmergencyActive));
        assert!(bench.writes().is_empty());
    };
    too_early(&mut bench);
    bench.temp(T_CPU, 85.5);
    too_early(&mut bench);
    bench.temp(T_CPU, 85.0);
    // Another sensor, which never was too hot.
    bench.temp(T_VRM, 80.5);
    too_early(&mut bench);
    bench.no_temp(T_VRM);
    too_early(&mut bench);
    bench.temp(T_VRM, 80.0);
    bench.model.lock().inode = None;
    too_early(&mut bench);
    bench.model.lock().inode = Some(1);
    assert_eq!(bench.control.acknowledge(), Ok(()));
    assert_eq!(bench.writes(), ["pwm16_enable=2!", "pwm15_enable=2!"]);
    assert_eq!(
        bench.events(),
        [
            "sys1 changed",
            "sys2 changed",
            "emergency cleared",
            "emergency"
        ]
    );
    assert_eq!(bench.stored(), Stored::Nothing);
    assert!(bench.claimed().is_empty() && !bench.control.works());
    assert!(!bench.state("sys1").emergency);
    bench.steps(20);
    assert!(bench.writes().is_empty());
    // Without one there is nothing to clear.
    assert_eq!(bench.control.acknowledge(), Ok(()));
    assert!(bench.events().is_empty());
    // Manual mode is there again.
    assert_eq!(bench.set("sys1", 100), Ok(100));
}

/// A channel that does not go back, or a file that cannot be removed, keeps
/// the lock.
#[test]
fn not_cleared() {
    let mut bench = Bench::hot("not_cleared");
    bench.temp(T_CPU, 60.0);
    bench.channel(SYS2, |c| c.failing_writes = vec![(Attribute::Mode, EIO)]);
    let refusal = Refusal::Hardware("not in automatic mode: sys2".into());
    assert_eq!(bench.control.acknowledge(), Err(refusal));
    assert!(bench.control.emergency().is_some());
    assert_eq!(bench.claimed(), ["sys2"]);
    bench.channel(SYS2, |c| c.failing_writes.clear());
    let file = bench.files().join("emergency");
    std::fs::remove_file(&file).unwrap();
    std::fs::create_dir(&file).unwrap();
    let refusal = bench.control.acknowledge();
    assert!(matches!(refusal, Err(Refusal::Hardware(_))), "{refusal:?}");
    assert!(bench.control.emergency().is_some());
    std::fs::remove_dir(&file).unwrap();
    assert_eq!(bench.control.acknowledge(), Ok(()));
    assert_eq!(bench.control.emergency(), None);
}

/// After a start of the helper in between: the channels are automatic and
/// stay so; manual mode is locked until somebody clears it (D108).
#[test]
fn after_a_start_again() {
    let mut bench = Bench::hot("after_a_start_again");
    bench.start_again();
    assert!(bench.control.works());
    let reason = bench.control.emergency().unwrap();
    let cause = reason.cause.unwrap();
    assert_eq!((cause.sensor.as_str(), cause.value), ("cpu", 96.0));
    bench.steps(20);
    assert!(bench.writes().is_empty() && bench.events().is_empty());
    assert!(!bench.state("sys1").emergency);
    assert_eq!(bench.set("sys1", 100), Err(Refusal::EmergencyActive));
    bench.temp(T_CPU, 50.0);
    assert_eq!(bench.control.acknowledge(), Ok(()));
    assert_eq!(bench.events(), ["emergency cleared", "emergency"]);
    assert!(!bench.control.works());
}

/// A file that says nothing locks all the same (§3.5.7).
#[test]
fn unreadable_file() {
    let mut bench = Bench::new("unreadable_emergency");
    std::fs::write(bench.files().join("emergency"), "{").unwrap();
    bench.load_again();
    let reason = Reason {
        cause: None,
        unreadable: Vec::new(),
    };
    assert_eq!(bench.control.emergency(), Some(reason));
    assert_eq!(bench.set("sys1", 100), Err(Refusal::EmergencyActive));
    assert_eq!(bench.control.acknowledge(), Ok(()));
    assert_eq!(bench.stored(), Stored::Nothing);
    assert_eq!(bench.set("sys1", 100), Ok(100));
}

/// The fans come first: an emergency that cannot be written down is one.
#[test]
fn not_written_down() {
    let mut bench = Bench::new("emergency_not_written_down");
    bench.settled("sys1", 120);
    std::fs::create_dir(bench.files().join(".emergency.new")).unwrap();
    bench.temp(T_CPU, 96.0);
    bench.steps(CPU_READINGS);
    assert_eq!(bench.writes(), ["pwm16=255"]);
    assert!(bench.control.emergency().is_some());
}

/// Another program changes the mode or the duty cycle of a channel at full
/// speed: twice it is set again, the third time it goes back, for the whole
/// emergency (D117). Manual mode is written only when it is not (D144).
#[test]
fn another_program_during_the_emergency() {
    type Change = fn(&mut ModelChannel);
    let changes: [(Change, &[&str]); 2] = [
        (
            |c| c.mode = Some(Mode::Auto),
            &["pwm16_enable=1!", "pwm16=255!"],
        ),
        (
            |c| {
                c.mode = Some(Mode::Manual);
                c.duty = Some(60);
            },
            &["pwm16=255!"],
        ),
    ];
    for (change, again) in changes {
        let mut bench = Bench::hot("another_program_during_the_emergency");
        bench.steps(3);
        for round in 1..=2 {
            bench.channel(SYS1, change);
            // A call does not count.
            bench.control.states();
            bench.step();
            assert_eq!(bench.writes(), again, "round {round}");
            assert!(bench.state("sys1").emergency);
            // Quiet times in between do not begin again.
            bench.steps(30);
            assert!(bench.writes().is_empty());
        }
        assert!(bench.events().is_empty());
        bench.channel(SYS1, change);
        bench.step();
        assert_eq!(
            bench.events(),
            ["sys1 changed", "sys1 lost: emergency-overridden"]
        );
        assert_eq!(bench.mode(SYS1), Mode::Auto);
        assert_eq!(bench.claimed(), ["sys2"]);
        let state = bench.state("sys1");
        assert!(!state.emergency && state.target.is_none());
        assert!(bench.state("sys2").emergency);
        assert!(bench.control.emergency().is_some());
    }
}

/// One after another, every second step: the value just written is in the
/// cache of the driver at the one in between (D106).
#[test]
fn rounds_one_after_another() {
    let mut bench = Bench::hot("rounds_one_after_another");
    bench.steps(3);
    let mut changed = 0;
    for _ in 0..10 {
        bench.channel(SYS1, |c| {
            if c.mode == Some(Mode::Manual) {
                c.duty = Some(60);
            }
        });
        bench.step();
        changed += 1;
        if !bench.state("sys1").emergency {
            break;
        }
    }
    assert_eq!(changed, 5);
}

/// Such a channel is put into automatic mode every 10 s while it is too
/// hot, not below the threshold, and again above it; not without a reading.
#[test]
fn automatic_mode_is_insisted_on() {
    let mut bench = Bench::hot("automatic_mode_is_insisted_on");
    bench.steps(3);
    for _ in 0..3 {
        bench.channel(SYS1, |c| c.mode = Some(Mode::Auto));
        bench.step();
    }
    bench.writes();
    bench.events();
    let manual = |bench: &Bench| bench.channel(SYS1, |c| c.mode = Some(Mode::Manual));
    manual(&bench);
    bench.steps(9);
    assert!(bench.writes().is_empty());
    bench.step();
    assert_eq!(bench.writes(), ["pwm16_enable=2!"]);
    assert_eq!(bench.events(), ["sys1 changed"]);
    // Automatic already: nothing to write.
    bench.steps(10);
    assert!(bench.writes().is_empty());
    manual(&bench);
    bench.temp(T_CPU, 90.0);
    bench.steps(30);
    assert!(bench.writes().is_empty());
    bench.temp(T_CPU, 96.0);
    bench.step();
    assert_eq!(bench.writes(), ["pwm16_enable=2!"]);
    // Nobody knows how hot it is.
    manual(&bench);
    bench.no_temp(T_VRM);
    bench.steps(30);
    assert_eq!(bench.writes(), ["pwm15_enable=2!"], "that is sys2");
    assert_eq!(bench.mode(SYS1), Mode::Manual);
}

/// Writes that fail when an emergency begins.
#[test]
fn write_errors_at_full_speed() {
    // Out of manual mode: another program, so it is set again.
    let mut bench = Bench::new("write_errors_at_full_speed");
    bench.settled("sys1", 120);
    bench.temp(T_CPU, 96.0);
    bench.steps(CPU_READINGS - 1);
    bench.channel(SYS1, |c| c.failing_writes = vec![(Attribute::Duty, EBUSY)]);
    bench.step();
    assert_eq!(bench.writes(), ["pwm16=255!"]);
    assert!(bench.state("sys1").emergency);
    bench.channel(SYS1, |c| {
        c.failing_writes.clear();
        c.mode = Some(Mode::Auto);
    });
    bench.step();
    assert_eq!(bench.writes(), ["pwm16_enable=1!", "pwm16=255!"]);
    assert_eq!(bench.duty(SYS1), 255);

    // Refused: automatic mode, where the board has its curve.
    let mut bench = Bench::new("write_errors_at_full_speed");
    bench.settled("sys1", 120);
    bench.temp(T_CPU, 96.0);
    bench.steps(CPU_READINGS - 1);
    bench.channel(SYS1, |c| c.failing_writes = vec![(Attribute::Duty, EIO)]);
    bench.step();
    assert_eq!(
        bench.events(),
        [
            "emergency: cpu 96 of 95",
            "emergency",
            "sys1 changed",
            "sys1 lost: driver-error"
        ]
    );
    assert_eq!(bench.mode(SYS1), Mode::Auto);
    assert!(bench.control.emergency().is_some());
}

/// A channel at full speed that cannot be read stays there: nothing says
/// that it is not at full speed, and it is too hot.
#[test]
fn channel_is_not_read_during_the_emergency() {
    for attribute in [Attribute::Mode, Attribute::Duty] {
        let mut bench = Bench::hot("channel_is_not_read_during_the_emergency");
        bench.steps(3);
        bench.channel(SYS1, |c| c.failing = vec![(attribute, EIO)]);
        bench.steps(10);
        assert!(bench.writes().is_empty() && bench.events().is_empty());
        assert!(bench.state("sys1").emergency, "{attribute:?}");
    }
}

/// Three failed readings of a temperature in a row: every channel goes
/// back, and nothing is locked (D116).
#[test]
fn temperature_is_not_read() {
    let mut bench = Bench::new("temperature_is_not_read");
    bench.settled("sys1", 120);
    bench.settled("sys2", 120);
    bench.no_temp(T_VRM);
    bench.steps(2);
    bench.temp(T_VRM, 50.0);
    bench.step();
    bench.no_temp(T_VRM);
    bench.steps(2);
    assert!(bench.writes().is_empty());
    bench.step();
    assert_eq!(bench.writes(), ["pwm16_enable=2", "pwm15_enable=2"]);
    assert_eq!(
        bench.events(),
        [
            "sys1 changed",
            "sys1 lost: sensor-error",
            "sys2 changed",
            "sys2 lost: sensor-error"
        ]
    );
    assert_eq!(bench.control.emergency(), None);
    assert!(bench.claimed().is_empty() && !bench.control.works());
    // It begins to count again when somebody sets one.
    assert_eq!(bench.set("sys1", 120), Ok(120));
    bench.steps(2);
    assert_eq!(bench.state("sys1").target, Some(120));
    bench.step();
    assert_eq!(bench.state("sys1").lost, Some((Lost::SensorError, 120)));
}

/// The same during an emergency: the channels go back and it stays, and
/// says so (D116, D118).
#[test]
fn temperature_is_not_read_during_the_emergency() {
    let mut bench = Bench::hot("temperature_is_not_read_during_the_emergency");
    bench.no_temp(T_CPU);
    bench.no_temp(T_VRM);
    bench.steps(2);
    assert!(bench.writes().is_empty() && bench.events().is_empty());
    bench.step();
    assert_eq!(bench.writes(), ["pwm16_enable=2!", "pwm15_enable=2!"]);
    assert_eq!(
        bench.events(),
        [
            "sys1 changed",
            "sys1 lost: sensor-error",
            "sys2 changed",
            "sys2 lost: sensor-error",
            "emergency"
        ]
    );
    let unreadable = |bench: &Bench| bench.control.emergency().unwrap().unreadable;
    assert_eq!(unreadable(&bench), ["cpu", "vrm"]);
    assert_eq!(bench.control.acknowledge(), Err(Refusal::EmergencyActive));
    assert_eq!(bench.set("sys1", 100), Err(Refusal::EmergencyActive));
    bench.temp(T_CPU, 50.0);
    bench.step();
    assert_eq!(unreadable(&bench), ["vrm"]);
    assert_eq!(bench.events(), ["emergency"]);
    bench.temp(T_VRM, 50.0);
    bench.step();
    assert_eq!(bench.events(), ["emergency"]);
    bench.step();
    assert!(bench.events().is_empty());
    assert_eq!(bench.control.acknowledge(), Ok(()));
}

/// Three failed readings of a speed in a row give every channel back; not
/// from an emergency.
#[test]
fn speed_is_not_read() {
    let mut bench = Bench::new("speed_is_not_read");
    bench.settled("sys1", 120);
    bench.settled("sys2", 120);
    // A channel that is not controlled does not matter.
    bench.speed(CPU, None);
    bench.speed(SYS1, None);
    bench.steps(2);
    bench.speed(SYS1, Some(0));
    bench.steps(10);
    bench.speed(SYS1, None);
    bench.steps(2);
    assert!(bench.writes().is_empty());
    bench.step();
    assert_eq!(bench.state("sys1").lost, Some((Lost::SpeedError, 120)));
    assert_eq!(bench.state("sys2").lost, Some((Lost::SpeedError, 120)));
    assert_eq!(bench.mode(SYS2), Mode::Auto);

    let mut bench = Bench::hot("speed_is_not_read");
    bench.speed(SYS1, None);
    bench.steps(10);
    assert!(bench.writes().is_empty() && bench.state("sys1").emergency);
}

/// A processor's fan that turned and stands still for 5 s at a duty cycle
/// that has to turn it gives every channel back (B11). Only a profile for
/// tests lets it be set.
#[test]
fn standing_still() {
    let tested = (
        "min_duty = 30\nverified = true\ntested_writes = []",
        "min_duty = 30\nverified = true\ntested_writes = [\"manual\"]",
    );
    let bench = || {
        let mut bench = Bench::with("standing_still", &[tested]);
        bench.settled("cpu1", 120);
        bench.settled("sys1", 120);
        bench
    };
    let still = |bench: &Bench| bench.speed(CPU, Some(0));

    let mut at_once = bench();
    still(&at_once);
    at_once.steps(5);
    assert!(at_once.writes().is_empty());
    at_once.step();
    assert_eq!(at_once.state("cpu1").lost, Some((Lost::Stall, 120)));
    assert_eq!(at_once.state("sys1").lost, Some((Lost::Stall, 120)));
    assert_eq!([CPU, SYS1].map(|pwm| at_once.mode(pwm)), [Mode::Auto; 2]);

    // A failed reading is no standstill, and does not end one.
    let mut failed = bench();
    still(&failed);
    failed.steps(2);
    failed.speed(CPU, None);
    failed.steps(2);
    still(&failed);
    failed.steps(2);
    assert_eq!(failed.state("sys1").lost, Some((Lost::Stall, 120)));
    // Turning ends one.
    let mut turning = bench();
    for _ in 0..4 {
        still(&turning);
        turning.steps(5);
        turning.speed(CPU, Some(300));
        turning.step();
    }
    assert!(turning.writes().is_empty());
    // Below the minimum it may stand still; the time begins again then.
    let mut low = bench();
    still(&low);
    low.steps(5);
    low.channel(CPU, |c| c.duty = Some(75));
    low.step();
    low.channel(CPU, |c| c.duty = Some(120));
    low.steps(5);
    assert!(low.writes().is_empty());
    low.step();
    assert_eq!(low.state("cpu1").lost, Some((Lost::Stall, 120)));
    // A system fan may always.
    let mut system = bench();
    system.speed(SYS1, Some(0));
    system.steps(60);
    assert!(system.writes().is_empty());
    // One that never turned.
    let mut never = Bench::with("standing_still", &[tested]);
    still(&never);
    never.settled("cpu1", 120);
    never.steps(60);
    assert_eq!(never.state("cpu1").target, Some(120));
}

/// The administrator may lower a threshold, and not raise one (D109).
#[test]
fn threshold_of_the_administrator() {
    let threshold = |celsius: &str| {
        let changed = format!("emergency_c = {celsius}");
        Bench::with(
            "threshold_of_the_administrator",
            &[("emergency_c = 95", changed.as_str())],
        )
    };
    let mut low = threshold("50");
    assert_eq!(low.set("sys1", 120), Ok(120));
    low.steps(CPU_READINGS);
    let cause = low.control.emergency().unwrap().cause.unwrap();
    assert_eq!((cause.value, cause.threshold), (60.0, 50.0));
    let mut high = threshold("110");
    high.settled("sys1", 120);
    high.temp(T_CPU, 96.0);
    high.steps(CPU_READINGS);
    assert!(high.control.emergency().is_some());
    let line = "the emergency threshold of cpu stays at 95 °C, not 110 °C";
    assert!(high.control.board().summary().contains(line));
}

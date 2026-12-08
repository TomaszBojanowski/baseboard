// SPDX-License-Identifier: GPL-3.0-or-later

//! Taking a channel, changing it, what goes wrong with it, and giving it
//! back (docs/PROJEKT.md §3.5.3, B2, B3 a, B5, B6, B8–B10).

use baseboard_core::fans::driver::model::Attribute;

use super::*;

const EIO: i32 = 5;
const EBUSY: i32 = 16;
const EINVAL: i32 = 22;
const ETIMEDOUT: i32 = 110;

fn sys1_lost(reason: &str) -> [String; 2] {
    ["sys1 changed".to_owned(), format!("sys1 lost: {reason}")]
}

/// In the file first (the model checks it), then the mode, then the duty
/// cycle.
#[test]
fn taken_in_this_order() {
    let mut bench = Bench::new("taken_in_this_order");
    assert!(!bench.control.works());
    assert_eq!(bench.set("sys1", 120), Ok(120));
    assert_eq!(bench.writes(), ["pwm16_enable=1", "pwm16=120"]);
    assert_eq!(bench.events(), ["sys1 changed"]);
    assert_eq!(bench.claimed(), ["sys1"]);
    assert!(bench.control.works());
    let state = bench.state("sys1");
    assert_eq!(state.mode, Some(Ok(Mode::Manual)));
    assert_eq!(state.duty, Some(Ok(120)));
    assert_eq!(state.target, Some(120));
    assert_eq!(state.lost, None);
    let Stored::Is(claimed) = bench.model.lock().run.claimed() else {
        panic!("no file");
    };
    let device = (claimed.device.as_str(), claimed.name.as_str());
    assert_eq!(device, ("devices/platform/nct6683.2592", "nct6687"));
    assert_eq!(claimed.channels[0].pwm, 16);
    // The others are as they were.
    assert_eq!(bench.state("sys2").target, None);
    bench.steps(20);
    assert!(bench.writes().is_empty() && bench.events().is_empty());
    assert_eq!(bench.duty(SYS1), 120);
}

/// Nothing is written when it cannot be written down (B2).
#[test]
fn not_written_down() {
    let mut bench = Bench::new("not_written_down");
    std::fs::remove_dir(bench.files()).unwrap();
    let refusal = bench.set("sys1", 120);
    assert!(matches!(refusal, Err(Refusal::Hardware(_))), "{refusal:?}");
    assert!(bench.writes().is_empty() && bench.events().is_empty());
    assert!(!bench.control.works());
    // The next time it can.
    std::fs::create_dir(bench.files()).unwrap();
    assert_eq!(bench.set("sys1", 120), Ok(120));
    assert_eq!(bench.claimed(), ["sys1"]);
}

/// What §3.5.3 refuses before anything is written, in its order.
#[test]
fn refused() {
    let mut bench = Bench::new("refused");
    let unknown = |key: &str| Err(Refusal::UnknownChannel(key.to_owned()));
    for key in ["", "sys9", "pwm16", "../../sys1", "SYS1", "sys1 "] {
        assert_eq!(bench.set(key, 100), unknown(key));
    }
    // The argument counts before what is supported (B6).
    assert_eq!(bench.set("pump1", 0), Err(Refusal::PumpStops));
    for (key, reason) in [
        ("pump1", ReadOnly::Untested),
        ("cpu1", ReadOnly::Untested),
        ("sys2", ReadOnly::Untested),
        ("ezconn", ReadOnly::Driver),
    ] {
        let refusal = Err(Refusal::NotSupported(reason));
        assert_eq!(bench.set(key, 255), refusal, "{key}");
        let refusal = Err(Refusal::NotSupported(reason));
        assert_eq!(bench.control.set_auto(key), refusal, "{key}");
    }
    assert_eq!(
        bench.control.set_auto("sys9"),
        Err(Refusal::UnknownChannel("sys9".into()))
    );
    bench.model.lock().inode = None;
    let away = Err(Refusal::NotSupported(ReadOnly::Driver));
    assert_eq!(bench.set("sys1", 100), away);
    assert!(bench.writes().is_empty() && bench.events().is_empty());
    assert!(bench.claimed().is_empty() && !bench.control.works());
}

/// The processor's fan and the pump are never written to (D84, D85, D52),
/// nor any channel but the one with tested writes, whatever is asked for.
#[test]
fn processor_fan_and_pump_are_never_written() {
    let mut bench = Bench::new("processor_fan_and_pump_are_never_written");
    // Another program has them in manual mode.
    for pwm in [CPU, PUMP, SYS2] {
        bench.channel(pwm, |c| c.mode = Some(Mode::Manual));
    }
    let keys = ["cpu1", "pump1", "sys1", "sys2", "sys4", "ezconn", "x"];
    // Every key with every kind of call, many times over.
    let mut seed = 7_u32;
    for _ in 0..4000 {
        seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12345) >> 1;
        let key = keys[seed as usize % keys.len()];
        match seed / 64 % 6 {
            0 | 1 => drop(bench.set(key, (seed / 1024 % 256) as u8)),
            2 => drop(bench.control.set_auto(key)),
            3 => drop(bench.control.set_all_auto()),
            _ => bench.step(),
        }
    }
    bench.control.give_back();
    let writes = bench.writes();
    assert!(writes.len() > 100, "{}", writes.len());
    for write in &writes {
        let attribute = write.split('=').next().unwrap();
        assert!(["pwm16", "pwm16_enable"].contains(&attribute), "{write}");
    }
    for pwm in [CPU, PUMP, SYS2] {
        assert_eq!((bench.mode(pwm), bench.duty(pwm)), (Mode::Manual, BOARD));
    }
}

/// Minimums count with a profile that lets these channels be set (B5), and
/// a pump is still not stopped (B6).
#[test]
fn minimums() {
    let mut bench = Bench::with(
        "minimums",
        &[
            (
                "min_duty = 30\nverified = true\ntested_writes = []",
                "verified = true\ntested_writes = [\"manual\"]",
            ),
            (
                "verified = false                     # header mapping not checked physically\n\
                 tested_writes = []",
                "verified = false\ntested_writes = [\"manual\"]",
            ),
        ],
    );
    // The fixed floor, because this profile has no minimum of its own.
    assert_eq!(bench.set("cpu1", 10), Ok(51));
    assert_eq!(bench.set("pump1", 10), Ok(127));
    assert_eq!(bench.set("pump1", 0), Err(Refusal::PumpStops));
    assert_eq!(bench.set("sys1", 0), Ok(0));
    bench.steps(10);
    let duties = [CPU, PUMP, SYS1].map(|pwm| bench.duty(pwm));
    assert_eq!(duties, [51, 127, 0]);
}

/// Down by 25 in a second, up at once, at most one write in a second, and
/// the last one wins (B8).
#[test]
fn slowly_down_and_at_once_up() {
    let mut bench = Bench::new("slowly_down_and_at_once_up");
    assert_eq!(bench.set("sys1", 0), Ok(0));
    assert_eq!(bench.writes(), ["pwm16_enable=1", "pwm16=73"]);
    assert_eq!(bench.state("sys1").target, Some(0));
    bench.steps(5);
    assert_eq!(bench.writes(), ["pwm16=48", "pwm16=23", "pwm16=0"]);
    // Only the change of the target is said.
    assert_eq!(bench.events(), ["sys1 changed"]);

    // Several in one second: the first is written, the last one wins.
    assert_eq!(bench.set("sys1", 200), Ok(200));
    assert_eq!(bench.set("sys1", 10), Ok(10));
    bench.now += Duration::from_millis(900);
    assert_eq!(bench.set("sys1", 180), Ok(180));
    assert_eq!(bench.writes(), ["pwm16=200"]);
    bench.step();
    assert_eq!(bench.writes(), ["pwm16=180"]);
    // The same again changes nothing.
    bench.steps(8);
    assert_eq!(bench.set("sys1", 180), Ok(180));
    bench.steps(2);
    assert!(bench.writes().is_empty());
    assert_eq!(bench.duty(SYS1), 180);
}

/// A channel that has the duty cycle already gets it all the same: what was
/// read can be a second old.
#[test]
fn the_first_one_is_always_written() {
    let mut bench = Bench::new("the_first_one_is_always_written");
    assert_eq!(bench.set("sys1", BOARD), Ok(BOARD));
    assert_eq!(bench.writes(), ["pwm16_enable=1", "pwm16=98"]);
}

/// Manual mode is written only when the channel is in another one (D144):
/// one that another program has in manual mode gets its duty cycle alone.
/// When the mode cannot be read nothing is written: a claim made for the
/// call goes again, and one that waits to go back stays.
#[test]
fn manual_mode_only_when_it_is_not() {
    let mut bench = Bench::new("manual_mode_only_when_it_is_not");
    bench.channel(SYS1, |c| c.mode = Some(Mode::Manual));
    assert_eq!(bench.set("sys1", 120), Ok(120));
    assert_eq!(bench.writes(), ["pwm16=120"]);
    assert_eq!(bench.claimed(), ["sys1"]);
    assert_eq!(bench.control.set_auto("sys1"), Ok(()));
    bench.writes();
    bench.events();

    bench.channel(SYS1, |c| c.failing = vec![(Attribute::Mode, EIO)]);
    let refusal = bench.set("sys1", 120);
    assert!(matches!(refusal, Err(Refusal::Hardware(_))), "{refusal:?}");
    assert!(bench.writes().is_empty() && bench.claimed().is_empty());
    assert!(bench.events().is_empty());

    bench.channel(SYS1, |c| c.failing.clear());
    bench.settled("sys1", 120);
    bench.channel(SYS1, |c| c.failing_writes = vec![(Attribute::Mode, EIO)]);
    assert!(bench.control.set_auto("sys1").is_err());
    bench.writes();
    bench.channel(SYS1, |c| c.failing = vec![(Attribute::Mode, EIO)]);
    assert!(bench.set("sys1", 120).is_err());
    assert!(bench.writes().is_empty());
    assert_eq!(bench.claimed(), ["sys1"]);
}

/// The duty cycle is read back, late and for a while (B10, D106).
#[test]
fn duty_cycle_is_read_back() {
    // Never there.
    let mut bench = Bench::new("duty_cycle_is_read_back");
    bench.channel(SYS1, |c| c.ignored_writes = vec![Attribute::Duty]);
    assert_eq!(bench.set("sys1", 120), Ok(120));
    bench.writes();
    bench.events();
    bench.steps(4);
    assert!(bench.writes().is_empty() && bench.events().is_empty());
    bench.step();
    assert_eq!(bench.writes(), ["pwm16_enable=2"]);
    assert_eq!(bench.events(), sys1_lost("read-back-failed"));
    assert!(bench.claimed().is_empty() && !bench.control.works());
    let state = bench.state("sys1");
    assert_eq!(state.mode, Some(Ok(Mode::Auto)));
    assert_eq!(state.target, None);
    assert_eq!(state.lost, Some((Lost::ReadBackFailed, 120)));

    // There in the end.
    let mut bench = Bench::new("duty_cycle_is_read_back");
    bench.channel(SYS1, |c| c.ignored_writes = vec![Attribute::Duty]);
    assert_eq!(bench.set("sys1", 120), Ok(120));
    bench.steps(4);
    bench.channel(SYS1, |c| c.duty = Some(120));
    bench.steps(20);
    assert_eq!(bench.events(), ["sys1 changed"]);
    assert_eq!(bench.state("sys1").target, Some(120));
}

/// What the driver gives within a second after a write is the value just
/// written and says nothing.
#[test]
fn not_read_back_at_once() {
    let mut bench = Bench::new("not_read_back_at_once");
    assert_eq!(bench.set("sys1", 120), Ok(120));
    // The model gives it already; then it turns out to be another one.
    bench.now += Duration::from_millis(100);
    bench.control.step(bench.now);
    bench.channel(SYS1, |c| c.duty = Some(110));
    bench.steps(4);
    bench.events();
    bench.step();
    assert_eq!(bench.events(), sys1_lost("read-back-failed"));
}

/// A channel that does not get into manual mode is not taken, and nobody
/// says that it was lost.
#[test]
fn mode_is_read_back() {
    let mut bench = Bench::new("mode_is_read_back");
    bench.channel(SYS1, |c| c.ignored_writes = vec![Attribute::Mode]);
    let refusal = bench.set("sys1", 120);
    assert!(matches!(refusal, Err(Refusal::Hardware(_))), "{refusal:?}");
    assert_eq!(bench.writes(), ["pwm16_enable=1"]);
    assert!(bench.events().is_empty() && bench.claimed().is_empty());
    assert_eq!(bench.state("sys1").lost, None);
    assert!(!bench.control.works());
}

/// The errors of a write by what they mean (§3.5.3); the channel is back.
#[test]
fn write_errors_when_taken() {
    let kind = |refusal: Result<u8, Refusal>| match refusal {
        Err(Refusal::DriverRejected(_)) => "rejected",
        Err(Refusal::TimedOut(_)) => "timeout",
        Err(Refusal::Hardware(_)) => "hardware",
        other => panic!("{other:?}"),
    };
    for attribute in [Attribute::Mode, Attribute::Duty] {
        for (errno, wanted) in [
            (EIO, "rejected"),
            (ETIMEDOUT, "timeout"),
            (EINVAL, "hardware"),
            (2, "hardware"),
        ] {
            let mut bench = Bench::new("write_errors_when_taken");
            bench.channel(SYS1, |c| c.failing_writes = vec![(attribute, errno)]);
            let refusal = kind(bench.set("sys1", 120));
            assert_eq!(refusal, wanted, "{attribute:?} {errno}");
            assert_eq!(bench.mode(SYS1), Mode::Auto);
            assert!(bench.claimed().is_empty() && bench.events().is_empty());
            assert_eq!(bench.state("sys1").lost, None);
        }
    }
    // Reading the duty cycle of the moment.
    let mut bench = Bench::new("write_errors_when_taken");
    bench.channel(SYS1, |c| c.failing = vec![(Attribute::Duty, EIO)]);
    assert_eq!(kind(bench.set("sys1", 0)), "hardware");
    assert_eq!(bench.mode(SYS1), Mode::Auto);
    assert_eq!(bench.writes(), ["pwm16_enable=1", "pwm16_enable=2"]);
    assert!(bench.claimed().is_empty());
}

/// Out of manual mode between two writes: that was another program, so the
/// channel stays as it is.
#[test]
fn busy_is_another_program() {
    let mut bench = Bench::new("busy_is_another_program");
    bench.channel(SYS1, |c| c.failing_writes = vec![(Attribute::Duty, EBUSY)]);
    let refusal = bench.set("sys1", 120);
    assert!(
        matches!(refusal, Err(Refusal::DriverRejected(_))),
        "{refusal:?}"
    );
    assert_eq!(bench.writes(), ["pwm16_enable=1", "pwm16=120"]);
    assert_eq!(bench.events(), sys1_lost("external-change"));
    assert!(bench.claimed().is_empty());

    let mut bench = Bench::new("busy_is_another_program");
    bench.settled("sys1", 120);
    bench.channel(SYS1, |c| c.failing_writes = vec![(Attribute::Duty, EBUSY)]);
    let refusal = bench.set("sys1", 130);
    assert!(
        matches!(refusal, Err(Refusal::DriverRejected(_))),
        "{refusal:?}"
    );
    assert_eq!(bench.writes(), ["pwm16=130"]);
    assert_eq!(bench.events(), sys1_lost("external-change"));
    assert!(bench.claimed().is_empty());
}

/// Another program's change is over once the channel is set again, also
/// when that is refused: the app tells the two by it (§3.5.3).
#[test]
fn set_again_after_another_program() {
    let mut bench = Bench::new("set_again_after_another_program");
    bench.settled("sys1", 120);
    bench.channel(SYS1, |c| c.mode = Some(Mode::Auto));
    bench.step();
    bench.events();
    for attribute in [Attribute::Mode, Attribute::Duty] {
        bench.channel(SYS1, |c| c.failing_writes = vec![(attribute, EIO)]);
        let refusal = bench.set("sys1", 120);
        assert!(
            matches!(refusal, Err(Refusal::DriverRejected(_))),
            "{refusal:?}"
        );
        assert_eq!(bench.state("sys1").lost, None, "{attribute:?}");
        assert_eq!(bench.events(), ["sys1 changed"]);

        bench.channel(SYS1, |c| c.failing_writes = vec![(attribute, EBUSY)]);
        let refusal = bench.set("sys1", 130);
        assert!(
            matches!(refusal, Err(Refusal::DriverRejected(_))),
            "{refusal:?}"
        );
        assert_eq!(bench.state("sys1").lost, Some((Lost::ExternalChange, 130)));
        assert_eq!(bench.events(), sys1_lost("external-change"));
    }
    // Any other loss stays until it is set.
    let mut bench = Bench::new("set_again_after_another_program");
    bench.settled("sys1", 120);
    bench.channel(SYS1, |c| c.failing_writes = vec![(Attribute::Duty, EIO)]);
    assert!(bench.set("sys1", 130).is_err());
    bench.events();
    assert!(bench.set("sys1", 140).is_err());
    assert_eq!(bench.state("sys1").lost, Some((Lost::DriverError, 130)));
    assert!(bench.events().is_empty());
}

/// A later write that fails: back to automatic, and the control is lost.
#[test]
fn write_errors_later() {
    let mut bench = Bench::new("write_errors_later");
    bench.settled("sys1", 120);
    bench.channel(SYS1, |c| c.failing_writes = vec![(Attribute::Duty, EIO)]);
    // In a call.
    let refusal = bench.set("sys1", 130);
    assert!(
        matches!(refusal, Err(Refusal::DriverRejected(_))),
        "{refusal:?}"
    );
    assert_eq!(bench.writes(), ["pwm16=130", "pwm16_enable=2"]);
    assert_eq!(bench.events(), sys1_lost("driver-error"));
    assert_eq!(bench.state("sys1").lost, Some((Lost::DriverError, 130)));

    // In a step. It is set again first, which clears what was lost.
    bench.channel(SYS1, |c| c.failing_writes.clear());
    assert_eq!(bench.set("sys1", 0), Ok(0));
    assert_eq!(bench.state("sys1").lost, None);
    bench.events();
    let refusing = vec![(Attribute::Duty, ETIMEDOUT)];
    bench.channel(SYS1, |c| c.failing_writes = refusing);
    bench.step();
    assert_eq!(bench.events(), sys1_lost("driver-error"));
    assert_eq!(bench.mode(SYS1), Mode::Auto);
    assert!(bench.claimed().is_empty());
}

/// When it does not go back it stays written down, and every step tries
/// again; nobody calls that controlled.
#[test]
fn tried_until_it_is_back() {
    let mut bench = Bench::new("tried_until_it_is_back");
    bench.settled("sys1", 120);
    let refusing = vec![(Attribute::Duty, EIO), (Attribute::Mode, EIO)];
    bench.channel(SYS1, |c| c.failing_writes = refusing);
    assert!(bench.set("sys1", 130).is_err());
    assert_eq!(bench.events(), sys1_lost("driver-error"));
    assert_eq!(bench.claimed(), ["sys1"]);
    assert_eq!(bench.state("sys1").target, None);
    assert!(bench.control.works());
    bench.writes();
    bench.steps(3);
    assert_eq!(bench.writes(), ["pwm16_enable=2"; 3]);
    assert!(bench.events().is_empty());
    bench.channel(SYS1, |c| c.failing_writes.clear());
    bench.steps(2);
    assert_eq!(bench.writes(), ["pwm16_enable=2"]);
    assert_eq!(bench.events(), ["sys1 changed"]);
    assert!(bench.claimed().is_empty() && !bench.control.works());

    // Or it is taken again.
    bench.settled("sys1", 120);
    bench.channel(SYS1, |c| c.failing_writes = vec![(Attribute::Mode, EIO)]);
    assert!(bench.control.set_auto("sys1").is_err());
    bench.channel(SYS1, |c| c.failing_writes.clear());
    assert_eq!(bench.set("sys1", 140), Ok(140));
    bench.steps(10);
    assert_eq!(bench.mode(SYS1), Mode::Manual);
    assert_eq!(bench.duty(SYS1), 140);
    assert_eq!(bench.claimed(), ["sys1"]);
}

/// Another program changes the mode: at the next step, or at a call before
/// it. The channel stays as that program left it (B10).
#[test]
fn another_program_changes_the_mode() {
    for in_a_call in [true, false] {
        let mut bench = Bench::new("another_program_changes_the_mode");
        bench.settled("sys1", 120);
        bench.channel(SYS1, |c| c.mode = Some(Mode::Auto));
        if in_a_call {
            bench.control.states();
        } else {
            bench.step();
        }
        assert_eq!(bench.events(), sys1_lost("external-change"));
        assert!(bench.writes().is_empty() && bench.claimed().is_empty());
        assert_eq!(bench.state("sys1").lost, Some((Lost::ExternalChange, 120)));
        assert!(!bench.control.works());
    }
    // A call for another channel sees it too.
    let mut bench = Bench::all_system_fans("another_program_changes_the_mode");
    bench.settled("sys1", 120);
    bench.channel(SYS1, |c| c.mode = Some(Mode::Auto));
    assert_eq!(bench.set("sys2", 120), Ok(120));
    assert_eq!(
        bench.events(),
        ["sys1 changed", "sys1 lost: external-change", "sys2 changed"]
    );
    assert_eq!(bench.claimed(), ["sys2"]);
    // One the user sets again is taken again.
    assert_eq!(bench.set("sys1", 100), Ok(100));
    assert_eq!(bench.state("sys1").lost, None);
}

/// Another program changes the duty cycle alone: after two steps in a row
/// (D107), and nothing is written over it.
#[test]
fn another_program_changes_the_duty_cycle() {
    let mut bench = Bench::new("another_program_changes_the_duty_cycle");
    bench.settled("sys1", 120);
    bench.channel(SYS1, |c| c.duty = Some(119));
    bench.step();
    assert!(bench.events().is_empty());
    // As it was: that was nothing.
    bench.channel(SYS1, |c| c.duty = Some(120));
    bench.step();
    bench.channel(SYS1, |c| c.duty = Some(119));
    bench.step();
    // Calls do not count.
    bench.control.states();
    assert!(bench.events().is_empty());
    bench.step();
    assert_eq!(bench.events(), sys1_lost("external-change"));
    assert!(bench.writes().is_empty() && bench.claimed().is_empty());
    assert_eq!((bench.mode(SYS1), bench.duty(SYS1)), (Mode::Manual, 119));
}

/// A channel whose mode or duty cycle cannot be read three steps in a row
/// is given back; calls do not count (D116, D132).
#[test]
fn reads_that_fail() {
    for attribute in [Attribute::Mode, Attribute::Duty] {
        let mut bench = Bench::new("reads_that_fail");
        bench.settled("sys1", 120);
        let fail = |bench: &Bench| {
            bench.channel(SYS1, |c| c.failing = vec![(attribute, EIO)]);
        };
        fail(&bench);
        bench.steps(2);
        bench.control.states();
        bench.control.states();
        bench.channel(SYS1, |c| c.failing.clear());
        bench.step();
        fail(&bench);
        bench.steps(2);
        assert!(bench.events().is_empty() && bench.writes().is_empty());
        bench.step();
        assert_eq!(bench.events(), sys1_lost("driver-error"));
        bench.channel(SYS1, |c| c.failing.clear());
        bench.step();
        assert_eq!(bench.mode(SYS1), Mode::Auto, "{attribute:?}");
        assert!(bench.claimed().is_empty());
    }
}

#[test]
fn automatic_on_request() {
    let mut bench = Bench::new("automatic_on_request");
    // Nothing to do, nothing written.
    assert_eq!(bench.control.set_auto("sys1"), Ok(()));
    assert!(bench.writes().is_empty());
    bench.settled("sys1", 120);
    assert_eq!(bench.control.set_auto("sys1"), Ok(()));
    assert_eq!(bench.writes(), ["pwm16_enable=2"]);
    assert_eq!(bench.events(), ["sys1 changed"]);
    assert!(bench.claimed().is_empty() && !bench.control.works());
    // Another program has it in manual mode (D101).
    bench.channel(SYS1, |c| c.mode = Some(Mode::Manual));
    assert_eq!(bench.control.set_auto("sys1"), Ok(()));
    assert_eq!(bench.writes(), ["pwm16_enable=2"]);
    // It clears what was lost.
    bench.settled("sys1", 120);
    bench.channel(SYS1, |c| c.mode = Some(Mode::Auto));
    bench.step();
    assert!(bench.state("sys1").lost.is_some());
    assert_eq!(bench.control.set_auto("sys1"), Ok(()));
    assert_eq!(bench.state("sys1").lost, None);
    // It does not work.
    bench.settled("sys1", 120);
    bench.channel(SYS1, |c| c.failing_writes = vec![(Attribute::Mode, EIO)]);
    let refusal = bench.control.set_auto("sys1");
    assert!(matches!(refusal, Err(Refusal::Hardware(_))), "{refusal:?}");
    assert_eq!(bench.claimed(), ["sys1"]);
    bench.channel(SYS1, |c| c.failing_writes.clear());
    bench.step();
    assert_eq!(bench.mode(SYS1), Mode::Auto);
    assert!(bench.claimed().is_empty());
}

/// Every channel that the helper has, and no other; one that fails holds up
/// none.
#[test]
fn all_automatic() {
    let mut bench = Bench::all_system_fans("all_automatic");
    assert_eq!(bench.control.set_all_auto(), Ok(()));
    // Another program's.
    bench.channel(13, |c| c.mode = Some(Mode::Manual));
    for key in ["sys1", "sys2", "sys3"] {
        bench.settled(key, 120);
    }
    bench.channel(SYS1, |c| c.failing_writes = vec![(Attribute::Mode, EIO)]);
    let refusal = bench.control.set_all_auto();
    assert_eq!(
        refusal,
        Err(Refusal::Hardware("not in automatic mode: sys1".into()))
    );
    assert_eq!(
        bench.writes(),
        ["pwm16_enable=2", "pwm15_enable=2", "pwm14_enable=2"]
    );
    assert_eq!(
        bench.events(),
        ["sys1 changed", "sys2 changed", "sys3 changed"]
    );
    assert_eq!(bench.claimed(), ["sys1"]);
    bench.channel(SYS1, |c| c.failing_writes.clear());
    assert_eq!(bench.control.set_all_auto(), Ok(()));
    assert!(bench.claimed().is_empty());
    assert_eq!(bench.mode(13), Mode::Manual);

    // Without the device none of them.
    bench.settled("sys1", 120);
    bench.model.lock().inode = None;
    assert!(bench.control.set_all_auto().is_err());
    assert_eq!(bench.claimed(), ["sys1"]);
}

/// The end of the helper gives everything back (B3 a); what does not go
/// stays written down for `--restore-auto`.
#[test]
fn given_back_at_the_end() {
    let mut bench = Bench::all_system_fans("given_back_at_the_end");
    bench.control.give_back();
    assert!(bench.writes().is_empty());
    bench.settled("sys1", 120);
    bench.settled("sys2", 130);
    bench.channel(SYS2, |c| c.failing_writes = vec![(Attribute::Mode, EIO)]);
    bench.control.give_back();
    assert_eq!(bench.mode(SYS1), Mode::Auto);
    assert_eq!(bench.claimed(), ["sys2"]);
}

/// The driver goes away and comes back (B3 g, D49, D113): that is no failed
/// read, and the channels go back whatever mode they come back in.
#[test]
fn driver_loaded_again() {
    for mode in [Mode::Manual, Mode::Auto] {
        for in_a_call in [true, false] {
            let mut bench = Bench::new("driver_loaded_again");
            bench.settled("sys1", 120);
            bench.model.lock().inode = None;
            bench.steps(10);
            bench.control.states();
            assert!(bench.events().is_empty());
            assert_eq!(bench.claimed(), ["sys1"]);
            assert!(bench.control.works());
            bench.model.lock().inode = Some(2);
            bench.channel(SYS1, |c| c.mode = Some(mode));
            if in_a_call {
                bench.control.states();
            } else {
                bench.step();
            }
            assert_eq!(bench.events(), sys1_lost("driver-reloaded"));
            assert_eq!(bench.mode(SYS1), Mode::Auto);
            let written = if mode == Mode::Manual { 1 } else { 0 };
            assert_eq!(bench.writes().len(), written);
            assert!(bench.claimed().is_empty() && !bench.control.works());
            assert_eq!(bench.state("sys1").lost, Some((Lost::DriverReloaded, 120)));
            // It can be set again, on the new one.
            bench.settled("sys1", 110);
            assert_eq!(bench.duty(SYS1), 110);
        }
    }
    // Away and back as it was: nothing was loaded again.
    let mut bench = Bench::new("driver_loaded_again");
    bench.settled("sys1", 120);
    bench.model.lock().inode = None;
    bench.steps(3);
    assert_eq!(bench.control.take_events(), [Event::DriverLevel]);
    bench.model.lock().inode = Some(1);
    bench.steps(3);
    assert_eq!(bench.control.take_events(), [Event::DriverLevel]);
    assert!(bench.writes().is_empty());
    assert_eq!(bench.state("sys1").target, Some(120));
}

/// What an earlier service left and could not be given back is tried again;
/// of another device nothing is touched.
#[test]
fn left_by_an_earlier_service() {
    for (device, tried) in [
        ("devices/platform/nct6683.2592", true),
        ("devices/platform/other.1", false),
    ] {
        let mut bench = Bench::new("left_by_an_earlier_service");
        bench.channel(SYS1, |c| c.mode = Some(Mode::Manual));
        let channel = run::Claim {
            key: "sys1".into(),
            pwm: SYS1,
            kinds: vec![run::Kind::Manual],
        };
        let claimed = run::Claimed::new(device.into(), "nct6687".into(), vec![channel]);
        Run::at(bench.files()).save_claimed(&claimed).unwrap();
        bench.load_again();
        assert_eq!(bench.control.works(), tried);
        assert_eq!(bench.state("sys1").target, None);
        bench.step();
        assert_eq!(bench.mode(SYS1) == Mode::Auto, tried, "{device}");
        assert_eq!(bench.claimed().is_empty(), tried);
    }
}

/// A file that cannot be written after a channel went back is written as
/// soon as it can.
#[test]
fn written_down_later() {
    let mut bench = Bench::all_system_fans("written_down_later");
    bench.settled("sys1", 120);
    bench.settled("sys2", 120);
    // In the place of the new file.
    let in_the_way = bench.files().join(".claimed.new");
    std::fs::create_dir(&in_the_way).unwrap();
    assert_eq!(bench.control.set_auto("sys1"), Ok(()));
    assert_eq!(bench.claimed(), ["sys1", "sys2"]);
    bench.step();
    std::fs::remove_dir(in_the_way).unwrap();
    bench.step();
    assert_eq!(bench.claimed(), ["sys2"]);
}

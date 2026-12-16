// SPDX-License-Identifier: GPL-3.0-or-later

//! Sleep, with a driver that restores what was set and with one that does
//! not, and the end of the computer (docs/PROJEKT.md §3.5.6, B3 d, B12).

use baseboard_core::fans::driver::model::Attribute;

use super::*;

const EIO: i32 = 5;

impl Bench {
    /// The computer sleeps; `restored` says whether the driver sets again
    /// what was set. Nothing is written before it wakes up (D13).
    fn sleep(&mut self, restored: bool) {
        self.control.sleep(self.now);
        self.control.step(self.now);
        assert!(self.control.rests());
        assert!(self.writes().is_empty() && self.events().is_empty());
        if !restored {
            for pwm in [SYS1, SYS2] {
                self.channel(pwm, |c| {
                    c.mode = Some(Mode::Auto);
                    c.duty = Some(BOARD);
                });
            }
        }
    }

    /// It wakes up, and 5 s go by.
    fn wake(&mut self) {
        self.control.wake(self.now);
        self.steps(4);
        assert!(self.control.rests());
        assert!(self.writes().is_empty() && self.events().is_empty());
        self.step();
        assert!(!self.control.rests());
    }
}

/// A driver that restores everything: nothing is written.
#[test]
fn restored_by_the_driver() {
    let mut bench = Bench::new("restored_by_the_driver");
    bench.settled("sys1", 120);
    bench.sleep(true);
    bench.wake();
    bench.steps(20);
    assert!(bench.writes().is_empty() && bench.events().is_empty());
    assert_eq!(bench.state("sys1").target, Some(120));
}

/// A driver that restores nothing: set again, and read back.
#[test]
fn set_again() {
    let mut bench = Bench::new("set_again");
    bench.settled("sys1", 120);
    bench.settled("sys2", 30);
    bench.sleep(false);
    // A call does not take the difference for another program's change.
    bench.control.states();
    assert!(bench.events().is_empty());
    bench.wake();
    // Down by 25 at most, also now (B8).
    assert_eq!(
        bench.writes(),
        ["pwm16_enable=1", "pwm16=120", "pwm15_enable=1", "pwm15=73"]
    );
    bench.steps(20);
    assert_eq!(bench.writes(), ["pwm15=48", "pwm15=30"]);
    assert!(bench.events().is_empty());
    assert_eq!([bench.duty(SYS1), bench.duty(SYS2)], [120, 30]);
    assert_eq!(bench.state("sys2").target, Some(30));

    // Automatic mode at just the duty cycle that was set.
    let mut bench = Bench::new("set_again");
    bench.settled("sys1", BOARD);
    bench.sleep(false);
    bench.wake();
    assert_eq!(bench.writes(), ["pwm16_enable=1", "pwm16=98"]);
}

/// The mode is restored and the duty cycle is not: the duty cycle alone is
/// set again, manual mode is not written twice (D144).
#[test]
fn mode_restored_duty_cycle_not() {
    let mut bench = Bench::new("mode_restored_duty_cycle_not");
    bench.settled("sys1", 120);
    bench.sleep(true);
    bench.channel(SYS1, |c| c.duty = Some(BOARD));
    bench.wake();
    assert_eq!(bench.writes(), ["pwm16=120"]);
    bench.steps(20);
    assert!(bench.writes().is_empty() && bench.events().is_empty());
    assert_eq!(bench.state("sys1").target, Some(120));
}

/// The mode is restored and the duty cycle is on its way, as measured: it
/// is set again, and has some time to get there.
#[test]
fn duty_cycle_on_its_way() {
    for (late, kept) in [(9, true), (10, false)] {
        let mut bench = Bench::new("duty_cycle_on_its_way");
        bench.settled("sys1", 153);
        bench.sleep(true);
        bench.channel(SYS1, |c| {
            c.duty = Some(140);
            c.ignored_writes = vec![Attribute::Duty];
        });
        bench.wake();
        bench.steps(late);
        bench.channel(SYS1, |c| c.duty = Some(153));
        bench.steps(10);
        if kept {
            assert!(bench.events().is_empty());
            assert_eq!(bench.state("sys1").target, Some(153));
        } else {
            let lost = ["sys1 changed", "sys1 lost: resume-failed"];
            assert_eq!(bench.events(), lost);
            assert_eq!(bench.mode(SYS1), Mode::Auto);
        }
    }
    // Once there it is watched as before.
    let mut bench = Bench::new("duty_cycle_on_its_way");
    bench.settled("sys1", 153);
    bench.sleep(false);
    bench.wake();
    bench.steps(5);
    bench.channel(SYS1, |c| c.duty = Some(140));
    bench.steps(2);
    let lost = ["sys1 changed", "sys1 lost: external-change"];
    assert_eq!(bench.events(), lost);
}

/// What cannot be set again goes back.
#[test]
fn resume_failed() {
    for failing in [Attribute::Mode, Attribute::Duty] {
        let mut bench = Bench::new("resume_failed");
        bench.settled("sys1", 120);
        bench.sleep(false);
        bench.channel(SYS1, |c| c.failing_writes = vec![(failing, EIO)]);
        bench.wake();
        let lost = ["sys1 changed", "sys1 lost: resume-failed"];
        assert_eq!(bench.events(), lost);
        assert_eq!(bench.state("sys1").lost, Some((Lost::ResumeFailed, 120)));
        assert_eq!(bench.mode(SYS1), Mode::Auto);
        assert!(bench.claimed().is_empty());
    }
}

/// During an emergency full speed is set again, which is no lost round, and
/// the temperatures are read again.
#[test]
fn emergency() {
    let mut bench = Bench::new("sleep_emergency");
    bench.settled("sys1", 120);
    bench.temp(1, 96.0);
    bench.steps(CPU_READINGS + 2);
    bench.writes();
    bench.events();
    for _ in 0..5 {
        bench.sleep(false);
        bench.wake();
        assert_eq!(bench.writes(), ["pwm16_enable=1!", "pwm16=255!"]);
        bench.steps(15);
        assert!(bench.writes().is_empty() && bench.events().is_empty());
        assert!(bench.state("sys1").emergency);
    }
    // Once it is there, what another program changes counts at once.
    bench.sleep(false);
    bench.wake();
    bench.steps(2);
    bench.writes();
    // Still in manual mode: the duty cycle alone (D144).
    bench.channel(SYS1, |c| c.duty = Some(60));
    bench.step();
    assert_eq!(bench.writes(), ["pwm16=255!"]);
    bench.steps(3);
    // On its way to 255 it is no lost round either.
    bench.sleep(false);
    bench.channel(SYS1, |c| c.ignored_writes = vec![Attribute::Duty]);
    bench.wake();
    bench.writes();
    bench.steps(9);
    assert!(bench.writes().is_empty());
    bench.channel(SYS1, |c| c.ignored_writes.clear());
    bench.step();
    assert_eq!(bench.writes(), ["pwm16=255!"]);
}

/// The driver was loaded again in between (B3 g), or is not there yet.
#[test]
fn driver_after_sleep() {
    let mut bench = Bench::new("driver_after_sleep");
    bench.settled("sys1", 120);
    bench.sleep(false);
    bench.model.lock().inode = None;
    bench.control.wake(bench.now);
    bench.steps(20);
    assert!(bench.control.rests());
    bench.model.lock().inode = Some(1);
    bench.step();
    assert_eq!(bench.writes(), ["pwm16_enable=1", "pwm16=120"]);

    let mut bench = Bench::new("driver_after_sleep");
    bench.settled("sys1", 120);
    bench.sleep(true);
    bench.model.lock().inode = Some(2);
    bench.wake();
    let lost = ["sys1 changed", "sys1 lost: driver-reloaded"];
    assert_eq!(bench.events(), lost);
    assert_eq!(bench.mode(SYS1), Mode::Auto);
}

/// Nobody says that the computer is awake: the supervision goes on all the
/// same, after a time that stands still during sleep.
#[test]
fn nobody_says_it_is_awake() {
    let mut bench = Bench::new("nobody_says_it_is_awake");
    bench.settled("sys1", 120);
    bench.sleep(true);
    bench.steps(34);
    assert!(bench.control.rests());
    bench.step();
    assert!(!bench.control.rests());
    bench.temp(1, 96.0);
    bench.steps(CPU_READINGS);
    assert_eq!(bench.writes(), ["pwm16=255!"]);
}

/// Without a channel there is nothing to wait for but the time.
#[test]
fn without_a_channel() {
    let mut bench = Bench::new("sleep_without_a_channel");
    bench.sleep(true);
    bench.model.lock().inode = None;
    bench.wake();
    assert!(bench.writes().is_empty());
}

/// Before the computer is off every channel goes back, also one at full
/// speed; nobody says that it was lost (B3 d).
#[test]
fn shut_down() {
    let mut bench = Bench::new("shut_down");
    bench.settled("sys1", 120);
    bench.settled("sys2", 130);
    bench.control.shut_down();
    assert_eq!(bench.writes(), ["pwm16_enable=2", "pwm15_enable=2"]);
    assert_eq!(bench.events(), ["sys1 changed", "sys2 changed"]);
    assert!(bench.claimed().is_empty());

    bench.settled("sys1", 120);
    bench.temp(1, 96.0);
    bench.steps(CPU_READINGS);
    bench.control.shut_down();
    assert_eq!(bench.mode(SYS1), Mode::Auto);
    assert!(bench.control.emergency().is_some());
}

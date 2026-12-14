// SPDX-License-Identifier: GPL-3.0-or-later

//! The helper in a process of its own: this test binary again, as a child
//! that runs [`crate::run`] on a private bus and a fake sysfs tree.

use std::io::Read;
use std::os::unix::process::ExitStatusExt;
use std::path::Path;
use std::process::{Child, Command, ExitCode, ExitStatus, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use zbus::MessageStream;
use zbus::connection::Builder;

use super::bus::Bus;
use super::methods::{call as call_with, set_sys1};
use super::polkit::Mock;
use super::{
    Fields, Folder, Hang, Tree, V1, by_key, call, connect, hwmon, owned, roots, shipped_profiles,
    show,
};
use crate::board::Roots;
use crate::logind::next;
use crate::restore::restore;
use crate::watchdog::Watchdog;
use baseboard_core::helper::{INTERFACE, NAME};

/// The address of the bus for the child; no other test has it.
const BUS: &str = "BASEBOARD_TEST_CHILD_BUS";
/// The fake tree of the child.
const SYSFS: &str = "BASEBOARD_TEST_CHILD_SYSFS";
/// The folder for what outlives the child.
const RUN: &str = "BASEBOARD_TEST_CHILD_RUN";
/// How long the child stays without a call, in milliseconds.
const IDLE: &str = "BASEBOARD_TEST_CHILD_IDLE";
const WAIT: Duration = Duration::from_secs(10);
const LONG: Duration = Duration::from_secs(60);
const SIGABRT: i32 = 6;
const SIGKILL: i32 = 9;

/// A second object of the child, with methods that go wrong.
struct Broken;

#[expect(
    clippy::unused_self,
    reason = "zbus calls the methods through the object"
)]
#[zbus::interface(name = "me.bojanowski.Baseboard.Test")]
impl Broken {
    fn panic(&self) {
        panic!("a panic on purpose");
    }

    async fn never_answers(&self) {
        std::future::pending().await
    }
}

/// The helper as a child process; killed at the end of the test.
struct Process(Child);

impl Process {
    /// Returns when the helper has its name on the bus.
    fn start(bus: &Bus, tree: &Tree, idle: Duration) -> Self {
        Self::start_in(bus, tree, Path::new("/nonexistent"), idle)
    }

    fn start_in(bus: &Bus, tree: &Tree, run: &Path, idle: Duration) -> Self {
        // The kernel takes a core limit of one byte as "no core dump", also
        // for a dump that goes to a program, which would report a crash.
        let child = Command::new("prlimit")
            .args(["--core=1", "--"])
            .arg(std::env::current_exe().unwrap())
            .args(["--exact", "tests::process::child", "--nocapture"])
            .env(BUS, bus.address())
            .env(SYSFS, &tree.root)
            .env(RUN, run)
            .env(IDLE, idle.as_millis().to_string())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut process = Self(child);
        let client = connect(bus);
        let start = Instant::now();
        while !owned(&client, NAME) {
            if let Some(status) = process.0.try_wait().unwrap() {
                panic!("{status}: {}", process.stderr());
            }
            assert!(start.elapsed() < WAIT, "the helper did not start");
            std::thread::sleep(Duration::from_millis(20));
        }
        process
    }

    fn terminate(&self) {
        self.signal("TERM");
    }

    fn signal(&self, name: &str) {
        let kill = format!("kill -{name} {}", self.0.id());
        let sent = Command::new("sh").args(["-c", &kill]).status().unwrap();
        assert!(sent.success());
    }

    /// `None` when it is still running after a while.
    fn end(&mut self) -> Option<ExitStatus> {
        let start = Instant::now();
        while start.elapsed() < WAIT {
            if let Some(status) = self.0.try_wait().unwrap() {
                return Some(status);
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        None
    }

    /// Checks that it ends for `reason`, that the owner of the hardware
    /// gives the fans back then, and that it says nothing more than `last`.
    fn ends(&mut self, reason: &str, last: &[&str]) {
        let status = self.end().expect("the helper goes on");
        let journal = self.stderr();
        assert_eq!(status.code(), Some(0), "{status}: {journal}");
        let lines: Vec<&str> = journal
            .lines()
            .skip_while(|line| !line.starts_with("ending"))
            .collect();
        let ending = format!("ending: {reason}");
        let mut wanted = vec![ending.as_str(), GIVEN_BACK];
        wanted.extend(last);
        assert_eq!(lines, wanted, "{journal}");
    }

    /// What it wrote for the journal, once it has ended.
    fn stderr(&mut self) -> String {
        let mut text = String::new();
        let mut stderr = self.0.stderr.take().unwrap();
        stderr.read_to_string(&mut text).unwrap();
        text
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

const GIVEN_BACK: &str = "giving back the fans of board profile \"ms-7e61\": none is controlled";

/// Not a test by itself: the child process of the tests below.
#[test]
fn child() {
    let Ok(address) = std::env::var(BUS) else {
        return;
    };
    let idle = std::env::var(IDLE).unwrap().parse().unwrap();
    let roots = Roots {
        sysfs: std::env::var_os(SYSFS).unwrap().into(),
        boards: vec![shipped_profiles()],
        run: std::env::var_os(RUN).unwrap().into(),
    };
    let bus = Builder::address(address.as_str()).serve_at("/broken", Broken);
    let tick = Duration::from_millis(50);
    let code = crate::run(
        &roots,
        bus,
        Duration::from_millis(idle),
        tick,
        Watchdog::from_env(),
    );
    assert_eq!(code, ExitCode::SUCCESS);
}

/// Calls a method of [`Broken`].
fn call_broken(bus: &Bus, method: &str) -> zbus::Result<zbus::Message> {
    let client = zbus::block_on(bus.builder().method_timeout(WAIT / 2).build()).unwrap();
    zbus::block_on(client.call_method(
        Some(NAME),
        "/broken",
        Some("me.bojanowski.Baseboard.Test"),
        method,
        &(),
    ))
}

/// A panic while a call is answered ends the process, not only the task of
/// the call (B3 b).
#[test]
fn panic_in_a_call_ends_the_process() {
    let Some(bus) = Bus::session("panic_in_a_call_ends_the_process") else {
        return;
    };
    let tree = Tree::new(V1, &[]);
    let mut process = Process::start(&bus, &tree, LONG);
    let answer = call_broken(&bus, "Panic");
    assert!(answer.is_err(), "{answer:?}");
    let status = process.end().expect("the helper goes on after a panic");
    assert_eq!(status.signal(), Some(SIGABRT), "{status}");
    let journal = process.stderr();
    assert!(journal.contains("a panic on purpose"), "{journal}");
}

/// Reads that fail are in the journal: each time, but a missing attribute
/// once (EZ Conn has no mode).
#[test]
fn failed_reads_are_in_the_journal() {
    let Some(bus) = Bus::session("failed_reads_are_in_the_journal") else {
        return;
    };
    let tree = Tree::new(V1, &[]);
    // Its reading fails with EIO at the beginning.
    let duty = hwmon(&tree).join("pwm16");
    std::fs::remove_file(&duty).unwrap();
    std::os::unix::fs::symlink("/proc/self/mem", duty).unwrap();
    let mut process = Process::start(&bus, &tree, LONG);
    let client = connect(&bus);
    for _ in 0..2 {
        let reply = call(&client, INTERFACE, "GetState").unwrap();
        let states: Vec<Fields> = reply.body().deserialize().unwrap();
        let sys1 = by_key(&states, "sys1");
        assert_eq!(sys1["mode"], "s auto");
        assert!(!sys1.contains_key("duty"));
    }
    process.terminate();
    process.end().unwrap();
    let journal = process.stderr();
    let reads: Vec<&str> = journal
        .lines()
        .filter(|line| line.contains("sys1") || line.contains("driver does not have"))
        .collect();
    let failed = "cannot read the duty of sys1: EIO, refused by the controller";
    let missing = "the driver does not have: mode of ezconn";
    assert_eq!(reads, [failed, missing, failed], "{journal}");
}

/// Each way to end but a crash gives the fans back (B3 a).
#[test]
fn every_end_gives_the_fans_back() {
    let Some(bus) = Bus::session("every_end_gives_the_fans_back") else {
        return;
    };
    let tree = Tree::new(V1, &[]);
    let mut process = Process::start(&bus, &tree, LONG);
    process.terminate();
    process.ends("SIGTERM", &[]);
    assert!(!owned(&connect(&bus), NAME));

    let mut process = Process::start(&bus, &tree, Duration::from_millis(500));
    process.ends("nobody called for a while", &[]);
    assert!(!owned(&connect(&bus), NAME));

    let mut process = Process::start(&bus, &tree, LONG);
    drop(bus);
    process.ends("the bus is gone", &[]);
}

/// A child that has sys1 in manual mode at 120, with a polkit that allows
/// everything.
struct Manual {
    process: Process,
    bus: Bus,
    tree: Tree,
    run: Folder,
    _mock: Mock,
}

impl Manual {
    /// `None` when the test is skipped.
    fn start(test: &str, idle: Duration) -> Option<Self> {
        let bus = Bus::session(test)?;
        let mock = Mock::start(&bus, test)?;
        let client = connect(&bus);
        Mock::call(&client, "AllowUnknown", &true);
        let tree = Tree::new(V1, &[]);
        let run = Folder::new(test);
        let process = Process::start_in(&bus, &tree, &run.0, idle);
        set_sys1(&client, 120).unwrap();
        let manual = Self {
            process,
            bus,
            tree,
            run,
            _mock: mock,
        };
        assert_eq!(manual.mode(), "1\n");
        assert!(manual.claimed());
        Some(manual)
    }

    fn mode(&self) -> String {
        std::fs::read_to_string(hwmon(&self.tree).join("pwm16_enable")).unwrap()
    }

    fn claimed(&self) -> bool {
        self.run.0.join("claimed").exists()
    }

    fn roots(&self) -> Roots {
        Roots {
            run: self.run.0.clone(),
            ..roots(&self.tree)
        }
    }
}

/// A process that is killed writes nothing any more; what systemd starts
/// after it gives the fans back (B3 b).
#[test]
fn killed_in_manual_mode() {
    for (name, signal) in [("KILL", SIGKILL), ("ABRT", SIGABRT)] {
        let Some(mut manual) = Manual::start("killed_in_manual_mode", LONG) else {
            return;
        };
        manual.process.signal(name);
        let status = manual.process.end().unwrap();
        assert_eq!(status.signal(), Some(signal), "{status}");
        assert_eq!(manual.mode(), "1\n");
        assert!(manual.claimed());
        assert_eq!(restore(&manual.roots(), false), Ok(()));
        assert_eq!(manual.mode(), "2\n");
        assert!(!manual.claimed());
    }
}

/// When systemd did not, the next service does, before it has its name; it
/// does not begin again what was set (B3).
#[test]
fn started_again_after_a_kill() {
    let Some(mut manual) = Manual::start("started_again_after_a_kill", LONG) else {
        return;
    };
    manual.process.signal("KILL");
    manual.process.end().unwrap();
    assert_eq!(manual.mode(), "1\n");
    let run = manual.run.0.clone();
    manual.process = Process::start_in(&manual.bus, &manual.tree, &run, LONG);
    assert_eq!(manual.mode(), "2\n");
    assert!(!manual.claimed());
    let client = connect(&manual.bus);
    let reply = call(&client, INTERFACE, "GetState").unwrap();
    let states: Vec<Fields> = reply.body().deserialize().unwrap();
    let sys1 = by_key(&states, "sys1");
    assert_eq!(sys1["controlled"], "b false");
    assert_eq!(sys1["lost"], "s ");
}

/// SIGTERM gives the fans back before the name is gone (B3 a), and no
/// signal tells of it: that the name is gone does (D105). The answer of
/// `SetManual` waits neither for its signal nor for logind, which is not
/// here: both may still come after SIGTERM.
#[test]
fn terminated_in_manual_mode() {
    let Some(mut manual) = Manual::start("terminated_in_manual_mode", LONG) else {
        return;
    };
    let listener = connect(&manual.bus);
    let rule = format!("type='signal',sender='{NAME}'");
    let signals = MessageStream::for_match_rule(rule.as_str(), &listener, None);
    let mut signals = zbus::block_on(signals).unwrap();
    let (tell, told) = mpsc::channel();
    std::thread::spawn(move || {
        while let Some(Ok(signal)) = zbus::block_on(next(&mut signals)) {
            let _ = tell.send(signal);
        }
    });
    manual.process.terminate();
    let status = manual.process.end().unwrap();
    assert_eq!(status.code(), Some(0), "{status}");
    assert_eq!(manual.mode(), "2\n");
    assert!(!manual.claimed());
    let journal = manual.process.stderr();
    let lines: Vec<&str> = journal
        .lines()
        .skip_while(|line| !line.starts_with("ending"))
        .filter(|line| !line.starts_with("logind does not wait"))
        .collect();
    assert_eq!(
        lines,
        [
            "ending: SIGTERM",
            "giving back the fans of board profile \"ms-7e61\": sys1",
            "sys1: in automatic mode: the helper ends"
        ],
        "{journal}"
    );
    while let Ok(signal) = told.recv_timeout(Duration::from_millis(300)) {
        let (_, state): (String, Fields) = signal.body().deserialize().unwrap();
        assert_eq!(show(&state["controlled"]), "b true", "{state:?}");
    }
}

/// The helper stays as long as it controls a channel (D91), whoever calls
/// or does not, and ends a while after that.
#[test]
fn stays_in_manual_mode() {
    let idle = Duration::from_millis(500);
    let Some(mut manual) = Manual::start("stays_in_manual_mode", idle) else {
        return;
    };
    std::thread::sleep(idle * 5);
    assert!(manual.process.0.try_wait().unwrap().is_none());
    assert_eq!(manual.mode(), "1\n");
    call_with(&connect(&manual.bus), "SetAuto", &"sys1").unwrap();
    manual.process.ends("nobody called for a while", &[]);
}

/// The bus goes away: the fans go back, and nothing is left.
#[test]
fn bus_gone_in_manual_mode() {
    let Some(manual) = Manual::start("bus_gone_in_manual_mode", LONG) else {
        return;
    };
    let Manual {
        mut process,
        bus,
        tree,
        run,
        ..
    } = manual;
    drop(bus);
    assert_eq!(process.end().unwrap().code(), Some(0));
    let mode = std::fs::read_to_string(hwmon(&tree).join("pwm16_enable"));
    assert_eq!(mode.unwrap(), "2\n");
    assert!(!run.0.join("claimed").exists());
}

/// The process waits for the owner of the hardware, also when there is
/// nobody left to answer: what it does is finished, then it gives the fans
/// back.
#[test]
fn ends_after_the_owner() {
    let Some(bus) = Bus::session("ends_after_the_owner") else {
        return;
    };
    let tree = Tree::new(V1, &[]);
    let mut process = Process::start(&bus, &tree, LONG);
    let client = connect(&bus);
    call(&client, INTERFACE, "GetState").unwrap();
    let hang = Hang::at(hwmon(&tree).join("pwm16"));
    let state = std::thread::spawn(move || call(&client, INTERFACE, "GetState"));
    std::thread::sleep(Duration::from_millis(300));
    drop(bus);
    assert!(state.join().unwrap().is_err());
    std::thread::sleep(Duration::from_millis(500));
    let status = process.0.try_wait().unwrap();
    assert!(status.is_none(), "left the owner at work: {status:?}");
    hang.end("98\n");
    process.ends("the bus is gone", &[]);
}

/// A call that has no answer does not hold up the end: the fans are given
/// back and the process is gone before systemd would kill it.
#[test]
fn ends_without_the_answer_of_a_call() {
    let Some(bus) = Bus::session("ends_without_the_answer_of_a_call") else {
        return;
    };
    let tree = Tree::new(V1, &[]);
    let mut process = Process::start(&bus, &tree, LONG);
    let answer = std::thread::scope(|scope| {
        let waiting = scope.spawn(|| call_broken(&bus, "NeverAnswers"));
        std::thread::sleep(Duration::from_millis(300));
        process.terminate();
        process.ends("SIGTERM", &["a call had no answer when the helper ended"]);
        waiting.join().unwrap()
    });
    assert!(answer.is_err(), "{answer:?}");
}

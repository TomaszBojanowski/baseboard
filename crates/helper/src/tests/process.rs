// SPDX-License-Identifier: GPL-3.0-or-later

//! The helper in a process of its own: this test binary again, as a child
//! that runs [`crate::run`] on a private bus and a fake sysfs tree.

use std::io::Read;
use std::os::unix::process::ExitStatusExt;
use std::process::{Child, Command, ExitCode, ExitStatus, Stdio};
use std::time::{Duration, Instant};

use zbus::connection::Builder;

use super::bus::Bus;
use super::{Fields, Hang, Tree, V1, by_key, call, connect, hwmon, owned, shipped_profiles};
use crate::board::Roots;
use crate::watchdog::Watchdog;
use baseboard_core::helper::{INTERFACE, NAME};

/// The address of the bus for the child; no other test has it.
const BUS: &str = "BASEBOARD_TEST_CHILD_BUS";
/// The fake tree of the child.
const SYSFS: &str = "BASEBOARD_TEST_CHILD_SYSFS";
/// How long the child stays without a call, in milliseconds.
const IDLE: &str = "BASEBOARD_TEST_CHILD_IDLE";
const WAIT: Duration = Duration::from_secs(10);
const LONG: Duration = Duration::from_secs(60);
const SIGABRT: i32 = 6;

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
        // The kernel takes a core limit of one byte as "no core dump", also
        // for a dump that goes to a program, which would report a crash.
        let child = Command::new("prlimit")
            .args(["--core=1", "--"])
            .arg(std::env::current_exe().unwrap())
            .args(["--exact", "tests::process::child", "--nocapture"])
            .env(BUS, bus.address())
            .env(SYSFS, &tree.root)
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
        let kill = format!("kill -TERM {}", self.0.id());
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
        run: "/nonexistent".into(),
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

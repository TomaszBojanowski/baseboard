// SPDX-License-Identifier: GPL-3.0-or-later

//! The helper in a process of its own: this test binary again, as a child
//! that runs [`crate::run`] on a private bus and a fake sysfs tree.

use std::io::Read;
use std::os::unix::process::ExitStatusExt;
use std::process::{Child, Command, ExitCode, ExitStatus, Stdio};
use std::time::{Duration, Instant};

use zbus::connection::Builder;

use super::bus::Bus;
use super::{Tree, V1, connect, owned, shipped_profiles};
use crate::board::Roots;
use crate::watchdog::Watchdog;
use baseboard_core::helper::NAME;

/// The address of the bus for the child; no other test has it.
const BUS: &str = "BASEBOARD_TEST_CHILD_BUS";
const WAIT: Duration = Duration::from_secs(10);
const SIGABRT: i32 = 6;

/// A second object of the child, whose method panics.
struct Broken;

#[expect(
    clippy::unused_self,
    reason = "zbus calls the method through the object"
)]
#[zbus::interface(name = "me.bojanowski.Baseboard.Test")]
impl Broken {
    fn panic(&self) {
        panic!("a panic on purpose");
    }
}

/// The helper as a child process; killed at the end of the test.
struct Process(Child);

impl Process {
    /// Returns when the helper has its name on the bus.
    fn start(bus: &Bus) -> Self {
        // The kernel takes a core limit of one byte as "no core dump", also
        // for a dump that goes to a program, which would report a crash.
        let child = Command::new("prlimit")
            .args(["--core=1", "--"])
            .arg(std::env::current_exe().unwrap())
            .args(["--exact", "tests::process::child", "--nocapture"])
            .env(BUS, bus.address())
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

/// Not a test by itself: the child process of the tests below.
#[test]
fn child() {
    let Ok(address) = std::env::var(BUS) else {
        return;
    };
    let tree = Tree::new(V1, &[]);
    let roots = Roots {
        sysfs: tree.root.clone(),
        boards: vec![shipped_profiles()],
    };
    let bus = Builder::address(address.as_str()).serve_at("/broken", Broken);
    let idle = Duration::from_secs(60);
    let tick = Duration::from_millis(50);
    let code = crate::run(&roots, bus, idle, tick, &Watchdog::from_env());
    assert_eq!(code, ExitCode::SUCCESS);
}

/// A panic while a call is answered ends the process, not only the task of
/// the call (B3 b).
#[test]
fn panic_in_a_call_ends_the_process() {
    let Some(bus) = Bus::session("panic_in_a_call_ends_the_process") else {
        return;
    };
    let mut process = Process::start(&bus);
    let client = zbus::block_on(bus.builder().method_timeout(WAIT / 2).build()).unwrap();
    let answer = zbus::block_on(client.call_method(
        Some(NAME),
        "/broken",
        Some("me.bojanowski.Baseboard.Test"),
        "Panic",
        &(),
    ));
    assert!(answer.is_err(), "{answer:?}");
    let status = process.end().expect("the helper goes on after a panic");
    assert_eq!(status.signal(), Some(SIGABRT), "{status}");
    let journal = process.stderr();
    assert!(journal.contains("a panic on purpose"), "{journal}");
}

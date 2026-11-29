// SPDX-License-Identifier: GPL-3.0-or-later

//! Logind on a private bus, as far as the helper knows it (docs/PROJEKT.md
//! §3.5.5): the mock hands out a pipe, whose end tells when the helper lets
//! go of it.

use std::io::{PipeReader, Read};
use std::os::fd::OwnedFd;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};

use baseboard_core::fans::driver::Mode;
use zbus::Connection;
use zbus::object_server::SignalEmitter;

use super::bus::Bus;
use super::{Folder, Helper, Tree, V1, connect, control_in, hwmon, owner};
use crate::calls::Calls;
use crate::control::{Control, Refusal};
use crate::hardware::Hardware;
use crate::logind;

const NAME: &str = "org.freedesktop.login1";
const PATH: &str = "/org/freedesktop/login1";
const MANAGER: &str = "org.freedesktop.login1.Manager";
const SOON: Duration = Duration::from_secs(5);

/// What the helper asked for, and the pipe it got.
struct Inhibited {
    asked: [String; 4],
    pipe: PipeReader,
}

impl Inhibited {
    /// Whether the helper lets go of it soon.
    fn released(mut self) -> bool {
        let (end, ended) = mpsc::channel();
        std::thread::spawn(move || {
            let mut nothing = [0; 1];
            let _ = end.send(self.pipe.read(&mut nothing).is_ok_and(|n| n == 0));
        });
        ended.recv_timeout(SOON).unwrap_or(false)
    }

    /// Whether the helper still has it.
    fn kept(&self) -> bool {
        let mut pipe = self.pipe.try_clone().unwrap();
        let (end, ended) = mpsc::channel();
        std::thread::spawn(move || {
            let mut nothing = [0; 1];
            let _ = pipe.read(&mut nothing);
            let _ = end.send(());
        });
        let waited = ended.recv_timeout(Duration::from_millis(300));
        waited == Err(RecvTimeoutError::Timeout)
    }
}

struct Manager(Sender<Inhibited>);

#[zbus::interface(name = "org.freedesktop.login1.Manager")]
impl Manager {
    fn inhibit(&self, what: String, who: String, why: String, mode: String) -> zbus::OwnedFd {
        let (pipe, file) = std::io::pipe().unwrap();
        let asked = [what, who, why, mode];
        self.0.send(Inhibited { asked, pipe }).unwrap();
        OwnedFd::from(file).into()
    }
}

/// Logind, and a helper that follows it.
struct Bench {
    logind: Connection,
    inhibited: Receiver<Inhibited>,
    hardware: Hardware,
    helper: Helper,
    tree: Tree,
    _run: Folder,
    _following: logind::Following,
}

impl Bench {
    /// `None` when the test is skipped.
    fn start(test: &str) -> Option<Self> {
        let tree = Tree::new(V1, &[]);
        let run = Folder::new(test);
        let calls = Calls::default();
        let hardware = owner(control_in(&tree, &run), &calls);
        let helper = Helper::with(test, hardware.clone(), calls)?;
        let (tell, inhibited) = mpsc::channel();
        let logind = serve(&helper.bus, Manager(tell));
        let follow = logind::follow(&helper.server, &hardware, &helper.calls);
        Some(Self {
            _following: zbus::block_on(follow).unwrap(),
            logind,
            inhibited,
            hardware,
            helper,
            tree,
            _run: run,
        })
    }

    fn change<T: Send + 'static>(&self, job: impl FnOnce(&mut Control) -> T + Send + 'static) -> T {
        let call = self.helper.calls.begin().ok().unwrap();
        zbus::block_on(self.hardware.change(&call, job)).unwrap()
    }

    fn set(&self, duty: u8) -> Result<u8, Refusal> {
        self.change(move |control| control.set_manual("sys1", duty, Instant::now()))
    }

    fn inhibited(&self) -> Inhibited {
        self.inhibited.recv_timeout(SOON).unwrap()
    }

    fn signal(&self, member: &'static str, begins: bool) {
        let emitter = SignalEmitter::new(&self.logind, PATH).unwrap();
        zbus::block_on(emitter.emit(MANAGER, member, &begins)).unwrap();
    }

    fn mode(&self) -> String {
        std::fs::read_to_string(hwmon(&self.tree).join("pwm16_enable")).unwrap()
    }

    /// Waits until the channel is in this mode.
    fn becomes(&self, mode: Mode) -> bool {
        let wanted = if mode == Mode::Manual { "1\n" } else { "2\n" };
        let start = Instant::now();
        while self.mode() != wanted {
            if start.elapsed() > SOON {
                return false;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        true
    }
}

fn serve(bus: &Bus, manager: Manager) -> Connection {
    let builder = bus.builder().serve_at(PATH, manager).name(NAME);
    zbus::block_on(builder.build()).unwrap()
}

/// Logind waits for the helper while a channel is controlled, and only then.
#[test]
fn waits_while_there_is_work() {
    let Some(bench) = Bench::start("waits_while_there_is_work") else {
        return;
    };
    assert!(bench.inhibited.try_recv().is_err());
    assert_eq!(bench.set(120), Ok(120));
    let inhibited = bench.inhibited();
    assert_eq!(
        inhibited.asked,
        [
            "shutdown:sleep",
            "Baseboard",
            "Fans are in manual mode",
            "delay"
        ]
    );
    assert_eq!(bench.set(130), Ok(130));
    // Nothing was about to happen.
    bench.signal("PrepareForShutdown", false);
    assert!(inhibited.kept());
    assert!(bench.inhibited.try_recv().is_err());
    let auto = bench.change(|control| control.set_auto("sys1"));
    assert_eq!(auto, Ok(()));
    assert!(inhibited.released());
    assert!(bench.inhibited.try_recv().is_err());
}

/// Before sleep the supervision stops and nothing is written; a change waits
/// until 5 s after it (D115).
#[test]
fn sleep() {
    let Some(bench) = Bench::start("sleep") else {
        return;
    };
    assert_eq!(bench.set(120), Ok(120));
    let before = bench.inhibited();
    bench.signal("PrepareForSleep", true);
    assert!(before.released());
    let duty = hwmon(&bench.tree).join("pwm16");
    assert_eq!(std::fs::read_to_string(&duty).unwrap(), "120\n");
    let change = {
        let hardware = bench.hardware.clone();
        let call = bench.helper.calls.begin().ok().unwrap();
        let job = |control: &mut Control| control.set_manual("sys1", 140, Instant::now());
        std::thread::spawn(move || zbus::block_on(hardware.change(&call, job)))
    };
    std::thread::sleep(Duration::from_millis(500));
    assert!(!change.is_finished());
    // What only reads does not wait.
    assert_eq!(bench.helper.state().len(), 7);
    let awake = Instant::now();
    bench.signal("PrepareForSleep", false);
    assert!(bench.inhibited().kept());
    assert!(!change.is_finished());
    assert_eq!(change.join().unwrap().unwrap(), Ok(140));
    assert!(awake.elapsed() >= Duration::from_secs(4), "{awake:?}");
    assert_eq!(std::fs::read_to_string(&duty).unwrap(), "140\n");
}

/// Before the computer is off the channels go back, and only then logind
/// goes on (B3 d).
#[test]
fn shutdown() {
    let Some(bench) = Bench::start("shutdown") else {
        return;
    };
    assert_eq!(bench.set(120), Ok(120));
    let inhibited = bench.inhibited();
    // The owner of the hardware is at work for a while.
    let slow = {
        let hardware = bench.hardware.clone();
        let job = |_: &mut Control| std::thread::sleep(Duration::from_millis(900));
        std::thread::spawn(move || zbus::block_on(hardware.tell(job)))
    };
    std::thread::sleep(Duration::from_millis(100));
    bench.signal("PrepareForShutdown", true);
    assert!(inhibited.kept());
    assert!(inhibited.released());
    assert_eq!(bench.mode(), "2\n");
    slow.join().unwrap().unwrap();
    // It was not shut down in the end.
    bench.signal("PrepareForShutdown", false);
    assert_eq!(bench.set(120), Ok(120));
    assert!(bench.inhibited().kept());
}

/// Anybody can send the helper a signal that looks like one of logind.
#[test]
fn only_from_logind() {
    let Some(bench) = Bench::start("only_from_logind") else {
        return;
    };
    assert_eq!(bench.set(120), Ok(120));
    let inhibited = bench.inhibited();
    let stranger = connect(&bench.helper.bus);
    let helper = bench.helper.server.unique_name().unwrap();
    for member in ["PrepareForSleep", "PrepareForShutdown"] {
        let signal = zbus::Message::signal(PATH, MANAGER, member);
        let signal = signal.destination(helper).build(&true).unwrap();
        zbus::block_on(stranger.send(&signal)).unwrap();
        // To everybody as well.
        let emitter = SignalEmitter::new(&stranger, PATH).unwrap();
        zbus::block_on(emitter.emit(MANAGER, member, &true)).unwrap();
    }
    assert!(inhibited.kept());
    assert_eq!(bench.mode(), "1\n");
    // The supervision goes on: no change waits.
    assert_eq!(bench.set(130), Ok(130));
    bench.signal("PrepareForShutdown", true);
    assert!(bench.becomes(Mode::Auto));
}

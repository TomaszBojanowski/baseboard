// SPDX-License-Identifier: GPL-3.0-or-later

//! Manual mode on a model of the driver, with a time of its own: every
//! second is one step of the supervision.

mod emergency;
mod manual;
mod sleep;

use std::sync::{Arc, Mutex, MutexGuard};

use baseboard_core::fans::driver::model::{ModelChannel, ModelDriver};
use baseboard_core::fans::driver::{Capabilities, CurvePoint, FanDriver, Source};

use super::*;
use crate::tests::{Folder, Tree, V1, roots, shipped_profiles};

/// N of `pwmN` of the channels on the board.
const CPU: u8 = 1;
const PUMP: u8 = 2;
const SYS1: u8 = 16;
const SYS2: u8 = 15;
/// The duty cycle the board sets on every channel of the model.
const BOARD: u8 = 98;

/// A model of the device, and what was written to it.
struct Model {
    driver: ModelDriver,
    /// The inode of the device; `None` while it is away.
    inode: Option<u64>,
    writes: Vec<String>,
    /// What is claimed has to be in the file before it is written to (B2).
    run: Run,
}

#[derive(Clone)]
struct Shared(Arc<Mutex<Model>>);

impl Shared {
    fn lock(&self) -> MutexGuard<'_, Model> {
        self.0.lock().unwrap()
    }
}

impl Devices for Shared {
    fn find(&self, _board: &Board) -> Option<Device> {
        let inode = self.lock().inode?;
        Some(Device {
            id: ("/sys/hwmon7".into(), inode),
            driver: Box::new(self.clone()),
        })
    }
}

impl FanDriver for Shared {
    fn capabilities(&self, pwm: u8) -> Capabilities {
        self.lock().driver.capabilities(pwm)
    }

    fn mode(&self, pwm: u8) -> Result<Mode, ReadError> {
        self.lock().driver.mode(pwm)
    }

    fn duty(&self, pwm: u8) -> Result<u8, ReadError> {
        self.lock().driver.duty(pwm)
    }

    fn curve(&self, pwm: u8) -> Result<Vec<CurvePoint>, ReadError> {
        self.lock().driver.curve(pwm)
    }

    fn source(&self, pwm: u8) -> Result<Source, ReadError> {
        self.lock().driver.source(pwm)
    }

    fn temp(&self, input: u8) -> Result<f64, ReadError> {
        self.lock().driver.temp(input)
    }

    fn speed(&self, fan: u8) -> Result<u32, ReadError> {
        self.lock().driver.speed(fan)
    }
}

impl FanWriter for Shared {
    fn set_mode(&mut self, pwm: u8, mode: Mode) -> Result<(), WriteError> {
        let mut model = self.lock();
        if mode == Mode::Manual {
            model.assert_claimed(pwm);
        }
        let value = if mode == Mode::Manual { 1 } else { 2 };
        model.wrote(format!("pwm{pwm}_enable={value}"));
        model.driver.set_mode(pwm, mode)
    }

    fn set_duty(&mut self, pwm: u8, duty: u8) -> Result<(), WriteError> {
        let mut model = self.lock();
        model.assert_claimed(pwm);
        model.wrote(format!("pwm{pwm}={duty}"));
        model.driver.set_duty(pwm, duty)
    }
}

impl Model {
    /// Also tells whether the emergency was in its file by then.
    fn wrote(&mut self, what: String) {
        self.writes.push(match self.run.emergency() {
            Stored::Nothing => what,
            _ => format!("{what}!"),
        });
    }

    fn assert_claimed(&self, pwm: u8) {
        let Stored::Is(claimed) = self.run.claimed() else {
            panic!("pwm{pwm} is written without a file");
        };
        assert!(
            claimed.channels.iter().any(|c| c.pwm == pwm),
            "pwm{pwm} is not in the file"
        );
    }
}

/// A board on the model.
struct Bench {
    control: Control,
    model: Shared,
    run: Folder,
    now: Instant,
    roots: Roots,
    _tree: Tree,
}

impl Bench {
    /// With the shipped profile, which only lets sys1 be set.
    fn new(test: &str) -> Self {
        Self::with(test, &[])
    }

    /// With a profile that is changed so.
    fn with(test: &str, changes: &[(&str, &str)]) -> Self {
        let tree = Tree::new(V1, &[]);
        let run = Folder::new(test);
        let boards = run.0.join("boards");
        std::fs::create_dir(&boards).unwrap();
        let shipped = shipped_profiles().join("ms-7e61.toml");
        let mut profile = std::fs::read_to_string(shipped).unwrap();
        for (old, new) in changes {
            assert!(profile.contains(old), "{old}");
            profile = profile.replace(old, new);
        }
        std::fs::write(boards.join("ms-7e61.toml"), profile).unwrap();
        let files = run.0.join("run");
        std::fs::create_dir(&files).unwrap();
        let roots = Roots {
            boards: vec![shipped_profiles(), boards],
            run: files.clone(),
            ..roots(&tree)
        };
        let mut driver = ModelDriver::new();
        for pwm in [CPU, PUMP, 13, 14, SYS2, SYS1] {
            let channel = ModelChannel {
                mode: Some(Mode::Auto),
                duty: Some(BOARD),
                manual_writable: true,
                auto_duty: Some(BOARD),
                ..ModelChannel::default()
            };
            driver = driver.with_channel(pwm, channel);
            driver.speeds.insert(pwm, 900);
        }
        driver.temps = [(1, 60.0), (2, 40.0), (3, 50.0), (4, 45.0)].into();
        let model = Shared(Arc::new(Mutex::new(Model {
            driver,
            inode: Some(1),
            writes: Vec::new(),
            run: Run::at(files.clone()),
        })));
        let board = Board::load(&roots);
        assert_eq!(board.id(), "ms-7e61");
        Self {
            control: Control::new(board, Box::new(model.clone()), Run::at(files)),
            model,
            run,
            now: Instant::now(),
            roots,
            _tree: tree,
        }
    }

    /// The helper ends without a word and starts again; systemd has given
    /// the fans back in between.
    fn start_again(&mut self) {
        for pwm in [13, 14, SYS2, SYS1] {
            self.channel(pwm, |c| c.mode = Some(Mode::Auto));
        }
        Run::at(self.files()).remove_claimed().unwrap();
        self.load_again();
    }

    fn load_again(&mut self) {
        let board = Board::load(&self.roots);
        let run = Run::at(self.files());
        self.control = Control::new(board, Box::new(self.model.clone()), run);
    }

    /// With a profile that lets every system fan be set.
    fn all_system_fans(test: &str) -> Self {
        Self::with(test, &[ALL_SYSTEM_FANS])
    }

    fn set(&mut self, key: &str, duty: u8) -> Result<u8, Refusal> {
        self.control.set_manual(key, duty, self.now)
    }

    /// Sets a channel and lets it get there, so that it is verified.
    fn settled(&mut self, key: &str, duty: u8) {
        assert_eq!(self.set(key, duty), Ok(duty));
        self.steps(15);
        self.writes();
        self.events();
    }

    /// One second, and the step after it.
    fn step(&mut self) {
        self.now += Duration::from_secs(1);
        self.control.step(self.now);
    }

    fn steps(&mut self, n: usize) {
        for _ in 0..n {
            self.step();
        }
    }

    /// What was written since the last time.
    fn writes(&self) -> Vec<String> {
        std::mem::take(&mut self.model.lock().writes)
    }

    /// What has happened to the channels since the last time.
    fn events(&mut self) -> Vec<String> {
        let events = self.control.take_events().into_iter();
        events
            .filter_map(|event| {
                Some(match event {
                    Event::Changed(key) => format!("{key} changed"),
                    Event::Lost(key, lost) => format!("{key} lost: {}", lost.as_str()),
                    Event::EmergencyEntered {
                        sensor,
                        value,
                        threshold,
                    } => format!("emergency: {sensor} {value} of {threshold}"),
                    Event::EmergencyCleared => "emergency cleared".to_owned(),
                    Event::Emergency => "emergency".to_owned(),
                    Event::DriverLevel => return None,
                })
            })
            .collect()
    }

    fn temp(&self, input: u8, celsius: f64) {
        self.model.lock().driver.temps.insert(input, celsius);
    }

    /// The sensor cannot be read.
    fn no_temp(&self, input: u8) {
        self.model.lock().driver.temps.remove(&input);
    }

    fn speed(&self, fan: u8, rpm: Option<u32>) {
        let speeds = &mut self.model.lock().driver.speeds;
        match rpm {
            Some(rpm) => speeds.insert(fan, rpm),
            None => speeds.remove(&fan),
        };
    }

    fn channel(&self, pwm: u8, change: impl FnOnce(&mut ModelChannel)) {
        change(self.model.lock().driver.channel_mut(pwm).unwrap());
    }

    fn mode(&self, pwm: u8) -> Mode {
        self.model.lock().driver.mode(pwm).unwrap()
    }

    fn duty(&self, pwm: u8) -> u8 {
        self.model.lock().driver.duty(pwm).unwrap()
    }

    /// The keys in the file of what is taken.
    fn claimed(&self) -> Vec<String> {
        match self.model.lock().run.claimed() {
            Stored::Is(claimed) => claimed.channels.into_iter().map(|c| c.key).collect(),
            Stored::Nothing => Vec::new(),
            Stored::Unreadable => panic!("unreadable"),
        }
    }

    fn files(&self) -> PathBuf {
        self.run.0.join("run")
    }

    fn state(&self, key: &str) -> State {
        self.control.state(key).unwrap()
    }
}

/// The system fans 2 to 4 have no tested writes in the shipped profile, and
/// neither have the processor's fan and the pump.
const ALL_SYSTEM_FANS: (&str, &str) = (
    "controllable = true\nverified = true\ntested_writes = []",
    "controllable = true\nverified = true\ntested_writes = [\"manual\"]",
);

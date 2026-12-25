// SPDX-License-Identifier: GPL-3.0-or-later

//! What the helper says of the fan channels (docs/PROJEKT.md §3.5.3), and
//! what the app makes of it (§3.5.6, §5.5.3): without text and without the
//! bus.

use std::time::{Duration, Instant};

use super::State;
use crate::fans::driver::{DriverLevel, Mode};
use crate::fans::rules::clear_below;

/// Why manual mode cannot be set on a channel, in the order the reasons
/// count.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadOnly {
    /// The PCB revision of the board is not one the profile lists (B9).
    Revision,
    /// No hwmon device, or the driver does not control the channel.
    Driver,
    /// The profile does not mark the channel controllable.
    Profile,
    /// Writing was not checked on this board (D16).
    Untested,
}

impl ReadOnly {
    const ALL: [Self; 4] = [Self::Revision, Self::Driver, Self::Profile, Self::Untested];

    /// The name over D-Bus.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Revision => "revision",
            Self::Driver => "driver",
            Self::Profile => "profile",
            Self::Untested => "untested",
        }
    }

    /// From the name; `None` when manual mode may be set. A reason that a
    /// later helper has is one too.
    pub fn from_name(name: &str) -> Option<Self> {
        if name.is_empty() {
            return None;
        }
        let known = Self::ALL.into_iter().find(|r| r.as_str() == name);
        Some(known.unwrap_or(Self::Untested))
    }
}

/// Why the helper stopped controlling a channel (`ControlLost`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lost {
    /// Another program changed the channel; it stays as that left it.
    ExternalChange,
    /// The driver does not give back what was written.
    ReadBackFailed,
    /// The driver refused a write, or reads of the channel fail.
    DriverError,
    /// The driver was loaded again (D49).
    DriverReloaded,
    /// A temperature with a threshold cannot be read (D116).
    SensorError,
    /// The speed of a channel it controls cannot be read (D116).
    SpeedError,
    /// A fan that has to turn stands still (B11).
    Stall,
    /// Another program took the channel from the emergency (D117).
    EmergencyOverridden,
    /// It could not be set again after sleep (B12).
    ResumeFailed,
}

impl Lost {
    const ALL: [Self; 9] = [
        Self::ExternalChange,
        Self::ReadBackFailed,
        Self::DriverError,
        Self::DriverReloaded,
        Self::SensorError,
        Self::SpeedError,
        Self::Stall,
        Self::EmergencyOverridden,
        Self::ResumeFailed,
    ];

    /// The name over D-Bus.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ExternalChange => "external-change",
            Self::ReadBackFailed => "read-back-failed",
            Self::DriverError => "driver-error",
            Self::DriverReloaded => "driver-reloaded",
            Self::SensorError => "sensor-error",
            Self::SpeedError => "speed-error",
            Self::Stall => "stall",
            Self::EmergencyOverridden => "emergency-overridden",
            Self::ResumeFailed => "resume-failed",
        }
    }

    /// From the name; a reason that a later helper has is an error.
    pub fn from_name(name: &str) -> Option<Self> {
        if name.is_empty() {
            return None;
        }
        let known = Self::ALL.into_iter().find(|r| r.as_str() == name);
        Some(known.unwrap_or(Self::DriverError))
    }
}

/// A channel of `GetChannels`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Channel {
    pub key: String,
    pub controllable: bool,
    /// `None`: manual mode may be set.
    pub read_only: Option<ReadOnly>,
    /// 0–255 (B5).
    pub min_duty: u8,
}

/// A channel of `GetState` and of `ChannelChanged`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChannelState {
    pub key: String,
    pub mode: Option<Mode>,
    /// The duty cycle asked for, while the helper controls the channel.
    pub target: Option<u8>,
    /// At full speed because of the emergency.
    pub emergency: bool,
    pub lost: Option<Lost>,
    /// The duty cycle asked for before it was lost.
    pub last_target: Option<u8>,
}

/// The temperature that was too high, in °C.
#[derive(Debug, Clone, PartialEq)]
pub struct Cause {
    /// The key of the temperature in the profile.
    pub sensor: String,
    pub threshold: f64,
    pub clear_below: f64,
}

/// `EmergencyReason` while manual mode is locked.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Emergency {
    /// `None`: the helper does not know.
    pub cause: Option<Cause>,
    /// The keys of the temperatures that cannot be read.
    pub unreadable: Vec<String>,
}

/// All of it.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Control {
    /// The helper's board profile; a channel of another one is not the
    /// app's (D112).
    pub board: String,
    pub channels: Vec<Channel>,
    pub states: Vec<ChannelState>,
    pub emergency: Option<Emergency>,
}

impl Control {
    pub fn state(&self, key: &str) -> Option<&ChannelState> {
        self.states.iter().find(|state| state.key == key)
    }

    /// A channel as it is now.
    pub fn changed(&mut self, state: ChannelState) {
        match self.states.iter_mut().find(|s| s.key == state.key) {
            Some(known) => *known = state,
            None => self.states.push(state),
        }
    }

    /// Whether the helper has some channel in manual mode.
    pub fn active(&self) -> bool {
        self.states.iter().any(|state| state.target.is_some())
    }

    /// Whether there is something that its end would end (§3.5.5).
    fn at_work(&self) -> bool {
        self.active() || self.emergency.is_some()
    }

    /// Why `key` cannot be set, from what the helper says; a channel that it
    /// does not know, or of another board, was not checked (D112).
    pub fn read_only(&self, board: &str, key: &str) -> Option<ReadOnly> {
        let channel = self.channels.iter().find(|channel| channel.key == key);
        match channel.filter(|_| self.board == board) {
            Some(channel) if channel.read_only.is_none() && !channel.controllable => {
                Some(ReadOnly::Profile)
            }
            Some(channel) => channel.read_only,
            None => Some(ReadOnly::Untested),
        }
    }

    /// The lowest duty cycle of `key`, 0–255.
    pub fn min_duty(&self, key: &str) -> u8 {
        let channel = self.channels.iter().find(|channel| channel.key == key);
        channel.map_or(0, |channel| channel.min_duty)
    }
}

/// How long the name of the helper may be gone before it has stopped (D105).
pub const RESTART: Duration = Duration::from_secs(5);

/// Whether the helper went away while it had something to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum Gone {
    #[default]
    No,
    /// Since when; the app calls nothing meanwhile.
    Since(Instant),
    /// It did not come back.
    Stopped,
}

/// What the app knows of the helper.
#[derive(Debug, Clone, Default)]
pub struct Session {
    pub state: Option<State>,
    pub control: Option<Control>,
    gone: Gone,
    /// The channels that were controlled when the helper went away.
    were: Vec<String>,
}

impl Session {
    /// The helper answered, or did not.
    pub fn answered(&mut self, state: State, control: Option<Control>) {
        let there = control.is_some();
        self.state = Some(state);
        self.control = control;
        if there {
            self.gone = Gone::No;
            self.were.clear();
        }
    }

    /// The name of the helper has nobody any more. A helper with nothing to
    /// do has ended by itself.
    pub fn name_lost(&mut self, now: Instant) {
        let Some(control) = self.control.as_mut().filter(|c| c.at_work()) else {
            return;
        };
        self.gone = Gone::Since(now);
        self.were.clear();
        for state in &mut control.states {
            if state.target.take().is_some() {
                self.were.push(state.key.clone());
            }
            state.emergency = false;
        }
    }

    /// The name has an owner again; whether it was restarted meanwhile.
    pub fn name_back(&mut self) -> bool {
        let restarted = matches!(self.gone, Gone::Since(_));
        self.gone = Gone::No;
        self.were.clear();
        restarted
    }

    /// Time goes by; whether something has changed.
    pub fn tick(&mut self, now: Instant) -> bool {
        match self.gone {
            Gone::Since(since) if now.saturating_duration_since(since) >= RESTART => {
                self.gone = Gone::Stopped;
                true
            }
            _ => false,
        }
    }

    /// Whether the app may call the helper: not while it may be starting
    /// again, which a call would do.
    pub fn may_call(&self) -> bool {
        !matches!(self.gone, Gone::Since(_))
    }

    /// The keys of the channels that were controlled, when the helper has
    /// stopped.
    pub fn stopped(&self) -> Option<&[String]> {
        (self.gone == Gone::Stopped).then_some(&self.were)
    }
}

/// A temperature with a threshold, as the app reads it, in °C.
#[derive(Debug, Clone, PartialEq)]
pub struct Reading {
    /// Its key in the profile.
    pub key: String,
    pub threshold: f64,
    pub celsius: Option<f64>,
}

/// The bar on top of the list of fans and of the page of a fan (A3.6, A4).
#[derive(Debug, Clone, PartialEq)]
pub enum Bar {
    /// A4.6; `back`: the driver says that the fans are automatic.
    Stopped { back: bool },
    /// A4.5 and A4.7 with all their kinds.
    Locked(Locked),
    /// A4.10.
    NoTemperature { back: bool },
    /// A4.8.
    NotResumed { key: String, duty: u8 },
    /// A3.6.
    Revision,
    /// A4.1.
    Install,
    /// A4.2.
    Permission,
    /// A4.3.
    NoResponse,
}

/// Manual mode is locked.
#[derive(Debug, Clone, PartialEq)]
pub struct Locked {
    pub fans: LockedFans,
    /// The key of the temperature and its threshold.
    pub cause: Option<(String, f64)>,
    pub clear: Clear,
}

/// What the fans do meanwhile.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LockedFans {
    FullSpeed,
    /// The board has them; true when the driver says so.
    Automatic(bool),
    /// Another program took this one, by its key.
    Taken(String),
}

/// Whether it can be cleared, in °C.
#[derive(Debug, Clone, PartialEq)]
pub enum Clear {
    /// A temperature cannot be read (D118).
    Unreadable,
    /// Not yet: the key of a temperature that is still too high. It need not
    /// be the one that was too high first (D102).
    TooHot {
        sensor: String,
        below: f64,
        now: f64,
    },
    Now {
        now: f64,
    },
}

/// What [`bar`] needs of the page.
pub struct Page<'a> {
    pub level: DriverLevel,
    /// The PCB revision of the board was checked.
    pub checked: bool,
    /// The mode of a channel, as the driver gives it.
    pub mode: &'a dyn Fn(&str) -> Option<Mode>,
    pub temps: &'a [Reading],
}

/// The one bar that counts, if any: nothing where the driver controls
/// nothing.
pub fn bar(session: &Session, page: &Page) -> Option<Bar> {
    if page.level == DriverLevel::ReadOnly {
        return None;
    }
    let automatic = |key: &String| (page.mode)(key) == Some(Mode::Auto);
    if let Some(were) = session.stopped() {
        let back = !were.is_empty() && were.iter().all(automatic);
        return Some(Bar::Stopped { back });
    }
    let control = session.control.as_ref();
    if let Some((control, emergency)) = control.zip(control.and_then(|c| c.emergency.as_ref())) {
        return Some(Bar::Locked(locked(control, emergency, page)));
    }
    if let Some(control) = control.filter(|control| !control.active()) {
        let lost = |state: &&ChannelState| state.lost == Some(Lost::SensorError);
        let mut lost = control.states.iter().filter(lost).peekable();
        if lost.peek().is_some() {
            let back = lost.all(|state| automatic(&state.key));
            return Some(Bar::NoTemperature { back });
        }
    }
    let resumed = control.and_then(|control| {
        let failed = |state: &&ChannelState| state.lost == Some(Lost::ResumeFailed);
        let state = control.states.iter().find(failed)?;
        Some(Bar::NotResumed {
            key: state.key.clone(),
            duty: state.last_target?,
        })
    });
    if resumed.is_some() {
        return resumed;
    }
    if !page.checked {
        return Some(Bar::Revision);
    }
    match session.state.as_ref()? {
        State::NotInstalled => Some(Bar::Install),
        State::NoPermission => Some(Bar::Permission),
        State::NoResponse(_) => Some(Bar::NoResponse),
        State::Older { .. } | State::OtherProfile { .. } | State::Working { .. } => None,
    }
}

fn locked(control: &Control, emergency: &Emergency, page: &Page) -> Locked {
    let cause = emergency.cause.as_ref();
    let its_key = cause.map(|cause| cause.sensor.as_str());
    // The temperature that was too high comes first.
    let mut temps: Vec<&Reading> = page.temps.iter().collect();
    temps.sort_by_key(|temp| Some(temp.key.as_str()) != its_key);
    let below = |temp: &Reading| match cause.filter(|cause| cause.sensor == temp.key) {
        Some(cause) => cause.clear_below,
        None => clear_below(temp.threshold),
    };
    let readings: Option<Vec<(&str, f64, f64)>> = temps
        .iter()
        .map(|temp| Some((temp.key.as_str(), below(temp), temp.celsius?)))
        .collect();
    let clear = match readings {
        Some(readings) if emergency.unreadable.is_empty() => {
            match readings.iter().find(|(_, below, now)| now > below) {
                Some(&(sensor, below, now)) => Clear::TooHot {
                    sensor: sensor.to_owned(),
                    below,
                    now,
                },
                None => readings
                    .first()
                    .map_or(Clear::Unreadable, |&(_, _, now)| Clear::Now { now }),
            }
        }
        _ => Clear::Unreadable,
    };
    let overridden = |state: &&ChannelState| state.lost == Some(Lost::EmergencyOverridden);
    let taken = control.states.iter().find(overridden);
    let fans = match taken {
        Some(state) if matches!(clear, Clear::TooHot { .. }) => {
            LockedFans::Taken(state.key.clone())
        }
        _ if control.states.iter().any(|state| state.emergency) => LockedFans::FullSpeed,
        _ => {
            let may_be_set = control.channels.iter().filter(|c| c.read_only.is_none());
            let mut modes = may_be_set.map(|channel| (page.mode)(&channel.key));
            LockedFans::Automatic(modes.all(|mode| mode == Some(Mode::Auto)))
        }
    };
    Locked {
        fans,
        cause: cause.map(|cause| (cause.sensor.clone(), cause.threshold)),
        clear,
    }
}

/// What the page of a fan says of a change that did not hold (A3.8, A3.9).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FanNotice {
    /// The controller did not take this duty cycle.
    Rejected(u8),
    OtherProgram,
    /// The helper stopped for another reason.
    Stopped(Lost),
}

/// `failed` is the duty cycle of a change that the helper refused. It has
/// one error for a controller that refuses and for another program that got
/// in between; what it says of the channel tells them apart (§3.5.3).
pub fn fan_notice(state: Option<&ChannelState>, failed: Option<u8>) -> Option<FanNotice> {
    let last_target = state.and_then(|state| state.last_target);
    match (state.and_then(|state| state.lost), failed) {
        (Some(Lost::ExternalChange), _) => Some(FanNotice::OtherProgram),
        (_, Some(duty)) => Some(FanNotice::Rejected(duty)),
        (Some(Lost::DriverError | Lost::ReadBackFailed), None) => {
            Some(FanNotice::Rejected(last_target.unwrap_or_default()))
        }
        (Some(lost @ (Lost::DriverReloaded | Lost::SpeedError | Lost::Stall)), None) => {
            Some(FanNotice::Stopped(lost))
        }
        // The bar on top says these losses.
        (None | Some(Lost::SensorError | Lost::EmergencyOverridden | Lost::ResumeFailed), None) => {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn channel(key: &str, read_only: Option<ReadOnly>) -> Channel {
        Channel {
            key: key.into(),
            controllable: true,
            read_only,
            min_duty: 76,
        }
    }

    fn state(key: &str, target: Option<u8>) -> ChannelState {
        let mode = target.map_or(Mode::Auto, |_| Mode::Manual);
        ChannelState {
            key: key.into(),
            mode: Some(mode),
            target,
            emergency: false,
            lost: None,
            last_target: None,
        }
    }

    fn control(states: &[ChannelState]) -> Control {
        Control {
            board: "ms-7e61".into(),
            channels: vec![
                channel("sys1", None),
                channel("cpu1", Some(ReadOnly::Untested)),
            ],
            states: states.to_vec(),
            emergency: None,
        }
    }

    fn working() -> State {
        State::Working {
            version: "0.3.0".into(),
        }
    }

    /// Each name back and forth; what a later helper says is no permission.
    #[test]
    fn names() {
        for reason in ReadOnly::ALL {
            assert_eq!(ReadOnly::from_name(reason.as_str()), Some(reason));
        }
        for reason in Lost::ALL {
            assert_eq!(Lost::from_name(reason.as_str()), Some(reason));
        }
        assert_eq!(ReadOnly::from_name(""), None);
        assert_eq!(ReadOnly::from_name("later"), Some(ReadOnly::Untested));
        assert_eq!(Lost::from_name(""), None);
        assert_eq!(Lost::from_name("later"), Some(Lost::DriverError));
    }

    /// Only a channel that the helper knows, of the same board, and lets be
    /// set (D112).
    #[test]
    fn what_may_be_set() {
        let mut control = control(&[]);
        assert_eq!(control.read_only("ms-7e61", "sys1"), None);
        let untested = Some(ReadOnly::Untested);
        assert_eq!(control.read_only("ms-7e61", "cpu1"), untested);
        assert_eq!(control.read_only("ms-7e61", "sys9"), untested);
        assert_eq!(control.read_only("ms-9999", "sys1"), untested);
        assert_eq!(control.read_only("", "sys1"), untested);
        assert_eq!(control.min_duty("cpu1"), 76);
        assert_eq!(control.min_duty("sys9"), 0);
        control.channels[0].controllable = false;
        assert_eq!(
            control.read_only("ms-7e61", "sys1"),
            Some(ReadOnly::Profile)
        );
    }

    #[test]
    fn changes_of_a_channel() {
        let mut control = control(&[state("sys1", None)]);
        assert!(!control.active());
        control.changed(state("sys1", Some(120)));
        control.changed(state("sys2", None));
        assert!(control.active());
        assert_eq!(control.states.len(), 2);
        assert_eq!(control.state("sys1").unwrap().target, Some(120));
        assert_eq!(control.state("sys3"), None);
    }

    /// A helper that goes away with something to do: it comes back in time,
    /// or it has stopped (D105).
    #[test]
    fn restarted_or_stopped() {
        let start = Instant::now();
        let second = Duration::from_secs(1);
        let mut session = Session::default();
        session.answered(working(), Some(control(&[state("sys1", Some(120))])));
        session.name_lost(start);
        assert!(!session.may_call());
        assert_eq!(session.stopped(), None);
        // What may be set stays known, and nothing is controlled.
        let known = session.control.as_ref().unwrap();
        assert!(!known.active());
        assert_eq!(known.read_only("ms-7e61", "sys1"), None);
        assert!(!session.tick(start + 4 * second));
        assert!(session.name_back());
        assert!(session.may_call());
        assert!(!session.tick(start + 60 * second));

        session.answered(working(), Some(control(&[state("sys1", Some(120))])));
        session.name_lost(start);
        assert!(session.tick(start + RESTART));
        assert!(!session.tick(start + 2 * RESTART));
        assert!(session.may_call());
        assert_eq!(session.stopped(), Some(&["sys1".to_owned()][..]));
        // Too late for a restart, but it is there.
        assert!(!session.name_back());
        assert_eq!(session.stopped(), None);

        // An answer ends it too, and no answer does not.
        session.answered(working(), Some(control(&[state("sys1", Some(120))])));
        session.name_lost(start);
        session.tick(start + RESTART);
        session.answered(State::NotInstalled, None);
        assert!(session.stopped().is_some());
        session.answered(working(), Some(control(&[])));
        assert_eq!(session.stopped(), None);

        // Nobody keeps a fan at full speed any more either.
        let full_speed = ChannelState {
            emergency: true,
            ..state("sys1", Some(255))
        };
        session.answered(working(), Some(control(&[full_speed])));
        session.name_lost(start);
        let known = session.control.as_ref().unwrap();
        assert!(!known.state("sys1").unwrap().emergency);
    }

    /// The page of a fan's board, with its modes and temperatures.
    struct Board {
        modes: Vec<(&'static str, Mode)>,
        temps: Vec<Reading>,
        checked: bool,
        level: DriverLevel,
    }

    impl Board {
        fn new() -> Self {
            let reading = |key: &str, threshold, celsius| Reading {
                key: key.into(),
                threshold,
                celsius: Some(celsius),
            };
            Self {
                modes: vec![("sys1", Mode::Auto), ("sys2", Mode::Auto)],
                temps: vec![reading("vrm", 90.0, 50.0), reading("cpu", 95.0, 91.0)],
                checked: true,
                level: DriverLevel::Curves,
            }
        }

        fn bar(&self, session: &Session) -> Option<Bar> {
            let mode = |key: &str| {
                let found = self.modes.iter().find(|(k, _)| *k == key);
                found.map(|(_, mode)| *mode)
            };
            bar(
                session,
                &Page {
                    level: self.level,
                    checked: self.checked,
                    mode: &mode,
                    temps: &self.temps,
                },
            )
        }
    }

    fn session(control: Control) -> Session {
        let mut session = Session::default();
        session.answered(working(), Some(control));
        session
    }

    fn lost(key: &str, lost: Lost) -> ChannelState {
        ChannelState {
            lost: Some(lost),
            last_target: Some(120),
            ..state(key, None)
        }
    }

    /// The bars of a helper that cannot be used, and of a revision that was
    /// not checked; none where the driver controls nothing (A3.1).
    #[test]
    fn bars_without_the_helper() {
        let mut board = Board::new();
        let mut session = Session::default();
        assert_eq!(board.bar(&session), None);
        let no_response = State::NoResponse(crate::helper::Reason {
            error: "x".into(),
            message: String::new(),
        });
        for (state, bar) in [
            (State::NotInstalled, Some(Bar::Install)),
            (State::NoPermission, Some(Bar::Permission)),
            (no_response, Some(Bar::NoResponse)),
            (working(), None),
        ] {
            session.answered(state, None);
            assert_eq!(board.bar(&session), bar);
        }
        session.answered(State::NotInstalled, None);
        board.checked = false;
        assert_eq!(board.bar(&session), Some(Bar::Revision));
        board.level = DriverLevel::ReadOnly;
        assert_eq!(board.bar(&session), None);
    }

    /// A helper that went away in manual mode; that the fans are back only
    /// when the driver says so.
    #[test]
    fn bar_of_a_stopped_helper() {
        let mut board = Board::new();
        let both = control(&[state("sys1", Some(120)), state("sys2", Some(90))]);
        let mut session = session(both);
        let start = Instant::now();
        session.name_lost(start);
        assert_eq!(board.bar(&session), None);
        session.tick(start + RESTART);
        assert_eq!(board.bar(&session), Some(Bar::Stopped { back: true }));
        board.modes[1].1 = Mode::Manual;
        assert_eq!(board.bar(&session), Some(Bar::Stopped { back: false }));
        board.modes.pop();
        assert_eq!(board.bar(&session), Some(Bar::Stopped { back: false }));
    }

    /// The bars of an emergency (A4.5, A4.5b, A4.5c, A4.5d, A4.7, A4.7b).
    #[test]
    fn bars_of_an_emergency() {
        let cause = Cause {
            sensor: "cpu".into(),
            threshold: 95.0,
            clear_below: 85.0,
        };
        let locked_with = |states: &[ChannelState], unreadable: &[&str]| {
            session(Control {
                emergency: Some(Emergency {
                    cause: Some(cause.clone()),
                    unreadable: unreadable.iter().map(|key| (*key).to_owned()).collect(),
                }),
                ..control(states)
            })
        };
        let full = ChannelState {
            emergency: true,
            ..state("sys1", Some(255))
        };
        let locked = |fans, clear| {
            let cause = Some(("cpu".to_owned(), 95.0));
            Some(Bar::Locked(Locked { fans, cause, clear }))
        };
        let hot = Clear::TooHot {
            sensor: "cpu".into(),
            below: 85.0,
            now: 91.0,
        };
        let mut board = Board::new();
        let at_full_speed = locked_with(std::slice::from_ref(&full), &[]);
        let after_a_start = locked_with(&[state("sys1", None)], &[]);
        let full_speed = || LockedFans::FullSpeed;
        assert_eq!(board.bar(&at_full_speed), locked(full_speed(), hot.clone()));
        assert_eq!(
            board.bar(&after_a_start),
            locked(LockedFans::Automatic(true), hot.clone())
        );
        // The driver says something else.
        board.modes[0].1 = Mode::Manual;
        assert_eq!(
            board.bar(&after_a_start),
            locked(LockedFans::Automatic(false), hot.clone())
        );
        board.modes[0].1 = Mode::Auto;
        let taken = locked_with(&[full, lost("sys2", Lost::EmergencyOverridden)], &[]);
        assert_eq!(
            board.bar(&taken),
            locked(LockedFans::Taken("sys2".into()), hot)
        );
        // Cool: also every other temperature has to be.
        board.temps[1].celsius = Some(85.0);
        let now = Clear::Now { now: 85.0 };
        assert_eq!(board.bar(&at_full_speed), locked(full_speed(), now.clone()));
        assert_eq!(board.bar(&taken), locked(full_speed(), now.clone()));
        assert_eq!(
            board.bar(&after_a_start),
            locked(LockedFans::Automatic(true), now)
        );
        board.temps[0].celsius = Some(80.5);
        let other = Clear::TooHot {
            sensor: "vrm".into(),
            below: 80.0,
            now: 80.5,
        };
        assert_eq!(board.bar(&at_full_speed), locked(full_speed(), other));
        // Not to be read, for the app or for the helper.
        board.temps[0].celsius = None;
        let unreadable = || Clear::Unreadable;
        assert_eq!(
            board.bar(&at_full_speed),
            locked(full_speed(), unreadable())
        );
        board.temps[0].celsius = Some(50.0);
        let for_the_helper = locked_with(&[state("sys1", None)], &["vrm"]);
        assert_eq!(
            board.bar(&for_the_helper),
            locked(LockedFans::Automatic(true), unreadable())
        );
        // A file that says nothing.
        let unknown = session(Control {
            emergency: Some(Emergency::default()),
            ..control(&[])
        });
        let Some(Bar::Locked(bar)) = board.bar(&unknown) else {
            panic!("no bar");
        };
        assert_eq!(bar.cause, None);
        assert_eq!(bar.clear, Clear::Now { now: 50.0 });
    }

    /// A temperature that cannot be read (A4.10) and a channel that was not
    /// set again after sleep (A4.8).
    #[test]
    fn bars_of_lost_channels() {
        let mut board = Board::new();
        let blind = session(control(&[
            lost("sys1", Lost::SensorError),
            lost("sys2", Lost::SensorError),
        ]));
        assert_eq!(board.bar(&blind), Some(Bar::NoTemperature { back: true }));
        board.modes[1].1 = Mode::Manual;
        assert_eq!(board.bar(&blind), Some(Bar::NoTemperature { back: false }));
        // Some channel is set again: it can be read.
        let again = session(control(&[
            lost("sys1", Lost::SensorError),
            state("sys2", Some(120)),
        ]));
        assert_eq!(board.bar(&again), None);
        let asleep = session(control(&[
            state("sys1", Some(90)),
            lost("sys2", Lost::ResumeFailed),
        ]));
        let not_resumed = Bar::NotResumed {
            key: "sys2".into(),
            duty: 120,
        };
        assert_eq!(board.bar(&asleep), Some(not_resumed));
        for other in [Lost::ExternalChange, Lost::DriverError, Lost::Stall] {
            assert_eq!(board.bar(&session(control(&[lost("sys1", other)]))), None);
        }
    }

    /// What the page of a fan says (A3.8, A3.9); the rest is said above the
    /// list.
    #[test]
    fn notices_of_a_fan() {
        assert_eq!(fan_notice(None, None), None);
        assert_eq!(fan_notice(Some(&state("sys1", Some(120))), None), None);
        assert_eq!(fan_notice(None, Some(80)), Some(FanNotice::Rejected(80)));
        for (reason, notice) in [
            (Lost::ExternalChange, Some(FanNotice::OtherProgram)),
            (Lost::DriverError, Some(FanNotice::Rejected(120))),
            (Lost::ReadBackFailed, Some(FanNotice::Rejected(120))),
            (Lost::Stall, Some(FanNotice::Stopped(Lost::Stall))),
            (Lost::SensorError, None),
            (Lost::EmergencyOverridden, None),
            (Lost::ResumeFailed, None),
        ] {
            let state = lost("sys1", reason);
            assert_eq!(fan_notice(Some(&state), None), notice, "{reason:?}");
            // A change that was refused, too.
            let refused = match reason {
                Lost::ExternalChange => FanNotice::OtherProgram,
                _ => FanNotice::Rejected(80),
            };
            assert_eq!(
                fan_notice(Some(&state), Some(80)),
                Some(refused),
                "{reason:?}"
            );
        }
    }

    /// One with nothing to do has ended by itself; an emergency is
    /// something to do.
    #[test]
    fn ended_by_itself() {
        let start = Instant::now();
        let mut session = Session::default();
        session.name_lost(start);
        session.answered(working(), Some(control(&[state("sys1", None)])));
        session.name_lost(start);
        assert!(session.may_call() && !session.tick(start + RESTART));
        assert!(!session.name_back());
        assert!(session.control.is_some());
        let locked = Control {
            emergency: Some(Emergency::default()),
            ..control(&[])
        };
        session.answered(working(), Some(locked));
        session.name_lost(start);
        assert!(session.tick(start + RESTART));
        assert_eq!(session.stopped(), Some(&[][..]));
    }
}

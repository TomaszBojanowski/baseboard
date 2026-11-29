// SPDX-License-Identifier: GPL-3.0-or-later

//! The app's client of the helper, with a fake one on a private bus.

use std::sync::Mutex;
use std::time::Instant;

use baseboard_core::helper::{API_VERSION, Reason};
use zbus::Variant;
use zbus::message::Header;
use zbus::object_server::SignalEmitter;

use super::bus::Bus as Private;
use super::*;

const WAIT: Duration = Duration::from_secs(10);

/// What the app needs of the helper, with the values the test wants.
struct Fake {
    api_version: u32,
    digest: &'static str,
    delay: Duration,
    /// What it was asked to change, and whether a password may be asked for.
    asked: mpsc::Sender<(String, bool)>,
    /// What it answers; success without one.
    errors: Mutex<Vec<&'static str>>,
}

type Fields = HashMap<&'static str, Variant<'static>>;

fn sys1(target: Option<u8>) -> Fields {
    let mode = if target.is_some() { "manual" } else { "auto" };
    let mut fields = Fields::from([
        ("key", "sys1".into()),
        ("mode", mode.into()),
        ("controlled", target.is_some().into()),
        ("emergency", false.into()),
        ("curve-modified", false.into()),
        ("lost", "".into()),
        ("later", 7_u32.into()),
    ]);
    if let Some(target) = target {
        fields.insert("target", target.into());
    }
    fields
}

fn locked() -> Fields {
    Fields::from([
        ("sensor", "cpu".into()),
        ("value", 96.5_f64.into()),
        ("threshold", 95.0_f64.into()),
        ("clear-below", 85.0_f64.into()),
        ("unreadable", vec!["vrm"].into()),
    ])
}

impl Fake {
    /// Notes what it was asked, and answers.
    fn change(&self, what: String, header: &Header<'_>) -> Result<(), Error> {
        let flags = header.primary().flags();
        let asked = flags.contains(Flags::ALLOW_INTERACTIVE_AUTH);
        let _ = self.asked.send((what, asked));
        let mut errors = self.errors.lock().unwrap();
        match errors.is_empty() {
            true => Ok(()),
            false => Err(Error::named(errors.remove(0))),
        }
    }
}

/// An error of the helper.
#[expect(
    clippy::enum_variant_names,
    reason = "HardwareError is its name on the bus"
)]
#[derive(Debug, DBusError)]
#[zbus(prefix = "me.bojanowski.Baseboard.Error")]
enum Error {
    NotAuthorized(String),
    NotSupported(String),
    EmergencyActive(String),
    DriverRejected(String),
    Timeout(String),
    HardwareError(String),
    Stopping(String),
}

impl Error {
    fn named(name: &str) -> Self {
        let why = "why".to_owned();
        match name {
            "NotAuthorized" => Self::NotAuthorized(why),
            "NotSupported" => Self::NotSupported(why),
            "EmergencyActive" => Self::EmergencyActive(why),
            "DriverRejected" => Self::DriverRejected(why),
            "Timeout" => Self::Timeout(why),
            "HardwareError" => Self::HardwareError(why),
            _ => Self::Stopping(why),
        }
    }
}

#[expect(
    clippy::unused_self,
    clippy::needless_pass_by_value,
    reason = "zbus calls everything through the object, and gives the header itself"
)]
#[zbus::interface(name = "me.bojanowski.Baseboard.Fans1")]
impl Fake {
    #[zbus(property)]
    fn api_version(&self) -> u32 {
        self.api_version
    }

    #[zbus(property)]
    fn helper_version(&self) -> &str {
        std::thread::sleep(self.delay);
        "0.3.0"
    }

    #[zbus(property)]
    fn profile_digest(&self) -> &str {
        self.digest
    }

    #[zbus(property)]
    fn board_id(&self) -> &str {
        "ms-7e61"
    }

    #[zbus(property)]
    fn emergency(&self) -> bool {
        false
    }

    #[zbus(property)]
    fn emergency_reason(&self) -> Fields {
        Fields::new()
    }

    /// A property this app does not know.
    #[zbus(property)]
    fn later(&self) -> Vec<u32> {
        vec![self.api_version]
    }

    fn get_channels(&self) -> Vec<Fields> {
        let channel = |key: &'static str, reason: &'static str| {
            Fields::from([
                ("key", key.into()),
                ("controllable", true.into()),
                ("read-only", reason.into()),
                ("min-duty", 76_u8.into()),
                ("capabilities", vec!["mode"].into()),
            ])
        };
        vec![channel("cpu1", "untested"), channel("sys1", "")]
    }

    fn get_state(&self) -> Vec<Fields> {
        vec![sys1(Some(120))]
    }

    fn set_manual(
        &self,
        #[zbus(header)] header: Header<'_>,
        key: &str,
        duty: u8,
    ) -> Result<u8, Error> {
        self.change(format!("SetManual {key} {duty}"), &header)?;
        Ok(duty)
    }

    fn set_auto(&self, #[zbus(header)] header: Header<'_>, key: &str) -> Result<(), Error> {
        self.change(format!("SetAuto {key}"), &header)
    }

    fn set_all_auto(&self, #[zbus(header)] header: Header<'_>) -> Result<(), Error> {
        self.change("SetAllAuto".into(), &header)
    }

    fn acknowledge_emergency(&self, #[zbus(header)] header: Header<'_>) -> Result<(), Error> {
        self.change("AcknowledgeEmergency".into(), &header)
    }
}

fn serve(bus: &Private, fake: impl zbus::object_server::Interface) -> Connection {
    let builder = bus.builder().serve_at(PATH, fake).name(NAME);
    zbus::block_on(builder.build()).unwrap()
}

/// A `Fans1` without all that the app needs, and with another type.
struct Wrong {
    api_version: &'static str,
}

#[zbus::interface(name = "me.bojanowski.Baseboard.Fans1")]
impl Wrong {
    #[zbus(property)]
    fn api_version(&self) -> &str {
        self.api_version
    }
}

/// A client of the bus at `address`, and its updates.
fn client(address: &str, setup: Setup) -> (Client, mpsc::Receiver<Update>) {
    let (sent, received) = mpsc::channel();
    let address = address.to_owned();
    let sent = Mutex::new(sent);
    let client = Client::start_on(
        Arc::new(move || Builder::address(address.as_str())),
        setup,
        Arc::new(move |update| {
            let _ = sent.lock().unwrap().send(update);
        }),
    );
    (client, received)
}

fn setup() -> Setup {
    Setup {
        timeout: TIMEOUT,
        permitted: true,
        needed: NEEDED,
        digest: "ab".into(),
    }
}

/// The next answer of the client.
fn answered(received: &mpsc::Receiver<Update>) -> (State, Option<Control>) {
    loop {
        if let Update::Answer(state, control) = received.recv_timeout(WAIT).unwrap() {
            return (state, control);
        }
    }
}

fn ask_with(address: &str, setup: Setup) -> State {
    let (client, received) = client(address, setup);
    client.ask();
    answered(&received).0
}

fn ask(address: &str) -> State {
    ask_with(address, setup())
}

fn version() -> String {
    "0.3.0".to_owned()
}

/// What the bus says when the state is "does not respond".
fn reason(state: State) -> Reason {
    match state {
        State::NoResponse(reason) => reason,
        other => panic!("{other:?}"),
    }
}

fn fake(api_version: u32, digest: &'static str) -> Fake {
    Fake {
        api_version,
        digest,
        delay: Duration::ZERO,
        asked: mpsc::channel().0,
        errors: Mutex::new(Vec::new()),
    }
}

/// Every state of §3.5.8 on a private bus: each from what the helper
/// answers, none, no permission, no answer in time.
#[test]
fn every_state() {
    let Some(bus) = Private::session("every_state") else {
        return;
    };
    let state = || ask(bus.address());
    assert_eq!(state(), State::NotInstalled);

    let with = |fake| {
        let server = serve(&bus, fake);
        let state = state();
        drop(server);
        state
    };
    assert_eq!(with(fake(2, "ab")), State::Working { version: version() });
    assert_eq!(with(fake(3, "ab")), State::Working { version: version() });
    assert_eq!(with(fake(1, "ab")), State::Older { version: version() });
    let other = State::OtherProfile { version: version() };
    assert_eq!(with(fake(2, "cd")), other);
    assert_eq!(with(fake(2, "")), other);
    // Gone again.
    assert_eq!(state(), State::NotInstalled);

    // Somebody else has the name: no `Fans1`, or not the app's.
    let other = zbus::block_on(bus.builder().name(NAME).build()).unwrap();
    assert!(!reason(state()).error.is_empty());
    drop(other);
    let wrong = serve(&bus, Wrong { api_version: "1" });
    assert_eq!(reason(state()).error, "not the properties of Fans1");
    drop(wrong);
}

/// A Flatpak without the permission: the proxy hides the name, so the
/// error is the one of a helper that is not installed. An answer counts
/// whatever the permission says.
#[test]
fn no_permission() {
    let Some(bus) = Private::session("no_permission") else {
        return;
    };
    let state = |address: &str| {
        let setup = Setup {
            permitted: false,
            ..setup()
        };
        ask_with(address, setup)
    };
    assert_eq!(state(bus.address()), State::NoPermission);
    assert_eq!(state("unix:path=/nonexistent/bus"), State::NoPermission);
    let _server = serve(&bus, fake(2, "ab"));
    assert_eq!(state(bus.address()), State::Working { version: version() });
}

/// A helper that only reads, as step 7 of the plan has it, is older than
/// this app, which needs nothing that the helper of this tree does not have.
#[test]
fn older_than_the_app_needs() {
    let Some(bus) = Private::session("older_than_the_app_needs") else {
        return;
    };
    let state = |needed, api_version| {
        let server = serve(&bus, fake(api_version, "ab"));
        let state = ask_with(bus.address(), Setup { needed, ..setup() });
        drop(server);
        state
    };
    let (reading, manual) = (1, 2);
    let older = State::Older { version: version() };
    let working = State::Working { version: version() };
    assert_eq!(state(manual, reading), older);
    assert_eq!(state(manual, manual), working);
    assert_eq!(state(reading, manual), working);
    assert_eq!(state(API_VERSION + 1, API_VERSION), older);
    assert_eq!(state(NEEDED, API_VERSION), working);
    assert_eq!(state(NEEDED, NEEDED - 1), older);
}

/// What the helper says of the channels; unknown fields do no harm. An
/// older helper is not asked.
#[test]
fn channels() {
    let Some(bus) = Private::session("channels") else {
        return;
    };
    let control = |fake| {
        let server = serve(&bus, fake);
        let (client, received) = client(bus.address(), setup());
        client.ask();
        let (_, control) = answered(&received);
        drop(server);
        control
    };
    let there = control(fake(2, "ab")).unwrap();
    assert_eq!(there.board, "ms-7e61");
    assert_eq!(there.read_only("ms-7e61", "sys1"), None);
    let untested = Some(ReadOnly::Untested);
    assert_eq!(there.read_only("ms-7e61", "cpu1"), untested);
    assert_eq!(there.min_duty("cpu1"), 76);
    let state = there.state("sys1").unwrap();
    assert_eq!((state.mode, state.target), (Some(Mode::Manual), Some(120)));
    assert_eq!(there.emergency, None);
    // Another profile: what the helper says counts.
    assert!(control(fake(2, "cd")).is_some());
    assert_eq!(control(fake(1, "ab")), None);
}

/// The system bus without the policy file of the helper lets nobody
/// call it: the helper is there and cannot be reached, for the reason
/// the bus gives.
#[test]
fn no_policy_of_the_bus() {
    let owner = "<policy context=\"default\"><allow own=\"*\"/></policy>";
    let policy = format!("<busconfig>{owner}</busconfig>");
    let Some(bus) = Private::system("no_policy_of_the_bus", &policy) else {
        return;
    };
    let _server = serve(&bus, fake(2, "ab"));
    let reason = reason(ask(bus.address()));
    assert_eq!(reason.error, "org.freedesktop.DBus.Error.AccessDenied");
    assert!(!reason.message.is_empty());
}

/// An error with a name of its own, e.g. of systemd when the start of
/// the helper fails, is kept with its message.
#[test]
fn error_of_a_service() {
    let call = Message::method_call(PATH, "GetAll");
    let error = zbus::Error::MethodError(
        "org.freedesktop.systemd1.LoadFailed".try_into().unwrap(),
        Some("why".into()),
        call.build(&()).unwrap(),
    );
    let reason = Reason {
        error: "org.freedesktop.systemd1.LoadFailed".into(),
        message: "why".into(),
    };
    assert_eq!(failure(&error), Failure::NoResponse(reason));
}

/// A helper that does not answer is not waited for longer than the
/// time it has.
#[test]
fn no_answer_in_time() {
    let Some(bus) = Private::session("no_answer_in_time") else {
        return;
    };
    let slow = Fake {
        delay: Duration::from_secs(4),
        ..fake(2, "ab")
    };
    let _server = serve(&bus, slow);
    let start = Instant::now();
    let setup = Setup {
        timeout: Duration::from_millis(500),
        ..setup()
    };
    let reason = reason(ask_with(bus.address(), setup));
    assert!(!reason.error.is_empty());
    assert!(start.elapsed() < Duration::from_secs(3));
}

/// No bus at all, e.g. in a container.
#[test]
fn no_bus() {
    let reason = reason(ask("unix:path=/nonexistent/bus"));
    assert!(!reason.error.is_empty());
}

/// The app has none of the code that writes to sysfs (B1).
#[test]
fn no_code_that_writes() {
    let writes = baseboard_core::fans::driver::WRITES;
    assert!(
        !writes,
        "built together with the helper; use `meson test` or `cargo test -p baseboard`"
    );
}

/// Questions that come together get one answer, later ones another.
#[test]
fn asks_again() {
    let Some(bus) = Private::session("asks_again") else {
        return;
    };
    let (client, received) = client(bus.address(), setup());
    client.ask();
    assert_eq!(answered(&received).0, State::NotInstalled);
    let _server = serve(&bus, fake(2, "ab"));
    client.ask();
    let working = State::Working { version: version() };
    assert_eq!(answered(&received).0, working);
    let more = received.recv_timeout(Duration::from_millis(200));
    assert!(!matches!(more, Ok(Update::Answer(..))), "{more:?}");
}

/// Each change is one call, which lets a password be asked for; a helper
/// that was about to end is called once more, and no other error is tried
/// again (§3.5.2, D129).
#[test]
fn changes() {
    let Some(bus) = Private::session("changes") else {
        return;
    };
    let key = || "sys1".to_owned();
    let manual = Change::Manual {
        key: key(),
        duty: 120,
    };
    let all = [
        (manual.clone(), "SetManual sys1 120"),
        (Change::Auto { key: key() }, "SetAuto sys1"),
        (Change::AllAuto, "SetAllAuto"),
        (Change::Acknowledge, "AcknowledgeEmergency"),
    ];
    let done = |change: &Change, errors: &[&'static str]| {
        let (tell, asked) = mpsc::channel();
        let fake = Fake {
            asked: tell,
            errors: Mutex::new(errors.to_vec()),
            ..fake(2, "ab")
        };
        let server = serve(&bus, fake);
        let (client, received) = client(bus.address(), setup());
        client.change(change.clone());
        let update = received.recv_timeout(WAIT).unwrap();
        drop(server);
        let Update::Done(of, result) = update else {
            panic!("{update:?}");
        };
        assert_eq!(of, *change);
        (asked.iter().collect::<Vec<_>>(), result)
    };
    for (change, called) in &all {
        let (asked, result) = done(change, &[]);
        assert_eq!(asked, [((*called).to_owned(), true)]);
        assert_eq!(result, Ok(()));
    }
    for (error, refused) in [
        ("NotAuthorized", Refused::NotAuthorized),
        ("DriverRejected", Refused::Rejected),
        ("Timeout", Refused::Rejected),
        ("HardwareError", Refused::Rejected),
        ("NotSupported", Refused::Outdated),
        ("EmergencyActive", Refused::Outdated),
    ] {
        let (asked, result) = done(&manual, &[error]);
        assert_eq!((asked.len(), result), (1, Err(refused)), "{error}");
    }
    let (asked, result) = done(&manual, &["Stopping"]);
    assert_eq!((asked.len(), result), (2, Ok(())));
    let (asked, result) = done(&manual, &["Stopping", "Stopping", "Stopping"]);
    assert_eq!((asked.len(), result), (2, Err(Refused::Outdated)));
    // Nobody is there.
    let (client, received) = client(bus.address(), setup());
    client.change(manual.clone());
    let gone = Update::Done(manual, Err(Refused::Outdated));
    assert_eq!(received.recv_timeout(WAIT).unwrap(), gone);
}

/// A channel that was lost, and one at full speed, with what the app has to
/// know of them.
#[test]
fn states_of_a_channel() {
    let state = |target, changed: &[(&'static str, Variant<'static>)]| {
        let mut fields = sys1(target);
        fields.extend(changed.iter().map(|(k, v)| (*k, v.try_clone().unwrap())));
        let owned = fields.into_iter().map(|(k, v)| {
            let value = OwnedVariant::try_from(v).unwrap();
            (k.to_owned(), value)
        });
        channel_state(owned.collect()).unwrap()
    };
    let lost = [
        ("lost", "external-change".into()),
        ("last-target", 90_u8.into()),
    ];
    let lost = state(None, &lost);
    assert_eq!(lost.lost, Some(Lost::ExternalChange));
    assert_eq!((lost.target, lost.last_target), (None, Some(90)));
    let full_speed = state(Some(120), &[("emergency", true.into())]);
    assert!(full_speed.emergency && full_speed.lost.is_none());
    assert_eq!(full_speed.mode, Some(Mode::Manual));
    let unknown = state(None, &[("mode", "unknown".into())]);
    assert_eq!(unknown.mode, None);
}

/// The signals of the helper, and only of the helper; that its name is gone
/// and back.
#[test]
fn signals() {
    let Some(bus) = Private::session("signals") else {
        return;
    };
    let server = serve(&bus, fake(2, "ab"));
    let (client, received) = client(bus.address(), setup());
    client.ask();
    answered(&received);
    let changed = |from: &Connection, target: u8| {
        let emitter = SignalEmitter::new(from, PATH).unwrap();
        let body = ("sys1", sys1(Some(target)));
        zbus::block_on(emitter.emit(INTERFACE, "ChannelChanged", &body)).unwrap();
    };
    // Somebody else, to everybody and to the listener alone, goes unheard.
    let stranger = zbus::block_on(bus.builder().build()).unwrap();
    changed(&stranger, 1);
    for number in 1..20 {
        let signal = Message::signal(PATH, INTERFACE, "ChannelChanged");
        let destination = format!(":1.{number}");
        let signal = signal.destination(destination.as_str());
        let signal = signal.build(&("sys1", sys1(Some(2)))).unwrap();
        zbus::block_on(stranger.send(&signal)).unwrap();
    }
    changed(&server, 130);
    let next = || received.recv_timeout(WAIT).unwrap();
    let Update::Changed(state) = next() else {
        panic!("no change");
    };
    assert_eq!((state.key.as_str(), state.target), ("sys1", Some(130)));

    let properties = |emergency: bool, reason: Fields| {
        let emitter = SignalEmitter::new(&server, PATH).unwrap();
        let changed: HashMap<&str, Variant<'_>> = HashMap::from([
            ("Emergency", emergency.into()),
            ("EmergencyReason", reason.into()),
        ]);
        let none: [&str; 0] = [];
        let body = (INTERFACE, changed, &none[..]);
        zbus::block_on(emitter.emit(PROPERTIES, "PropertiesChanged", &body)).unwrap();
    };
    properties(true, locked());
    let cause = Cause {
        sensor: "cpu".into(),
        threshold: 95.0,
        clear_below: 85.0,
    };
    let emergency = Emergency {
        cause: Some(cause),
        unreadable: vec!["vrm".into()],
    };
    assert_eq!(next(), Update::Emergency(Some(emergency)));
    // The helper does not know why.
    properties(true, Fields::from([("unreadable", vec!["cpu"].into())]));
    let emergency = Emergency {
        cause: None,
        unreadable: vec!["cpu".into()],
    };
    assert_eq!(next(), Update::Emergency(Some(emergency)));
    properties(false, Fields::new());
    assert_eq!(next(), Update::Emergency(None));

    drop(server);
    assert_eq!(next(), Update::NameLost);
    let server = serve(&bus, fake(2, "ab"));
    assert_eq!(next(), Update::NameBack);
    // Another process now, and its signals count.
    changed(&server, 140);
    let Update::Changed(state) = next() else {
        panic!("no change");
    };
    assert_eq!(state.target, Some(140));
}

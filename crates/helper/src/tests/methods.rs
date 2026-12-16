// SPDX-License-Identifier: GPL-3.0-or-later

//! The methods that change something, over the bus and with polkit, on the
//! fake sysfs tree (docs/PROJEKT.md §3.5.2, §3.5.3).

use std::collections::HashMap;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use baseboard_core::helper::{INTERFACE, NAME, PATH};
use zbus::message::Flags;
use zbus::{Connection, Message, MessageStream, OwnedVariant};

use super::polkit::{Mock, NO, Polkit, Question, YES};
use super::{
    Fields, Folder, Helper, PROPERTIES, Tree, V1, by_key, changed, connect, control_in, hwmon,
    owner_and_news, replace, shown, snapshot,
};
use crate::calls::Calls;
use crate::logind::next;
use crate::service;

const SOON: Duration = Duration::from_secs(5);
const CONTROL: &str = "me.bojanowski.Baseboard.fans.control";
const RESTORE: &str = "me.bojanowski.Baseboard.fans.restore-auto";

/// The helper with its news, on a tree where a channel can be taken.
struct Bench {
    helper: Helper,
    tree: Tree,
    run: Folder,
    signals: Receiver<(String, Message)>,
}

impl Bench {
    /// `None` when the test is skipped.
    fn start(test: &str) -> Option<Self> {
        let tree = Tree::new(V1, &[]);
        let run = Folder::new(test);
        Self::on(test, tree, run)
    }

    fn on(test: &str, tree: Tree, run: Folder) -> Option<Self> {
        let calls = Calls::default();
        let (hardware, news) = owner_and_news(control_in(&tree, &run), &calls);
        let helper = Helper::with(test, hardware, calls)?;
        let announce = service::announce(helper.server.clone(), news);
        zruntime::spawn(announce).detach();
        let (tell, signals) = mpsc::channel();
        let listener = connect(&helper.bus);
        let rule = format!("type='signal',sender='{NAME}',path='{PATH}'");
        let messages = MessageStream::for_match_rule(rule.as_str(), &listener, None);
        let mut messages = zbus::block_on(messages).unwrap();
        std::thread::spawn(move || {
            while let Some(Ok(message)) = zbus::block_on(next(&mut messages)) {
                let member = message.header().member().unwrap().to_string();
                if tell.send((member, message)).is_err() {
                    break;
                }
            }
        });
        Some(Self {
            helper,
            tree,
            run,
            signals,
        })
    }

    /// The next signal: its name and what it says, as text.
    fn signal(&self) -> String {
        let (member, message) = self.signals.recv_timeout(SOON).unwrap();
        let body = message.body();
        match member.as_str() {
            "ChannelChanged" => {
                let (key, state): (String, Fields) = body.deserialize().unwrap();
                let state = shown(&state);
                assert_eq!(state["key"], format!("s {key}"));
                let target = state.get("target").map_or("", String::as_str);
                format!("{key}: {} {} {target}", state["mode"], state["controlled"])
            }
            "ControlLost" => {
                let (key, reason): (String, String) = body.deserialize().unwrap();
                format!("{key} lost: {reason}")
            }
            "EmergencyEntered" => {
                let (sensor, value, threshold): (String, f64, f64) = body.deserialize().unwrap();
                format!("emergency: {sensor} {value} {threshold}")
            }
            "EmergencyCleared" => "cleared".to_owned(),
            "PropertiesChanged" => {
                assert_eq!(message.header().interface().unwrap().as_str(), PROPERTIES);
                type Changes = (String, HashMap<String, OwnedVariant>, Vec<String>);
                let (interface, changed, left): Changes = body.deserialize().unwrap();
                assert_eq!(interface, INTERFACE);
                assert!(left.is_empty());
                let mut names: Vec<String> = changed.into_keys().collect();
                names.sort_unstable();
                format!("properties: {}", names.join(", "))
            }
            other => panic!("{other}"),
        }
    }

    fn no_signal(&self) {
        let none = self.signals.recv_timeout(Duration::from_millis(300));
        assert!(matches!(none, Err(RecvTimeoutError::Timeout)), "{none:?}");
    }

    fn file(&self, name: &str) -> String {
        std::fs::read_to_string(hwmon(&self.tree).join(name)).unwrap()
    }

    /// Nothing of the run folder is there.
    fn no_files(&self) {
        assert_eq!(std::fs::read_dir(&self.run.0).unwrap().count(), 0);
    }
}

/// Calls as the app does: somebody may be asked for a password.
pub fn call<T>(client: &Connection, method: &str, argument: &T) -> zbus::Result<Message>
where
    T: serde::Serialize + zbus::zvariant::DynamicType,
{
    let message = Message::method_call(PATH, method)
        .destination(NAME)
        .interface(INTERFACE)
        .with_flags(Flags::ALLOW_INTERACTIVE_AUTH)
        .build(argument)?;
    let serial = message.primary_header().serial_num();
    let mut replies = MessageStream::from(client);
    zbus::block_on(client.send(&message))?;
    loop {
        let reply = zbus::block_on(next(&mut replies)).unwrap()?;
        if reply.header().reply_serial() == Some(serial) {
            return match reply.message_type() {
                zbus::message::Type::Error => Err(reply.into()),
                _ => Ok(reply),
            };
        }
    }
}

pub fn set_sys1(client: &Connection, duty: u8) -> zbus::Result<Message> {
    call(client, "SetManual", &("sys1", duty))
}

/// The name of the error without its prefix.
fn error(result: zbus::Result<Message>) -> String {
    match result {
        Err(zbus::Error::MethodError(name, ..)) => {
            let name = name.to_string();
            let short = name.strip_prefix("me.bojanowski.Baseboard.Error.");
            short.unwrap_or(&name).to_owned()
        }
        other => panic!("no error of the helper: {other:?}"),
    }
}

fn target(result: zbus::Result<Message>) -> u8 {
    result.unwrap().body().deserialize().unwrap()
}

fn in_a_thread<T: Send + 'static>(
    bench: &Bench,
    call: impl FnOnce(&Connection) -> T + Send + 'static,
) -> JoinHandle<T> {
    let client = connect(&bench.helper.bus);
    std::thread::spawn(move || call(&client))
}

/// With the polkit of python-dbusmock: manual mode, and back.
#[test]
fn manual_mode_and_back() {
    let Some(bench) = Bench::start("manual_mode_and_back") else {
        return;
    };
    let Some(_mock) = Mock::start(&bench.helper.bus, "manual_mode_and_back") else {
        return;
    };
    let client = &bench.helper.client;
    // It refuses everything at first.
    assert_eq!(error(set_sys1(client, 120)), "NotAuthorized");
    Mock::call(client, "SetAllowed", &[CONTROL, RESTORE].as_slice());
    assert_eq!(target(set_sys1(client, 120)), 120);
    assert_eq!(bench.file("pwm16_enable"), "1\n");
    assert_eq!(bench.file("pwm16"), "120\n");
    assert_eq!(bench.signal(), "sys1: s manual b true y 120");
    let states = bench.helper.state();
    let sys1 = by_key(&states, "sys1");
    assert_eq!(sys1["controlled"], "b true");
    assert_eq!(sys1["target"], "y 120");
    assert_eq!(sys1["emergency"], "b false");
    assert!(!sys1.contains_key("last-target"));
    let claimed = std::fs::read_to_string(bench.run.0.join("claimed")).unwrap();
    assert!(claimed.contains("\"sys1\""), "{claimed}");

    call(client, "SetAuto", &"sys1").unwrap();
    assert_eq!(bench.file("pwm16_enable"), "2\n");
    assert_eq!(bench.signal(), "sys1: s auto b false ");
    set_sys1(client, 90).unwrap();
    bench.signal();
    call(client, "SetAllAuto", &()).unwrap();
    assert_eq!(bench.signal(), "sys1: s auto b false ");
    assert_eq!(bench.file("pwm16_enable"), "2\n");
    // No emergency: that is fine.
    call(client, "AcknowledgeEmergency", &()).unwrap();
    bench.no_signal();
    bench.no_files();
}

/// polkit is asked for the caller by its unique name, for the action of the
/// method, and may ask for a password only when the caller lets it.
#[test]
fn what_polkit_is_asked() {
    let Some(bench) = Bench::start("what_polkit_is_asked") else {
        return;
    };
    let polkit = Polkit::start(&bench.helper.bus);
    type Ask = fn(&Connection) -> zbus::Result<Message>;
    let methods: [(Ask, &str); 4] = [
        (|c| set_sys1(c, 120), CONTROL),
        (|c| call(c, "SetAuto", &"sys1"), RESTORE),
        (|c| call(c, "SetAllAuto", &()), RESTORE),
        (|c| call(c, "AcknowledgeEmergency", &()), CONTROL),
    ];
    for (ask, action) in methods {
        for answer in [NO, (false, true), YES] {
            let client = connect(&bench.helper.bus);
            let who = client.unique_name().unwrap().to_string();
            let asking = std::thread::spawn(move || ask(&client));
            let question = Question {
                who,
                action: action.to_owned(),
                interactive: true,
            };
            assert_eq!(polkit.question(), question);
            polkit.answer(answer);
            let result = asking.join().unwrap();
            if answer == YES {
                result.unwrap();
            } else {
                assert_eq!(error(result), "NotAuthorized");
            }
        }
    }
    // Without the flag of the call.
    let quiet = in_a_thread(&bench, |client| {
        zbus::block_on(client.call_method(Some(NAME), PATH, Some(INTERFACE), "SetAuto", &"sys1"))
    });
    assert!(!polkit.question().interactive);
    polkit.answer((false, true));
    assert_eq!(error(quiet.join().unwrap()), "NotAuthorized");
}

/// Without polkit nothing is changed (D99): no file, no signal.
#[test]
fn without_polkit() {
    let Some(bench) = Bench::start("without_polkit") else {
        return;
    };
    let before = snapshot(&bench.tree.root);
    let client = &bench.helper.client;
    assert_eq!(error(set_sys1(client, 120)), "NotAuthorized");
    assert_eq!(error(call(client, "SetAuto", &"sys1")), "NotAuthorized");
    assert_eq!(error(call(client, "SetAllAuto", &())), "NotAuthorized");
    assert!(changed(&bench.tree, &before).is_empty());
    bench.no_signal();
    bench.no_files();
}

/// What would be refused anyway is refused without a password.
#[test]
fn refused_before_polkit() {
    let Some(bench) = Bench::start("refused_before_polkit") else {
        return;
    };
    let polkit = Polkit::start(&bench.helper.bus);
    let before = snapshot(&bench.tree.root);
    let client = &bench.helper.client;
    for (key, duty, refusal) in [
        ("sys9", 100, "UnknownChannel"),
        ("../sys1", 100, "UnknownChannel"),
        ("pump1", 0, "InvalidArgument"),
        ("pump1", 255, "NotSupported"),
        ("cpu1", 255, "NotSupported"),
        ("ezconn", 255, "NotSupported"),
    ] {
        let result = call(client, "SetManual", &(key, duty as u8));
        assert_eq!(error(result), refusal, "{key}");
    }
    for (key, refusal) in [("sys9", "UnknownChannel"), ("cpu1", "NotSupported")] {
        assert_eq!(error(call(client, "SetAuto", &key)), refusal, "{key}");
    }
    assert!(polkit.asked.try_recv().is_err());
    assert!(changed(&bench.tree, &before).is_empty());
    bench.no_files();
}

/// While somebody types the password other calls are answered, and what has
/// changed meanwhile counts afterwards.
#[test]
fn checked_again_after_the_password() {
    let Some(bench) = Bench::start("checked_again_after_the_password") else {
        return;
    };
    let polkit = Polkit::start(&bench.helper.bus);
    let typing = in_a_thread(&bench, |client| set_sys1(client, 120));
    polkit.question();
    assert_eq!(bench.helper.state().len(), 7);
    assert_eq!(bench.helper.channels().len(), 7);
    // The device goes away.
    replace(&hwmon(&bench.tree).join("name"), "other\n");
    polkit.answer(YES);
    assert_eq!(error(typing.join().unwrap()), "NotSupported");
    assert_eq!(bench.file("pwm16_enable"), "2\n");
    bench.no_files();
    // Nothing is done for a password that comes after the decision to end.
    replace(&hwmon(&bench.tree).join("name"), "nct6687\n");
    let typing = in_a_thread(&bench, |client| set_sys1(client, 120));
    polkit.question();
    bench.helper.calls.end();
    let late = call(&bench.helper.client, "SetAuto", &"sys1");
    assert_eq!(error(late), "Stopping");
    polkit.answer(YES);
    // That call began before it, so it is still done.
    assert_eq!(target(typing.join().unwrap()), 120);
}

/// Another program's change reaches everybody as a signal, first what the
/// channel is now, then that it is lost; also the one a call sees.
#[test]
fn signals() {
    let Some(bench) = Bench::start("signals") else {
        return;
    };
    let polkit = Polkit::start(&bench.helper.bus);
    let set = |duty: u8| {
        let calling = in_a_thread(&bench, move |c| set_sys1(c, duty));
        polkit.question();
        polkit.answer(YES);
        assert_eq!(target(calling.join().unwrap()), duty);
        assert_eq!(bench.signal(), format!("sys1: s manual b true y {duty}"));
    };
    set(120);
    replace(&hwmon(&bench.tree).join("pwm16_enable"), "2\n");
    assert_eq!(bench.signal(), "sys1: s auto b false ");
    assert_eq!(bench.signal(), "sys1 lost: external-change");
    let states = bench.helper.state();
    let sys1 = by_key(&states, "sys1");
    assert_eq!(sys1["lost"], "s external-change");
    assert_eq!(sys1["last-target"], "y 120");

    // Too hot: above 125 °C at the third reading, also of the processor,
    // which waits a minute at its threshold (D148).
    set(130);
    replace(&hwmon(&bench.tree).join("temp1_input"), "126000\n");
    assert_eq!(bench.signal(), "emergency: cpu 126 95");
    assert_eq!(bench.signal(), "properties: Emergency, EmergencyReason");
    assert_eq!(bench.signal(), "sys1: s manual b true y 255");
    let properties = bench.helper.properties();
    assert_eq!(shown(&properties)["Emergency"], "b true");
    let reason = properties["EmergencyReason"].try_clone().unwrap();
    let reason: HashMap<String, OwnedVariant> = reason.try_into().unwrap();
    let mut names: Vec<&str> = reason.keys().map(String::as_str).collect();
    names.sort_unstable();
    assert_eq!(
        names,
        ["clear-below", "sensor", "threshold", "unreadable", "value"]
    );
    assert_eq!(f64::try_from(&reason["clear-below"]).unwrap(), 85.0);
    assert_eq!(f64::try_from(&reason["value"]).unwrap(), 126.0);
    assert_eq!(bench.file("pwm16"), "255\n");
    let client = &bench.helper.client;
    for result in [
        set_sys1(client, 120),
        call(client, "SetAuto", &"sys1"),
        call(client, "SetAllAuto", &()),
        call(client, "AcknowledgeEmergency", &()),
    ] {
        assert_eq!(error(result), "EmergencyActive");
    }
    replace(&hwmon(&bench.tree).join("temp1_input"), "60000\n");
    let clearing = in_a_thread(&bench, |c| call(c, "AcknowledgeEmergency", &()));
    assert_eq!(polkit.question().action, CONTROL);
    polkit.answer(YES);
    clearing.join().unwrap().unwrap();
    assert_eq!(bench.signal(), "sys1: s auto b false ");
    assert_eq!(bench.signal(), "cleared");
    assert_eq!(bench.signal(), "properties: Emergency, EmergencyReason");
    assert_eq!(bench.file("pwm16_enable"), "2\n");
    bench.no_files();
}

/// The level of the driver is told while the supervision runs.
#[test]
fn driver_level_is_told() {
    let Some(bench) = Bench::start("driver_level_is_told") else {
        return;
    };
    let polkit = Polkit::start(&bench.helper.bus);
    let calling = in_a_thread(&bench, |c| set_sys1(c, 120));
    polkit.question();
    polkit.answer(YES);
    calling.join().unwrap().unwrap();
    bench.signal();
    replace(&hwmon(&bench.tree).join("name"), "other\n");
    assert_eq!(bench.signal(), "properties: DriverLevel");
    bench.no_signal();
}

/// Errors of the driver have their own names.
#[test]
fn errors_of_the_driver() {
    let Some(bench) = Bench::start("errors_of_the_driver") else {
        return;
    };
    let Some(_mock) = Mock::start(&bench.helper.bus, "errors_of_the_driver") else {
        return;
    };
    let client = &bench.helper.client;
    Mock::call(client, "AllowUnknown", &true);
    // Its writing fails with EIO at the beginning.
    let duty = hwmon(&bench.tree).join("pwm16");
    std::fs::remove_file(&duty).unwrap();
    std::os::unix::fs::symlink("/proc/self/mem", &duty).unwrap();
    // Reading it fails too, so the channel is not taken.
    assert_eq!(error(set_sys1(client, 120)), "HardwareError");
    assert_eq!(bench.file("pwm16_enable"), "2\n");
    bench.no_files();
    bench.no_signal();
}

/// Any key and any duty cycle: the answer is one of §3.5.3, and of the tree
/// only what belongs to sys1 is ever changed.
#[test]
fn any_argument() {
    let Some(bench) = Bench::start("any_argument") else {
        return;
    };
    let Some(_mock) = Mock::start(&bench.helper.bus, "any_argument") else {
        return;
    };
    let client = &bench.helper.client;
    Mock::call(client, "AllowUnknown", &true);
    let before = snapshot(&bench.tree.root);
    let keys = "sys1|sys2|cpu1|pump1|ezconn||pwm16|SYS1|../../pwm1|/sys/class|ąę|sys1 |*";
    let keys: Vec<&str> = keys.split('|').collect();
    let mut seed = 11_u32;
    let start = Instant::now();
    for _ in 0..400 {
        seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12345) >> 1;
        let key = keys[seed as usize % keys.len()];
        let duty = (seed / 4096 % 256) as u8;
        let result = match seed / 64 % 4 {
            0 | 1 => call(client, "SetManual", &(key, duty)),
            2 => call(client, "SetAuto", &key),
            _ => call(client, "SetAllAuto", &()),
        };
        if result.is_err() {
            let error = error(result);
            let known = ["UnknownChannel", "InvalidArgument", "NotSupported"];
            assert!(known.contains(&error.as_str()), "{key:?} {duty}: {error}");
        }
        if start.elapsed() > Duration::from_secs(20) {
            break;
        }
    }
    call(client, "SetAllAuto", &()).unwrap();
    for name in changed(&bench.tree, &before) {
        let channel = name.trim_end_matches("_enable");
        assert!(["pwm15", "pwm16"].contains(&channel), "{name}");
    }
    assert_eq!(bench.file("pwm1_enable"), "2\n");
    bench.no_files();
}

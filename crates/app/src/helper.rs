// SPDX-License-Identifier: GPL-3.0-or-later

//! The system helper on the bus (docs/PROJEKT.md §3.5): what it is and what
//! it says of the channels, asked in a worker thread; its signals; and the
//! methods that change something, each in a thread of its own, because it
//! may wait for a password. The app calls those only after a click (§3.5.4).

use std::collections::HashMap;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::Duration;

use baseboard_core::fans::driver::Mode;
use baseboard_core::helper::control::{
    Cause, Channel, ChannelState, Control, Emergency, Lost, ReadOnly,
};
use baseboard_core::helper::{Failure, INTERFACE, NAME, PATH, Properties, State};
use gtk::glib;
use zbus::connection::{Builder, Connection};
use zbus::export::futures_core::Stream;
use zbus::export::serde::Serialize;
use zbus::message::Flags;
use zbus::zvariant::DynamicType;
use zbus::{DBusError, Message, MessageStream, OwnedVariant};

/// How long the helper has to answer what only reads (§3.5.2).
const TIMEOUT: Duration = Duration::from_secs(5);
/// The `ApiVersion` with everything this app calls: manual mode (§3.5.3).
const NEEDED: u32 = 2;
const PROPERTIES: &str = "org.freedesktop.DBus.Properties";
const BUS: &str = "org.freedesktop.DBus";
const ERRORS: &str = "me.bojanowski.Baseboard.Error.";

/// What the worker has found out.
#[derive(Debug, Clone, PartialEq)]
pub enum Update {
    /// What the helper is, and the channels when it can be used.
    Answer(State, Option<Control>),
    /// `ChannelChanged`.
    Changed(ChannelState),
    /// The emergency began, ended, or says something else.
    Emergency(Option<Emergency>),
    /// Nobody has the name of the helper any more.
    NameLost,
    /// Somebody has it again.
    NameBack,
    /// What became of a change.
    Done(Change, Result<(), Refused>),
}

/// What the user wants changed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Change {
    Manual { key: String, duty: u8 },
    Auto { key: String },
    AllAuto,
    Acknowledge,
}

/// Why it was not (§3.5.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refused {
    /// No password, a wrong one, or no right (A4.4).
    NotAuthorized,
    /// The controller or the driver did not take it (A3.8).
    Rejected,
    /// What the app knew of the helper is not so any more.
    Outdated,
}

impl Refused {
    fn from_error(error: &zbus::Error) -> Self {
        let name = match error {
            zbus::Error::MethodError(name, ..) => name.as_str(),
            _ => "",
        };
        match name.strip_prefix(ERRORS) {
            Some("NotAuthorized") => Self::NotAuthorized,
            Some("DriverRejected" | "Timeout" | "HardwareError" | "InvalidArgument") => {
                Self::Rejected
            }
            _ => Self::Outdated,
        }
    }
}

type Deliver = Arc<dyn Fn(Update) + Send + Sync>;
type Bus = Arc<dyn Fn() -> Builder<'static> + Send + Sync>;

/// The worker thread; it ends when this is dropped.
pub struct Client {
    questions: mpsc::Sender<()>,
    bus: Bus,
    deliver: Deliver,
}

/// What the worker needs to know.
struct Setup {
    timeout: Duration,
    /// False in a Flatpak that may not call the helper.
    permitted: bool,
    needed: u32,
    /// The SHA-256 of the app's own profile file, empty without a profile.
    digest: String,
}

impl Client {
    /// `permitted` is false in a Flatpak that may not call the helper;
    /// `digest` is the SHA-256 of the app's own profile file, empty without
    /// a profile. `deliver` gets each update, in some thread.
    pub fn start(
        permitted: bool,
        digest: String,
        deliver: impl Fn(Update) + Send + Sync + 'static,
    ) -> Self {
        let setup = Setup {
            timeout: TIMEOUT,
            permitted,
            needed: NEEDED,
            digest,
        };
        Self::start_on(Arc::new(Builder::system), setup, Arc::new(deliver))
    }

    fn start_on(bus: Bus, setup: Setup, deliver: Deliver) -> Self {
        let (questions, received) = mpsc::channel();
        let (its_bus, its_deliver) = (bus.clone(), deliver.clone());
        spawn("baseboard-helper", move || {
            let mut listening = None;
            while received.recv().is_ok() {
                // One answer for the questions that came together.
                while received.try_recv().is_ok() {}
                // Before the question, so that no change is missed.
                if listening.as_ref().is_none_or(Listening::ended) {
                    listening = Listening::start(&its_bus, &its_deliver);
                }
                its_deliver(answer(&its_bus, &setup));
            }
        });
        Self {
            questions,
            bus,
            deliver,
        }
    }

    /// Asks now; the answer comes to `deliver`.
    pub fn ask(&self) {
        // A worker that is gone has nothing to do.
        let _ = self.questions.send(());
    }

    /// Has the helper change something, for as long as it takes to type a
    /// password.
    pub fn change(&self, change: Change) {
        let (bus, deliver) = (self.bus.clone(), self.deliver.clone());
        spawn("baseboard-change", move || {
            let result = change_now(&bus, &change);
            if let Err(error) = &result {
                glib::g_debug!("baseboard", "system helper: {change:?}: {error}");
            }
            let result = result.map_err(|error| Refused::from_error(&error));
            deliver(Update::Done(change, result));
        });
    }
}

fn spawn(name: &str, work: impl FnOnce() + Send + 'static) {
    let spawned = std::thread::Builder::new().name(name.into()).spawn(work);
    if let Err(e) = spawned {
        eprintln!("baseboard: cannot start the thread {name}: {e}");
    }
}

/// What the helper is, and what it says of the channels. The connection is
/// for these calls alone.
fn answer(bus: &Bus, setup: &Setup) -> Update {
    let connection = zbus::block_on(bus().method_timeout(setup.timeout).build());
    let asked = connection
        .map_err(|error| failure(&error))
        .and_then(|connection| Ok((properties(&connection)?, connection)));
    let (answer, connection) = match asked {
        Ok((properties, connection)) => (Ok(properties), Some(connection)),
        Err(failure) => (Err(failure), None),
    };
    let state = State::of(answer, setup.permitted, setup.needed, &setup.digest);
    let usable = matches!(state, State::Working { .. } | State::OtherProfile { .. });
    let control = connection
        .filter(|_| usable)
        .and_then(|connection| control(&connection));
    glib::g_debug!("baseboard", "system helper: {state:?}");
    Update::Answer(state, control)
}

type All = HashMap<String, OwnedVariant>;

/// A call that only reads.
fn read<T>(connection: &Connection, interface: &str, method: &str, argument: &T) -> Reply
where
    T: Serialize + DynamicType,
{
    zbus::block_on(connection.call_method(Some(NAME), PATH, Some(interface), method, argument))
}

type Reply = zbus::Result<Message>;

fn all(connection: &Connection) -> Reply {
    read(connection, PROPERTIES, "GetAll", &INTERFACE)
}

/// The properties of the helper.
fn properties(connection: &Connection) -> Result<Properties, Failure> {
    let reply = all(connection).map_err(|error| failure(&error))?;
    known(&reply).ok_or_else(|| Failure::from_error("not the properties of Fans1", ""))
}

/// `None` when something is missing: not the helper this app knows.
fn control(connection: &Connection) -> Option<Control> {
    let mut properties: All = all(connection).ok()?.body().deserialize().ok()?;
    let channels = read(connection, INTERFACE, "GetChannels", &()).ok()?;
    let channels: Vec<All> = channels.body().deserialize().ok()?;
    let states = read(connection, INTERFACE, "GetState", &()).ok()?;
    let states: Vec<All> = states.body().deserialize().ok()?;
    let locked: bool = properties.remove("Emergency")?.try_into().ok()?;
    let reason: All = properties.remove("EmergencyReason")?.try_into().ok()?;
    Some(Control {
        board: properties.remove("BoardId")?.try_into().ok()?,
        channels: channels.into_iter().filter_map(channel).collect(),
        states: states.into_iter().filter_map(channel_state).collect(),
        emergency: locked.then(|| emergency(reason)),
    })
}

fn text(fields: &mut All, name: &str) -> Option<String> {
    fields.remove(name)?.try_into().ok()
}

fn flag(fields: &mut All, name: &str) -> bool {
    let value = fields.remove(name).and_then(|value| value.try_into().ok());
    value.unwrap_or(false)
}

fn byte(fields: &mut All, name: &str) -> Option<u8> {
    fields.remove(name)?.try_into().ok()
}

fn number(fields: &mut All, name: &str) -> Option<f64> {
    fields.remove(name)?.try_into().ok()
}

fn channel(mut fields: All) -> Option<Channel> {
    Some(Channel {
        key: text(&mut fields, "key")?,
        controllable: flag(&mut fields, "controllable"),
        read_only: ReadOnly::from_name(&text(&mut fields, "read-only")?),
        min_duty: byte(&mut fields, "min-duty")?,
    })
}

fn channel_state(mut fields: All) -> Option<ChannelState> {
    let mode = match text(&mut fields, "mode").as_deref() {
        Some("auto") => Some(Mode::Auto),
        Some("manual") => Some(Mode::Manual),
        _ => None,
    };
    Some(ChannelState {
        key: text(&mut fields, "key")?,
        mode,
        target: byte(&mut fields, "target"),
        emergency: flag(&mut fields, "emergency"),
        lost: Lost::from_name(&text(&mut fields, "lost").unwrap_or_default()),
        last_target: byte(&mut fields, "last-target"),
    })
}

fn emergency(mut fields: All) -> Emergency {
    let unreadable = fields.remove("unreadable").and_then(|v| v.try_into().ok());
    let cause = text(&mut fields, "sensor").and_then(|sensor| {
        Some(Cause {
            sensor,
            threshold: number(&mut fields, "threshold")?,
            clear_below: number(&mut fields, "clear-below")?,
        })
    });
    Emergency {
        cause,
        unreadable: unreadable.unwrap_or_default(),
    }
}

/// A change, as a call for which somebody may be asked for a password. A
/// helper that was about to end is called once more (D129).
fn change_now(bus: &Bus, change: &Change) -> zbus::Result<()> {
    let connection = zbus::block_on(bus().build())?;
    let call = |connection: &Connection| match change {
        Change::Manual { key, duty } => call(connection, "SetManual", &(key.as_str(), *duty)),
        Change::Auto { key } => call(connection, "SetAuto", &key.as_str()),
        Change::AllAuto => call(connection, "SetAllAuto", &()),
        Change::Acknowledge => call(connection, "AcknowledgeEmergency", &()),
    };
    match call(&connection) {
        Err(zbus::Error::MethodError(name, ..))
            if name.as_str().strip_prefix(ERRORS) == Some("Stopping") =>
        {
            call(&connection)
        }
        result => result,
    }
}

fn call<T>(connection: &Connection, method: &str, argument: &T) -> zbus::Result<()>
where
    T: Serialize + DynamicType,
{
    let message = Message::method_call(PATH, method)
        .destination(NAME)
        .interface(INTERFACE)
        .with_flags(Flags::ALLOW_INTERACTIVE_AUTH)
        .build(argument)?;
    let serial = message.primary_header().serial_num();
    let mut replies = MessageStream::from(connection);
    zbus::block_on(connection.send(&message))?;
    while let Some(reply) = next(&mut replies) {
        let reply = reply?;
        if reply.header().reply_serial() == Some(serial) {
            return match reply.message_type() {
                zbus::message::Type::Error => Err(reply.into()),
                _ => Ok(()),
            };
        }
    }
    Err(zbus::Error::Failure("the bus is gone".into()))
}

fn next(messages: &mut MessageStream) -> Option<zbus::Result<Message>> {
    let next = std::future::poll_fn(|context| Pin::new(&mut *messages).poll_next(context));
    zbus::block_on(next)
}

/// The thread that hears the signals of the helper, in their order; they
/// start nobody.
struct Listening(Arc<AtomicBool>);

impl Listening {
    fn start(bus: &Bus, deliver: &Deliver) -> Option<Self> {
        let rules = [
            format!("type='signal',sender='{NAME}',path='{PATH}'"),
            format!(
                "type='signal',sender='{BUS}',interface='{BUS}',member='NameOwnerChanged',\
                 arg0='{NAME}'"
            ),
        ];
        let connection = zbus::block_on(bus().build()).ok()?;
        let mut messages = MessageStream::from(&connection);
        for rule in &rules {
            ask_bus(&connection, "AddMatch", rule).ok()?;
        }
        let owner = ask_bus(&connection, "GetNameOwner", NAME);
        let mut owner: String = owner
            .and_then(|reply| reply.body().deserialize())
            .unwrap_or_default();
        let ended = Arc::new(AtomicBool::new(false));
        let (deliver, its_ended) = (deliver.clone(), ended.clone());
        spawn("baseboard-signals", move || {
            while let Some(Ok(message)) = next(&mut messages) {
                if message.message_type() == zbus::message::Type::Signal {
                    hear(&message, &mut owner, &deliver);
                }
            }
            drop(connection);
            its_ended.store(true, Ordering::Relaxed);
        });
        Some(Self(ended))
    }

    /// The bus was gone meanwhile.
    fn ended(&self) -> bool {
        self.0.load(Ordering::Relaxed)
    }
}

fn ask_bus(connection: &Connection, method: &str, argument: &str) -> Reply {
    let path = "/org/freedesktop/DBus";
    zbus::block_on(connection.call_method(Some(BUS), path, Some(BUS), method, &argument))
}

/// Passes on a signal of the helper, or that its name has another owner.
/// Anybody can send the app a signal; only the helper's counts.
fn hear(signal: &Message, owner: &mut String, deliver: &Deliver) {
    let header = signal.header();
    let member = header.member().map_or("", |member| member.as_str());
    let sender = header.sender().map_or("", |sender| sender.as_str());
    let body = signal.body();
    if sender == BUS {
        // The names of the app's own connection are no news.
        let changed = body.deserialize::<(String, String, String)>().ok();
        if let Some((_, _, new)) = changed.filter(|(name, ..)| name == NAME) {
            let gone = new.is_empty();
            *owner = new;
            deliver(if gone {
                Update::NameLost
            } else {
                Update::NameBack
            });
        }
        return;
    }
    if sender.is_empty() || sender != owner.as_str() {
        return;
    }
    match member {
        "ChannelChanged" => {
            let changed = body.deserialize::<(String, All)>().ok();
            if let Some(state) = changed.and_then(|(_, fields)| channel_state(fields)) {
                deliver(Update::Changed(state));
            }
        }
        "PropertiesChanged" => {
            let changed = body.deserialize::<(String, All, Vec<String>)>().ok();
            let Some((_, mut changed, _)) = changed.filter(|(name, ..)| name == INTERFACE) else {
                return;
            };
            if changed.contains_key("Emergency") {
                let locked = flag(&mut changed, "Emergency");
                let reason = changed.remove("EmergencyReason");
                let reason: All = reason.and_then(|r| r.try_into().ok()).unwrap_or_default();
                deliver(Update::Emergency(locked.then(|| emergency(reason))));
            }
        }
        _ => {}
    }
}

fn failure(error: &zbus::Error) -> Failure {
    let failure = match error {
        zbus::Error::MethodError(name, message, _) => {
            Failure::from_error(name.as_str(), message.as_deref().unwrap_or_default())
        }
        zbus::Error::FDO(error) => Failure::from_error(
            error.name().as_str(),
            error.description().unwrap_or_default(),
        ),
        // No bus, or no answer in time.
        _ => Failure::from_error(&error.to_string(), ""),
    };
    glib::g_debug!("baseboard", "system helper: {error}");
    failure
}

/// `None` when one of them is missing: not the helper this app knows.
fn known(reply: &Message) -> Option<Properties> {
    let mut all: All = reply.body().deserialize().ok()?;
    Some(Properties {
        api_version: all.remove("ApiVersion")?.try_into().ok()?,
        version: all.remove("HelperVersion")?.try_into().ok()?,
        profile_digest: all.remove("ProfileDigest")?.try_into().ok()?,
    })
}

#[cfg(test)]
#[path = "../../helper/src/tests/bus.rs"]
mod bus;

#[cfg(test)]
mod tests;

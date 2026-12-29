// SPDX-License-Identifier: GPL-3.0-or-later

//! The interface `me.bojanowski.Baseboard.Fans1` (docs/PROJEKT.md §3.5).
//! Everybody may call what reads; what changes something is checked, then
//! polkit is asked, then it is checked again and done in one job of the
//! owner of the hardware.

use std::collections::HashMap;
use std::time::Instant;

use baseboard_core::fans::driver::{Capability, Mode};
use baseboard_core::helper::{API_VERSION, INTERFACE, NAME, PATH};
use baseboard_core::profile::{FanRole, TestedWrite};
use baseboard_core::units::duty_from_percent;
use zbus::connection::{Builder, Connection};
use zbus::message::Header;
use zbus::object_server::SignalEmitter;
use zbus::{DBusError, Variant, interface};
use zruntime::sync::mpmc;

use crate::board::{Channel, ReadOnly};
use crate::calls::{Calls, Ending};
use crate::control::{Control, Lost, Reason, Refusal, State};
use crate::hardware::{Gone, Hardware, News};
use crate::polkit::{self, Action};

/// One channel over D-Bus (`a{sv}`).
type Fields = HashMap<&'static str, Variant<'static>>;

pub struct Fans {
    calls: Calls,
    hardware: Hardware,
    board_id: String,
    profile_digest: String,
}

/// The errors of §3.5.3.
#[expect(
    clippy::enum_variant_names,
    reason = "HardwareError is its name on the bus"
)]
#[derive(Debug, DBusError)]
#[zbus(prefix = "me.bojanowski.Baseboard.Error")]
pub enum Error {
    NotAuthorized(String),
    NotSupported(String),
    UnknownChannel(String),
    InvalidArgument(String),
    EmergencyActive(String),
    DriverRejected(String),
    Timeout(String),
    HardwareError(String),
    /// The helper is ending and did nothing for the call; calling again
    /// starts it.
    Stopping(String),
}

impl Error {
    fn stopping() -> Self {
        Self::Stopping("the helper is ending; nothing was done, call again".to_owned())
    }
}

impl From<Ending> for Error {
    fn from(_: Ending) -> Self {
        Self::stopping()
    }
}

impl From<Gone> for Error {
    fn from(_: Gone) -> Self {
        Self::stopping()
    }
}

impl From<Refusal> for Error {
    fn from(refusal: Refusal) -> Self {
        let what = refusal.to_string();
        match refusal {
            Refusal::UnknownChannel(_) => Self::UnknownChannel(what),
            Refusal::PumpStops => Self::InvalidArgument(what),
            Refusal::NotSupported(_) => Self::NotSupported(what),
            Refusal::EmergencyActive => Self::EmergencyActive(what),
            Refusal::DriverRejected(_) => Self::DriverRejected(what),
            Refusal::TimedOut(_) => Self::Timeout(what),
            Refusal::Hardware(_) => Self::HardwareError(what),
        }
    }
}

impl Fans {
    /// What `job` gives; the call is under way until then.
    async fn ask<T: Send + 'static>(
        &self,
        job: impl FnOnce(&mut Control) -> T + Send + 'static,
    ) -> Result<T, Error> {
        let call = self.calls.begin()?;
        Ok(self.hardware.ask(&call, job).await?)
    }

    /// What changes something (§3.5.2): nobody is asked for a password for
    /// what `check` refuses, and while somebody types one, what it looked
    /// at can change, so `change` looks again.
    async fn change<T: Send + 'static>(
        &self,
        connection: &Connection,
        header: &Header<'_>,
        action: Action,
        check: impl FnOnce(&mut Control) -> Result<(), Refusal> + Send + 'static,
        change: impl FnOnce(&mut Control) -> Result<T, Refusal> + Send + 'static,
    ) -> Result<T, Error> {
        let call = self.calls.begin()?;
        self.hardware.ask(&call, check).await??;
        if let Err(why) = polkit::check(connection, header, action).await {
            let member = header.member().map_or("", |member| member.as_str());
            let sender = header.sender().map_or("", |sender| sender.as_str());
            eprintln!("{member} of {sender} is not authorized: {why}");
            return Err(Error::NotAuthorized(why));
        }
        Ok(self.hardware.change(&call, change).await??)
    }
}

#[expect(
    clippy::unused_self,
    reason = "zbus calls every property through the object, also a constant one"
)]
#[interface(name = "me.bojanowski.Baseboard.Fans1")]
impl Fans {
    #[zbus(property(emits_changed_signal = "const"))]
    fn api_version(&self) -> u32 {
        API_VERSION
    }

    #[zbus(property(emits_changed_signal = "const"))]
    fn helper_version(&self) -> &str {
        env!("CARGO_PKG_VERSION")
    }

    #[zbus(property(emits_changed_signal = "const"))]
    fn board_id(&self) -> &str {
        &self.board_id
    }

    #[zbus(property(emits_changed_signal = "const"))]
    fn profile_digest(&self) -> &str {
        &self.profile_digest
    }

    // Read when asked for. The change is told while the supervision runs.
    #[zbus(property)]
    async fn driver_level(&self) -> Result<&str, Error> {
        self.ask(|control| control.board().level().as_str()).await
    }

    #[zbus(property)]
    async fn emergency(&self) -> Result<bool, Error> {
        self.ask(|control| control.emergency().is_some()).await
    }

    #[zbus(property)]
    async fn emergency_reason(&self) -> Result<Fields, Error> {
        self.ask(|control| reason_fields(control.emergency())).await
    }

    #[zbus(out_args("channels"))]
    async fn get_channels(&self) -> Result<Vec<Fields>, Error> {
        self.ask(|control| {
            control.look();
            control.channels().iter().map(channel_fields).collect()
        })
        .await
    }

    #[zbus(out_args("states"))]
    async fn get_state(&self) -> Result<Vec<Fields>, Error> {
        self.ask(|control| control.states().iter().map(state_fields).collect())
            .await
    }

    #[zbus(out_args("target"))]
    async fn set_manual(
        &self,
        #[zbus(connection)] connection: &Connection,
        #[zbus(header)] header: Header<'_>,
        key: String,
        duty: u8,
    ) -> Result<u8, Error> {
        let checked = key.clone();
        self.change(
            connection,
            &header,
            Action::Control,
            move |control| control.check_manual(&checked, duty).map(drop),
            move |control| control.set_manual(&key, duty, Instant::now()),
        )
        .await
    }

    async fn set_auto(
        &self,
        #[zbus(connection)] connection: &Connection,
        #[zbus(header)] header: Header<'_>,
        key: String,
    ) -> Result<(), Error> {
        let checked = key.clone();
        self.change(
            connection,
            &header,
            Action::RestoreAuto,
            move |control| control.check_auto(&checked),
            move |control| control.set_auto(&key),
        )
        .await
    }

    async fn set_all_auto(
        &self,
        #[zbus(connection)] connection: &Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<(), Error> {
        self.change(
            connection,
            &header,
            Action::RestoreAuto,
            |control| control.check_all_auto(),
            Control::set_all_auto,
        )
        .await
    }

    async fn acknowledge_emergency(
        &self,
        #[zbus(connection)] connection: &Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<(), Error> {
        self.change(
            connection,
            &header,
            Action::Control,
            |control| control.check_acknowledge(),
            Control::acknowledge,
        )
        .await
    }

    #[zbus(signal)]
    async fn channel_changed(
        emitter: &SignalEmitter<'_>,
        key: &str,
        state: Fields,
    ) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn emergency_entered(
        emitter: &SignalEmitter<'_>,
        sensor: &str,
        value_c: f64,
        threshold_c: f64,
    ) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn emergency_cleared(emitter: &SignalEmitter<'_>) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn control_lost(emitter: &SignalEmitter<'_>, key: &str, reason: &str)
    -> zbus::Result<()>;
}

/// Serves the channels of `hardware` on the bus of `builder`, under
/// [`NAME`]; `calls` are all the calls of it.
pub async fn serve(
    builder: Builder<'_>,
    hardware: Hardware,
    calls: Calls,
) -> zbus::Result<Connection> {
    let mut fans = Fans {
        calls,
        hardware,
        board_id: String::new(),
        profile_digest: String::new(),
    };
    let read = |control: &mut Control| {
        let board = control.board();
        (board.id().to_owned(), board.digest().to_owned())
    };
    (fans.board_id, fans.profile_digest) = fans
        .ask(read)
        .await
        .map_err(|error| zbus::Error::Failure(error.to_string()))?;
    builder.serve_at(PATH, fans).name(NAME).build().await
}

/// Tells everybody on the bus the news of the owner, in their order, until
/// there will be none.
pub async fn announce(connection: Connection, news: mpmc::Receiver<News>) {
    let Ok(emitter) = SignalEmitter::new(&connection, PATH) else {
        return;
    };
    while let Ok(news) = news.recv().await {
        if let Err(error) = tell(&emitter, news).await {
            eprintln!("cannot tell the bus: {error}");
        }
    }
}

async fn tell(emitter: &SignalEmitter<'_>, news: News) -> zbus::Result<()> {
    match news {
        News::Changed(state) => {
            Fans::channel_changed(emitter, &state.key, state_fields(&state)).await
        }
        News::Lost(key, lost) => Fans::control_lost(emitter, &key, lost.as_str()).await,
        News::EmergencyEntered {
            sensor,
            value,
            threshold,
        } => Fans::emergency_entered(emitter, &sensor, value, threshold).await,
        News::EmergencyCleared => Fans::emergency_cleared(emitter).await,
        News::Emergency(reason) => {
            let locked = Variant::from(reason.is_some());
            let reason = Variant::from(reason_fields(reason));
            let changed = HashMap::from([("Emergency", locked), ("EmergencyReason", reason)]);
            properties_changed(emitter, changed).await
        }
        News::DriverLevel(level) => {
            let changed = HashMap::from([("DriverLevel", Variant::from(level.as_str()))]);
            properties_changed(emitter, changed).await
        }
    }
}

async fn properties_changed(
    emitter: &SignalEmitter<'_>,
    changed: HashMap<&str, Variant<'_>>,
) -> zbus::Result<()> {
    let invalidated: [&str; 0] = [];
    emitter
        .emit(
            "org.freedesktop.DBus.Properties",
            "PropertiesChanged",
            &(INTERFACE, changed, &invalidated[..]),
        )
        .await
}

fn channel_fields(channel: &Channel<'_>) -> Fields {
    let fan = channel.fan;
    let capabilities: Vec<&str> = channel
        .capabilities
        .iter()
        .map(Capability::as_str)
        .collect();
    let tested: Vec<&str> = fan.tested_writes.iter().map(|w| write_name(*w)).collect();
    Fields::from([
        ("key", Variant::from(fan.key.clone())),
        ("role", Variant::from(role_name(fan.role))),
        ("header", Variant::from(fan.header.clone())),
        ("number", Variant::from(u32::from(fan.number))),
        ("fan", Variant::from(u32::from(fan.fan_index))),
        (
            "pwm",
            Variant::from(u32::from(fan.pwm_index.unwrap_or_default())),
        ),
        ("controllable", Variant::from(channel.controllable)),
        (
            "read-only",
            Variant::from(channel.read_only.map_or("", ReadOnly::as_str)),
        ),
        ("min-duty", Variant::from(duty_from_percent(fan.min_duty()))),
        ("verified", Variant::from(fan.verified)),
        ("tested-writes", Variant::from(tested)),
        ("capabilities", Variant::from(capabilities)),
        (
            "curve-points",
            Variant::from(u32::from(channel.capabilities.curve_points())),
        ),
    ])
}

fn state_fields(state: &State) -> Fields {
    let mode = match state.mode {
        Some(Ok(Mode::Auto)) => "auto",
        Some(Ok(Mode::Manual)) => "manual",
        Some(Err(_)) | None => "unknown",
    };
    let lost = state.lost.map_or("", |(lost, _)| Lost::as_str(lost));
    let mut fields = Fields::from([
        ("key", Variant::from(state.key.clone())),
        ("mode", Variant::from(mode)),
        ("controlled", Variant::from(state.target.is_some())),
        ("emergency", Variant::from(state.emergency)),
        ("curve-modified", Variant::from(false)),
        ("lost", Variant::from(lost)),
    ]);
    if let Some(Ok(duty)) = state.duty {
        fields.insert("duty", Variant::from(duty));
    }
    if let Some(target) = state.target {
        fields.insert("target", Variant::from(target));
    }
    if let Some((_, target)) = state.lost {
        fields.insert("last-target", Variant::from(target));
    }
    fields
}

/// `EmergencyReason`: empty without an emergency.
fn reason_fields(reason: Option<Reason>) -> Fields {
    let Some(reason) = reason else {
        return Fields::new();
    };
    let mut fields = Fields::from([("unreadable", Variant::from(reason.unreadable))]);
    if let Some(cause) = reason.cause {
        fields.insert("sensor", Variant::from(cause.sensor));
        fields.insert("value", Variant::from(cause.value));
        fields.insert("threshold", Variant::from(cause.threshold));
        fields.insert("clear-below", Variant::from(cause.clear_below));
    }
    fields
}

fn role_name(role: FanRole) -> &'static str {
    match role {
        FanRole::Cpu => "cpu",
        FanRole::Pump => "pump",
        FanRole::Sys => "sys",
        FanRole::Aux => "aux",
    }
}

fn write_name(write: TestedWrite) -> &'static str {
    match write {
        TestedWrite::Manual => "manual",
        TestedWrite::Curve => "curve",
    }
}

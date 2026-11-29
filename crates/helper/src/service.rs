// SPDX-License-Identifier: GPL-3.0-or-later

//! The interface `me.bojanowski.Baseboard.Fans1` (docs/PROJEKT.md §3.5):
//! the properties and the methods that read. Everybody may call them; the
//! methods that change something, with their polkit actions, are not here.

use std::collections::HashMap;

use baseboard_core::fans::driver::{Capability, Mode};
use baseboard_core::helper::{API_VERSION, NAME, PATH};
use baseboard_core::profile::{FanRole, TestedWrite};
use baseboard_core::units::duty_from_percent;
use zbus::connection::{Builder, Connection};
use zbus::{DBusError, Variant, interface};

use crate::board::{Channel, ReadOnly};
use crate::calls::{Calls, Ending};
use crate::control::{Control, Lost, State};
use crate::hardware::{Gone, Hardware};

/// One channel over D-Bus (`a{sv}`).
type Fields = HashMap<&'static str, Variant<'static>>;

pub struct Fans {
    calls: Calls,
    hardware: Hardware,
    board_id: String,
    profile_digest: String,
}

/// The errors of §3.5.3.
#[derive(Debug, DBusError)]
#[zbus(prefix = "me.bojanowski.Baseboard.Error")]
pub enum Error {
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

impl Fans {
    /// What `job` gives; the call is under way until then.
    async fn ask<T: Send + 'static>(
        &self,
        job: impl FnOnce(&mut Control) -> T + Send + 'static,
    ) -> Result<T, Error> {
        let call = self.calls.begin()?;
        Ok(self.hardware.ask(&call, job).await?)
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

    // Read when asked for. Nothing here watches the driver, so there is no
    // signal for a change.
    #[zbus(property(emits_changed_signal = "false"))]
    async fn driver_level(&self) -> Result<&str, Error> {
        self.ask(|control| control.board().level().as_str()).await
    }

    // Nothing here sets manual mode, so there is nothing to lock. To
    // confirm (§3.5.9): no PropertiesChanged while nothing can lock.
    #[zbus(property(emits_changed_signal = "false"))]
    fn emergency(&self) -> bool {
        false
    }

    #[zbus(property(emits_changed_signal = "false"))]
    fn emergency_reason(&self) -> Fields {
        Fields::new()
    }

    #[zbus(out_args("channels"))]
    async fn get_channels(&self) -> Result<Vec<Fields>, Error> {
        self.ask(|control| control.channels().iter().map(channel_fields).collect())
            .await
    }

    #[zbus(out_args("states"))]
    async fn get_state(&self) -> Result<Vec<Fields>, Error> {
        self.ask(|control| control.states().iter().map(state_fields).collect())
            .await
    }
}

/// Serves the board of `hardware` on the bus of `builder`, under [`NAME`];
/// `calls` are all the calls of it.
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

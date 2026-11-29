// SPDX-License-Identifier: GPL-3.0-or-later

//! The interface `me.bojanowski.Baseboard.Fans1` (docs/PROJEKT.md §3.5):
//! the properties and the methods that read. Everybody may call them; the
//! methods that change something, with their polkit actions, are not here.

use std::collections::HashMap;

use baseboard_core::fans::driver::{Capability, Mode};
use baseboard_core::profile::{FanRole, TestedWrite};
use baseboard_core::units::duty_from_percent;
use zbus::connection::{Builder, Connection};
use zbus::{Variant, interface};

use crate::board::{Board, Channel, ReadOnly, State};

pub const NAME: &str = "me.bojanowski.Baseboard.Helper";
pub const PATH: &str = "/me/bojanowski/Baseboard/Helper";
/// 1 is manual mode; it grows with every new method or property (§10.4).
pub const API_VERSION: u32 = 1;

/// One channel over D-Bus (`a{sv}`).
type Fields = HashMap<&'static str, Variant<'static>>;

pub struct Fans {
    board: Board,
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
        self.board.id()
    }

    #[zbus(property(emits_changed_signal = "const"))]
    fn profile_digest(&self) -> &str {
        self.board.digest()
    }

    // Read when asked for. Nothing here watches the driver, so there is no
    // signal for a change.
    #[zbus(property(emits_changed_signal = "false"))]
    fn driver_level(&self) -> &str {
        self.board.level().as_str()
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
    fn get_channels(&self) -> Vec<Fields> {
        self.board.channels().iter().map(channel_fields).collect()
    }

    #[zbus(out_args("states"))]
    fn get_state(&self) -> Vec<Fields> {
        self.board.state().iter().map(state_fields).collect()
    }
}

/// Serves the board on the bus of `builder`, under [`NAME`].
pub async fn serve(builder: Builder<'_>, board: Board) -> zbus::Result<Connection> {
    builder
        .serve_at(PATH, Fans { board })
        .name(NAME)
        .build()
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

fn state_fields(state: &State<'_>) -> Fields {
    let mode = match state.mode {
        Some(Mode::Auto) => "auto",
        Some(Mode::Manual) => "manual",
        None => "unknown",
    };
    let mut fields = Fields::from([
        ("key", Variant::from(state.key.to_owned())),
        ("mode", Variant::from(mode)),
        ("controlled", Variant::from(false)),
        ("emergency", Variant::from(false)),
        ("curve-modified", Variant::from(false)),
        ("lost", Variant::from("")),
    ]);
    if let Some(duty) = state.duty {
        fields.insert("duty", Variant::from(duty));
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

// SPDX-License-Identifier: GPL-3.0-or-later

//! Whether somebody may change something (docs/PROJEKT.md §3.5.2): polkit
//! decides, and asks for a password if the caller lets it.

use std::collections::HashMap;

use zbus::message::{Flags, Header};
use zbus::{Connection, Variant};

const NAME: &str = "org.freedesktop.PolicyKit1";
const PATH: &str = "/org/freedesktop/PolicyKit1/Authority";
const AUTHORITY: &str = "org.freedesktop.PolicyKit1.Authority";
/// `AllowUserInteraction` of polkit.
const ASK: u32 = 1;

/// The actions of the policy file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Control,
    RestoreAuto,
}

impl Action {
    pub fn id(self) -> &'static str {
        match self {
            Self::Control => "me.bojanowski.Baseboard.fans.control",
            Self::RestoreAuto => "me.bojanowski.Baseboard.fans.restore-auto",
        }
    }
}

/// What polkit answers: authorized, needs a password, and details.
type Answer = (bool, bool, HashMap<String, String>);

/// Why the caller of the message with this header may not do `action`;
/// nothing when it may. Waits as long as somebody types a password. No
/// polkit, like every other error, is a no (D99).
pub async fn check(
    connection: &Connection,
    header: &Header<'_>,
    action: Action,
) -> Result<(), String> {
    let sender = header.sender().ok_or("a call without a sender")?;
    let flags = header.primary().flags();
    let interactive = flags.contains(Flags::ALLOW_INTERACTIVE_AUTH);
    let subject = (
        "system-bus-name",
        HashMap::from([("name", Variant::from(sender.as_str()))]),
    );
    let details: HashMap<&str, &str> = HashMap::new();
    let ask = if interactive { ASK } else { 0 };
    let reply = connection
        .call_method(
            Some(NAME),
            PATH,
            Some(AUTHORITY),
            "CheckAuthorization",
            &(subject, action.id(), details, ask, ""),
        )
        .await
        .map_err(|error| error.to_string())?;
    let body = reply.body();
    let answer: zbus::Result<(Answer,)> = body.deserialize();
    let ((authorized, challenge, _),) = answer.map_err(|error| error.to_string())?;
    match (authorized, challenge) {
        (true, _) => Ok(()),
        (false, true) => Err("a password is needed, and it may not be asked for".to_owned()),
        (false, false) => Err("polkit refuses it".to_owned()),
    }
}

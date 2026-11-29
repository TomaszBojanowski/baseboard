// SPDX-License-Identifier: GPL-3.0-or-later

//! The system helper as both programs know it (docs/PROJEKT.md §3.5): its
//! names on the bus, and what the app makes of its answer (§3.5.8).

pub const NAME: &str = "me.bojanowski.Baseboard.Helper";
pub const PATH: &str = "/me/bojanowski/Baseboard/Helper";
pub const INTERFACE: &str = "me.bojanowski.Baseboard.Fans1";
/// `ApiVersion`: 1 is manual mode; it grows with every new method or
/// property (§10.4).
pub const API_VERSION: u32 = 1;

/// What the app compares of the helper's properties.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Properties {
    pub api_version: u32,
    pub version: String,
    pub profile_digest: String,
}

/// Why the properties could not be read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Failure {
    /// Nobody has the name and nothing starts the helper.
    NotInstalled,
    /// The bus, or the proxy of Flatpak, does not let the app call it.
    NoPermission,
    /// No answer in time, a start that failed, or no `Fans1`.
    NoResponse,
}

impl Failure {
    /// From the name of a D-Bus error.
    pub fn from_error_name(name: &str) -> Self {
        match name {
            "org.freedesktop.DBus.Error.ServiceUnknown" => Self::NotInstalled,
            "org.freedesktop.DBus.Error.AccessDenied" => Self::NoPermission,
            _ => Self::NoResponse,
        }
    }
}

/// The state of the helper, always one (§3.5.8).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum State {
    NotInstalled,
    NoPermission,
    NoResponse,
    /// Its `ApiVersion` is below the one this app uses.
    Older {
        version: String,
    },
    /// Its board profile is not the app's, or it has none.
    OtherProfile {
        version: String,
    },
    Working {
        version: String,
    },
}

impl State {
    /// `digest` is the SHA-256 of the app's own profile file, empty without
    /// a profile. The first state that fits counts.
    pub fn of(answer: Result<Properties, Failure>, digest: &str) -> Self {
        match answer {
            Err(Failure::NotInstalled) => Self::NotInstalled,
            Err(Failure::NoPermission) => Self::NoPermission,
            Err(Failure::NoResponse) => Self::NoResponse,
            Ok(helper) if helper.api_version < API_VERSION => Self::Older {
                version: helper.version,
            },
            Ok(helper) if helper.profile_digest != digest => Self::OtherProfile {
                version: helper.version,
            },
            Ok(helper) => Self::Working {
                version: helper.version,
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The state of a helper that answers.
    fn answer(api_version: u32, helper: &str, app: &str) -> State {
        let properties = Properties {
            api_version,
            version: "0.3.0".into(),
            profile_digest: helper.into(),
        };
        State::of(Ok(properties), app)
    }

    #[test]
    fn states_in_their_order() {
        let version = || "0.3.0".to_owned();
        let working = State::Working { version: version() };
        let older = State::Older { version: version() };
        let other = State::OtherProfile { version: version() };
        assert_eq!(answer(API_VERSION, "ab", "ab"), working);
        // A helper newer than the app is fine.
        assert_eq!(answer(API_VERSION + 1, "ab", "ab"), working);
        // Neither of them has a profile.
        assert_eq!(answer(API_VERSION, "", ""), working);
        assert_eq!(answer(API_VERSION, "cd", "ab"), other);
        assert_eq!(answer(API_VERSION, "", "ab"), other);
        assert_eq!(answer(API_VERSION, "ab", ""), other);
        // Older counts before another profile.
        assert_eq!(answer(API_VERSION - 1, "cd", "ab"), older);
        for (failure, state) in [
            (Failure::NotInstalled, State::NotInstalled),
            (Failure::NoPermission, State::NoPermission),
            (Failure::NoResponse, State::NoResponse),
        ] {
            assert_eq!(State::of(Err(failure), "ab"), state);
        }
    }

    #[test]
    fn errors_by_name() {
        let error = |name| Failure::from_error_name(&format!("org.freedesktop.DBus.Error.{name}"));
        assert_eq!(error("ServiceUnknown"), Failure::NotInstalled);
        assert_eq!(error("AccessDenied"), Failure::NoPermission);
        for name in [
            "NoReply",
            "Timeout",
            "TimedOut",
            "UnknownInterface",
            "UnknownObject",
            "UnknownMethod",
            "Spawn.ChildExited",
            "Spawn.ServiceNotValid",
            "Disconnected",
        ] {
            assert_eq!(error(name), Failure::NoResponse, "{name}");
        }
    }
}

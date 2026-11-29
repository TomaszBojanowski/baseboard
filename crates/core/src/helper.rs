// SPDX-License-Identifier: GPL-3.0-or-later

//! The system helper as both programs know it (docs/PROJEKT.md §3.5): its
//! names on the bus, and what the app makes of its answer (§3.5.8).

pub mod control;

use std::fmt;

pub const NAME: &str = "me.bojanowski.Baseboard.Helper";
pub const PATH: &str = "/me/bojanowski/Baseboard/Helper";
pub const INTERFACE: &str = "me.bojanowski.Baseboard.Fans1";
/// `ApiVersion` of the helper: 1 reads the channels and their state, 2 has
/// manual mode. It grows with every new method or property (§3.5.3).
pub const API_VERSION: u32 = 2;

/// What the app compares of the helper's properties.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Properties {
    pub api_version: u32,
    pub version: String,
    pub profile_digest: String,
}

/// Why the properties could not be read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Failure {
    /// Nobody has the name and nothing starts the helper. The proxy of
    /// Flatpak answers the same when it hides the name.
    Unknown,
    /// No answer in time, a start that failed, a bus that refuses, or no
    /// `Fans1`.
    NoResponse(Reason),
}

impl Failure {
    /// From the name and the message of a D-Bus error.
    pub fn from_error(name: &str, message: &str) -> Self {
        match name {
            "org.freedesktop.DBus.Error.ServiceUnknown" => Self::Unknown,
            _ => Self::NoResponse(Reason {
                error: name.to_owned(),
                // Some end in a new line.
                message: message.trim().to_owned(),
            }),
        }
    }
}

/// What went wrong, as the bus says it; not translated.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reason {
    /// The name of the D-Bus error, or what it is without one.
    pub error: String,
    /// Can be empty. A bus may name the program and its path here, so the
    /// copied information does without it.
    pub message: String,
}

impl fmt::Display for Reason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.error)?;
        if !self.message.is_empty() {
            write!(f, ": {}", self.message)?;
        }
        Ok(())
    }
}

/// Whether a Flatpak with this `/.flatpak-info` may call the helper: the
/// policy of its system bus gives the name, or a prefix of it, `talk` or
/// `own` (flatpak-metadata(5)).
pub fn flatpak_permits(info: &str) -> bool {
    let mut policy = false;
    info.lines().map(str::trim).any(|line| {
        if line.starts_with('[') {
            policy = line == "[System Bus Policy]";
        }
        policy
            && line.split_once('=').is_some_and(|(name, access)| {
                let named = match name.trim().strip_suffix(".*") {
                    Some(prefix) => {
                        NAME == prefix
                            || NAME
                                .strip_prefix(prefix)
                                .is_some_and(|rest| rest.starts_with('.'))
                    }
                    None => name.trim() == NAME,
                };
                named && matches!(access.trim(), "talk" | "own")
            })
    })
}

/// The state of the helper, always one (§3.5.8).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum State {
    /// A Flatpak whose permission for the helper's name was taken away.
    NoPermission,
    NotInstalled,
    NoResponse(Reason),
    /// Its `ApiVersion` is below the one this app needs.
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
    /// `permitted` is false in a Flatpak that may not call the helper
    /// ([`flatpak_permits`]); `needed` is the `ApiVersion` with everything
    /// the app calls; `digest` is the SHA-256 of the app's own profile
    /// file, empty without a profile. The first state that fits counts.
    pub fn of(
        answer: Result<Properties, Failure>,
        permitted: bool,
        needed: u32,
        digest: &str,
    ) -> Self {
        match answer {
            Err(_) if !permitted => Self::NoPermission,
            Err(Failure::Unknown) => Self::NotInstalled,
            Err(Failure::NoResponse(reason)) => Self::NoResponse(reason),
            Ok(helper) if helper.api_version < needed => Self::Older {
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

    /// The state of a helper that answers, for an app that needs version 2.
    fn answer(api_version: u32, helper: &str, app: &str) -> State {
        let properties = Properties {
            api_version,
            version: "0.3.0".into(),
            profile_digest: helper.into(),
        };
        State::of(Ok(properties), true, 2, app)
    }

    #[test]
    fn states_in_their_order() {
        let version = || "0.3.0".to_owned();
        let working = State::Working { version: version() };
        let older = State::Older { version: version() };
        let other = State::OtherProfile { version: version() };
        assert_eq!(answer(2, "ab", "ab"), working);
        // A helper newer than the app is fine.
        assert_eq!(answer(3, "ab", "ab"), working);
        // Neither of them has a profile.
        assert_eq!(answer(2, "", ""), working);
        assert_eq!(answer(2, "cd", "ab"), other);
        assert_eq!(answer(2, "", "ab"), other);
        assert_eq!(answer(2, "ab", ""), other);
        assert_eq!(answer(1, "ab", "ab"), older);
        // Older counts before another profile.
        assert_eq!(answer(1, "cd", "ab"), older);
        let reason = || Reason {
            error: "org.freedesktop.DBus.Error.NoReply".into(),
            message: "no reply".into(),
        };
        for (failure, state) in [
            (Failure::Unknown, State::NotInstalled),
            (Failure::NoResponse(reason()), State::NoResponse(reason())),
        ] {
            assert_eq!(State::of(Err(failure.clone()), true, 2, "ab"), state);
            // Whatever the proxy says without the permission.
            assert_eq!(State::of(Err(failure), false, 2, "ab"), State::NoPermission);
        }
    }

    /// The policy of the system bus in `/.flatpak-info`.
    #[test]
    fn permission_of_a_flatpak() {
        let info = |policy: &str| {
            format!(
                "[Application]\nname=me.bojanowski.Baseboard\n\
                 runtime=runtime/org.gnome.Platform/x86_64/51\n\n\
                 [Context]\nshared=ipc;\nfilesystems=/run/udev:ro;\n\n{policy}\
                 [Environment]\nSENSORS_SYSFS_ROOT=/sys\n"
            )
        };
        let system =
            |entries: &str| flatpak_permits(&info(&format!("[System Bus Policy]\n{entries}\n\n")));
        assert!(system("me.bojanowski.Baseboard.Helper=talk"));
        assert!(system("me.bojanowski.Baseboard.Helper=own"));
        assert!(system(
            "org.example.Other=talk\nme.bojanowski.Baseboard.Helper=talk"
        ));
        assert!(system("me.bojanowski.Baseboard.*=talk"));
        assert!(system("me.bojanowski.Baseboard.Helper.*=talk"));
        for entries in [
            "",
            "me.bojanowski.Baseboard.Helper=none",
            "me.bojanowski.Baseboard.Helper=see",
            "me.bojanowski.Baseboard=talk",
            "me.bojanowski.Baseboard.Helper2=talk",
            "me.bojanowski.Baseboard.Help.*=talk",
            "org.example.Other=talk",
        ] {
            assert!(!system(entries), "{entries}");
        }
        assert!(!flatpak_permits(&info("")));
        // The same name on the session bus gives nothing.
        assert!(!flatpak_permits(&info(
            "[Session Bus Policy]\nme.bojanowski.Baseboard.Helper=talk\n\n"
        )));
        assert!(!flatpak_permits(""));
    }

    /// Every error but the one of a name that is not there keeps what the
    /// bus says.
    #[test]
    fn errors_by_name() {
        let name = |name: &str| format!("org.freedesktop.DBus.Error.{name}");
        let error = |short: &str, message: &str| Failure::from_error(&name(short), message);
        assert_eq!(error("ServiceUnknown", "x"), Failure::Unknown);
        for short in [
            "AccessDenied",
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
            let why = format!("{}: why", name(short));
            for (message, text) in [("why", &why), ("why\n", &why), ("", &name(short))] {
                let Failure::NoResponse(reason) = error(short, message) else {
                    panic!("{short}");
                };
                assert_eq!(reason.error, name(short));
                assert_eq!(reason.to_string(), *text);
            }
        }
    }
}

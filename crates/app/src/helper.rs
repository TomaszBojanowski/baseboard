// SPDX-License-Identifier: GPL-3.0-or-later

//! Asks the system helper what it is (docs/PROJEKT.md §3.5.8), in a worker
//! thread: all its properties in one call over the system bus, which starts
//! the helper when it is installed. Only reads.

use std::collections::HashMap;
use std::sync::mpsc;
use std::time::Duration;

use baseboard_core::helper::{Failure, INTERFACE, NAME, PATH, Properties, State};
use gtk::glib;
use zbus::connection::Builder;
use zbus::{DBusError, OwnedVariant};

/// How long the helper has to answer (§3.5.2).
const TIMEOUT: Duration = Duration::from_secs(5);
/// The `ApiVersion` with everything this app calls: it only reads (§3.5.3).
const NEEDED: u32 = 1;

/// The worker thread; it ends when this is dropped.
pub struct Client {
    questions: mpsc::Sender<()>,
}

impl Client {
    /// `permitted` is false in a Flatpak that may not call the helper;
    /// `digest` is the SHA-256 of the app's own profile file, empty without
    /// a profile. `deliver` gets each state in the worker thread.
    pub fn start(
        permitted: bool,
        digest: String,
        deliver: impl Fn(State) + Send + 'static,
    ) -> Self {
        Self::start_on(Builder::system, TIMEOUT, permitted, NEEDED, digest, deliver)
    }

    fn start_on(
        bus: impl Fn() -> Builder<'static> + Send + 'static,
        timeout: Duration,
        permitted: bool,
        needed: u32,
        digest: String,
        deliver: impl Fn(State) + Send + 'static,
    ) -> Self {
        let (questions, received) = mpsc::channel();
        let spawned = std::thread::Builder::new()
            .name("baseboard-helper".into())
            .spawn(move || {
                while received.recv().is_ok() {
                    // One answer for the questions that came together.
                    while received.try_recv().is_ok() {}
                    let answer = properties(bus(), timeout);
                    let state = State::of(answer, permitted, needed, &digest);
                    glib::g_debug!("baseboard", "system helper: {state:?}");
                    deliver(state);
                }
            });
        if let Err(e) = spawned {
            eprintln!("baseboard: cannot start asking the system helper: {e}");
        }
        Self { questions }
    }

    /// Asks now; the answer comes to `deliver`.
    pub fn ask(&self) {
        // A worker that is gone has nothing to do.
        let _ = self.questions.send(());
    }
}

/// The properties of the helper. The connection is for this call alone.
fn properties(bus: Builder<'_>, timeout: Duration) -> Result<Properties, Failure> {
    let reply = zbus::block_on(async {
        bus.method_timeout(timeout)
            .build()
            .await?
            .call_method(
                Some(NAME),
                PATH,
                Some("org.freedesktop.DBus.Properties"),
                "GetAll",
                &INTERFACE,
            )
            .await
    });
    let reply = reply.map_err(|error| failure(&error))?;
    read(&reply).ok_or_else(|| Failure::from_error("not the properties of Fans1", ""))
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
fn read(reply: &zbus::Message) -> Option<Properties> {
    let mut all: HashMap<String, OwnedVariant> = reply.body().deserialize().ok()?;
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
mod tests {
    use std::time::Instant;

    use baseboard_core::helper::{API_VERSION, Reason};
    use zbus::Connection;

    use super::bus::Bus;
    use super::*;

    const WAIT: Duration = Duration::from_secs(10);

    /// What the app needs of the helper, with the values the test wants.
    struct Fake {
        api_version: u32,
        digest: &'static str,
        delay: Duration,
    }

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

        /// A property this app does not know.
        #[zbus(property)]
        fn later(&self) -> Vec<u32> {
            vec![self.api_version]
        }
    }

    fn serve(bus: &Bus, fake: impl zbus::object_server::Interface) -> Connection {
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

    /// The state a client of `address` gets that needs version `needed`, in
    /// a Flatpak without the permission when not `permitted`.
    fn ask_as(permitted: bool, needed: u32, address: &str, timeout: Duration) -> State {
        let (sent, received) = mpsc::channel();
        let address = address.to_owned();
        let client = Client::start_on(
            move || Builder::address(address.as_str()),
            timeout,
            permitted,
            needed,
            "ab".into(),
            move |state| {
                let _ = sent.send(state);
            },
        );
        client.ask();
        received.recv_timeout(WAIT).unwrap()
    }

    fn ask(address: &str, timeout: Duration) -> State {
        ask_as(true, NEEDED, address, timeout)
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
        }
    }

    /// Every state of §3.5.8 on a private bus: each from what the helper
    /// answers, none, no permission, no answer in time.
    #[test]
    fn every_state() {
        let Some(bus) = Bus::session("every_state") else {
            return;
        };
        let state = || ask(bus.address(), TIMEOUT);
        assert_eq!(state(), State::NotInstalled);

        let with = |fake| {
            let server = serve(&bus, fake);
            let state = state();
            drop(server);
            state
        };
        assert_eq!(with(fake(1, "ab")), State::Working { version: version() });
        assert_eq!(with(fake(2, "ab")), State::Working { version: version() });
        assert_eq!(with(fake(0, "ab")), State::Older { version: version() });
        assert_eq!(
            with(fake(1, "cd")),
            State::OtherProfile { version: version() }
        );
        assert_eq!(
            with(fake(1, "")),
            State::OtherProfile { version: version() }
        );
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
        let Some(bus) = Bus::session("no_permission") else {
            return;
        };
        let state = |address: &str| ask_as(false, NEEDED, address, TIMEOUT);
        assert_eq!(state(bus.address()), State::NoPermission);
        assert_eq!(state("unix:path=/nonexistent/bus"), State::NoPermission);
        let _server = serve(&bus, fake(1, "ab"));
        assert_eq!(state(bus.address()), State::Working { version: version() });
    }

    /// A helper that only reads, as step 7 of the plan has it, and an app
    /// that needs manual mode: it is older, not working. The app of this
    /// tree needs nothing that the helper of this tree does not have.
    #[test]
    fn older_than_the_app_needs() {
        let Some(bus) = Bus::session("older_than_the_app_needs") else {
            return;
        };
        let state = |needed, api_version| {
            let server = serve(&bus, fake(api_version, "ab"));
            let state = ask_as(true, needed, bus.address(), TIMEOUT);
            drop(server);
            state
        };
        let reading = 1;
        let manual = 2;
        let older = State::Older { version: version() };
        let working = State::Working { version: version() };
        assert_eq!(state(manual, reading), older);
        assert_eq!(state(manual, manual), working);
        assert_eq!(state(reading, manual), working);
        assert_eq!(state(API_VERSION + 1, API_VERSION), older);
        assert_eq!(state(NEEDED, API_VERSION), working);
    }

    /// The system bus without the policy file of the helper lets nobody
    /// call it: the helper is there and cannot be reached, for the reason
    /// the bus gives.
    #[test]
    fn no_policy_of_the_bus() {
        let owner = "<policy context=\"default\"><allow own=\"*\"/></policy>";
        let policy = format!("<busconfig>{owner}</busconfig>");
        let Some(bus) = Bus::system("no_policy_of_the_bus", &policy) else {
            return;
        };
        let _server = serve(&bus, fake(1, "ab"));
        let reason = reason(ask(bus.address(), TIMEOUT));
        assert_eq!(reason.error, "org.freedesktop.DBus.Error.AccessDenied");
        assert!(!reason.message.is_empty());
    }

    /// An error with a name of its own, e.g. of systemd when the start of
    /// the helper fails, is kept with its message.
    #[test]
    fn error_of_a_service() {
        let call = zbus::Message::method_call(PATH, "GetAll");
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
        let Some(bus) = Bus::session("no_answer_in_time") else {
            return;
        };
        let slow = Fake {
            delay: Duration::from_secs(4),
            ..fake(1, "ab")
        };
        let _server = serve(&bus, slow);
        let start = Instant::now();
        let reason = reason(ask(bus.address(), Duration::from_millis(500)));
        assert!(!reason.error.is_empty());
        assert!(start.elapsed() < Duration::from_secs(3));
    }

    /// No bus at all, e.g. in a container.
    #[test]
    fn no_bus() {
        let reason = reason(ask("unix:path=/nonexistent/bus", TIMEOUT));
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
        let Some(bus) = Bus::session("asks_again") else {
            return;
        };
        let address = bus.address().to_owned();
        let (sent, received) = mpsc::channel();
        let client = Client::start_on(
            move || Builder::address(address.as_str()),
            TIMEOUT,
            true,
            NEEDED,
            String::new(),
            move |state| {
                let _ = sent.send(state);
            },
        );
        client.ask();
        assert_eq!(received.recv_timeout(WAIT).unwrap(), State::NotInstalled);
        let _server = serve(&bus, fake(1, ""));
        client.ask();
        assert_eq!(
            received.recv_timeout(WAIT).unwrap(),
            State::Working { version: version() }
        );
        assert!(received.recv_timeout(Duration::from_millis(200)).is_err());
    }
}

// SPDX-License-Identifier: GPL-3.0-or-later

//! polkit on a private bus: the one of python-dbusmock (D120), and one that
//! tells what it was asked and answers when the test wants it to.

use std::collections::HashMap;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::{Duration, Instant};

use zbus::{Connection, OwnedVariant};
use zruntime::sync::mpmc;

use super::bus::{Bus, skip};
use super::{connect, owned};

pub const NAME: &str = "org.freedesktop.PolicyKit1";
pub const AUTHORITY: &str = "/org/freedesktop/PolicyKit1/Authority";
const MOCK: &str = "org.freedesktop.DBus.Mock";

/// The running mock, which refuses everything.
pub struct Mock(Child);

impl Mock {
    /// `None` when the test is skipped.
    pub fn start(bus: &Bus, test: &str) -> Option<Self> {
        let started = Command::new("python3")
            .args(["-m", "dbusmock", "--template", "polkitd"])
            .env("DBUS_SYSTEM_BUS_ADDRESS", bus.address())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
        let Ok(child) = started else {
            skip(test, "no python3");
            return None;
        };
        let mut mock = Self(child);
        let client = connect(bus);
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(20) {
            if let Some(status) = mock.0.try_wait().unwrap() {
                skip(test, &format!("python3 -m dbusmock: {status}"));
                return None;
            }
            if owned(&client, NAME) {
                return Some(mock);
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        panic!("the mock of polkit did not start");
    }

    /// A method of the mock itself.
    pub fn call<T>(client: &Connection, method: &str, argument: &T) -> zbus::Message
    where
        T: serde::Serialize + zbus::zvariant::DynamicType,
    {
        let called = client.call_method(Some(NAME), AUTHORITY, Some(MOCK), method, argument);
        zbus::block_on(called).unwrap()
    }
}

impl Drop for Mock {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// What polkit was asked.
#[derive(Debug, PartialEq, Eq)]
pub struct Question {
    /// The unique name of who wants to do it.
    pub who: String,
    pub action: String,
    /// Whether it may ask for a password.
    pub interactive: bool,
}

/// What it answers: authorized, and whether a password would help.
pub type Answer = (bool, bool);

pub const YES: Answer = (true, false);
pub const NO: Answer = (false, false);

/// polkit in the hands of the test.
pub struct Polkit {
    pub asked: Receiver<Question>,
    pub answer: mpmc::Sender<Answer>,
    _connection: Connection,
}

struct Authority {
    asked: Sender<Question>,
    answers: mpmc::Receiver<Answer>,
}

#[zbus::interface(name = "org.freedesktop.PolicyKit1.Authority")]
impl Authority {
    async fn check_authorization(
        &self,
        subject: (String, HashMap<String, OwnedVariant>),
        action: String,
        details: HashMap<String, String>,
        flags: u32,
        cancellation: String,
    ) -> ((bool, bool, HashMap<String, String>),) {
        let (kind, of) = subject;
        assert_eq!((kind.as_str(), of.len()), ("system-bus-name", 1));
        assert!(details.is_empty() && cancellation.is_empty() && flags < 2);
        let who = super::show(&of["name"]);
        let question = Question {
            who: who.strip_prefix("s ").unwrap().to_owned(),
            action,
            interactive: flags == 1,
        };
        self.asked.send(question).unwrap();
        let (authorized, challenge) = self.answers.recv().await.unwrap();
        ((authorized, challenge, HashMap::new()),)
    }
}

impl Polkit {
    pub fn start(bus: &Bus) -> Self {
        let (asked, questions) = mpsc::channel();
        let (answer, answers) = mpmc::unbounded();
        let authority = Authority { asked, answers };
        let builder = bus.builder().serve_at(AUTHORITY, authority).name(NAME);
        Self {
            asked: questions,
            answer,
            _connection: zbus::block_on(builder.build()).unwrap(),
        }
    }

    /// The next question, once it is asked.
    pub fn question(&self) -> Question {
        self.asked.recv_timeout(Duration::from_secs(10)).unwrap()
    }

    pub fn answer(&self, answer: Answer) {
        self.answer.try_send(answer).unwrap();
    }
}

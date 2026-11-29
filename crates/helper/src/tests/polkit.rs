// SPDX-License-Identifier: GPL-3.0-or-later

//! polkit of python-dbusmock on a private bus (D120).

use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use super::bus::{Bus, skip};
use super::connect;

pub const NAME: &str = "org.freedesktop.PolicyKit1";

/// The running mock, which refuses everything.
pub struct Mock(Child);

impl Mock {
    /// `None` when the test is skipped.
    pub fn start(bus: &Bus, test: &str) -> Option<Self> {
        let started = Command::new("python3")
            .args(["-m", "dbusmock", "--template", "polkitd"])
            .env("DBUS_SYSTEM_BUS_ADDRESS", bus.address())
            .stderr(Stdio::piped())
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
            let owned: bool = zbus::block_on(client.call_method(
                Some("org.freedesktop.DBus"),
                "/org/freedesktop/DBus",
                Some("org.freedesktop.DBus"),
                "NameHasOwner",
                &NAME,
            ))
            .unwrap()
            .body()
            .deserialize()
            .unwrap();
            if owned {
                return Some(mock);
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        panic!("the mock of polkit did not start");
    }
}

impl Drop for Mock {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

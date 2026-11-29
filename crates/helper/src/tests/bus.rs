// SPDX-License-Identifier: GPL-3.0-or-later

//! A private bus for one test, and a mock of polkit on it.

use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use zbus::Connection;
use zbus::connection::Builder;

/// Everything is allowed and nothing can be activated.
const SESSION: &str = r#"
  <policy context="default">
    <allow send_destination="*" eavesdrop="true"/>
    <allow eavesdrop="true"/>
    <allow own="*"/>
  </policy>
"#;

/// The defaults of the system bus: no names, no method calls but those to
/// the bus itself, until a service's policy allows them.
const SYSTEM: &str = r#"
  <policy context="default">
    <allow user="*"/>
    <deny own="*"/>
    <deny send_type="method_call"/>
    <allow send_type="signal"/>
    <allow send_requested_reply="true" send_type="method_return"/>
    <allow send_requested_reply="true" send_type="error"/>
    <allow receive_type="method_call"/>
    <allow receive_type="method_return"/>
    <allow receive_type="error"/>
    <allow receive_type="signal"/>
    <allow send_destination="org.freedesktop.DBus"/>
  </policy>
"#;

pub struct Bus {
    daemon: Child,
    dir: PathBuf,
    address: String,
}

impl Bus {
    /// A bus that allows everything; `None` when the test is skipped.
    pub fn session(test: &str) -> Option<Self> {
        Self::start(test, SESSION, None)
    }

    /// A bus with the defaults of the system bus and one policy file.
    pub fn system(test: &str, policy: &str) -> Option<Self> {
        Self::start(test, SYSTEM, Some(policy))
    }

    fn start(test: &str, rules: &str, policy: Option<&str>) -> Option<Self> {
        static COUNT: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "baseboard-bus-{}-{}",
            std::process::id(),
            COUNT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let include = policy.map_or(String::new(), |policy| {
            let file = dir.join("policy.conf");
            std::fs::write(&file, policy).unwrap();
            format!("<include>{}</include>", file.display())
        });
        let config = dir.join("bus.conf");
        std::fs::write(
            &config,
            format!(
                "<!DOCTYPE busconfig PUBLIC \"-//freedesktop//DTD D-Bus Bus Configuration 1.0//EN\"\n\
                 \"http://www.freedesktop.org/standards/dbus/1.0/busconfig.dtd\">\n\
                 <busconfig>\n<type>session</type>\n<listen>unix:path={}/bus</listen>\n\
                 <auth>EXTERNAL</auth>\n{rules}\n{include}\n</busconfig>\n",
                dir.display()
            ),
        )
        .unwrap();
        let started = Command::new("dbus-daemon")
            .arg(format!("--config-file={}", config.display()))
            .args(["--nofork", "--nopidfile", "--print-address"])
            .stdout(Stdio::piped())
            .spawn();
        let Ok(mut daemon) = started else {
            let _ = std::fs::remove_dir_all(&dir);
            skip(test, "no dbus-daemon");
            return None;
        };
        let mut address = String::new();
        BufReader::new(daemon.stdout.take().unwrap())
            .read_line(&mut address)
            .unwrap();
        assert!(!address.is_empty(), "dbus-daemon gave no address");
        Some(Self {
            daemon,
            dir,
            address: address.trim().to_owned(),
        })
    }

    pub fn builder(&self) -> Builder<'_> {
        Builder::address(self.address.as_str())
    }

    pub fn connect(&self) -> Connection {
        zbus::block_on(self.builder().build()).unwrap()
    }

    /// polkit of python-dbusmock, which refuses everything; `None` when the
    /// test is skipped.
    pub fn polkit(&self, test: &str) -> Option<Mock> {
        let started = Command::new("python3")
            .args(["-m", "dbusmock", "--template", "polkitd"])
            .env("DBUS_SYSTEM_BUS_ADDRESS", &self.address)
            .stderr(Stdio::piped())
            .spawn();
        let Ok(child) = started else {
            skip(test, "no python3");
            return None;
        };
        let mut mock = Mock(child);
        let client = self.connect();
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
                &"org.freedesktop.PolicyKit1",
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

impl Drop for Bus {
    fn drop(&mut self) {
        let _ = self.daemon.kill();
        let _ = self.daemon.wait();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

pub struct Mock(Child);

impl Drop for Mock {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Leaves the test out for a missing tool; under `meson test` that is a
/// failure (docs/PROJEKT.md §8, Z12).
fn skip(test: &str, why: &str) {
    if std::env::var_os("BASEBOARD_TESTS_STRICT").is_some_and(|value| value == "1") {
        panic!("{test}: {why}; BASEBOARD_TESTS_STRICT=1 allows no skipped test");
    }
    eprintln!("{test} skipped: {why}");
}

// SPDX-License-Identifier: GPL-3.0-or-later

//! The helper on a private bus and on the fake sysfs trees (docs/PROJEKT.md
//! §7, M2.8). Nothing here touches the system bus or the real `/sys`.

#[path = "../../core/tests/tree/mod.rs"]
mod tree;

mod bus;
mod ending;
mod logind;
mod methods;
mod polkit;
mod process;
mod restoring;
mod unit;
mod writing;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::File;
use std::io::Write;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::os::unix::net::{UnixDatagram, UnixStream};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread::{JoinHandle, ThreadId};
use std::time::{Duration, Instant};

use baseboard_core::fans::driver::SysfsDriver;
use baseboard_core::helper::{API_VERSION, INTERFACE, NAME, PATH};
use zbus::connection::Builder;
use zbus::{Connection, OwnedVariant, Variant, fdo};
use zruntime::sync::mpmc;

use crate::board::{Board, ReadOnly, Roots};
use crate::calls::Calls;
use crate::control::{Control, Refusal};
use crate::hardware::{Hardware, News};
use crate::life::End;
use crate::watchdog::Watchdog;
use crate::{life, service};
use bus::Bus;
use tree::{FEDORA, HWMON_NEXT};
pub use tree::{Tree, V1};

const PROPERTIES: &str = "org.freedesktop.DBus.Properties";
const DATA: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../data");

type Fields = HashMap<String, OwnedVariant>;

/// An empty folder, removed at the end of the test.
pub struct Folder(pub PathBuf);

impl Folder {
    pub fn new(test: &str) -> Self {
        let name = format!("baseboard-helper-{}-{test}", std::process::id());
        let dir = std::env::temp_dir().join(name);
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir(&dir).unwrap();
        Self(dir)
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

pub fn shipped_profiles() -> PathBuf {
    Path::new(DATA).join("boards")
}

/// The fake tree with the shipped profiles.
pub fn roots(tree: &Tree) -> Roots {
    Roots {
        sysfs: tree.root.clone(),
        boards: vec![shipped_profiles()],
        run: "/nonexistent".into(),
    }
}

fn board(tree: &Tree) -> Board {
    Board::load(&roots(tree))
}

/// How often the loop has a step in the tests.
const TICK: Duration = Duration::from_millis(50);

fn control(tree: &Tree) -> Control {
    Control::load(&roots(tree))
}

/// With a folder for what outlives the process, so that a channel can be
/// taken.
fn control_in(tree: &Tree, run: &Folder) -> Control {
    Control::load(&Roots {
        run: run.0.clone(),
        ..roots(tree)
    })
}

/// The owner of `control`, with no watchdog.
fn owner(control: Control, calls: &Calls) -> Hardware {
    owner_and_news(control, calls).0
}

fn owner_and_news(control: Control, calls: &Calls) -> (Hardware, mpmc::Receiver<News>) {
    let watchdog = Watchdog::at("/nonexistent".as_ref());
    let started = Hardware::start(control, calls.clone(), TICK, watchdog);
    let (hardware, news, _) = started.unwrap();
    (hardware, news)
}

/// The rest of the helper's life on `server`, in a thread of its own.
fn live(server: Connection, calls: Calls, idle: Duration) -> JoinHandle<End> {
    std::thread::spawn(move || {
        let (_tell, terminated) = mpsc::channel();
        let end = life::wait(&server, &calls, &terminated, idle, TICK);
        life::leave(server);
        end
    })
}

/// The helper on a private bus, and a client of it.
struct Helper {
    client: Connection,
    server: Connection,
    calls: Calls,
    bus: Bus,
}

impl Helper {
    /// `None` when the test is skipped.
    fn start(test: &str, control: Control) -> Option<Self> {
        let calls = Calls::default();
        Self::with(test, owner(control, &calls), calls)
    }

    fn with(test: &str, hardware: Hardware, calls: Calls) -> Option<Self> {
        let bus = Bus::session(test)?;
        let served = service::serve(bus.builder(), hardware, calls.clone());
        let server = zbus::block_on(served).unwrap();
        let client = connect(&bus);
        Some(Self {
            client,
            server,
            calls,
            bus,
        })
    }

    fn call(&self, interface: &str, method: &str) -> zbus::Result<zbus::Message> {
        call(&self.client, interface, method)
    }

    fn channels(&self) -> Vec<Fields> {
        let reply = self.call(INTERFACE, "GetChannels").unwrap();
        reply.body().deserialize().unwrap()
    }

    fn state(&self) -> Vec<Fields> {
        let reply = self.call(INTERFACE, "GetState").unwrap();
        reply.body().deserialize().unwrap()
    }

    fn properties(&self) -> Fields {
        let reply = zbus::block_on(self.client.call_method(
            Some(NAME),
            PATH,
            Some(PROPERTIES),
            "GetAll",
            &INTERFACE,
        ));
        reply.unwrap().body().deserialize().unwrap()
    }
}

fn connect(bus: &Bus) -> Connection {
    zbus::block_on(bus.builder().build()).unwrap()
}

fn call(client: &Connection, interface: &str, method: &str) -> zbus::Result<zbus::Message> {
    zbus::block_on(client.call_method(Some(NAME), PATH, Some(interface), method, &()))
}

/// Whether somebody has `name` on the bus.
fn owned(client: &Connection, name: &str) -> bool {
    let bus = "org.freedesktop.DBus";
    let path = "/org/freedesktop/DBus";
    zbus::block_on(client.call_method(Some(bus), path, Some(bus), "NameHasOwner", &name))
        .unwrap()
        .body()
        .deserialize()
        .unwrap()
}

fn fdo_error(result: zbus::Result<zbus::Message>) -> fdo::Error {
    match result {
        Err(zbus::Error::FDO(error)) => *error,
        other => panic!("no error of the bus: {other:?}"),
    }
}

/// A value as text, with its D-Bus type, e.g. `y 76`.
fn show(value: &Variant<'_>) -> String {
    match value {
        Variant::Str(text) => format!("s {text}"),
        Variant::U8(number) => format!("y {number}"),
        Variant::U32(number) => format!("u {number}"),
        Variant::Bool(flag) => format!("b {flag}"),
        Variant::Array(items) => {
            let items: Vec<String> = items.iter().map(show).collect();
            format!("a[{}]", items.join(", "))
        }
        Variant::Dict(items) => format!("dict of {}", items.iter().count()),
        other => panic!("unexpected {other:?}"),
    }
}

fn shown(fields: &Fields) -> BTreeMap<&str, String> {
    fields
        .iter()
        .map(|(name, value)| (name.as_str(), show(value)))
        .collect()
}

fn by_key<'a>(all: &'a [Fields], key: &str) -> BTreeMap<&'a str, String> {
    let wanted = format!("s {key}");
    all.iter()
        .map(shown)
        .find(|fields| fields["key"] == wanted)
        .unwrap_or_else(|| panic!("no channel {key}"))
}

/// The device of the board in the trees, relative to the root.
const DEVICE: &str = "devices/platform/nct6683.2592";

fn hwmon(tree: &Tree) -> PathBuf {
    tree.root.join(DEVICE).join("hwmon/hwmon7")
}

/// Replaces a file of the tree, which is read-only.
fn replace(path: &Path, content: &str) {
    let mode = std::fs::metadata(path).unwrap().permissions();
    std::fs::remove_file(path).unwrap();
    std::fs::write(path, content).unwrap();
    std::fs::set_permissions(path, mode).unwrap();
}

#[test]
fn properties() {
    let tree = Tree::new(V1, &[]);
    let Some(helper) = Helper::start("properties", control(&tree)) else {
        return;
    };
    let sha256sum = Command::new("sha256sum")
        .arg(shipped_profiles().join("ms-7e61.toml"))
        .output();
    let sum = String::from_utf8(sha256sum.unwrap().stdout).unwrap();
    let digest = sum.split_whitespace().next().unwrap();
    let version = env!("CARGO_PKG_VERSION");
    assert_eq!(
        shown(&helper.properties()),
        BTreeMap::from([
            ("ApiVersion", "u 2".to_owned()),
            ("HelperVersion", format!("s {version}")),
            ("BoardId", "s ms-7e61".to_owned()),
            ("ProfileDigest", format!("s {digest}")),
            ("DriverLevel", "s curves".to_owned()),
            ("Emergency", "b false".to_owned()),
            ("EmergencyReason", "dict of 0".to_owned()),
        ])
    );
}

/// The level follows the driver, whatever it is when asked.
#[test]
fn driver_level_of_each_driver() {
    for (name, level) in [
        (FEDORA, "read-only"),
        (HWMON_NEXT, "manual+curve-view"),
        (V1, "curves"),
    ] {
        let tree = Tree::new(name, &[]);
        assert_eq!(board(&tree).level().as_str(), level, "{name}");
    }
    let tree = Tree::new(V1, &["tryby-mieszane"]);
    assert_eq!(board(&tree).level().as_str(), "manual+curve-view");

    // The device comes and goes while the helper runs.
    let tree = Tree::new(V1, &[]);
    let board = board(&tree);
    let name = hwmon(&tree).join("name");
    replace(&name, "other\n");
    assert_eq!(board.level().as_str(), "read-only");
    replace(&name, "nct6687\n");
    assert_eq!(board.level().as_str(), "curves");
}

/// The methods that came with each `ApiVersion` (§3.5.3). A method that is
/// there needs its version: the app goes by it.
const METHODS: [(u32, &[&str]); 4] = [
    (1, &["GetChannels", "GetState"]),
    (
        2,
        &["SetManual", "SetAuto", "SetAllAuto", "AcknowledgeEmergency"],
    ),
    (3, &["GetEcCurve", "SetEcCurve", "RestoreOriginalCurve"]),
    (4, &["SetEcSource"]),
];

/// The methods of the version, the signals, and no property that can be set.
#[test]
fn interface() {
    let tree = Tree::new(V1, &[]);
    let Some(helper) = Helper::start("interface", control(&tree)) else {
        return;
    };
    let reply = helper.call("org.freedesktop.DBus.Introspectable", "Introspect");
    let xml: String = reply.unwrap().body().deserialize().unwrap();
    let start = xml
        .find(&format!("<interface name=\"{INTERFACE}\">"))
        .unwrap();
    let end = start + xml[start..].find("</interface>").unwrap();
    let interface = &xml[start..end];
    let names = |element: &str| -> Vec<&str> {
        let mut names: Vec<&str> = interface
            .split(&format!("<{element} name=\""))
            .skip(1)
            .map(|rest| rest.split('"').next().unwrap())
            .collect();
        names.sort_unstable();
        names
    };
    let (there, later): (Vec<_>, Vec<_>) = METHODS
        .iter()
        .flat_map(|(version, methods)| methods.iter().map(move |method| (*version, *method)))
        .partition(|(version, _)| *version <= API_VERSION);
    let mut there: Vec<&str> = there.into_iter().map(|(_, method)| method).collect();
    there.sort_unstable();
    assert_eq!(names("method"), there);
    assert_eq!(
        names("signal"),
        [
            "ChannelChanged",
            "ControlLost",
            "EmergencyCleared",
            "EmergencyEntered"
        ]
    );
    assert_eq!(names("property").len(), 7);
    assert_eq!(interface.matches("access=\"read\"").count(), 7);
    // §3.5.3 has what each of them takes and gives.
    for (method, arguments) in [
        ("SetManual", "name=\"key\" type=\"s\" direction=\"in\""),
        ("SetManual", "name=\"duty\" type=\"y\" direction=\"in\""),
        ("SetManual", "name=\"target\" type=\"y\" direction=\"out\""),
        ("SetAuto", "name=\"key\" type=\"s\" direction=\"in\""),
        ("ChannelChanged", "name=\"key\" type=\"s\""),
        ("ChannelChanged", "name=\"state\" type=\"a{sv}\""),
        ("EmergencyEntered", "name=\"sensor\" type=\"s\""),
        ("EmergencyEntered", "name=\"value_c\" type=\"d\""),
        ("EmergencyEntered", "name=\"threshold_c\" type=\"d\""),
        ("ControlLost", "name=\"key\" type=\"s\""),
        ("ControlLost", "name=\"reason\" type=\"s\""),
    ] {
        let start = interface.find(&format!(" name=\"{method}\"")).unwrap();
        let rest = &interface[start..];
        let end = rest.find("</method>").unwrap_or(rest.len());
        let end = rest.find("</signal>").map_or(end, |signal| signal.min(end));
        assert!(rest[..end].contains(arguments), "{method}: {arguments}");
    }

    assert_eq!(later.len(), 4);
    for (_, method) in later {
        let error = fdo_error(helper.call(INTERFACE, method));
        assert!(
            matches!(error, fdo::Error::UnknownMethod(_)),
            "{method}: {error:?}"
        );
    }
}

/// The fields of §3.5.3 for the channels whose values differ, on the driver
/// with manual mode and curves.
#[test]
fn channels() {
    let tree = Tree::new(V1, &[]);
    let Some(helper) = Helper::start("channels", control(&tree)) else {
        return;
    };
    let channels = helper.channels();
    let keys: Vec<String> = channels.iter().map(|c| show(&c["key"])).collect();
    assert_eq!(
        keys,
        [
            "s cpu1", "s pump1", "s sys1", "s sys2", "s sys3", "s sys4", "s ezconn"
        ]
    );
    let all = "a[s duty-read, s mode, s duty-write, s curve-read, s curve-write, s source-read]";
    assert_eq!(
        by_key(&channels, "sys1"),
        BTreeMap::from([
            ("key", "s sys1".to_owned()),
            ("role", "s sys".to_owned()),
            ("header", "s SYS_FAN1".to_owned()),
            ("number", "u 1".to_owned()),
            ("fan", "u 16".to_owned()),
            ("pwm", "u 16".to_owned()),
            ("controllable", "b true".to_owned()),
            ("read-only", "s ".to_owned()),
            ("min-duty", "y 0".to_owned()),
            ("verified", "b true".to_owned()),
            ("tested-writes", "a[s manual, s curve]".to_owned()),
            ("capabilities", all.to_owned()),
            ("curve-points", "u 7".to_owned()),
        ])
    );
    // 30 % and 50 %, as the BIOS rounds them (§3.5.1).
    let cpu = by_key(&channels, "cpu1");
    assert_eq!(cpu["min-duty"], "y 76");
    assert_eq!(cpu["role"], "s cpu");
    assert_eq!(cpu["controllable"], "b true");
    assert_eq!(cpu["read-only"], "s untested");
    assert_eq!(cpu["tested-writes"], "a[]");
    let pump = by_key(&channels, "pump1");
    assert_eq!(pump["min-duty"], "y 127");
    assert_eq!(pump["verified"], "b false");
    assert_eq!(pump["read-only"], "s untested");
    let ezconn = by_key(&channels, "ezconn");
    assert_eq!(ezconn["role"], "s aux");
    assert_eq!(ezconn["controllable"], "b false");
    assert_eq!(ezconn["read-only"], "s driver");
    assert_eq!(ezconn["capabilities"], "a[s duty-read]");
    assert_eq!(ezconn["curve-points"], "u 0");
}

/// Another driver whose device has the same name, with everything the right
/// one has, is neither controlled nor read (B9); it is not the profile's
/// device. The same for a profile that does not say which device it is.
#[test]
fn another_device_of_the_same_name() {
    let untouched = |control: &mut Control| {
        assert_eq!(control.board().id(), "ms-7e61");
        assert_eq!(control.board().level().as_str(), "read-only");
        for channel in control.channels() {
            assert_eq!(channel.read_only, Some(ReadOnly::Driver));
            assert!(!channel.controllable);
            assert_eq!(channel.capabilities.iter().count(), 0);
        }
        for state in control.states() {
            assert!(state.mode.is_none() && state.duty.is_none());
        }
        for key in ["sys1", "cpu1"] {
            let refused = control.set_manual(key, 100, Instant::now());
            assert_eq!(refused, Err(Refusal::NotSupported(ReadOnly::Driver)));
        }
    };
    let tree = Tree::new(V1, &[]);
    let mut right = control(&tree);
    assert_eq!(right.board().level().as_str(), "curves");
    assert!(!right.board().summary().contains("no hwmon device"));

    let other = tree.root.join("devices/platform/nct6687.2592");
    std::fs::rename(tree.root.join(DEVICE), &other).unwrap();
    let entry = tree.root.join("class/hwmon/hwmon7");
    std::fs::remove_file(&entry).unwrap();
    std::os::unix::fs::symlink(other.join("hwmon/hwmon7"), &entry).unwrap();
    assert_eq!(
        std::fs::read_to_string(entry.join("name")).unwrap(),
        "nct6687\n"
    );
    // Found while it was the right one, or not.
    untouched(&mut right);
    untouched(&mut control(&tree));
    let line = format!("no hwmon device nct6687 at {DEVICE}: read only");
    assert!(board(&tree).summary().contains(&line));
    // Also when the right place is there, for a device of another name.
    std::fs::create_dir(tree.root.join(DEVICE)).unwrap();
    untouched(&mut right);

    let tree = Tree::new(V1, &[]);
    let dir = tree.root.join("boards");
    std::fs::create_dir(&dir).unwrap();
    let text = std::fs::read_to_string(shipped_profiles().join("ms-7e61.toml")).unwrap();
    let without = text.replace(&format!("device = \"{DEVICE}\"\n"), "");
    assert_ne!(without, text);
    std::fs::write(dir.join("ms-7e61.toml"), without).unwrap();
    untouched(&mut Control::load(&Roots {
        boards: vec![dir],
        ..roots(&tree)
    }));
}

/// A driver loaded again makes new folders, with another number: the same
/// helper finds its device there, and nothing while it is away.
#[test]
fn driver_loaded_again() {
    let tree = Tree::new(V1, &[]);
    let mut control = control(&tree);
    let device = tree.root.join(DEVICE);
    let away = tree.root.join("away");
    let entry = |n: u8| tree.root.join(format!("class/hwmon/hwmon{n}"));
    let duty = |control: &mut Control| control.states()[2].duty.clone();
    assert_eq!(duty(&mut control), Some(Ok(98)));

    std::fs::rename(&device, &away).unwrap();
    std::fs::remove_file(entry(7)).unwrap();
    assert_eq!(duty(&mut control), None);
    assert_eq!(control.board().level().as_str(), "read-only");

    let made = Command::new("cp").arg("-a").args([&away, &device]).status();
    assert!(made.unwrap().success());
    std::fs::rename(device.join("hwmon/hwmon7"), device.join("hwmon/hwmon9")).unwrap();
    std::os::unix::fs::symlink(device.join("hwmon/hwmon9"), entry(9)).unwrap();
    assert_eq!(duty(&mut control), Some(Ok(98)));
    assert_eq!(control.board().level().as_str(), "curves");
}

/// Why a channel is read-only, in the order the reasons count.
#[test]
fn reasons_for_read_only() {
    let reasons = |board: &Board| -> Vec<(String, String)> {
        let driver = board.hwmon().map(SysfsDriver::new);
        board
            .channels(driver.as_ref().map(|driver| driver as _))
            .iter()
            .map(|c| {
                (
                    c.fan.key.clone(),
                    c.read_only.map_or("", |r| r.as_str()).to_owned(),
                )
            })
            .collect()
    };
    let of = |reasons: &[(String, String)], key: &str| {
        reasons.iter().find(|(k, _)| k == key).unwrap().1.clone()
    };

    // The driver of released kernels controls nothing.
    let fedora = Tree::new(FEDORA, &[]);
    assert!(
        reasons(&board(&fedora))
            .iter()
            .all(|(_, reason)| reason == "driver")
    );

    // Another PCB revision comes before everything else (B9).
    let tree = Tree::new(V1, &[]);
    let version = std::fs::canonicalize(tree.root.join("class/dmi/id"))
        .unwrap()
        .join("board_version");
    replace(&version, "2.0\n");
    let other_revision = board(&tree);
    assert_eq!(other_revision.id(), "ms-7e61");
    assert!(
        reasons(&other_revision)
            .iter()
            .all(|(_, reason)| reason == "revision")
    );
    replace(&version, "1.0\n");

    // A channel the driver controls and the profile does not allow.
    let dir = std::env::temp_dir().join(format!("baseboard-helper-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let text = std::fs::read_to_string(shipped_profiles().join("ms-7e61.toml")).unwrap();
    let start = text.find("key = \"sys1\"").unwrap();
    let end = start + text[start..].find("[[fan]]").unwrap();
    let without = text[start..end]
        .replace("controllable = true\n", "")
        .replace("tested_writes = [\"manual\", \"curve\"]", "");
    let changed = format!("{}{}{}", &text[..start], without, &text[end..]);
    std::fs::write(dir.join("ms-7e61.toml"), changed).unwrap();
    let admin = Board::load(&Roots {
        boards: vec![shipped_profiles(), dir.clone()],
        ..roots(&tree)
    });
    let admin_reasons = reasons(&admin);
    assert_eq!(of(&admin_reasons, "sys1"), "profile");
    assert_eq!(of(&admin_reasons, "sys2"), "");
    assert_eq!(of(&admin_reasons, "cpu1"), "untested");
    // The digest is of the file in use.
    assert_ne!(admin.digest(), board(&tree).digest());
    std::fs::remove_dir_all(dir).unwrap();

    // Without the device.
    replace(&hwmon(&tree).join("name"), "other\n");
    assert!(
        reasons(&board(&tree))
            .iter()
            .all(|(_, reason)| reason == "driver")
    );
}

#[test]
fn state() {
    let tree = Tree::new(V1, &[]);
    let Some(helper) = Helper::start("state", control(&tree)) else {
        return;
    };
    assert_eq!(
        by_key(&helper.state(), "sys1"),
        BTreeMap::from([
            ("key", "s sys1".to_owned()),
            ("mode", "s auto".to_owned()),
            ("duty", "y 98".to_owned()),
            ("controlled", "b false".to_owned()),
            ("emergency", "b false".to_owned()),
            ("curve-modified", "b false".to_owned()),
            ("lost", "s ".to_owned()),
        ])
    );
    // EZ Conn: a duty cycle, no mode.
    let states = helper.state();
    let ezconn = by_key(&states, "ezconn");
    assert_eq!(ezconn["mode"], "s unknown");
    assert_eq!(ezconn["duty"], "y 153");

    // Read at each call: another program's manual mode is seen, and is not
    // the helper's.
    let dir = hwmon(&tree);
    replace(&dir.join("pwm16_enable"), "1\n");
    replace(&dir.join("pwm16"), "0\n");
    let states = helper.state();
    let sys1 = by_key(&states, "sys1");
    assert_eq!(sys1["mode"], "s manual");
    assert_eq!(sys1["duty"], "y 0");
    assert_eq!(sys1["controlled"], "b false");

    // A failed read: no duty cycle, and the mode is not known.
    replace(&dir.join("pwm16_enable"), "garbage\n");
    replace(&dir.join("pwm16"), "garbage\n");
    let states = helper.state();
    let sys1 = by_key(&states, "sys1");
    assert_eq!(sys1["mode"], "s unknown");
    assert!(!sys1.contains_key("duty"));
    assert_eq!(by_key(&states, "sys2")["mode"], "s auto");
}

/// No board the helper has a profile for: nothing to control, and no error.
#[test]
fn without_a_profile() {
    let tree = Tree::new(V1, &[]);
    let control = Control::load(&Roots {
        boards: Vec::new(),
        ..roots(&tree)
    });
    let Some(helper) = Helper::start("without_a_profile", control) else {
        return;
    };
    let properties = helper.properties();
    let shown = shown(&properties);
    assert_eq!(shown["BoardId"], "s ");
    assert_eq!(shown["ProfileDigest"], "s ");
    assert_eq!(shown["DriverLevel"], "s read-only");
    assert_eq!(helper.channels().len(), 0);
    assert_eq!(helper.state().len(), 0);
}

type Snapshot = BTreeMap<PathBuf, (u32, i64, i64, Vec<u8>)>;

/// Every file and link of a tree: mode, times and content.
fn snapshot(root: &Path) -> Snapshot {
    let mut all = BTreeMap::new();
    let mut folders = vec![root.to_owned()];
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(&folder).unwrap() {
            let path = entry.unwrap().path();
            let meta = path.symlink_metadata().unwrap();
            let content = if meta.is_file() {
                std::fs::read(&path).unwrap_or_default()
            } else {
                Vec::new()
            };
            if meta.is_dir() {
                folders.push(path.clone());
            }
            let changed = (meta.mode(), meta.mtime_nsec(), meta.ctime_nsec(), content);
            all.insert(path, changed);
        }
    }
    all
}

/// The files of `tree` with another content than in `before`, by their
/// names.
fn changed(tree: &Tree, before: &Snapshot) -> Vec<String> {
    let name = |path: &Path| path.file_name().unwrap().to_str().unwrap().to_owned();
    let after = snapshot(&tree.root);
    assert_eq!(after.len(), before.len(), "a file came or went");
    let changed = after.iter().filter(|(path, now)| before[*path].3 != now.3);
    changed.map(|(path, _)| name(path)).collect()
}

/// What reads changes nothing under sysfs, also where every file can be
/// written, and neither does a call without its arguments.
#[test]
fn nothing_is_written() {
    let tree = Tree::new(V1, &[]);
    for path in snapshot(&tree.root).keys() {
        if path.symlink_metadata().unwrap().is_file() {
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o666)).unwrap();
        }
    }
    let before = snapshot(&tree.root);
    let Some(helper) = Helper::start("nothing_is_written", control(&tree)) else {
        return;
    };
    helper.properties();
    helper.channels();
    helper.state();
    for method in ["SetManual", "SetAuto"] {
        let error = fdo_error(helper.call(INTERFACE, method));
        assert!(matches!(error, fdo::Error::InvalidArgs(_)), "{error:?}");
    }
    assert_eq!(snapshot(&tree.root), before);
}

/// Reading asks polkit nothing: here polkit hangs on every question, and
/// the helper still answers.
#[test]
fn reading_never_asks_polkit() {
    let tree = Tree::new(V1, &[]);
    let Some(helper) = Helper::start("reading_never_asks_polkit", control(&tree)) else {
        return;
    };
    let Some(_mock) = polkit::Mock::start(&helper.bus, "reading_never_asks_polkit") else {
        return;
    };
    polkit::Mock::call(&helper.client, "SimulateHang", &true);
    helper.properties();
    helper.channels();
    helper.state();
    let hanging = polkit::Mock::call(&helper.client, "HaveHangingCalls", &());
    let asked: bool = hanging.body().deserialize().unwrap();
    assert!(!asked);
}

/// A file of the tree whose reading hangs, as the controller of the board
/// can, until [`Hang::end`] or at the latest for [`Hang::LIMIT`]: a test
/// that waits for what hangs fails then.
struct Hang {
    path: PathBuf,
    /// The other end of the file, once somebody reads it: the read hangs
    /// as long as this is open and nothing is written.
    writer: Arc<Mutex<Option<File>>>,
}

impl Hang {
    const LIMIT: Duration = Duration::from_secs(8);

    fn at(path: PathBuf) -> Self {
        std::fs::remove_file(&path).unwrap();
        let made = Command::new("mkfifo").arg(&path).status().unwrap();
        assert!(made.success());
        let hang = Self {
            path: path.clone(),
            writer: Arc::default(),
        };
        let writer = hang.writer.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Self::LIMIT);
            // Who reads the file gets its end.
            drop(writer.lock().map(|mut writer| writer.take()));
            drop(Self::other_end(&path));
        });
        hang
    }

    /// Fails while nobody reads the file.
    fn other_end(path: &Path) -> std::io::Result<File> {
        const O_NONBLOCK: i32 = 0o4000;
        let mut writer = File::options();
        writer.write(true).custom_flags(O_NONBLOCK).open(path)
    }

    /// Returns once somebody reads the file; the read goes on hanging.
    fn reached(&self) {
        let start = Instant::now();
        let mut writer = self.writer.lock().unwrap();
        while writer.is_none() {
            assert!(start.elapsed() < Self::LIMIT, "nobody reads the file");
            *writer = Self::other_end(&self.path).ok();
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    /// Returns once somebody reads the file, who then gets `content`.
    fn end(&self, content: &str) {
        self.reached();
        let writer = self.writer.lock().unwrap().take();
        writer.unwrap().write_all(content.as_bytes()).unwrap();
    }
}

/// A read that hangs holds up neither the bus nor what needs no hardware;
/// what does need it waits for its turn, also `GetChannels`, which does not
/// read the file itself and would be answered before the read.
#[test]
fn hanging_read() {
    let tree = Tree::new(V1, &[]);
    let hang = Hang::at(hwmon(&tree).join("pwm16"));
    let Some(helper) = Helper::start("hanging_read", control(&tree)) else {
        return;
    };
    let state = {
        let client = helper.client.clone();
        std::thread::spawn(move || call(&client, INTERFACE, "GetState"))
    };
    hang.reached();
    let channels = {
        let client = connect(&helper.bus);
        std::thread::spawn(move || call(&client, INTERFACE, "GetChannels"))
    };
    std::thread::sleep(Duration::from_millis(300));
    let start = Instant::now();
    let other = connect(&helper.bus);
    call(&other, "org.freedesktop.DBus.Peer", "Ping").unwrap();
    let version = zbus::block_on(other.call_method(
        Some(NAME),
        PATH,
        Some(PROPERTIES),
        "Get",
        &(INTERFACE, "ApiVersion"),
    ));
    let version: OwnedVariant = version.unwrap().body().deserialize().unwrap();
    assert_eq!(show(&version), "u 2");
    assert!(start.elapsed() < Hang::LIMIT / 2, "{:?}", start.elapsed());
    assert!(!state.is_finished() && !channels.is_finished());

    hang.end("98\n");
    let states: Vec<Fields> = state.join().unwrap().unwrap().body().deserialize().unwrap();
    assert_eq!(by_key(&states, "sys1")["duty"], "y 98");
    channels.join().unwrap().unwrap();
}

/// The hardware has one owner: its jobs come one after another, in one
/// thread, however many ask at once.
#[test]
fn one_job_at_a_time() {
    let tree = Tree::new(V1, &[]);
    let hardware = owner(control(&tree), &Calls::default());
    let inside = Arc::new(AtomicUsize::new(0));
    let most = Arc::new(AtomicUsize::new(0));
    let job = || {
        let (inside, most) = (inside.clone(), most.clone());
        move |control: &mut Control| {
            most.fetch_max(inside.fetch_add(1, Ordering::SeqCst) + 1, Ordering::SeqCst);
            assert_eq!(control.board().id(), "ms-7e61");
            std::thread::sleep(Duration::from_millis(1));
            inside.fetch_sub(1, Ordering::SeqCst);
            std::thread::current().id()
        }
    };
    let threads: HashSet<ThreadId> = std::thread::scope(|scope| {
        let callers: Vec<_> = (0..8)
            .map(|_| {
                let jobs: Vec<_> = (0..20).map(|_| job()).collect();
                let hardware = &hardware;
                scope.spawn(move || -> Vec<ThreadId> {
                    jobs.into_iter()
                        .map(|job| {
                            let call = Calls::default().begin().unwrap();
                            zbus::block_on(hardware.ask(&call, job)).unwrap()
                        })
                        .collect()
                })
            })
            .collect();
        callers
            .into_iter()
            .flat_map(|caller| caller.join().unwrap())
            .collect()
    });
    assert_eq!(most.load(Ordering::SeqCst), 1);
    assert_eq!(threads.len(), 1);
    assert!(!threads.contains(&std::thread::current().id()));
}

/// The owner ends after the jobs it has got, and does none after that.
#[test]
fn jobs_before_the_end_are_done() {
    let tree = Tree::new(V1, &[]);
    let watchdog = Watchdog::at("/nonexistent".as_ref());
    let started = Hardware::start(control(&tree), Calls::default(), TICK, watchdog);
    let (hardware, _, owner) = started.unwrap();
    let call = Calls::default().begin().ok().unwrap();
    let (go, wait) = mpsc::channel::<()>();
    let slow = {
        let hardware = hardware.clone();
        let call = Calls::default().begin().ok().unwrap();
        let job = move |_: &mut Control| wait.recv().is_ok();
        std::thread::spawn(move || zbus::block_on(hardware.ask(&call, job)))
    };
    std::thread::sleep(TICK * 4);
    hardware.end();
    let late = {
        let hardware = hardware.clone();
        let call = Calls::default().begin().ok().unwrap();
        std::thread::spawn(move || zbus::block_on(hardware.ask(&call, |_| ())))
    };
    std::thread::sleep(TICK * 4);
    assert!(!slow.is_finished() && !owner.is_finished());
    go.send(()).unwrap();
    assert!(slow.join().unwrap().unwrap());
    assert!(late.join().unwrap().is_err());
    owner.join().unwrap();
    assert!(zbus::block_on(hardware.ask(&call, |_| ())).is_err());
}

/// The helper ends after a while without a call, and not before.
#[test]
fn ends_when_idle() {
    let tree = Tree::new(V1, &[]);
    let Some(helper) = Helper::start("ends_when_idle", control(&tree)) else {
        return;
    };
    let Helper {
        client,
        server,
        calls,
        bus,
    } = helper;
    let idle = Duration::from_millis(1500);
    let running = live(server, calls, idle);
    // Calls keep it there for longer than it would stay without them.
    let start = Instant::now();
    while start.elapsed() < idle * 2 {
        call(&client, INTERFACE, "GetState").unwrap();
        std::thread::sleep(idle / 5);
    }
    let last = Instant::now();
    assert_eq!(running.join().unwrap(), End::Idle);
    assert!(last.elapsed() >= idle / 2, "{:?}", last.elapsed());
    let error = fdo_error(call(&client, INTERFACE, "GetState"));
    assert!(matches!(error, fdo::Error::ServiceUnknown(_)), "{error:?}");
    drop(bus);
}

/// A bus that goes away ends the helper at once, not after the idle time.
#[test]
fn ends_with_the_bus() {
    let tree = Tree::new(V1, &[]);
    let Some(helper) = Helper::start("ends_with_the_bus", control(&tree)) else {
        return;
    };
    let Helper {
        server, calls, bus, ..
    } = helper;
    let running = live(server, calls.clone(), Duration::from_secs(60));
    drop(bus);
    let start = Instant::now();
    assert_eq!(running.join().unwrap(), End::BusGone);
    assert!(start.elapsed() < Duration::from_secs(30));
    assert!(calls.begin().is_err());
}

/// One message that zbus does not expect does not cut the helper off: with a
/// header field that nobody knows (RUSTSEC-2026-0724), of an unknown type, or
/// with an invalid name (GHSA-v9rf-3vmw-55xv). Which of them a bus passes on
/// depends on the bus, so they get in between it and the helper.
#[test]
fn unexpected_messages() {
    let Some(bus) = Bus::session("unexpected_messages") else {
        return;
    };
    let path = bus.address().split(['=', ',']).nth(1).unwrap();
    let daemon = UnixStream::connect(path).unwrap();
    let (mut between, stream) = UnixStream::pair().unwrap();
    for (from, to) in [(&between, &daemon), (&daemon, &between)] {
        let (mut from, mut to) = (from.try_clone().unwrap(), to.try_clone().unwrap());
        std::thread::spawn(move || std::io::copy(&mut from, &mut to));
    }
    let tree = Tree::new(V1, &[]);
    let calls = Calls::default();
    let hardware = owner(control(&tree), &calls);
    let served = service::serve(Builder::unix_stream(stream), hardware, calls.clone());
    let running = live(
        zbus::block_on(served).unwrap(),
        calls,
        Duration::from_secs(60),
    );
    let client = bus.builder().method_timeout(Duration::from_secs(5)).build();
    let client = zbus::block_on(client).unwrap();
    call(&client, INTERFACE, "GetState").unwrap();

    let message = zbus::Message::signal(PATH, INTERFACE, "Unknown");
    let message = message.destination(NAME).build(&()).unwrap();
    let find = |part: &[u8]| {
        let mut parts = message.data().windows(part.len());
        parts.position(|bytes| bytes == part).unwrap()
    };
    let changes = [
        // The code of the destination, before its type.
        ("header field", find(&[6, 1, b's', 0]), 200),
        ("type", 1, 200),
        ("name", find(b"Unknown"), b'.'),
    ];
    for (what, place, byte) in changes {
        let mut message = message.data().to_vec();
        message[place] = byte;
        between.write_all(&message).unwrap();
        let answer = call(&client, INTERFACE, "GetState");
        answer.unwrap_or_else(|error| panic!("cut off by the {what}: {error}"));
    }
    assert!(!running.is_finished());
}

/// The policy file of the bus: only its user may be the helper; everybody
/// may read, and nothing else goes to it.
#[test]
fn bus_policy() {
    let policy =
        std::fs::read_to_string(Path::new(DATA).join("dbus").join(format!("{NAME}.conf"))).unwrap();
    assert_eq!(policy.matches("<policy user=\"root\">").count(), 1);
    assert_eq!(policy.matches("own=").count(), 1);
    let for_user = |user: &str| policy.replace("user=\"root\"", &format!("user=\"{user}\""));
    let uid = std::fs::metadata("/proc/self").unwrap().uid();
    let tree = Tree::new(V1, &[]);

    // Not this user's name.
    let other = if uid == 65534 { 0 } else { 65534 };
    let Some(bus) = Bus::system("bus_policy", &for_user(&other.to_string())) else {
        return;
    };
    let serve = |bus: &Bus| {
        let calls = Calls::default();
        let hardware = owner(control(&tree), &calls);
        zbus::block_on(service::serve(bus.builder(), hardware, calls))
    };
    assert!(serve(&bus).is_err());
    drop(bus);

    let Some(bus) = Bus::system("bus_policy", &for_user(&uid.to_string())) else {
        return;
    };
    let server = serve(&bus).unwrap();
    let client = connect(&bus);
    call(&client, INTERFACE, "GetChannels").unwrap();
    call(&client, "org.freedesktop.DBus.Introspectable", "Introspect").unwrap();
    call(&client, "org.freedesktop.DBus.Peer", "Ping").unwrap();
    let error = fdo_error(call(&client, "org.example.Other", "Anything"));
    assert!(matches!(error, fdo::Error::AccessDenied(_)), "{error:?}");
    drop(server);
}

/// The socket systemd gives a unit with a watchdog.
struct Notify {
    path: PathBuf,
    socket: UnixDatagram,
}

impl Notify {
    fn new(test: &str) -> Self {
        let file = format!("baseboard-helper-{test}-{}", std::process::id());
        let path = std::env::temp_dir().join(file);
        let _ = std::fs::remove_file(&path);
        let socket = UnixDatagram::bind(&path).unwrap();
        Self { path, socket }
    }

    fn watchdog(&self) -> Watchdog {
        Watchdog::at(self.path.as_os_str())
    }

    /// Whether the helper says within `wait` that it is alive.
    fn alive(&self, wait: Duration) -> bool {
        self.socket.set_read_timeout(Some(wait)).unwrap();
        let mut buffer = [0; 64];
        let Ok(length) = self.socket.recv(&mut buffer) else {
            return false;
        };
        assert_eq!(&buffer[..length], b"WATCHDOG=1");
        true
    }

    /// How often the helper has said so since it was last asked.
    fn said(&self) -> u32 {
        let mut said = 0;
        while self.alive(Duration::from_millis(1)) {
            said += 1;
        }
        said
    }
}

impl Drop for Notify {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

#[test]
fn watchdog_datagram() {
    let notify = Notify::new("datagram");
    notify.watchdog().ping();
    assert!(notify.alive(Duration::from_secs(5)));
    // Nobody listens: nothing happens.
    Watchdog::at("@baseboard-helper-nobody".as_ref()).ping();
    // Nobody takes them: the queue is full, and the loop goes on.
    let watchdog = notify.watchdog();
    let (done, all) = mpsc::channel();
    std::thread::spawn(move || {
        (0..10_000).for_each(|_| watchdog.ping());
        let _ = done.send(());
    });
    all.recv_timeout(Duration::from_secs(5)).unwrap();
}

/// The loop itself says that the helper is alive: when it hangs, nothing
/// does, though the bus still gets its answers (B13).
#[test]
fn hanging_loop_stops_the_watchdog() {
    let tree = Tree::new(V1, &[]);
    let hang = Hang::at(hwmon(&tree).join("pwm16"));
    let notify = Notify::new("loop");
    let calls = Calls::default();
    let started = Hardware::start(control(&tree), calls.clone(), TICK, notify.watchdog());
    let (hardware, _, _owner) = started.unwrap();
    let Some(helper) = Helper::with("hanging_loop_stops_the_watchdog", hardware, calls) else {
        return;
    };
    // Without a call, and with more calls than the loop has steps.
    let wait = TICK * 20;
    assert!(notify.alive(wait) && notify.alive(wait));
    notify.said();
    let start = Instant::now();
    while start.elapsed() < TICK * 10 {
        helper.channels();
    }
    let said = notify.said();
    assert!((3..=11).contains(&said), "{said}");
    let state = {
        let client = helper.client.clone();
        std::thread::spawn(move || call(&client, INTERFACE, "GetState"))
    };
    std::thread::sleep(TICK * 4);
    notify.said();
    assert!(!notify.alive(wait), "a hanging loop says it is alive");
    call(&helper.client, "org.freedesktop.DBus.Peer", "Ping").unwrap();

    hang.end("98\n");
    state.join().unwrap().unwrap();
    assert!(notify.alive(wait));
}

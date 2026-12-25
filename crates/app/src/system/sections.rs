// SPDX-License-Identifier: GPL-3.0-or-later

//! The groups of the System page and of its two views as data (§5.4, D64,
//! D67), every line in words before any widget, so that tests check them
//! without a display; and the state of the page for its status row.

use baseboard_core::board::{Detection, Dmi, board_name, code_label};
use baseboard_core::fans::driver::DriverLevel;
use baseboard_core::helper;
use baseboard_core::profile::Profile;
use baseboard_core::readings::marketing_name;
use baseboard_core::system::{
    self, Bios, Disk, GraphicsCard, Manufacturer, MemoryModule, MemorySlot, ModuleOrigin,
    NetworkCard, PciId, SystemInfo, short_cpu_name,
};
use baseboard_core::units;
use gettextrs::{gettext, ngettext, pgettext};
use gtk::glib;

use super::{FileKind, SkippedFile};
use crate::alert;
use crate::config;
use crate::layout::Place;
use crate::libsensors;
use crate::sensors::Choice;

/// What the page shows besides the data it reads.
#[derive(Debug, Clone, Copy, Default)]
pub struct Extras<'a> {
    /// How the Overview reads the sensors; `None` before its first sample.
    pub source: Option<&'a Choice>,
    pub skipped: &'a [SkippedFile],
    /// The system helper; `None` before its first answer.
    pub helper: Option<&'a helper::State>,
}

/// One group of the page.
#[derive(Debug, Clone, PartialEq)]
pub struct Section {
    pub title: String,
    pub description: Option<String>,
    /// Never empty: a section without data has a "No data" line.
    pub lines: Vec<Line>,
    /// Its column in a wide window.
    pub place: Place,
}

/// One row: a name and its value, both read by screen readers.
#[derive(Debug, Clone, PartialEq)]
pub struct Line {
    pub title: String,
    pub value: String,
    pub style: Style,
    pub status: Option<Status>,
    /// A path or a command, set in a monospace font.
    pub monospace: bool,
    /// Paths under a value in words, one in a line.
    pub paths: Option<String>,
    /// The icon of a part of the computer in the short list (D67).
    pub icon: Option<&'static str>,
    /// What the row unfolds, if anything.
    pub folded: Vec<Line>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Style {
    /// A name and its value next to it, as in "About" of GNOME Settings:
    /// the short list of the computer.
    Value,
    /// A field and its value; the value stands out.
    Property,
    /// A thing and its details, e.g. a disk.
    Item,
    /// "No data" in place of what a section would show.
    NoData,
}

/// An icon before the row; the text says the same.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Ok,
    Warning,
    /// Neither: something to know, e.g. readings straight from sysfs. In a
    /// group of checks every row has an icon, so that the texts line up.
    Info,
}

impl Line {
    fn property(title: String, value: Option<String>) -> Self {
        Self {
            title,
            value: value.unwrap_or_else(no_data),
            style: Style::Property,
            status: None,
            monospace: false,
            paths: None,
            icon: None,
            folded: Vec::new(),
        }
    }

    fn item(title: String, value: String) -> Self {
        Self {
            style: Style::Item,
            ..Self::property(title, Some(value))
        }
    }

    fn value(title: String, value: Option<String>) -> Self {
        Self {
            style: Style::Value,
            ..Self::property(title, value)
        }
    }

    fn no_data() -> Self {
        Self {
            title: no_data(),
            value: String::new(),
            style: Style::NoData,
            status: None,
            monospace: false,
            paths: None,
            icon: None,
            folded: Vec::new(),
        }
    }

    fn status(self, status: Option<Status>) -> Self {
        Self { status, ..self }
    }

    fn icon(self, icon: &'static str) -> Self {
        Self {
            icon: Some(icon),
            ..self
        }
    }

    fn monospace(self) -> Self {
        Self {
            monospace: true,
            ..self
        }
    }
}

fn no_data() -> String {
    gettext("No data")
}

/// A group in the column with fewer rows so far; its title counts as one.
fn section(title: String, description: Option<String>, mut lines: Vec<Line>) -> Section {
    if lines.is_empty() {
        lines.push(Line::no_data());
    }
    Section {
        place: Place::Balanced(lines.len() + 1),
        title,
        description,
        lines,
    }
}

impl Section {
    fn at(self, place: Place) -> Self {
        Self { place, ..self }
    }
}

/// The groups of the three views of the page (D64), in the order of the
/// mockup. Every line is in "Diagnostics" or "Technical Details"; the short
/// list repeats the main ones in plain words.
#[derive(Debug, Clone, PartialEq)]
pub struct Views {
    pub summary: Vec<Section>,
    pub diagnostics: Vec<Section>,
    pub details: Vec<Section>,
}

/// `alerts` are warnings of the readings from the Overview (a rail outside
/// its tolerance, a stopped CPU fan), already in words.
pub fn views(
    dmi: &Dmi,
    detection: &Detection,
    info: &SystemInfo,
    extras: Extras,
    alerts: &[String],
) -> Views {
    let mut details = vec![
        board(dmi, detection.profile()),
        bios(&info.bios),
        processor_and_system(info),
        memory(info.memory.as_deref()),
    ];
    details.extend(graphics(&info.graphics));
    details.push(disks(&info.disks));
    details.push(network(&info.network));

    let mut diagnostics = Vec::new();
    if !alerts.is_empty() {
        diagnostics.push(readings(alerts));
    }
    diagnostics.push(sensors_and_fans(detection, info, extras));
    diagnostics.push(section(
        gettext("Board Profile"),
        None,
        vec![profile_line(detection)],
    ));
    if !extras.skipped.is_empty() {
        diagnostics.push(skipped_files(extras.skipped));
    }

    Views {
        summary: summary(dmi, detection.profile(), info),
        diagnostics,
        details,
    }
}

/// The warnings of the readings, as the Overview gives them.
fn readings(alerts: &[String]) -> Section {
    section(
        gettext("Readings"),
        None,
        alerts
            .iter()
            .map(|alert| Line::item(alert.clone(), String::new()).status(Some(Status::Warning)))
            .collect(),
    )
}

/// The short list on top of the page (D64, D67): the computer in plain
/// words, each part with its icon, and the system on the left; its disks
/// and network cards on the right in a wide window.
fn summary(dmi: &Dmi, profile: Option<&Profile>, info: &SystemInfo) -> Vec<Section> {
    const GRAPHICS: &str = "baseboard-graphics-card-symbolic";
    let mut computer = vec![
        Line::value(gettext("Motherboard"), board_name(dmi, profile))
            .icon("baseboard-board-symbolic"),
        Line::value(gettext("BIOS"), bios_version(&info.bios)).icon("baseboard-firmware-symbolic"),
        Line::value(
            gettext("Processor"),
            info.cpu
                .as_deref()
                .map(|cpu| short_cpu_name(cpu).to_owned()),
        )
        .icon("baseboard-processor-symbolic"),
        Line::value(
            pgettext("system memory", "Memory"),
            memory_total(info.memory.as_deref()),
        )
        .icon("baseboard-memory-symbolic"),
    ];
    if info.graphics.is_empty() {
        computer.push(Line::value(gettext("Graphics card"), None).icon(GRAPHICS));
    }
    computer.extend(info.graphics.iter().map(|card| {
        Line::value(
            gettext("Graphics card"),
            card.name
                .as_deref()
                .map(|name| marketing_name(name).to_owned()),
        )
        .icon(GRAPHICS)
    }));
    let disks = info
        .disks
        .iter()
        .map(|disk| {
            let mut size = glib::format_size(disk.size_bytes).to_string();
            if disk.removable {
                size = format!("{size} · {}", gettext("removable"));
            }
            Line::value(
                disk.model.clone().unwrap_or_else(|| disk.name.clone()),
                Some(size),
            )
            .icon("baseboard-disk-symbolic")
        })
        .collect();
    let network = info
        .network
        .iter()
        .map(|card| {
            let name = card.name.as_deref().map_or_else(
                || gettext("Unknown network card"),
                |name| marketing_name(name).to_owned(),
            );
            // Computers in a network for a wired card, the arcs of Wi-Fi
            // for a wireless one (D77).
            let icon = if card.wireless {
                "baseboard-network-wireless-symbolic"
            } else {
                "baseboard-network-wired-symbolic"
            };
            Line::value(name, Some(String::new())).icon(icon)
        })
        .collect();
    vec![
        // Translators: the group of the board, processor, memory and
        // graphics on the System page.
        section(gettext("This Computer"), None, computer).at(Place::Left),
        section(gettext("Disks"), None, disks).at(Place::Right),
        // Translators: the group of the network cards on the System page.
        section(gettext("Network"), None, network).at(Place::Right),
        section(
            String::new(),
            None,
            vec![Line::value(gettext("System"), info.os.clone())],
        )
        .at(Place::Left),
    ]
}

/// All memory in one line: the size, the type and the speed where all
/// modules share them, e.g. "32,0 GiB DDR5 · 6000 MT/s".
fn memory_total(slots: Option<&[MemorySlot]>) -> Option<String> {
    let modules: Vec<&MemoryModule> = slots?.iter().filter_map(|s| s.module.as_ref()).collect();
    let first = modules.first()?;
    let total = modules.iter().map(|m| m.size_bytes).sum();
    let size = glib::format_size_full(total, glib::FormatSizeFlags::IEC_UNITS).to_string();
    let shared = |value: fn(&MemoryModule) -> Option<String>| {
        value(first).filter(|v| modules.iter().all(|m| value(m).as_ref() == Some(v)))
    };
    let mut parts = vec![match shared(|m| m.kind.clone()) {
        Some(kind) => format!("{size} {kind}"),
        None => size,
    }];
    parts.extend(shared(|m| m.configured_speed_mts.map(units::megatransfers)));
    Some(parts.join(" · "))
}

/// The state of the page in one row (D64): what needs attention, or that
/// all works; a system that only reads the fans, or a board without a
/// profile, is information, not a problem (D60).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Health {
    Fine(String),
    Limited(String),
    Attention(Vec<String>),
}

pub fn health(
    detection: &Detection,
    info: &SystemInfo,
    extras: Extras,
    alerts: &[String],
) -> Health {
    let mut problems = alerts.to_vec();
    let driver = info.fan_driver;
    if let Some(profile) = detection.profile() {
        if !driver.loaded {
            problems.push(gettext("The nct6683 driver is not loaded"));
        } else if !driver.device {
            problems.push(
                gettext("The nct6683 driver is loaded but found no {} chip")
                    .replace("{}", &profile.hwmon.name),
            );
        }
    }
    if let Detection::UnverifiedRevision { revision, .. } = detection {
        problems.push(unverified_revision(*revision));
    }
    if info.fan_programs.as_deref().is_some_and(|p| !p.is_empty()) {
        problems.push(gettext("Other fan control programs are running"));
    }
    if !extras.skipped.is_empty() {
        let count = u32::try_from(extras.skipped.len()).unwrap_or(u32::MAX);
        problems.push(
            ngettext(
                "{} file skipped because of errors",
                "{} files skipped because of errors",
                count,
            )
            .replace("{}", &count.to_string()),
        );
    }
    if !problems.is_empty() {
        return Health::Attention(problems);
    }
    match (detection.profile(), driver.level) {
        (None, _) => Health::Limited(no_profile()),
        (Some(_), Some(DriverLevel::ReadOnly)) => Health::Limited(read_only_fans()),
        // Without libsensors nothing reads its configuration (D163).
        _ if matches!(extras.source, Some(Choice::Sysfs { .. })) => {
            Health::Fine(gettext("No problems with the sensors or driver"))
        }
        _ => Health::Fine(gettext(
            "No problems with the sensors, driver or configuration",
        )),
    }
}

/// The status row: its icon and style, title and the line under it, in the
/// words of the status sentence of the Overview (D67): the most important
/// problem with how many more there are.
pub(super) fn status_texts(health: &Health) -> (&'static str, &'static str, String, String) {
    match health {
        Health::Fine(what) => (
            "baseboard-ok-symbolic",
            "success",
            alert::everything_fine(),
            what.clone(),
        ),
        Health::Limited(why) => (
            "help-about-symbolic",
            "dimmed",
            alert::readings_work(),
            why.clone(),
        ),
        Health::Attention(problems) => {
            let first = problems.first().cloned().unwrap_or_default();
            let more = u32::try_from(problems.len().saturating_sub(1)).unwrap_or(u32::MAX);
            let line = if more == 0 {
                String::new()
            } else {
                alert::more_problems(more)
            };
            ("dialog-warning-symbolic", "warning", first, line)
        }
    }
}

/// The files left out at start, which the page names with the reason.
fn skipped_files(files: &[SkippedFile]) -> Section {
    let lines = files
        .iter()
        .map(|file| {
            let kind = match file.kind {
                FileKind::Profile => gettext("Board profile"),
                FileKind::Labels => gettext("Custom names"),
            };
            Line::item(
                crate::preferences::home_relative(&file.path),
                format!("{kind} · {}", file.reason),
            )
            .status(Some(Status::Warning))
        })
        .collect();
    section(
        gettext("Skipped Files"),
        Some(gettext(
            "Baseboard skipped these files because of errors and works without them.",
        )),
        lines,
    )
}

// The texts about the board's profile and the driver, one for each state,
// here and on the Fans page.

fn unverified_revision(revision: Option<u8>) -> String {
    match revision {
        // Translators: {} is the PCB revision of the board, a digit.
        // Baseboard only reads the fans then.
        Some(revision) => gettext("PCB revision {} is not verified: read only")
            .replace("{}", &revision.to_string()),
        // Translators: Baseboard only reads the fans then.
        None => gettext("Unknown PCB revision: read only"),
    }
}

pub fn no_profile() -> String {
    gettext("No profile for this board")
}

// A driver without fan control (§5.5.3): on the Fans page, in the status
// row of the System page and in Diagnostics. No kernel version before the
// changes are in a released kernel (D41).
pub fn read_only_fans() -> String {
    gettext(
        // Translators: on the Fans page, the System page and in Diagnostics
        // when the kernel driver can only read the fans.
        "This system can only read the fans for now. Fan control is coming in a future Linux \
         version.",
    )
}

fn board(dmi: &Dmi, profile: Option<&Profile>) -> Section {
    let code = dmi.board_code().map(|code| code_label(&code));
    let code = match (code, dmi.pcb_revision()) {
        (Some(code), Some(revision)) => Some(
            // Translators: the board code and the PCB revision, e.g.
            // "MS-7E61, revision 1".
            gettext("{code}, revision {revision}")
                .replace("{code}", &code)
                .replace("{revision}", &revision.to_string()),
        ),
        (code, _) => code,
    };
    section(
        gettext("Motherboard"),
        None,
        vec![
            Line::property(gettext("Model"), board_name(dmi, profile)),
            Line::property(gettext("Manufacturer"), dmi.board_vendor.clone()),
            Line::property(gettext("Board code and PCB revision"), code),
        ],
    )
}

/// The board profile: what it allows as the title, its file or why there
/// is none below.
fn profile_line(detection: &Detection) -> Line {
    let file = |profile: &Profile| {
        // Translators: {} is the file name of the board profile, e.g.
        // ms-7e61.toml.
        gettext("Board profile: {}").replace("{}", &format!("{}.toml", profile.id))
    };
    match detection {
        Detection::Supported(profile) => {
            Line::item(gettext("Verified for this PCB revision"), file(profile))
                .status(Some(Status::Ok))
        }
        Detection::UnverifiedRevision { profile, revision } => {
            Line::item(unverified_revision(*revision), file(profile)).status(Some(Status::Warning))
        }
        Detection::OtherModel { code, .. } => Line::item(
            no_profile(),
            // Translators: {} is the board code, e.g. MS-7E56. Boards with
            // one code can differ in fan headers.
            gettext("The profiles for {} are for models with different fan headers")
                .replace("{}", &code_label(code)),
        )
        .status(Some(Status::Info)),
        Detection::Generic => Line::item(
            no_profile(),
            gettext("Readings without header names, no fan control"),
        )
        .status(Some(Status::Info)),
    }
}

/// The BIOS version with its date.
fn bios_version(bios: &Bios) -> Option<String> {
    bios.version.as_ref().map(|version| match bios_date(bios) {
        // Translators: the BIOS version and its date, e.g.
        // "1.A68 (7 September 2026)".
        Some(date) => gettext("{version} ({date})")
            .replace("{version}", version)
            .replace("{date}", &date),
        None => version.clone(),
    })
}

fn bios(bios: &Bios) -> Section {
    section(
        gettext("BIOS"),
        None,
        vec![
            Line::property(gettext("Version"), bios_version(bios)),
            Line::property(gettext("Manufacturer"), bios.vendor.clone()),
        ],
    )
}

/// The BIOS date with the month in words, which no order of day and month
/// makes ambiguous (D67): "7 September 2026", "7 września 2026". The order
/// comes from the translation, the name of the month from `LC_TIME`, like
/// numbers follow `LC_NUMERIC`.
fn bios_date(bios: &Bios) -> Option<String> {
    let (year, month, day) = bios.ymd()?;
    let date = glib::DateTime::new(
        &glib::TimeZone::utc(),
        year.into(),
        month.into(),
        day.into(),
        0,
        0,
        0.0,
    )
    .ok()?;
    // Translators: the BIOS date as GLib's g_date_time_format writes it:
    // %-d the day without a leading zero, %B the month in words (of
    // LC_TIME, in the form that goes with a day), %Y the year, e.g.
    // "7 September 2026"; change only the order and the punctuation.
    let format = gettext("%-d %B %Y");
    date.format(&format).ok().map(String::from)
}

fn processor_and_system(info: &SystemInfo) -> Section {
    section(
        gettext("Processor and System"),
        None,
        vec![
            Line::property(
                gettext("Processor"),
                info.cpu
                    .as_deref()
                    .map(|cpu| short_cpu_name(cpu).to_owned()),
            ),
            Line::property(
                gettext("Processor frequency driver"),
                info.cpufreq_driver.clone(),
            ),
            Line::property(gettext("System"), info.os.clone()),
            Line::property(gettext("Kernel"), info.kernel.clone()),
        ],
    )
}

fn memory(slots: Option<&[MemorySlot]>) -> Section {
    let lines = slots
        .unwrap_or_default()
        .iter()
        .map(|slot| {
            let name = slot.locator.clone().unwrap_or_else(|| {
                // Translators: {} is the number of a memory slot in SMBIOS.
                gettext("Slot {}").replace("{}", &slot.index.to_string())
            });
            match &slot.module {
                Some(module) => Line::item(name, module_text(module)),
                None => Line::item(name, gettext("Empty")),
            }
        })
        .collect();
    section(pgettext("system memory", "Memory"), None, lines)
}

/// Size and type, speed, part number and maker of a memory module. A raw
/// JEDEC code is left out: it only goes into the copied text (D37).
fn module_text(module: &MemoryModule) -> String {
    let size =
        glib::format_size_full(module.size_bytes, glib::FormatSizeFlags::IEC_UNITS).to_string();
    let mut parts = vec![match &module.kind {
        Some(kind) => format!("{size} {kind}"),
        None => size,
    }];
    parts.extend(speed_text(module));
    parts.extend(module.part_number.clone());
    if let Some(Manufacturer::Name(name)) = &module.manufacturer {
        parts.push(name.clone());
    }
    parts.join(" · ")
}

/// The configured speed, and the highest one when it differs.
fn speed_text(module: &MemoryModule) -> Option<String> {
    match (module.configured_speed_mts, module.max_speed_mts) {
        (Some(set), Some(max)) if set != max => Some(
            // Translators: the speed a memory module runs at and its highest
            // speed, e.g. "4800 MT/s (max. 6000 MT/s)".
            gettext("{configured} (max. {max})")
                .replace("{configured}", &units::megatransfers(set))
                .replace("{max}", &units::megatransfers(max)),
        ),
        (Some(set), _) => Some(units::megatransfers(set)),
        // Translators: the highest speed of a memory module, e.g.
        // "max. 6000 MT/s".
        (None, Some(max)) => Some(gettext("max. {}").replace("{}", &units::megatransfers(max))),
        (None, None) => None,
    }
}

/// One group per graphics card, named like on the Overview page.
fn graphics(cards: &[GraphicsCard]) -> Vec<Section> {
    if cards.is_empty() {
        return vec![section(gettext("Graphics Card"), None, Vec::new())];
    }
    cards
        .iter()
        .map(|card| {
            let mut lines = Vec::new();
            if let Some(vbios) = &card.vbios {
                lines.push(Line::property(gettext("VBIOS"), Some(vbios.clone())));
            }
            lines.push(Line::property(gettext("Driver"), card.driver.clone()));
            lines.push(Line::property(
                gettext("PCI identifiers"),
                card.pci_id.map(pci_text),
            ));
            section(
                gettext("Graphics Card"),
                card.name
                    .as_deref()
                    .map(|name| marketing_name(name).to_owned()),
                lines,
            )
        })
        .collect()
}

fn pci_text(id: PciId) -> String {
    let device = format!("{:04x}:{:04x}", id.vendor, id.device);
    match id.subsystem {
        // Translators: the PCI identifiers of a device, e.g.
        // "1002:7590, subsystem 148c:2437".
        Some((vendor, subsystem)) => gettext("{device}, subsystem {subsystem}")
            .replace("{device}", &device)
            .replace("{subsystem}", &format!("{vendor:04x}:{subsystem:04x}")),
        None => device,
    }
}

fn disks(disks: &[Disk]) -> Section {
    let lines = disks
        .iter()
        .map(|disk| {
            let mut parts = vec![glib::format_size(disk.size_bytes).to_string()];
            parts.extend(disk.firmware.as_ref().map(|firmware| {
                // Translators: the firmware version of a disk, e.g. "firmware P9CR40D".
                gettext("firmware {}").replace("{}", firmware)
            }));
            parts.push(disk.name.clone());
            if disk.removable {
                parts.push(gettext("removable"));
            }
            Line::item(
                disk.model.clone().unwrap_or_else(|| disk.name.clone()),
                parts.join(" · "),
            )
        })
        .collect();
    section(gettext("Disks"), None, lines)
}

fn network(cards: &[NetworkCard]) -> Section {
    let lines = cards
        .iter()
        .map(|card| {
            let name = card.name.as_deref().map_or_else(
                || gettext("Unknown network card"),
                |name| marketing_name(name).to_owned(),
            );
            let driver = card.driver.as_ref().map_or_else(
                || gettext("no driver"),
                // Translators: the driver of a device, e.g. "driver r8169".
                |driver| gettext("driver {}").replace("{}", driver),
            );
            Line::item(name, driver)
        })
        .collect();
    section(gettext("Network Cards"), None, lines)
}

/// The EC driver and what it allows, how to check the driver when the
/// board's chip is missing, the system helper, libsensors, the lm-sensors
/// files for the board's chip and other fan control programs.
fn sensors_and_fans(detection: &Detection, info: &SystemInfo, extras: Extras) -> Section {
    let chip = detection.profile().map(|p| p.hwmon.name.as_str());
    // Without a profile the driver is only information: the board may have
    // no such chip.
    let warning = chip.map(|_| Status::Warning);
    let driver = info.fan_driver;

    let monitor = gettext("Hardware monitor");
    // Whether the module comes with the kernel, after the driver's state;
    // said to be unknown rather than guessed (D40).
    let with_origin = |text: String| match driver.origin {
        Some(ModuleOrigin::InTree) => format!("{text} · {}", gettext("in-tree module")),
        Some(ModuleOrigin::OutOfTree) => format!("{text} · {}", gettext("out-of-tree module")),
        None => format!("{text} · {}", gettext("module origin unknown")),
    };
    let monitor = match (driver.loaded, driver.device, chip) {
        (false, _, _) => {
            Line::item(monitor, gettext("The nct6683 driver is not loaded")).status(warning)
        }
        (true, false, Some(chip)) => Line::item(
            monitor,
            with_origin(
                // Translators: {} is the name of the chip, e.g. nct6687.
                gettext("The nct6683 driver is loaded but found no {} chip").replace("{}", chip),
            ),
        )
        .status(warning),
        (true, _, _) => Line::item(
            monitor,
            with_origin(gettext("The nct6683 driver is loaded")),
        )
        .status(Some(Status::Ok)),
    };
    // With a profile and no chip of the board: commands that show whether
    // the driver is loaded and what it said (read only).
    let check = (chip.is_some() && !(driver.loaded && driver.device)).then(|| {
        Line::item(
            gettext("Commands to check the driver"),
            "lsmod | grep nct6683\njournalctl -k -g nct6683".to_owned(),
        )
        .monospace()
    });

    let library = gettext("lm-sensors library");
    let library = match extras.source {
        // In a Flatpak sandbox without the host's /etc there is no
        // configuration to apply (§10.2); the line about the configuration
        // says why.
        Some(Choice::Libsensors { version }) if info.sensors_config.is_none() => Line::item(
            library,
            // Translators: {} is the version of libsensors, e.g. 3.6.2.
            gettext("Version {}: readings without the lm-sensors configuration")
                .replace("{}", version),
        ),
        Some(Choice::Libsensors { version }) => Line::item(
            library,
            // Translators: {} is the version of libsensors, e.g. 3.6.0.
            gettext("Version {}: readings with the lm-sensors configuration")
                .replace("{}", version),
        )
        .status(Some(Status::Ok)),
        // Not a warning: the readings come straight from sysfs.
        Some(Choice::Sysfs { error }) => Line {
            folded: vec![
                Line::item(
                    gettext("Readings straight from sysfs, without the lm-sensors configuration"),
                    String::new(),
                ),
                // Translators: above the message of the system or of
                // libsensors, as it came.
                Line::item(gettext("Original message"), error.to_string()).monospace(),
            ],
            ..Line::item(library, not_used(error))
        },
        None => Line::property(library, None),
    };

    let config = match (chip, info.sensors_config.as_deref()) {
        // A Flatpak sandbox that cannot see the host's /etc: say so, with
        // the command that shares it, read only (§10.1).
        (_, None) => Line::item(
            gettext("lm-sensors configuration not available in Flatpak"),
            format!(
                "flatpak override --user --filesystem=host-etc:ro {}",
                config::APP_ID
            ),
        )
        .monospace(),
        (None, Some(_)) => Line::property(gettext("lm-sensors configuration"), None),
        (Some(chip), Some([])) => Line::item(
            gettext("lm-sensors configuration"),
            // Translators: {} is the name of the board's chip, e.g. nct6687;
            // "chip" is a statement of the lm-sensors configuration.
            gettext("No file has a chip statement for {}").replace("{}", chip),
        ),
        (Some(_), Some(files)) => {
            let title = gettext("lm-sensors configuration");
            let paths = files
                .iter()
                .map(|path| host_path(path))
                .collect::<Vec<_>>()
                .join("\n");
            if matches!(extras.source, Some(Choice::Sysfs { .. })) {
                Line {
                    paths: Some(paths),
                    // Translators: the lm-sensors configuration, whose files
                    // are listed below, while the lm-sensors library is not
                    // used.
                    ..Line::item(title, gettext("Found, but not used"))
                }
            } else {
                Line::item(title, paths)
                    .status(Some(Status::Ok))
                    .monospace()
            }
        }
    };

    let programs = match info.fan_programs.as_deref() {
        // A sandbox sees only its own processes: never a false all-clear.
        None => Line::item(
            gettext("Other fan control programs"),
            gettext("Cannot be checked in Flatpak"),
        ),
        Some([]) => Line::item(
            gettext("No other fan control programs"),
            // Translators: {} lists program names, e.g. "fancontrol, coolercontrold".
            gettext("Checked: {}").replace("{}", &system::FAN_PROGRAMS.join(", ")),
        )
        .status(Some(Status::Ok)),
        Some(running) => Line::item(
            gettext("Other fan control programs are running"),
            // Translators: {} lists program names, e.g. "fancontrol".
            gettext("{}: may change fan settings at the same time as Baseboard")
                .replace("{}", &running.join(", ")),
        )
        .status(Some(Status::Warning)),
    };

    let mut lines = vec![monitor];
    lines.extend(check);
    lines.extend([
        fan_control(detection, driver.level, chip),
        system_helper(extras.helper),
        library,
        config,
        programs,
    ]);
    // A check that is neither fine nor a problem is information, with its
    // icon, so that every text of the group starts at one place.
    for line in &mut lines {
        line.status.get_or_insert(Status::Info);
    }
    section(gettext("Sensors and Fans"), None, lines)
}

/// A file of the host as the user knows it: in a Flatpak sandbox the host's
/// `/etc` is under `/run/host` (§10.1).
fn host_path(path: &std::path::Path) -> String {
    let shown = path.strip_prefix("/run/host").map_or_else(
        |_| path.to_owned(),
        |rest| std::path::Path::new("/").join(rest),
    );
    shown.display().to_string()
}

/// What the driver allows on the board's fans, in words (§5.5.3), without
/// a kernel version.
fn fan_control(detection: &Detection, level: Option<DriverLevel>, chip: Option<&str>) -> Line {
    let warning = chip.map(|_| Status::Warning);
    // Translators: Baseboard cannot control the board's fans here.
    let unavailable = gettext("Fan control unavailable");
    match level {
        None => Line::item(
            unavailable,
            match chip {
                None => no_profile(),
                // Translators: {} is the name of the board's chip, e.g. nct6687.
                Some(chip) => gettext("The board’s {} chip was not found").replace("{}", chip),
            },
        )
        .status(warning),
        Some(level) => {
            // The usual state of released kernels, not a problem: the icon
            // of information (D64).
            let Some(words) = level_text(level) else {
                return Line::item(unavailable, read_only_fans());
            };
            if detection.allows_control() {
                Line::item(gettext("Fan control"), words).status(Some(Status::Ok))
            } else {
                Line::item(
                    gettext("Fan control"),
                    // Translators: {} is what the driver allows, e.g. "Manual mode".
                    gettext("{}; read only, because the PCB revision is not verified")
                        .replace("{}", &words),
                )
                .status(Some(Status::Warning))
            }
        }
    }
}

/// Why libsensors is not used, in words that are always true (D160).
fn not_used(error: &libsensors::Error) -> String {
    use libsensors::Error;
    match error {
        Error::Library(_) => gettext("Not used: the library could not be loaded"),
        Error::Symbol(_) => gettext("Not used: the installed version is not supported"),
        Error::Init(_) => gettext("Not used: the library failed to start"),
        // Only in debug builds and tests.
        Error::OtherRoot(_) | Error::Busy | Error::Config(_) => gettext("Not used"),
    }
}

/// The system helper, always in one state (§3.5.8).
fn system_helper(state: Option<&helper::State>) -> Line {
    let title = gettext("System helper");
    let Some(state) = state else {
        return Line::property(title, None);
    };
    let (text, status) = match state {
        helper::State::NotInstalled => (
            // Translators: the system helper is not on this computer.
            gettext("Not installed"),
            Status::Info,
        ),
        helper::State::NoPermission => (
            // Translators: Baseboard may not call the system helper.
            gettext("No permission to use it"),
            Status::Warning,
        ),
        helper::State::NoResponse(reason) => (
            // Translators: the system helper gave no answer.
            format!("{}\n{reason}", gettext("Does not respond")),
            Status::Warning,
        ),
        helper::State::Older { .. } => (
            gettext("Older than Baseboard: update the package"),
            Status::Warning,
        ),
        helper::State::OtherProfile { .. } => (
            gettext("Uses another version of the board profile"),
            Status::Info,
        ),
        helper::State::Working { version } => (
            // Translators: {} is the version of the system helper, e.g. 0.3.0.
            gettext("Version {}, working").replace("{}", version),
            Status::Ok,
        ),
    };
    Line::item(title, text).status(Some(status))
}

/// What the driver can control, in words (§5.5.3); `None` when it only
/// reads.
fn level_text(level: DriverLevel) -> Option<String> {
    match level {
        DriverLevel::ReadOnly => None,
        DriverLevel::Manual => Some(gettext("Manual mode")),
        DriverLevel::ManualCurveView => Some(gettext("Manual mode and curve preview")),
        DriverLevel::Curves => Some(gettext(
            "Manual mode and curve preview; the driver also \
                                             supports curve editing",
        )),
        DriverLevel::CurvesSource => Some(gettext(
            "Manual mode and curve preview; the driver also supports curve editing and a choice \
             of temperature source",
        )),
    }
}

#[cfg(test)]
mod tests {
    //! gettext without a translation gives the English text.

    use baseboard_core::system::FanDriver;

    use super::*;

    /// The groups of both views, "Technical Details" then "Diagnostics".
    fn sections(
        dmi: &Dmi,
        detection: &Detection,
        info: &SystemInfo,
        extras: Extras,
    ) -> Vec<Section> {
        let views = views(dmi, detection, info, extras, &[]);
        views.details.into_iter().chain(views.diagnostics).collect()
    }

    fn titles(sections: &[Section]) -> Vec<&str> {
        sections.iter().map(|s| s.title.as_str()).collect()
    }

    fn section<'a>(sections: &'a [Section], title: &str) -> &'a Section {
        sections.iter().find(|s| s.title == title).unwrap()
    }

    /// Sections without data have a "No data" line, fields without data
    /// say so, and nothing is left out.
    #[test]
    fn sections_without_data() {
        let sections = sections(
            &Dmi::default(),
            &Detection::Generic,
            &SystemInfo::default(),
            Extras::default(),
        );
        assert_eq!(
            titles(&sections),
            [
                "Motherboard",
                "BIOS",
                "Processor and System",
                "Memory",
                "Graphics Card",
                "Disks",
                "Network Cards",
                "Sensors and Fans",
                "Board Profile",
            ]
        );
        for title in ["Memory", "Graphics Card", "Disks", "Network Cards"] {
            assert_eq!(
                section(&sections, title).lines,
                [Line::no_data()],
                "{title}"
            );
        }
        for title in ["Motherboard", "BIOS", "Processor and System"] {
            for line in &section(&sections, title).lines {
                assert!(!line.value.is_empty(), "{title}: {}", line.title);
            }
        }
        let board = section(&sections, "Motherboard");
        assert_eq!(board.lines[0].value, "No data");
        assert_eq!(
            section(&sections, "Board Profile").lines[0].title,
            "No profile for this board"
        );
        // Without a profile the driver is information, not a warning.
        let drivers = section(&sections, "Sensors and Fans");
        assert_eq!(drivers.lines[0].status, Some(Status::Info));
        assert_eq!(titled(drivers, "lm-sensors configuration").value, "No data");
        // Before the Overview's first sample nothing is known of libsensors.
        assert_eq!(titled(drivers, "lm-sensors library").value, "No data");
        // No profile: no advice on a driver the board may not need.
        assert!(
            drivers
                .lines
                .iter()
                .all(|l| l.title != "Commands to check the driver")
        );
    }

    fn titled<'a>(section: &'a Section, title: &str) -> &'a Line {
        section.lines.iter().find(|l| l.title == title).unwrap()
    }

    fn ms7e61() -> Profile {
        baseboard_core::profile::load(std::path::Path::new(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../data/boards/ms-7e61.toml"
        )))
        .unwrap()
    }

    /// The board's chip is missing (driver not loaded, or loaded without
    /// the chip): a warning and the commands to check the driver. With the
    /// chip there, no advice.
    #[test]
    fn missing_board_chip() {
        let supported = Detection::Supported(ms7e61());
        let with = |loaded: bool, device: bool| {
            let info = SystemInfo {
                fan_driver: FanDriver {
                    loaded,
                    origin: loaded.then_some(ModuleOrigin::InTree),
                    device,
                    level: device.then_some(DriverLevel::ReadOnly),
                },
                ..SystemInfo::default()
            };
            sections(&Dmi::default(), &supported, &info, Extras::default())
                .into_iter()
                .find(|s| s.title == "Sensors and Fans")
                .unwrap()
        };
        let unloaded = with(false, false);
        assert_eq!(unloaded.lines[0].value, "The nct6683 driver is not loaded");
        assert_eq!(unloaded.lines[0].status, Some(Status::Warning));
        let check = titled(&unloaded, "Commands to check the driver");
        assert_eq!(
            check.value,
            "lsmod | grep nct6683\njournalctl -k -g nct6683"
        );
        assert!(check.monospace);
        assert_eq!(
            titled(&unloaded, "Fan control unavailable").value,
            "The board’s nct6687 chip was not found"
        );
        let no_chip = with(true, false);
        assert!(no_chip.lines[0].value.contains("found no nct6687 chip"));
        assert!(
            no_chip
                .lines
                .iter()
                .any(|l| l.title == "Commands to check the driver")
        );
        let fine = with(true, true);
        assert!(
            fine.lines
                .iter()
                .all(|l| l.title != "Commands to check the driver")
        );
    }

    /// The board profile line: the state as the title, the profile's file
    /// or why there is none below it. Verified, a revision not verified or
    /// unknown (read only, warning), another model with the same code and
    /// no profile; each state in the words the status row and the Fans
    /// page use.
    #[test]
    fn profile_states() {
        let profile_line = |detection: Detection| {
            let sections = sections(
                &Dmi::default(),
                &detection,
                &SystemInfo::default(),
                Extras::default(),
            );
            let line = section(&sections, "Board Profile").lines[0].clone();
            assert_eq!(line.style, Style::Item);
            (line.title, line.value, line.status)
        };
        let file = "Board profile: ms-7e61.toml".to_owned();
        assert_eq!(
            profile_line(Detection::Supported(ms7e61())),
            (
                "Verified for this PCB revision".into(),
                file.clone(),
                Some(Status::Ok)
            )
        );
        assert_eq!(
            profile_line(Detection::UnverifiedRevision {
                profile: ms7e61(),
                revision: Some(2),
            }),
            (
                "PCB revision 2 is not verified: read only".into(),
                file.clone(),
                Some(Status::Warning)
            )
        );
        assert_eq!(
            profile_line(Detection::UnverifiedRevision {
                profile: ms7e61(),
                revision: None,
            }),
            (
                "Unknown PCB revision: read only".into(),
                file,
                Some(Status::Warning)
            )
        );
        assert_eq!(
            profile_line(Detection::OtherModel {
                code: "7E56".into(),
                model: Some("PRO B850-P WIFI".into()),
            }),
            (
                no_profile(),
                "The profiles for MS-7E56 are for models with different fan headers".into(),
                Some(Status::Info)
            )
        );
        assert_eq!(
            profile_line(Detection::Generic),
            (
                no_profile(),
                "Readings without header names, no fan control".into(),
                Some(Status::Info)
            )
        );
        assert_eq!(no_profile(), "No profile for this board");
    }

    /// The board code as the manual writes it, the short processor name as
    /// on the Overview page, and a monospace font only for paths and
    /// commands: not for the kernel or a VBIOS.
    #[test]
    fn board_processor_and_versions() {
        let dmi = Dmi {
            board_name: Some("MAG B850M MORTAR WIFI (MS-7E61)".into()),
            board_version: Some("1.0".into()),
            ..Dmi::default()
        };
        let info = SystemInfo {
            cpu: Some("AMD Ryzen 7 9700X 8-Core Processor".into()),
            cpufreq_driver: Some("amd-pstate-epp".into()),
            kernel: Some("7.3.3-300.fc45.x86_64".into()),
            graphics: vec![GraphicsCard {
                device: "devices/a".into(),
                name: None,
                pci_id: None,
                driver: None,
                vbios: Some("113-APM6744-D01-100".into()),
            }],
            ..SystemInfo::default()
        };
        let sections = sections(&dmi, &Detection::Generic, &info, Extras::default());
        assert_eq!(
            titled(
                section(&sections, "Motherboard"),
                "Board code and PCB revision"
            )
            .value,
            "MS-7E61, revision 1"
        );
        // Without a profile the name from DMI; with one, the profile's.
        assert_eq!(
            titled(section(&sections, "Motherboard"), "Model").value,
            "MAG B850M MORTAR WIFI (MS-7E61)"
        );
        let supported = Detection::Supported(ms7e61());
        let with_profile = self::sections(&dmi, &supported, &info, Extras::default());
        assert_eq!(
            titled(section(&with_profile, "Motherboard"), "Model").value,
            "MAG B850M MORTAR WIFI"
        );
        let processor = section(&sections, "Processor and System");
        assert_eq!(titled(processor, "Processor").value, "AMD Ryzen 7 9700X");
        assert_eq!(
            titled(processor, "Processor frequency driver").value,
            "amd-pstate-epp"
        );
        assert!(!titled(processor, "Kernel").monospace);
        assert!(!titled(section(&sections, "Graphics Card"), "VBIOS").monospace);
        // Without the revision the code alone.
        let no_revision = Dmi {
            board_version: None,
            ..dmi
        };
        let sections = self::sections(&no_revision, &Detection::Generic, &info, Extras::default());
        assert_eq!(
            titled(
                section(&sections, "Motherboard"),
                "Board code and PCB revision"
            )
            .value,
            "MS-7E61"
        );
    }

    /// The line of the system helper: one for every state (§3.5.8), after
    /// the one about fan control, with and without a profile.
    #[test]
    fn helper_line() {
        let version = || "0.3.0".to_owned();
        let line = |detection: &Detection, state: Option<&helper::State>| {
            let sections = sections(
                &Dmi::default(),
                detection,
                &SystemInfo::default(),
                Extras {
                    helper: state,
                    ..Extras::default()
                },
            );
            let rows = section(&sections, "Sensors and Fans");
            let place = |title: &str| rows.lines.iter().position(|line| line.title == title);
            let control = place("Fan control unavailable").unwrap();
            assert_eq!(place("System helper"), Some(control + 1));
            let line = titled(rows, "System helper").clone();
            (line.value, line.status.unwrap())
        };
        let cases = [
            (None, "No data", Status::Info),
            (
                Some(helper::State::NotInstalled),
                "Not installed",
                Status::Info,
            ),
            (
                Some(helper::State::NoPermission),
                "No permission to use it",
                Status::Warning,
            ),
            (
                Some(helper::State::NoResponse(helper::Reason {
                    error: "org.freedesktop.DBus.Error.AccessDenied".into(),
                    message: "Sender is not authorized".into(),
                })),
                "Does not respond\norg.freedesktop.DBus.Error.AccessDenied: \
                 Sender is not authorized",
                Status::Warning,
            ),
            (
                Some(helper::State::Older { version: version() }),
                "Older than Baseboard: update the package",
                Status::Warning,
            ),
            (
                Some(helper::State::OtherProfile { version: version() }),
                "Uses another version of the board profile",
                Status::Info,
            ),
            (
                Some(helper::State::Working { version: version() }),
                "Version 0.3.0, working",
                Status::Ok,
            ),
        ];
        for (state, text, status) in &cases {
            let expected = ((*text).to_owned(), *status);
            for detection in [&Detection::Generic, &Detection::Supported(ms7e61())] {
                assert_eq!(line(detection, state.as_ref()), expected);
            }
        }
    }

    /// libsensors: its version when loaded; when not, the readings come
    /// from sysfs, said without a warning, with the reason.
    #[test]
    fn libsensors_line() {
        use libsensors::Error;
        let library = |source: &Choice| {
            let sections = sections(
                &Dmi::default(),
                &Detection::Generic,
                &SystemInfo::default(),
                Extras {
                    source: Some(source),
                    ..Extras::default()
                },
            );
            titled(section(&sections, "Sensors and Fans"), "lm-sensors library").clone()
        };
        let loaded = library(&Choice::Libsensors {
            version: "3.6.0".into(),
        });
        assert_eq!(
            loaded.value,
            "Version 3.6.0: readings with the lm-sensors configuration"
        );
        assert_eq!(loaded.status, Some(Status::Ok));
        for (error, reason, message) in [
            (
                Error::Library("libsensors.so.4: cannot open shared object file".into()),
                "Not used: the library could not be loaded",
                "libsensors not loaded: libsensors.so.4: cannot open shared object file",
            ),
            (
                Error::Symbol(c"sensors_init"),
                "Not used: the installed version is not supported",
                "libsensors lacks sensors_init",
            ),
            (
                Error::Init(-4),
                "Not used: the library failed to start",
                "sensors_init failed (-4)",
            ),
        ] {
            let line = library(&Choice::Sysfs { error });
            assert_eq!(line.value, reason);
            let folded: Vec<&str> = line
                .folded
                .iter()
                .flat_map(|line| [line.title.as_str(), &line.value])
                .collect();
            assert_eq!(
                folded,
                [
                    "Readings straight from sysfs, without the lm-sensors configuration",
                    "",
                    "Original message",
                    message
                ]
            );
            // Information, with its icon in line with the others (D64).
            assert_eq!(line.status, Some(Status::Info));
        }
    }

    /// The files of the lm-sensors configuration have a green tick only
    /// while libsensors reads them; without it the row says that they are not
    /// used, above the same paths (D162). Without files both say the same.
    #[test]
    fn configuration_line() {
        let config = |source: &Choice, files: &[&str]| {
            let info = SystemInfo {
                sensors_config: Some(files.iter().map(Into::into).collect()),
                ..SystemInfo::default()
            };
            let sections = sections(
                &Dmi::default(),
                &Detection::Supported(ms7e61()),
                &info,
                Extras {
                    source: Some(source),
                    ..Extras::default()
                },
            );
            titled(
                section(&sections, "Sensors and Fans"),
                "lm-sensors configuration",
            )
            .clone()
        };
        let used = Choice::Libsensors {
            version: "3.6.2".into(),
        };
        let not_used = Choice::Sysfs {
            error: libsensors::Error::Init(-4),
        };
        let files = ["/etc/sensors.d/a.conf", "/run/host/etc/sensors.d/b.conf"];
        let paths = "/etc/sensors.d/a.conf\n/etc/sensors.d/b.conf";

        let line = config(&used, &files);
        assert_eq!((line.value.as_str(), line.paths), (paths, None));
        assert_eq!((line.status, line.monospace), (Some(Status::Ok), true));

        let line = config(&not_used, &files);
        assert_eq!(line.value, "Found, but not used");
        assert_eq!(line.paths.as_deref(), Some(paths));
        assert_eq!(line.status, Some(Status::Info));

        assert_eq!(config(&used, &[]), config(&not_used, &[]));
    }

    /// In a Flatpak sandbox (§10.3): the lm-sensors configuration row says
    /// it is not available and gives the command that shares it, the fan
    /// programs cannot be checked (never a green tick), libsensors works
    /// without the system's configuration and leaves the reason to the row
    /// below, and an unknown module origin is said, not guessed (D40).
    #[test]
    fn rows_in_a_sandbox() {
        let info = SystemInfo {
            sensors_config: None,
            fan_programs: None,
            fan_driver: FanDriver {
                loaded: true,
                origin: None,
                device: true,
                level: Some(DriverLevel::Curves),
            },
            ..SystemInfo::default()
        };
        let source = Choice::Libsensors {
            version: "3.6.2".into(),
        };
        let sections = sections(
            &Dmi::default(),
            &Detection::Supported(ms7e61()),
            &info,
            Extras {
                source: Some(&source),
                ..Extras::default()
            },
        );
        let rows = section(&sections, "Sensors and Fans");
        let config = titled(rows, "lm-sensors configuration not available in Flatpak");
        assert_eq!(
            config.value,
            "flatpak override --user --filesystem=host-etc:ro me.bojanowski.Baseboard"
        );
        assert!(config.monospace);
        let programs = titled(rows, "Other fan control programs");
        assert_eq!(programs.value, "Cannot be checked in Flatpak");
        assert_eq!(programs.status, Some(Status::Info));
        let library = titled(rows, "lm-sensors library");
        assert_eq!(
            library.value,
            "Version 3.6.2: readings without the lm-sensors configuration"
        );
        assert_eq!(library.status, Some(Status::Info));
        assert_eq!(
            rows.lines[0].value,
            "The nct6683 driver is loaded · module origin unknown"
        );
    }

    /// A file of the host's /etc seen from the sandbox shows as on the host.
    #[test]
    fn host_paths() {
        assert_eq!(
            host_path(std::path::Path::new("/run/host/etc/sensors.d/a.conf")),
            "/etc/sensors.d/a.conf"
        );
        assert_eq!(
            host_path(std::path::Path::new("/etc/sensors3.conf")),
            "/etc/sensors3.conf"
        );
    }

    /// Wrong files are named with the reason, in a group of their own; with
    /// none, there is no such group.
    #[test]
    fn skipped_files() {
        let skipped = [
            SkippedFile {
                path: "/etc/baseboard/boards/broken.toml".into(),
                kind: FileKind::Profile,
                reason: "invalid profile: missing field `id`".into(),
            },
            SkippedFile {
                path: "/nonexistent/ms-7e61.toml".into(),
                kind: FileKind::Labels,
                reason: "invalid labels: [fan] \"sys9\" is not a key of the profile".into(),
            },
        ];
        let with = |skipped: &[SkippedFile]| {
            sections(
                &Dmi::default(),
                &Detection::Generic,
                &SystemInfo::default(),
                Extras {
                    skipped,
                    ..Extras::default()
                },
            )
        };
        let sections = with(&skipped);
        let files = section(&sections, "Skipped Files");
        assert_eq!(files.lines[0].title, "/etc/baseboard/boards/broken.toml");
        assert_eq!(
            files.lines[0].value,
            "Board profile · invalid profile: missing field `id`"
        );
        assert!(files.lines[1].value.starts_with("Custom names · "));
        assert!(
            files
                .lines
                .iter()
                .all(|l| l.status == Some(Status::Warning))
        );
        assert!(with(&[]).iter().all(|s| s.title != "Skipped Files"));
    }

    /// The fan control line in words for every driver level, and when the
    /// board's chip is missing; never a kernel version.
    #[test]
    fn fan_control_in_words() {
        let profile = baseboard_core::profile::load(std::path::Path::new(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../data/boards/ms-7e61.toml"
        )))
        .unwrap();
        let supported = Detection::Supported(profile.clone());
        let line = |level| fan_control(&supported, level, Some("nct6687"));
        assert_eq!(
            line(Some(DriverLevel::Curves)).value,
            "Manual mode and curve preview; the driver also supports curve editing"
        );
        assert_eq!(line(Some(DriverLevel::Curves)).status, Some(Status::Ok));
        // The usual state of released kernels: no warning.
        let read_only = line(Some(DriverLevel::ReadOnly));
        assert_eq!(read_only.title, "Fan control unavailable");
        assert_eq!(read_only.status, None);
        assert_eq!(read_only.value, read_only_fans());
        // No version number.
        assert!(!read_only.value.chars().any(|c| c.is_ascii_digit()));
        // A missing chip is a problem.
        assert_eq!(line(None).value, "The board’s nct6687 chip was not found");
        assert_eq!(line(None).status, Some(Status::Warning));
        let unverified = Detection::UnverifiedRevision {
            profile,
            revision: Some(2),
        };
        let line = fan_control(&unverified, Some(DriverLevel::Manual), Some("nct6687"));
        assert_eq!(line.status, Some(Status::Warning));
        assert!(line.value.starts_with("Manual mode;"));

        let info = SystemInfo {
            fan_driver: FanDriver {
                loaded: true,
                origin: Some(ModuleOrigin::OutOfTree),
                device: true,
                level: Some(DriverLevel::Curves),
            },
            ..SystemInfo::default()
        };
        let sections = sections(&Dmi::default(), &supported, &info, Extras::default());
        let drivers = section(&sections, "Sensors and Fans");
        assert_eq!(
            drivers.lines[0].value,
            "The nct6683 driver is loaded · out-of-tree module"
        );
        let in_tree = SystemInfo {
            fan_driver: FanDriver {
                origin: Some(ModuleOrigin::InTree),
                ..info.fan_driver
            },
            ..SystemInfo::default()
        };
        let sections = self::sections(&Dmi::default(), &supported, &in_tree, Extras::default());
        assert_eq!(
            section(&sections, "Sensors and Fans").lines[0].value,
            "The nct6683 driver is loaded · in-tree module"
        );
        assert_eq!(
            titled(drivers, "lm-sensors configuration").value,
            "No file has a chip statement for nct6687"
        );
    }

    /// Memory slots, empty ones marked, a removable disk marked, and one
    /// group per graphics card named like on the Overview page.
    #[test]
    fn devices() {
        let module = MemoryModule {
            size_bytes: 16 << 30,
            kind: Some("DDR5".into()),
            max_speed_mts: Some(6000),
            configured_speed_mts: Some(4800),
            part_number: Some("PART".into()),
            manufacturer: Some(Manufacturer::JedecId("Bank 8, Hex 0x5D".into())),
        };
        let info = SystemInfo {
            memory: Some(vec![
                MemorySlot {
                    index: 0,
                    locator: Some("DIMMA1".into()),
                    module: None,
                },
                MemorySlot {
                    index: 1,
                    locator: None,
                    module: Some(module.clone()),
                },
            ]),
            graphics: vec![GraphicsCard {
                device: "devices/a".into(),
                name: Some("Navi 44 [Radeon RX 9050 / 9060 XT]".into()),
                pci_id: None,
                driver: None,
                vbios: None,
            }],
            disks: vec![Disk {
                name: "sda".into(),
                model: Some("Stick".into()),
                firmware: None,
                size_bytes: 1,
                removable: true,
            }],
            ..SystemInfo::default()
        };
        let sections = sections(
            &Dmi::default(),
            &Detection::Generic,
            &info,
            Extras::default(),
        );
        let memory = &section(&sections, "Memory").lines;
        assert_eq!(
            (memory[0].title.as_str(), memory[0].value.as_str()),
            ("DIMMA1", "Empty")
        );
        assert_eq!(memory[1].title, "Slot 1");
        // A raw JEDEC code only goes into the copied text (D37).
        assert!(
            memory[1]
                .value
                .ends_with("DDR5 · 4800\u{a0}MT/s (max. 6000\u{a0}MT/s) · PART")
        );
        let named = MemoryModule {
            manufacturer: Some(Manufacturer::Name("Kingston".into())),
            ..module
        };
        assert!(module_text(&named).ends_with(" · PART · Kingston"));
        let gpu = section(&sections, "Graphics Card");
        assert_eq!(gpu.description.as_deref(), Some("Radeon RX 9050 / 9060 XT"));
        assert_eq!(
            gpu.lines
                .iter()
                .map(|l| l.title.as_str())
                .collect::<Vec<_>>(),
            ["Driver", "PCI identifiers"],
            "no VBIOS line without a VBIOS"
        );
        assert!(
            section(&sections, "Disks").lines[0]
                .value
                .ends_with("sda · removable")
        );
    }

    /// The short list (D64): the computer in plain words, names and values
    /// side by side; all memory in one line; a disk with its size.
    #[test]
    fn short_list_of_the_computer() {
        let module = |kind: &str, speed| MemoryModule {
            size_bytes: 16 << 30,
            kind: Some(kind.into()),
            max_speed_mts: Some(6000),
            configured_speed_mts: Some(speed),
            part_number: None,
            manufacturer: None,
        };
        let slots = |modules: Vec<MemoryModule>| {
            modules
                .into_iter()
                .enumerate()
                .map(|(index, module)| MemorySlot {
                    index: u8::try_from(index).unwrap(),
                    locator: None,
                    module: Some(module),
                })
                .collect::<Vec<_>>()
        };
        let same = slots(vec![module("DDR5", 6000), module("DDR5", 6000)]);
        assert_eq!(
            memory_total(Some(&same)).as_deref(),
            Some("32.0\u{a0}GiB DDR5 · 6000\u{a0}MT/s")
        );
        let mixed = slots(vec![module("DDR5", 6000), module("DDR4", 3200)]);
        assert_eq!(memory_total(Some(&mixed)).as_deref(), Some("32.0\u{a0}GiB"));
        assert_eq!(memory_total(Some(&[])), None);

        let info = SystemInfo {
            os: Some("Fedora Linux 45".into()),
            cpu: Some("AMD Ryzen 7 9700X 8-Core Processor".into()),
            bios: Bios {
                version: Some("1.A68".into()),
                date: Some("09/07/2026".into()),
                ..Bios::default()
            },
            memory: Some(same),
            disks: vec![Disk {
                name: "nvme0n1".into(),
                model: Some("WD_BLACK SN7100 2TB".into()),
                firmware: Some("7615M0WD".into()),
                size_bytes: 2_000_398_934_016,
                removable: false,
            }],
            network: [false, true]
                .into_iter()
                .map(|wireless| NetworkCard {
                    device: "devices/a".into(),
                    name: None,
                    driver: None,
                    wireless,
                })
                .collect(),
            ..SystemInfo::default()
        };
        let dmi = Dmi {
            board_name: Some("MAG B850M MORTAR WIFI (MS-7E61)".into()),
            ..Dmi::default()
        };
        let views = views(&dmi, &Detection::Generic, &info, Extras::default(), &[]);
        assert_eq!(
            titles(&views.summary),
            ["This Computer", "Disks", "Network", ""]
        );
        // The computer and the system on the left in a wide window, the
        // devices on the right (D67).
        let places: Vec<Place> = views.summary.iter().map(|s| s.place).collect();
        assert_eq!(
            places,
            [Place::Left, Place::Right, Place::Right, Place::Left]
        );
        let computer = &views.summary[0].lines;
        assert!(computer.iter().all(|l| l.style == Style::Value));
        assert!(computer.iter().all(|l| l.icon.is_some()), "{computer:?}");
        // Each part its own icon: the BIOS is no board.
        let mut icons: Vec<_> = computer.iter().map(|l| l.icon).collect();
        icons.sort_unstable();
        icons.dedup();
        assert_eq!(icons.len(), computer.len(), "{computer:?}");
        // The date with the month in words, never "09/07/26" (D67).
        assert_eq!(computer[1].value, "1.A68 (7 September 2026)");
        assert!(views.summary[3].lines[0].icon.is_none());
        assert!(matches!(views.details[0].place, Place::Balanced(4)));
        assert_eq!(computer[0].title, "Motherboard");
        assert_eq!(computer[0].value, "MAG B850M MORTAR WIFI (MS-7E61)");
        assert_eq!(computer[2].value, "AMD Ryzen 7 9700X");
        assert_eq!(computer[4].title, "Graphics card");
        assert_eq!(computer[4].value, "No data");
        let disk = &views.summary[1].lines[0];
        assert_eq!(
            (disk.title.as_str(), disk.value.as_str()),
            ("WD_BLACK SN7100 2TB", "2.0\u{a0}TB")
        );
        // Disks and network cards with their icons too (D77): computers in
        // a network for a wired card, the arcs of Wi-Fi for a wireless one.
        assert_eq!(disk.icon, Some("baseboard-disk-symbolic"));
        let network: Vec<_> = views.summary[2].lines.iter().map(|l| l.icon).collect();
        assert_eq!(
            network,
            [
                Some("baseboard-network-wired-symbolic"),
                Some("baseboard-network-wireless-symbolic"),
            ]
        );
        assert_eq!(views.summary[3].lines[0].value, "Fedora Linux 45");
        // The firmware stays in "Technical Details".
        assert!(
            section(&views.details, "Disks").lines[0]
                .value
                .contains("firmware 7615M0WD")
        );
    }

    /// The status row (D64, D67), in the words of the Overview: the most
    /// important problem first, with how many more; a system that only
    /// reads the fans and a board without a profile are information;
    /// warnings of the readings go to "Diagnostics" too.
    #[test]
    fn status_of_the_page() {
        let fine = SystemInfo {
            fan_driver: FanDriver {
                loaded: true,
                origin: Some(ModuleOrigin::OutOfTree),
                device: true,
                level: Some(DriverLevel::Curves),
            },
            fan_programs: Some(Vec::new()),
            ..SystemInfo::default()
        };
        let supported = Detection::Supported(ms7e61());
        let health_of = |info: &SystemInfo, alerts: &[String]| {
            health(&supported, info, Extras::default(), alerts)
        };
        // The configuration only while libsensors reads it (D163).
        for (source, words) in [
            (
                Choice::Libsensors {
                    version: "3.6.2".into(),
                },
                "No problems with the sensors, driver or configuration",
            ),
            (
                Choice::Sysfs {
                    error: libsensors::Error::Init(-4),
                },
                "No problems with the sensors or driver",
            ),
        ] {
            let extras = Extras {
                source: Some(&source),
                ..Extras::default()
            };
            let (_, class, title, line) = status_texts(&health(&supported, &fine, extras, &[]));
            assert_eq!(
                (class, title.as_str(), line.as_str()),
                ("success", "Everything is fine", words)
            );
        }

        let read_only = SystemInfo {
            fan_driver: FanDriver {
                level: Some(DriverLevel::ReadOnly),
                ..fine.fan_driver
            },
            ..fine.clone()
        };
        // The same sentence as in Diagnostics and on the Fans page.
        assert_eq!(
            health_of(&read_only, &[]),
            Health::Limited(
                "This system can only read the fans for now. Fan control is coming in a future \
                 Linux version."
                    .into()
            )
        );
        let no_profile = health(&Detection::Generic, &fine, Extras::default(), &[]);
        assert_eq!(
            no_profile,
            Health::Limited("No profile for this board".into())
        );
        assert_eq!(status_texts(&no_profile).2, "Sensor readings available");

        let alerts = ["CPU fan stopped".to_owned()];
        let unloaded = SystemInfo {
            fan_driver: FanDriver::default(),
            ..fine.clone()
        };
        let health = health_of(&unloaded, &alerts);
        assert_eq!(
            health,
            Health::Attention(vec![
                "CPU fan stopped".into(),
                "The nct6683 driver is not loaded".into()
            ])
        );
        let (_, class, title, line) = status_texts(&health);
        assert_eq!(class, "warning");
        assert_eq!(title, "CPU fan stopped");
        assert_eq!(line, "And 1 more problem");
        let one = health_of(&fine, &alerts);
        assert_eq!(status_texts(&one).3, "", "nothing under one problem");

        let views = views(
            &Dmi::default(),
            &supported,
            &fine,
            Extras::default(),
            &alerts,
        );
        let readings = &views.diagnostics[0];
        assert_eq!(readings.title, "Readings");
        assert_eq!(readings.lines[0].title, "CPU fan stopped");
        assert_eq!(readings.lines[0].status, Some(Status::Warning));
    }
}

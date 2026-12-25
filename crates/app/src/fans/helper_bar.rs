// SPDX-License-Identifier: GPL-3.0-or-later

//! The texts of the bar about the system helper (docs/PROJEKT.md §3.5.6,
//! §3.5.8, §5.5.3): what `core::helper::control` says of the helper, in
//! plain words.

use baseboard_core::helper::control::{Bar, Clear, Locked, LockedFans};
use baseboard_core::units;
use gettextrs::gettext;
use gtk::glib::prelude::ToVariant;

use super::notice::{Button, Look, View};

/// The names of what a bar speaks of.
pub(super) struct Names<'a> {
    /// The name of a fan, by its key.
    pub fan: &'a dyn Fn(&str) -> String,
    /// The name of a temperature, by its key; none for the processor, which
    /// has words of its own.
    pub temp: &'a dyn Fn(&str) -> Temp,
}

/// What a temperature is called.
pub(super) enum Temp {
    Processor,
    Named(String),
}

fn button(label: String, action: &'static str) -> Button {
    Button {
        label,
        action,
        target: None,
        sensitive: true,
    }
}

pub(super) fn try_again() -> String {
    // Translators: a button; tries again what did not work.
    gettext("Try Again")
}

fn warning() -> View {
    View {
        look: Look::Warning,
        icon: "dialog-warning-symbolic",
        title: String::new(),
        text: String::new(),
        more: String::new(),
        command: false,
        button: None,
    }
}

pub(super) fn view(bar: &Bar, names: &Names) -> View {
    let warning = warning();
    match bar {
        Bar::Stopped { back } => View {
            look: Look::Error,
            icon: "dialog-error-symbolic",
            title: gettext("The system helper stopped"),
            text: if *back {
                gettext("Fans that were in manual mode are back in Automatic BIOS.")
            } else {
                String::new()
            },
            button: Some(button(try_again(), "win.ask-helper")),
            ..warning
        },
        Bar::Locked(locked) => locked_view(locked, names),
        Bar::NoTemperature { back } => View {
            title: gettext("Baseboard stopped controlling the fans"),
            text: if *back {
                gettext("It cannot read the temperature. The fans are in Automatic BIOS.")
            } else {
                gettext("It cannot read the temperature.")
            },
            ..warning
        },
        Bar::NotResumed { key, duty } => View {
            // Translators: {fan} is the name of a fan, e.g. "System fan 2".
            title: gettext("{fan} is in Automatic BIOS").replace("{fan}", &(names.fan)(key)),
            text: gettext("Baseboard could not restore the fan’s manual speed after sleep."),
            button: Some(Button {
                // Translators: a button; sets the last speed of a fan again.
                label: gettext("Set Speed Again"),
                action: "win.set-fan-manual",
                target: Some((key.as_str(), *duty).to_variant()),
                sensitive: true,
            }),
            ..warning
        },
        Bar::Revision => View {
            look: Look::Card,
            icon: "help-about-symbolic",
            title: read_only(),
            text: revision(),
            button: Some(Button {
                label: gettext("Diagnostics"),
                action: "win.show-system-view",
                target: Some("diagnostics".to_variant()),
                sensitive: true,
            }),
            ..warning
        },
        Bar::Install => View {
            look: Look::Card,
            icon: "package-x-generic-symbolic",
            title: gettext("To set fan speeds, install the system helper"),
            text: gettext("Baseboard shows the fans without it."),
            // Translators: a button; it opens how to install the system
            // helper.
            button: Some(button(gettext("How to Install"), "win.install-helper")),
            ..warning
        },
        Bar::Permission => View {
            icon: "system-lock-screen-symbolic",
            title: gettext("Baseboard does not have permission to use the system helper"),
            text: gettext("The permission was removed. To restore it, run:"),
            command: true,
            ..warning
        },
        Bar::NoResponse => View {
            title: gettext("The system helper does not respond"),
            text: gettext("You can see the fans, but not change them."),
            button: Some(button(try_again(), "win.ask-helper")),
            ..warning
        },
    }
}

/// The title of what says why a fan cannot be changed.
pub(super) fn read_only() -> String {
    // Translators: why a fan cannot be changed follows.
    gettext("Read only")
}

pub(super) fn revision() -> String {
    gettext("The PCB revision of this board is not verified.")
}

fn locked_view(locked: &Locked, names: &Names) -> View {
    let reached = reached(locked, names);
    let automatic = gettext("The fans are in Automatic BIOS.");
    // Translators: {duty} is "100 %".
    let full_speed = gettext("Fans in manual mode run at {duty} until you clear the lock.")
        .replace("{duty}", &units::percent(100));
    let (title, hot) = match &locked.fans {
        LockedFans::FullSpeed => (
            gettext("Fans in manual mode run at full speed"),
            format!("{reached} {full_speed}"),
        ),
        LockedFans::Automatic(sure) => (
            gettext("Manual mode is locked"),
            if *sure {
                format!("{reached} {automatic}")
            } else {
                reached
            },
        ),
        LockedFans::Taken(key) => {
            let keeps = gettext("While it is too hot, Baseboard keeps this fan in Automatic BIOS.");
            (
                // Translators: {fan} is the name of a fan.
                gettext("Another program keeps changing {fan}").replace("{fan}", &(names.fan)(key)),
                format!("{reached} {keeps}"),
            )
        }
    };
    let (text, more, clears) = match &locked.clear {
        Clear::TooHot { sensor, below, now } => {
            let sensor = match (names.temp)(sensor) {
                Temp::Processor => gettext("Processor"),
                Temp::Named(name) => name,
            };
            // Translators: when the lock can be cleared, and a temperature
            // that is still too high, e.g. "The lock can be cleared below
            // 85 °C. Processor: now 91 °C."
            let when = gettext("The lock can be cleared below {below}. {sensor}: now {now}.")
                .replace("{sensor}", &sensor)
                .replace("{below}", &units::degrees(*below))
                .replace("{now}", &units::degrees(now.ceil()));
            (hot, when, false)
        }
        Clear::Unreadable => (
            hot,
            gettext(
                "The lock cannot be cleared because a temperature cannot be read. You can clear \
                 it when all readings are back and every temperature is low enough. Restarting \
                 the computer also clears it.",
            ),
            false,
        ),
        Clear::Now { now } => {
            let cooled = cooled(locked, names, *now);
            let then = match locked.fans {
                LockedFans::FullSpeed => {
                    gettext("When you clear the lock, the fans go back to Automatic BIOS.")
                }
                _ => gettext("Clear the lock to set fan speeds manually again."),
            };
            (format!("{cooled} {then}"), String::new(), true)
        }
    };
    View {
        title,
        text,
        more,
        button: Some(Button {
            // Translators: a button; ends the lock after a temperature was
            // too high.
            label: gettext("Clear Lock"),
            action: "win.clear-emergency",
            target: None,
            sensitive: clears,
        }),
        ..warning()
    }
}

/// What was too hot, in a sentence.
fn reached(locked: &Locked, names: &Names) -> String {
    let Some((key, threshold)) = &locked.cause else {
        return gettext("A temperature was too high.");
    };
    match (names.temp)(key) {
        Temp::Processor => gettext("The processor reached {temperature}."),
        // Translators: {sensor} is the name of a temperature.
        Temp::Named(name) => gettext("{sensor} reached {temperature}.").replace("{sensor}", &name),
    }
    .replace("{temperature}", &units::degrees(*threshold))
}

fn cooled(locked: &Locked, names: &Names, now: f64) -> String {
    let temp = locked.cause.as_ref().map(|(key, _)| (names.temp)(key));
    match temp {
        Some(Temp::Processor) => gettext("The processor cooled down to {temperature}."),
        // Translators: {sensor} is the name of a temperature.
        Some(Temp::Named(name)) => {
            gettext("{sensor} cooled down to {temperature}.").replace("{sensor}", &name)
        }
        None => gettext("The temperature has dropped to {temperature}."),
    }
    .replace("{temperature}", &units::degrees(now.ceil()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn name(key: &str) -> String {
        match key {
            "sys4" => "System fan 4".into(),
            other => other.to_uppercase(),
        }
    }

    fn of(bar: &Bar) -> View {
        let temp = |key: &str| match key {
            "cpu" => Temp::Processor,
            other => Temp::Named(format!("Sensor {other}")),
        };
        let names = Names {
            fan: &name,
            temp: &temp,
        };
        view(bar, &names)
    }

    /// The bar, as title, text and the rest, with simple spaces, and whether
    /// its button can be clicked.
    fn said(bar: &Bar) -> (String, String, String, Option<bool>) {
        let view = of(bar);
        let button = view.button.map(|button| button.sensitive);
        let simple = |text: String| text.replace('\u{a0}', " ");
        (
            simple(view.title),
            simple(view.text),
            simple(view.more),
            button,
        )
    }

    fn locked(fans: LockedFans, clear: Clear) -> Bar {
        Bar::Locked(Locked {
            fans,
            cause: Some(("cpu".into(), 95.0)),
            clear,
        })
    }

    fn hot(sensor: &str) -> Clear {
        Clear::TooHot {
            sensor: sensor.into(),
            below: 85.0,
            now: 91.0,
        }
    }
    const COOL: Clear = Clear::Now { now: 82.0 };

    /// The bars of an emergency, as their sheets have them (A4.5, A4.5b,
    /// A4.5c, A4.5d, A4.7, A4.7b).
    #[test]
    fn emergencies() {
        let cases = [
            (
                locked(LockedFans::FullSpeed, hot("cpu")),
                "Fans in manual mode run at full speed",
                "The processor reached 95 °C. Fans in manual mode run at 100 % until you \
                 clear the lock.",
                "The lock can be cleared below 85 °C. Processor: now 91 °C.",
                false,
            ),
            (
                locked(LockedFans::Automatic(true), hot("cpu")),
                "Manual mode is locked",
                "The processor reached 95 °C. The fans are in Automatic BIOS.",
                "The lock can be cleared below 85 °C. Processor: now 91 °C.",
                false,
            ),
            (
                locked(LockedFans::Automatic(false), hot("cpu")),
                "Manual mode is locked",
                "The processor reached 95 °C.",
                "The lock can be cleared below 85 °C. Processor: now 91 °C.",
                false,
            ),
            (
                locked(LockedFans::Taken("sys4".into()), hot("cpu")),
                "Another program keeps changing System fan 4",
                "The processor reached 95 °C. While it is too hot, Baseboard keeps this fan in \
                 Automatic BIOS.",
                "The lock can be cleared below 85 °C. Processor: now 91 °C.",
                false,
            ),
            (
                locked(LockedFans::FullSpeed, COOL),
                "Fans in manual mode run at full speed",
                "The processor cooled down to 82 °C. When you clear the lock, the fans go \
                 back to Automatic BIOS.",
                "",
                true,
            ),
            (
                locked(LockedFans::Automatic(true), COOL),
                "Manual mode is locked",
                "The processor cooled down to 82 °C. Clear the lock to set fan speeds manually \
                 again.",
                "",
                true,
            ),
            (
                locked(LockedFans::Automatic(true), Clear::Unreadable),
                "Manual mode is locked",
                "The processor reached 95 °C. The fans are in Automatic BIOS.",
                "The lock cannot be cleared because a temperature cannot be read. You can clear \
                 it when all readings are back and every temperature is low enough. Restarting \
                 the computer also clears it.",
                false,
            ),
        ];
        for (bar, title, text, more, clears) in cases {
            let expected = (title.into(), text.into(), more.into(), Some(clears));
            assert_eq!(said(&bar), expected);
            assert_eq!(of(&bar).look, Look::Warning);
        }
        // Above the limit by less than a degree is still above it.
        let close = Clear::TooHot {
            sensor: "cpu".into(),
            below: 85.0,
            now: 85.2,
        };
        let more = said(&locked(LockedFans::FullSpeed, close)).2;
        assert_eq!(
            more,
            "The lock can be cleared below 85 °C. Processor: now 86 °C."
        );
        // The processor has cooled down, another part has not.
        let (_, text, more, _) = said(&locked(LockedFans::FullSpeed, hot("vrm")));
        assert!(text.starts_with("The processor reached 95 °C. "));
        assert_eq!(
            more,
            "The lock can be cleared below 85 °C. Sensor vrm: now 91 °C."
        );
        // Another sensor, and one that nobody knows.
        let bar = |cause: Option<(&str, f64)>, clear| {
            said(&Bar::Locked(Locked {
                fans: LockedFans::FullSpeed,
                cause: cause.map(|(key, threshold)| (key.to_owned(), threshold)),
                clear,
            }))
            .1
        };
        let vrm = Some(("vrm", 90.0));
        assert!(bar(vrm, hot("cpu")).starts_with("Sensor vrm reached 90 °C. "));
        assert!(bar(vrm, COOL).starts_with("Sensor vrm cooled down to 82 °C. "));
        assert!(bar(None, hot("cpu")).starts_with("A temperature was too high. "));
        assert!(bar(None, COOL).starts_with("The temperature has dropped to 82 °C. "));
    }

    /// The other bars (A3.6, A4.1–A4.3, A4.6, A4.8, A4.10).
    #[test]
    fn others() {
        let line = |bar: &Bar| {
            let (title, text, more, _) = said(bar);
            assert!(more.is_empty());
            (title, text)
        };
        let is = |title: &str, text: &str| (title.to_owned(), text.to_owned());
        assert_eq!(
            line(&Bar::Stopped { back: true }),
            is(
                "The system helper stopped",
                "Fans that were in manual mode are back in Automatic BIOS."
            )
        );
        let unsure = Bar::Stopped { back: false };
        assert_eq!(line(&unsure), is("The system helper stopped", ""));
        assert_eq!(of(&unsure).look, Look::Error);
        assert_eq!(
            line(&Bar::NoTemperature { back: true }),
            is(
                "Baseboard stopped controlling the fans",
                "It cannot read the temperature. The fans are in Automatic BIOS."
            )
        );
        assert_eq!(
            line(&Bar::NoTemperature { back: false }).1,
            "It cannot read the temperature."
        );
        let not_resumed = Bar::NotResumed {
            key: "sys4".into(),
            duty: 120,
        };
        assert_eq!(
            line(&not_resumed),
            is(
                "System fan 4 is in Automatic BIOS",
                "Baseboard could not restore the fan’s manual speed after sleep."
            )
        );
        let button = of(&not_resumed).button.unwrap();
        assert_eq!(button.action, "win.set-fan-manual");
        assert_eq!(button.target, Some(("sys4", 120_u8).to_variant()));
        assert_eq!(
            line(&Bar::Revision),
            is(
                "Read only",
                "The PCB revision of this board is not verified."
            )
        );
        let actions = [
            (Bar::Stopped { back: true }, "win.ask-helper"),
            (Bar::Revision, "win.show-system-view"),
            (Bar::Install, "win.install-helper"),
            (Bar::NoResponse, "win.ask-helper"),
        ];
        for (bar, action) in actions {
            assert_eq!(of(&bar).button.unwrap().action, action);
        }
        let permission = of(&Bar::Permission);
        assert!(permission.command && permission.button.is_none());
        assert_eq!(of(&Bar::Install).look, Look::Card);
        assert_eq!(of(&Bar::NoResponse).look, Look::Warning);
    }
}

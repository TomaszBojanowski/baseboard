// SPDX-License-Identifier: GPL-3.0-or-later

//! The bar above the list of fans when the system helper cannot be used
//! (docs/PROJEKT.md §3.5.8, D93): how to install it, how to give a Flatpak
//! its permission back, or to try again. Nothing when it works, and nothing
//! where Baseboard could not set fans anyway.

use std::cell::Cell;

use adw::prelude::*;
use baseboard_core::fans::driver::DriverLevel;
use baseboard_core::helper::{NAME, State};
use gettextrs::gettext;

use crate::config;
use crate::widgets::command_block;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Bar {
    Install,
    Permission,
    NoResponse,
}

/// The bar for `state`. `control`: the board profile allows fan control
/// here; to confirm (§3.5.8): no bar on an unverified PCB revision, where
/// the helper would set nothing. One bar at most stands above the list, so
/// none while a warning about a `stopped` CPU fan does.
pub fn bar(state: Option<&State>, level: DriverLevel, control: bool, stopped: bool) -> Option<Bar> {
    if level == DriverLevel::ReadOnly || !control || stopped {
        return None;
    }
    match state? {
        State::NotInstalled => Some(Bar::Install),
        State::NoPermission => Some(Bar::Permission),
        State::NoResponse(_) => Some(Bar::NoResponse),
        State::Older { .. } | State::OtherProfile { .. } | State::Working { .. } => None,
    }
}

/// The command that gives the permission back; its lines fit a narrow
/// window.
fn permission_command() -> String {
    format!(
        "flatpak override --user \\\n  --system-talk-name={NAME} \\\n  {}",
        config::APP_ID
    )
}

/// The widget: hidden until there is something to say.
pub struct HelperBar {
    pub widget: gtk::Box,
    icon: gtk::Image,
    title: gtk::Label,
    text: gtk::Label,
    /// Title, text and, with a narrow window, the button.
    column: gtk::Box,
    command: gtk::Box,
    /// What to do after the command.
    after: gtk::Label,
    button: gtk::Button,
    shown: Cell<Option<Bar>>,
    narrow: Cell<bool>,
}

impl HelperBar {
    pub fn new() -> Self {
        let label = |classes: &[&str]| {
            gtk::Label::builder()
                .xalign(0.0)
                .wrap(true)
                .natural_wrap_mode(gtk::NaturalWrapMode::Word)
                .css_classes(classes.to_vec())
                .build()
        };
        let widget = gtk::Box::builder()
            .spacing(12)
            .visible(false)
            .accessible_role(gtk::AccessibleRole::Group)
            .build();
        let icon = gtk::Image::builder()
            .valign(gtk::Align::Start)
            .accessible_role(gtk::AccessibleRole::Presentation)
            .build();
        let column = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(2)
            .hexpand(true)
            .valign(gtk::Align::Center)
            .build();
        let (title, text, after) = (label(&["heading"]), label(&[]), label(&[]));
        let command = command_block(&permission_command());
        command.set_margin_top(6);
        // The permissions of a Flatpak stay as they are while it runs.
        // Translators: under a command that gives a permission back.
        after.set_label(&gettext("Then restart Baseboard."));
        after.set_margin_top(6);
        let button = gtk::Button::builder().valign(gtk::Align::Center).build();
        column.append(&title);
        column.append(&text);
        column.append(&command);
        column.append(&after);
        widget.append(&icon);
        widget.append(&column);
        widget.append(&button);
        widget.update_relation(&[
            gtk::accessible::Relation::LabelledBy(&[title.upcast_ref()]),
            gtk::accessible::Relation::DescribedBy(&[text.upcast_ref(), after.upcast_ref()]),
        ]);
        Self {
            widget,
            icon,
            title,
            text,
            column,
            command,
            after,
            button,
            shown: Cell::new(None),
            narrow: Cell::new(false),
        }
    }

    /// Shows `bar`; `None` hides it.
    pub fn set(&self, bar: Option<Bar>) {
        if self.shown.replace(bar) == bar {
            return;
        }
        self.widget.set_visible(bar.is_some());
        let Some(bar) = bar else {
            return;
        };
        let (icon, title, text) = match bar {
            Bar::Install => (
                "package-x-generic-symbolic",
                gettext("To set fan speeds, install the system helper"),
                gettext("Baseboard shows the fans without it."),
            ),
            Bar::Permission => (
                "system-lock-screen-symbolic",
                gettext("Baseboard may not reach the system helper"),
                gettext("This permission was removed. This command restores it:"),
            ),
            Bar::NoResponse => (
                "dialog-warning-symbolic",
                gettext("The system helper does not respond"),
                gettext("You can see the fans, but not change them."),
            ),
        };
        self.icon.set_icon_name(Some(icon));
        self.title.set_label(&title);
        self.text.set_label(&text);
        self.command.set_visible(bar == Bar::Permission);
        self.after.set_visible(bar == Bar::Permission);
        let button = match bar {
            // Translators: a button; it opens how to install the system
            // helper.
            Bar::Install => Some((gettext("How to Install"), "win.install-helper")),
            // Translators: a button; asks the system helper again.
            Bar::NoResponse => Some((gettext("Try Again"), "win.ask-helper")),
            Bar::Permission => None,
        };
        self.button.set_visible(button.is_some());
        if let Some((label, action)) = button {
            self.button.set_label(&label);
            self.button.set_action_name(Some(action));
        }
        // Not a warning: the app works without the helper.
        let warning = bar != Bar::Install;
        self.widget.set_css_classes(if warning {
            &["alert-bar"]
        } else {
            &["card", "helper-bar"]
        });
        self.icon
            .set_css_classes(if warning { &["warning"] } else { &[] });
    }

    /// In a narrow window the button stands under the text, which has the
    /// whole width (D93).
    pub fn set_narrow(&self, narrow: bool) {
        if self.narrow.replace(narrow) == narrow {
            return;
        }
        let (from, to) = if narrow {
            (&self.widget, &self.column)
        } else {
            (&self.column, &self.widget)
        };
        from.remove(&self.button);
        to.append(&self.button);
        let align = if narrow {
            gtk::Align::Start
        } else {
            gtk::Align::Center
        };
        self.button.set_halign(align);
        self.button.set_margin_top(if narrow { 8 } else { 0 });
    }
}

#[cfg(test)]
mod tests {
    use baseboard_core::helper::Reason;

    use super::*;

    /// Which bar stands above the list (§3.5.8, §5.5.3): only where the
    /// driver controls fans and the profile allows it, and never two.
    #[test]
    fn bar_for_each_state() {
        let version = || "0.3.0".to_owned();
        let on = |state: &State| bar(Some(state), DriverLevel::Manual, true, false);
        assert_eq!(on(&State::NotInstalled), Some(Bar::Install));
        assert_eq!(on(&State::NoPermission), Some(Bar::Permission));
        let silent = State::NoResponse(Reason {
            error: "org.freedesktop.DBus.Error.NoReply".into(),
            message: String::new(),
        });
        assert_eq!(on(&silent), Some(Bar::NoResponse));
        for state in [
            State::Older { version: version() },
            State::OtherProfile { version: version() },
            State::Working { version: version() },
        ] {
            assert_eq!(on(&state), None);
        }
        assert_eq!(bar(None, DriverLevel::Curves, true, false), None);
        let with =
            |level, control, stopped| bar(Some(&State::NotInstalled), level, control, stopped);
        for level in [
            DriverLevel::Manual,
            DriverLevel::ManualCurveView,
            DriverLevel::Curves,
            DriverLevel::CurvesSource,
        ] {
            assert_eq!(with(level, true, false), Some(Bar::Install));
        }
        assert_eq!(with(DriverLevel::ReadOnly, true, false), None);
        assert_eq!(with(DriverLevel::Curves, false, false), None);
        assert_eq!(with(DriverLevel::Curves, true, true), None);
    }

    /// Each bar has its texts, its button or command, and the look of a
    /// warning or not. Needs a display.
    #[test]
    fn contents_of_the_bars() {
        crate::gtk_test::run("contents_of_the_bars", || {
            let bar = HelperBar::new();
            assert!(!bar.widget.get_visible());
            let now = |shown: Bar| {
                bar.set(Some(shown));
                assert!(bar.widget.get_visible());
                (
                    bar.title.label().to_string(),
                    bar.button.get_visible().then(|| {
                        let action = bar.button.action_name().unwrap_or_default();
                        (
                            bar.button.label().unwrap_or_default().to_string(),
                            action.to_string(),
                        )
                    }),
                    (
                        bar.command.get_visible(),
                        bar.after
                            .get_visible()
                            .then(|| bar.after.label().to_string()),
                    ),
                    bar.widget.has_css_class("alert-bar"),
                )
            };
            let no_command = (false, None);
            let button = |label: &str, action: &str| Some((label.to_owned(), action.to_owned()));
            assert_eq!(
                now(Bar::Install),
                (
                    "To set fan speeds, install the system helper".to_owned(),
                    button("How to Install", "win.install-helper"),
                    no_command.clone(),
                    false
                )
            );
            assert_eq!(
                now(Bar::Permission),
                (
                    "Baseboard may not reach the system helper".to_owned(),
                    None,
                    (true, Some("Then restart Baseboard.".to_owned())),
                    true
                )
            );
            assert_eq!(
                now(Bar::NoResponse),
                (
                    "The system helper does not respond".to_owned(),
                    button("Try Again", "win.ask-helper"),
                    no_command,
                    true
                )
            );
            bar.set(None);
            assert!(!bar.widget.get_visible());
            assert_eq!(
                permission_command(),
                "flatpak override --user \\\n  \
                 --system-talk-name=me.bojanowski.Baseboard.Helper \\\n  me.bojanowski.Baseboard"
            );
        });
    }

    /// In a narrow window the text has the whole width and the button is
    /// under it; in a wide one the button is beside it. Needs a display.
    #[test]
    fn button_under_the_text_when_narrow() {
        crate::gtk_test::run("button_under_the_text_when_narrow", || {
            let bar = HelperBar::new();
            bar.set(Some(Bar::Install));
            let place = |width: i32| {
                let (_, height, _, _) = bar.widget.measure(gtk::Orientation::Vertical, width);
                bar.widget.allocate(width, height, -1, None);
                let bounds = |widget: &gtk::Widget| widget.compute_bounds(&bar.widget).unwrap();
                (
                    bounds(bar.text.upcast_ref()),
                    bounds(bar.button.upcast_ref()),
                )
            };
            let (text, button) = place(900);
            assert!(button.x() >= text.x() + text.width());
            bar.set_narrow(true);
            let (text, button) = place(336);
            assert!(
                button.y() >= text.y() + text.height(),
                "{button:?} {text:?}"
            );
            assert_eq!(button.x(), text.x());
            bar.set_narrow(false);
            let (text, button) = place(900);
            assert!(button.x() >= text.x() + text.width());
        });
    }
}

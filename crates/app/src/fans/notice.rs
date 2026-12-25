// SPDX-License-Identifier: GPL-3.0-or-later

//! A bar with a title, a sentence or two and a button: about the system
//! helper (`helper_bar`), and about one fan on its page (`controls`).

use std::cell::{Cell, RefCell};

use adw::prelude::*;
use baseboard_core::helper::NAME;
use gettextrs::gettext;
use gtk::glib;

use crate::config;
use crate::widgets::command_block;

/// How a bar looks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Look {
    /// Not a warning.
    Card,
    Warning,
    Error,
}

/// The button of a bar.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Button {
    pub label: String,
    pub action: &'static str,
    pub target: Option<glib::Variant>,
    pub sensitive: bool,
}

/// What a bar says.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct View {
    pub look: Look,
    pub icon: &'static str,
    pub title: String,
    pub text: String,
    /// What else there is to know, e.g. why the button does nothing yet.
    pub more: String,
    /// With the command that gives a Flatpak its permission back.
    pub command: bool,
    pub button: Option<Button>,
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
pub(super) struct Notice {
    pub widget: gtk::Box,
    icon: gtk::Image,
    title: gtk::Label,
    text: gtk::Label,
    more: gtk::Label,
    /// Title, text and, with a narrow window, the button.
    column: gtk::Box,
    command: gtk::Box,
    /// What to do after the command.
    after: gtk::Label,
    button: gtk::Button,
    shown: RefCell<Option<View>>,
    narrow: Cell<bool>,
}

impl Notice {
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
        let (title, text, more) = (label(&["heading"]), label(&[]), label(&[]));
        let after = label(&[]);
        let command = command_block(&permission_command());
        command.set_margin_top(6);
        // The permissions of a Flatpak stay as they are while it runs.
        // Translators: under a command that gives a permission back.
        after.set_label(&gettext("Then restart Baseboard."));
        after.set_margin_top(6);
        let button = gtk::Button::builder().valign(gtk::Align::Center).build();
        column.append(&title);
        column.append(&text);
        column.append(&more);
        column.append(&command);
        column.append(&after);
        widget.append(&icon);
        widget.append(&column);
        widget.append(&button);
        widget.update_relation(&[
            gtk::accessible::Relation::LabelledBy(&[title.upcast_ref()]),
            gtk::accessible::Relation::DescribedBy(&[
                text.upcast_ref(),
                more.upcast_ref(),
                after.upcast_ref(),
            ]),
        ]);
        // Why it does nothing yet, or what it does.
        button.update_relation(&[gtk::accessible::Relation::DescribedBy(&[
            text.upcast_ref(),
            more.upcast_ref(),
        ])]);
        Self {
            widget,
            icon,
            title,
            text,
            more,
            column,
            command,
            after,
            button,
            shown: RefCell::new(None),
            narrow: Cell::new(false),
        }
    }

    /// Shows `view`; `None` hides the bar.
    pub fn set(&self, view: Option<View>) {
        if *self.shown.borrow() == view {
            return;
        }
        self.widget.set_visible(view.is_some());
        if let Some(view) = &view {
            self.fill(view);
        }
        self.shown.replace(view);
    }

    fn fill(&self, view: &View) {
        self.icon.set_icon_name(Some(view.icon));
        self.title.set_label(&view.title);
        self.text.set_label(&view.text);
        self.text.set_visible(!view.text.is_empty());
        self.more.set_label(&view.more);
        self.more.set_visible(!view.more.is_empty());
        self.command.set_visible(view.command);
        self.after.set_visible(view.command);
        self.button.set_visible(view.button.is_some());
        if let Some(button) = &view.button {
            self.button.set_label(&button.label);
            self.button.set_action_target_value(button.target.as_ref());
            // Only with a button that can be clicked: GTK makes a button
            // with an action sensitive whenever it comes to another place.
            let action = button.sensitive.then_some(button.action);
            self.button.set_action_name(action);
            self.button.set_sensitive(button.sensitive);
        }
        let (bar, icon): (&[&str], &[&str]) = match view.look {
            Look::Card => (&["card", "helper-bar"], &[]),
            Look::Warning => (&["alert-bar"], &["warning"]),
            Look::Error => (&["alert-bar", "error"], &["error"]),
        };
        self.widget.set_css_classes(bar);
        self.icon.set_css_classes(icon);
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
    use super::*;

    fn view(look: Look, sensitive: Option<bool>) -> View {
        let button = sensitive.map(|sensitive| Button {
            label: "Clear Lock".into(),
            action: "win.clear-emergency",
            target: None,
            sensitive,
        });
        View {
            look,
            icon: "dialog-warning-symbolic",
            title: "A title".into(),
            text: "A text that is long enough to need more than one line when it is narrow.".into(),
            more: String::new(),
            command: false,
            button,
        }
    }

    /// What a bar says is what it shows: its look, its button, and the
    /// command. Needs a display.
    #[test]
    fn contents() {
        crate::gtk_test::run("contents", || {
            let notice = Notice::new();
            assert!(!notice.widget.get_visible());
            notice.set(Some(view(Look::Card, Some(true))));
            assert!(notice.widget.get_visible());
            assert!(notice.widget.has_css_class("helper-bar"));
            assert!(!notice.more.get_visible() && !notice.command.get_visible());
            assert_eq!(
                notice.button.action_name().as_deref(),
                Some("win.clear-emergency")
            );
            notice.set(Some(View {
                more: "Why not.".into(),
                command: true,
                ..view(Look::Error, Some(false))
            }));
            assert!(notice.widget.has_css_class("alert-bar"));
            assert!(notice.widget.has_css_class("error"));
            assert!(notice.more.get_visible());
            assert!(notice.command.get_visible() && notice.after.get_visible());
            assert!(!notice.button.is_sensitive());
            notice.set(Some(view(Look::Warning, None)));
            assert!(!notice.widget.has_css_class("error"));
            assert!(!notice.button.get_visible());
            notice.set(None);
            assert!(!notice.widget.get_visible());
            assert_eq!(
                permission_command(),
                "flatpak override --user \\\n  \
                 --system-talk-name=me.bojanowski.Baseboard.Helper \\\n  me.bojanowski.Baseboard"
            );
        });
    }

    /// A button that does nothing yet stays so when the bar comes into a
    /// window and when the button changes its place. Needs a display.
    #[test]
    fn button_waits_wherever_it_is() {
        crate::gtk_test::run("button_waits_wherever_it_is", || {
            let actions = gtk::gio::SimpleActionGroup::new();
            actions.add_action(&gtk::gio::SimpleAction::new("clear-emergency", None));
            let window = gtk::Window::new();
            window.insert_action_group("win", Some(&actions));
            let notice = Notice::new();
            notice.set(Some(view(Look::Warning, Some(false))));
            window.set_child(Some(&notice.widget));
            assert!(!notice.button.is_sensitive());
            for narrow in [true, false] {
                notice.set_narrow(narrow);
                assert!(!notice.button.is_sensitive(), "narrow: {narrow}");
            }
            notice.set(Some(view(Look::Warning, Some(true))));
            assert!(notice.button.is_sensitive());
            assert_eq!(
                notice.button.action_name().as_deref(),
                Some("win.clear-emergency")
            );
            window.destroy();
        });
    }

    /// In a narrow window the text has the whole width and the button is
    /// under it; in a wide one the button is beside it. Needs a display.
    #[test]
    fn button_under_the_text_when_narrow() {
        crate::gtk_test::run("button_under_the_text_when_narrow", || {
            let notice = Notice::new();
            notice.set(Some(view(Look::Card, Some(true))));
            let place = |width: i32| {
                let (_, height, _, _) = notice.widget.measure(gtk::Orientation::Vertical, width);
                notice.widget.allocate(width, height, -1, None);
                let bounds = |widget: &gtk::Widget| widget.compute_bounds(&notice.widget).unwrap();
                (
                    bounds(notice.text.upcast_ref()),
                    bounds(notice.button.upcast_ref()),
                )
            };
            let (text, button) = place(900);
            assert!(button.x() >= text.x() + text.width());
            notice.set_narrow(true);
            let (text, button) = place(336);
            assert!(
                button.y() >= text.y() + text.height(),
                "{button:?} {text:?}"
            );
            assert_eq!(button.x(), text.x());
            notice.set_narrow(false);
            let (text, button) = place(900);
            assert!(button.x() >= text.x() + text.width());
        });
    }
}

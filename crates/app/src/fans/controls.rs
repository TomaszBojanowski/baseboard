// SPDX-License-Identifier: GPL-3.0-or-later

//! What changes a fan, on its page (docs/PROJEKT.md §5.5.4, sheets A1.2,
//! A2.2, A3): the switch of its mode with a sentence on it, the speed of
//! manual mode with its slider, why the fan cannot be changed instead of
//! them, and what went wrong. It changes nothing itself: it activates the
//! actions of the window, and shows what the driver and the helper say.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use adw::prelude::*;
use baseboard_core::fans::driver::Mode;
use baseboard_core::helper::control::{FanNotice, Lost, ReadOnly};
use baseboard_core::profile::FanRole;
use baseboard_core::sensors::Kind;
use baseboard_core::units::{Numbers, duty_from_percent, duty_to_percent, percent};
use gettextrs::gettext;
use gtk::glib;

use super::curve_page::mode_text;
use super::helper_bar::{read_only, revision, try_again};
use super::notice::{Button, Look, Notice, View as NoticeView};

/// How long the slider has to rest before its value is set: one change for
/// a drag.
const REST: Duration = Duration::from_millis(200);

/// Whether and how the fan can be changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Access {
    /// Nothing is said here, the bar on top does: without a helper that can
    /// be used, or on a PCB revision that was not checked.
    Hidden,
    ReadOnly(ReadOnly),
    /// It can be set.
    Set {
        /// The lowest duty cycle, 0–255.
        min_duty: u8,
    },
}

/// What the page shows.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct View {
    pub key: String,
    pub role: FanRole,
    pub access: Access,
    /// The mode, as the driver and the helper give it.
    pub mode: Option<Mode>,
    /// The duty cycle now, 0–255.
    pub duty: Option<u8>,
    /// The duty cycle that was set, 0–255.
    pub target: Option<u8>,
    pub rpm: f64,
    /// The driver shows the curve of the board.
    pub curve: bool,
    pub notice: Option<FanNotice>,
    /// Nothing can be chosen at the moment: another mode is on its way, or
    /// manual mode is locked.
    pub busy: bool,
    /// Manual mode is locked, so no text asks for a mode (D159).
    pub locked: bool,
    /// Some change is under way, so what the driver says may be late.
    pub pending: bool,
}

impl View {
    /// The helper lets it be set and it is in manual mode.
    pub fn manual(&self) -> bool {
        matches!(self.access, Access::Set { .. }) && self.mode == Some(Mode::Manual)
    }
}

/// On the page of a fan, and in the list for a header without a page.
pub(super) fn not_controlled() -> String {
    gettext("The driver cannot control this header.")
}

/// Why a fan cannot be changed, in a sentence (A3.3, A3.6, A3.7).
fn why_not(reason: ReadOnly, role: FanRole) -> String {
    match (reason, role) {
        (ReadOnly::Revision, _) => revision(),
        (ReadOnly::Driver | ReadOnly::Profile, _) => not_controlled(),
        (ReadOnly::Untested, FanRole::Cpu) => {
            gettext("Controlling this fan has not been tested on this board.")
        }
        (ReadOnly::Untested, FanRole::Pump | FanRole::Sys | FanRole::Aux) => {
            gettext("Controlling this header has not been tested on this board.")
        }
    }
}

/// What the mode does, in a sentence.
fn sentence(view: &View) -> String {
    match (view.mode, view.curve) {
        (Some(Mode::Manual), _) => gettext(
            "The fan runs at a fixed speed, whatever the \
                                            temperature.",
        ),
        (Some(Mode::Auto), true) => gettext("The board sets the speed using its own curve."),
        (Some(Mode::Auto), false) => {
            gettext("The board sets the speed. The driver does not report its curve.")
        }
        (None, _) => mode_text(None),
    }
}

/// What went wrong with the fan (A3.8, A3.9).
fn notice(view: &View) -> Option<NoticeView> {
    let back = view.mode == Some(Mode::Auto);
    let automatic = || {
        if back {
            gettext("The fan is back in Automatic BIOS.")
        } else {
            String::new()
        }
    };
    let warning = |title, text| NoticeView {
        look: Look::Warning,
        icon: "dialog-warning-symbolic",
        title,
        text,
        more: String::new(),
        command: false,
        button: None,
    };
    Some(match view.notice? {
        FanNotice::Rejected(duty) => NoticeView {
            look: Look::Error,
            icon: "dialog-error-symbolic",
            button: Some(Button {
                label: try_again(),
                action: "win.set-fan-manual",
                target: Some((view.key.as_str(), duty).to_variant()),
                sensitive: !view.busy && !view.pending,
            }),
            ..warning(
                gettext("The board’s controller did not accept the setting"),
                automatic(),
            )
        },
        FanNotice::OtherProgram => {
            let stopped =
                gettext("Baseboard stopped controlling it and will not overwrite the change.");
            let text = if view.locked {
                stopped
            } else {
                format!(
                    "{stopped} {}",
                    gettext("Choose a mode to control it again.")
                )
            };
            warning(gettext("Another program changed this fan"), text)
        }
        FanNotice::Stopped(lost) => {
            let why = match lost {
                Lost::SpeedError => gettext("The speed of a fan could not be read."),
                Lost::Stall => gettext("A fan that must keep spinning has stopped."),
                _ => gettext("The fan driver was reloaded."),
            };
            let text = format!("{why} {}", automatic());
            warning(
                gettext("Baseboard stopped controlling this fan"),
                text.trim_end().to_owned(),
            )
        }
    })
}

/// The panel of manual mode.
struct Panel {
    card: gtk::Box,
    value: gtk::Label,
    rpm: gtk::Label,
    scale: gtk::Scale,
    lowest: gtk::Label,
    stops: gtk::Label,
}

impl Panel {
    fn new() -> Self {
        let label = |classes: &[&str]| gtk::Label::builder().css_classes(classes.to_vec()).build();
        let value = label(&["fan-duty", "numeric"]);
        let unit = label(&["fan-duty-unit", "fan-soft"]);
        unit.set_label("%");
        let rpm = label(&["fan-duty-rpm", "numeric", "fan-soft"]);
        let numbers = gtk::Box::builder()
            .spacing(6)
            .halign(gtk::Align::Center)
            .build();
        rpm.set_margin_start(16);
        for (widget, align) in [
            (&value, gtk::Align::Baseline),
            (&unit, gtk::Align::Baseline),
            (&rpm, gtk::Align::Baseline),
        ] {
            widget.set_valign(align);
            numbers.append(widget);
        }
        let scale = gtk::Scale::with_range(gtk::Orientation::Horizontal, 0.0, 100.0, 1.0);
        scale.set_hexpand(true);
        scale.set_draw_value(false);
        scale.adjustment().set_page_increment(5.0);
        // Translators: read by screen readers for the slider of a fan in
        // manual mode.
        let name = gettext("Fan speed");
        scale.update_property(&[gtk::accessible::Property::Label(&name)]);
        let lowest = label(&["fan-soft", "numeric"]);
        let highest = label(&["fan-soft", "numeric"]);
        highest.set_label(&percent(100));
        let line = gtk::Box::builder().spacing(12).build();
        line.append(&lowest);
        line.append(&scale);
        line.append(&highest);
        let stops = label(&["fan-soft"]);
        // Translators: under the slider of a fan in manual mode; {duty} is
        // "0 %".
        stops.set_label(&gettext("{duty} stops this fan.").replace("{duty}", &percent(0)));
        let card = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(14)
            .css_classes(["card", "fan-manual"])
            .build();
        card.append(&numbers);
        card.append(&line);
        card.append(&stops);
        Self {
            card,
            value,
            rpm,
            scale,
            lowest,
            stops,
        }
    }
}

pub(super) struct Controls {
    pub widget: gtk::Box,
    switch: adw::ToggleGroup,
    sentence: gtk::Label,
    read_only: adw::ActionRow,
    read_only_list: gtk::ListBox,
    notice: Notice,
    panel: Panel,
    shared: Rc<Shared>,
}

/// What the handlers of the widgets share with the page.
#[derive(Default)]
struct Shared {
    view: RefCell<Option<View>>,
    /// The page sets the widgets, not the user.
    updating: Cell<bool>,
    /// The slider was moved and its value is not set yet.
    waiting: RefCell<Option<glib::SourceId>>,
}

impl Controls {
    pub fn new() -> Self {
        let widget = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(12)
            .margin_bottom(18)
            .visible(false)
            .build();
        let switch = adw::ToggleGroup::builder()
            .homogeneous(true)
            .halign(gtk::Align::Center)
            .build();
        for (name, mode) in [("auto", Mode::Auto), ("manual", Mode::Manual)] {
            let label = mode_text(Some(mode));
            switch.add(adw::Toggle::builder().name(name).label(label).build());
        }
        // Translators: read by screen readers for the switch of a fan's mode.
        let name = gettext("Mode");
        switch
            .upcast_ref::<gtk::Widget>()
            .update_property(&[gtk::accessible::Property::Label(&name)]);
        let sentence = gtk::Label::builder()
            .wrap(true)
            .natural_wrap_mode(gtk::NaturalWrapMode::Word)
            .justify(gtk::Justification::Center)
            .css_classes(["fan-soft"])
            .build();
        let row = adw::ActionRow::builder()
            .use_markup(false)
            .title(read_only())
            .build();
        let lock = gtk::Image::from_icon_name("system-lock-screen-symbolic");
        lock.set_accessible_role(gtk::AccessibleRole::Presentation);
        row.add_prefix(&lock);
        let read_only_list = gtk::ListBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .css_classes(["boxed-list"])
            .build();
        read_only_list.append(&row);
        let notice = Notice::new();
        let panel = Panel::new();
        widget.append(&read_only_list);
        widget.append(&switch);
        widget.append(&sentence);
        widget.append(&notice.widget);
        widget.append(&panel.card);
        let controls = Self {
            widget,
            switch,
            sentence,
            read_only: row,
            read_only_list,
            notice,
            panel,
            shared: Rc::default(),
        };
        controls.connect();
        controls
    }

    fn connect(&self) {
        let shared = self.shared.clone();
        self.switch.connect_active_name_notify(move |switch| {
            // A copy: the action shows the fan again before it returns.
            let view = shared.view.borrow().clone();
            let Some(view) = view.filter(|_| !shared.updating.get()) else {
                return;
            };
            let manual = switch.active_name().as_deref() == Some("manual");
            if manual == (view.mode == Some(Mode::Manual)) {
                return;
            }
            // The mode is what the user chose last.
            if let Some(waiting) = shared.waiting.take() {
                waiting.remove();
            }
            let (action, target) = if manual {
                // The speed stays as it is, as far as the minimum lets it.
                let Access::Set { min_duty } = view.access else {
                    return;
                };
                let duty = view.duty.unwrap_or(u8::MAX).max(min_duty);
                let target = (view.key.as_str(), duty).to_variant();
                ("win.set-fan-manual", target)
            } else {
                ("win.set-fan-auto", view.key.to_variant())
            };
            activate(switch, action, &target);
        });
        let shared = self.shared.clone();
        self.panel.scale.connect_value_changed(move |scale| {
            if shared.updating.get() {
                return;
            }
            if let Some(waiting) = shared.waiting.take() {
                waiting.remove();
            }
            let its = shared.clone();
            let moved = scale.clone();
            let waiting = glib::timeout_add_local_once(REST, move || {
                its.waiting.take();
                let key = its.view.borrow().as_ref().map(|view| view.key.clone());
                if let Some(key) = key {
                    let duty = duty_from_percent(moved.value().round().clamp(0.0, 100.0) as u8);
                    activate(&moved, "win.set-fan-manual", &(key, duty).to_variant());
                }
            });
            shared.waiting.replace(Some(waiting));
        });
    }

    pub fn update(&self, view: &View, numbers: &Numbers) {
        self.shared.updating.set(true);
        let set = matches!(view.access, Access::Set { .. });
        self.widget.set_visible(view.access != Access::Hidden);
        self.read_only_list
            .set_visible(matches!(view.access, Access::ReadOnly(_)));
        if let Access::ReadOnly(reason) = view.access {
            let why = why_not(reason, view.role);
            if self.read_only.subtitle().as_deref() != Some(why.as_str()) {
                self.read_only.set_subtitle(&why);
                crate::widgets::describe_row(&self.read_only, None);
            }
        }
        self.switch.set_visible(set);
        self.sentence.set_visible(set);
        self.switch.set_sensitive(!view.busy);
        if !view.pending {
            let name = match view.mode {
                Some(Mode::Manual) => Some("manual"),
                Some(Mode::Auto) => Some("auto"),
                None => None,
            };
            if self.switch.active_name().as_deref() != name {
                self.switch.set_active_name(name);
            }
        }
        let sentence = sentence(view);
        if self.sentence.label() != sentence {
            self.sentence.set_label(&sentence);
        }
        self.notice.set(notice(view).filter(|_| set));
        self.show_panel(view, numbers);
        self.shared.view.replace(Some(view.clone()));
        self.shared.updating.set(false);
    }

    fn show_panel(&self, view: &View, numbers: &Numbers) {
        let panel = &self.panel;
        panel.card.set_visible(view.manual());
        let Access::Set { min_duty } = view.access else {
            return;
        };
        let duty = view.duty.map(duty_to_percent);
        panel
            .value
            .set_label(&duty.map_or_else(|| "–".to_owned(), |duty| duty.to_string()));
        panel.rpm.set_label(&numbers.value(Kind::Fan, view.rpm));
        let lowest = duty_to_percent(min_duty);
        panel.lowest.set_label(&percent(lowest));
        panel.stops.set_visible(lowest == 0);
        panel.scale.adjustment().set_lower(f64::from(lowest));
        panel.scale.set_sensitive(!view.busy);
        // Not while the user moves it, and not before that is set.
        let target = view.target.or(view.duty).map(duty_to_percent);
        if let Some(target) = target.filter(|_| !view.pending)
            && self.shared.waiting.borrow().is_none()
            && panel.scale.value().round() != f64::from(target)
        {
            panel.scale.set_value(f64::from(target));
        }
    }

    pub fn set_narrow(&self, narrow: bool) {
        self.notice.set_narrow(narrow);
    }
}

fn activate(widget: &impl IsA<gtk::Widget>, action: &str, target: &glib::Variant) {
    if let Err(error) = widget.activate_action(action, Some(target)) {
        eprintln!("baseboard: {action}: {error}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn view(access: Access, mode: Option<Mode>) -> View {
        View {
            key: "sys2".into(),
            role: FanRole::Sys,
            access,
            mode,
            duty: Some(115),
            target: Some(115),
            rpm: 905.0,
            curve: true,
            notice: None,
            busy: false,
            locked: false,
            pending: false,
        }
    }

    const SET: Access = Access::Set { min_duty: 0 };

    #[test]
    fn sentences() {
        let said = |mode, curve| {
            sentence(&View {
                curve,
                ..view(SET, mode)
            })
        };
        assert_eq!(
            said(Some(Mode::Auto), true),
            "The board sets the speed using its own curve."
        );
        assert_eq!(
            said(Some(Mode::Auto), false),
            "The board sets the speed. The driver does not report its curve."
        );
        for curve in [true, false] {
            assert_eq!(
                said(Some(Mode::Manual), curve),
                "The fan runs at a fixed speed, whatever the temperature."
            );
        }
        assert_eq!(said(None, true), "The mode could not be read");
    }

    /// Why not (A3.3, A3.6, A3.7).
    #[test]
    fn reasons() {
        let cases = [
            (
                ReadOnly::Untested,
                FanRole::Cpu,
                "Controlling this fan has not been tested on this board.",
            ),
            (
                ReadOnly::Untested,
                FanRole::Pump,
                "Controlling this header has not been tested on this board.",
            ),
            (
                ReadOnly::Driver,
                FanRole::Aux,
                "The driver cannot control this header.",
            ),
            (
                ReadOnly::Revision,
                FanRole::Sys,
                "The PCB revision of this board is not verified.",
            ),
        ];
        for (reason, role, text) in cases {
            assert_eq!(why_not(reason, role), text);
        }
    }

    /// What went wrong (A3.8, A3.9); that the fan is automatic only when it
    /// is.
    #[test]
    fn notices() {
        let said = |notice_of, mode| {
            let view = View {
                notice: Some(notice_of),
                ..view(SET, Some(mode))
            };
            notice(&view).unwrap()
        };
        let rejected = said(FanNotice::Rejected(90), Mode::Auto);
        assert_eq!(rejected.look, Look::Error);
        assert_eq!(
            rejected.title,
            "The board’s controller did not accept the setting"
        );
        assert_eq!(rejected.text, "The fan is back in Automatic BIOS.");
        let button = rejected.button.unwrap();
        assert_eq!(button.target, Some(("sys2", 90_u8).to_variant()));
        assert_eq!(said(FanNotice::Rejected(90), Mode::Manual).text, "");
        let other = said(FanNotice::OtherProgram, Mode::Manual);
        assert_eq!(other.title, "Another program changed this fan");
        assert!(other.button.is_none());
        assert_eq!(
            other.text,
            "Baseboard stopped controlling it and will not overwrite the change. Choose a mode \
             to control it again."
        );
        let locked = notice(&View {
            notice: Some(FanNotice::OtherProgram),
            busy: true,
            locked: true,
            ..view(SET, Some(Mode::Manual))
        });
        assert_eq!(
            locked.unwrap().text,
            "Baseboard stopped controlling it and will not overwrite the change."
        );
        let stopped = said(FanNotice::Stopped(Lost::SpeedError), Mode::Auto);
        assert_eq!(
            stopped.text,
            "The speed of a fan could not be read. The fan is back in Automatic BIOS."
        );
        let stopped = said(FanNotice::Stopped(Lost::Stall), Mode::Manual);
        assert_eq!(stopped.text, "A fan that must keep spinning has stopped.");
        assert_eq!(notice(&view(SET, Some(Mode::Auto))), None);
    }

    /// What is asked of the window.
    #[derive(Default)]
    struct Asked(RefCell<Vec<(String, glib::Variant)>>);

    /// The controls in a window that has the actions. As in the app, an
    /// action shows the fan again before it returns.
    fn in_a_window() -> (Rc<Controls>, Rc<Asked>, gtk::Window) {
        let controls = Rc::new(Controls::new());
        let asked = Rc::new(Asked::default());
        let actions = gtk::gio::SimpleActionGroup::new();
        for (name, kind) in [("set-fan-manual", "(sy)"), ("set-fan-auto", "s")] {
            let kind = glib::VariantTy::new(kind).unwrap();
            let action = gtk::gio::SimpleAction::new(name, Some(kind));
            let asked = asked.clone();
            let shown = controls.clone();
            action.connect_activate(move |action, target| {
                let what = (action.name().to_string(), target.unwrap().clone());
                asked.0.borrow_mut().push(what);
                let view = shown.shared.view.borrow().clone();
                let pending = View {
                    busy: true,
                    pending: true,
                    ..view.unwrap()
                };
                shown.update(&pending, &Numbers::new("."));
            });
            actions.add_action(&action);
        }
        let window = gtk::Window::builder().child(&controls.widget).build();
        window.insert_action_group("win", Some(&actions));
        (controls, asked, window)
    }

    /// Choosing a mode asks for it once, with the speed as it is; showing
    /// one asks for nothing. Needs a display.
    #[test]
    fn switch_asks_for_the_mode() {
        crate::gtk_test::run("switch_asks_for_the_mode", || {
            let numbers = Numbers::new(".");
            let (controls, asked, _window) = in_a_window();
            let auto = View {
                target: None,
                ..view(SET, Some(Mode::Auto))
            };
            controls.update(&auto, &numbers);
            assert!(controls.switch.get_visible() && !controls.panel.card.get_visible());
            assert!(!controls.read_only_list.get_visible());
            assert!(asked.0.borrow().is_empty());
            controls.switch.set_active_name(Some("manual"));
            let manual = ("set-fan-manual".to_owned(), ("sys2", 115_u8).to_variant());
            assert_eq!(asked.0.take(), [manual]);
            // Under way: nothing can be chosen, and it stays as chosen.
            assert!(!controls.switch.is_sensitive());
            assert_eq!(controls.switch.active_name().as_deref(), Some("manual"));
            // Refused: back as it was, which asks for nothing.
            controls.update(&auto, &numbers);
            assert_eq!(controls.switch.active_name().as_deref(), Some("auto"));
            assert!(asked.0.borrow().is_empty());
            // A minimum.
            let minimum = View {
                access: Access::Set { min_duty: 127 },
                ..auto
            };
            controls.update(&minimum, &numbers);
            controls.switch.set_active_name(Some("manual"));
            let manual = ("set-fan-manual".to_owned(), ("sys2", 127_u8).to_variant());
            assert_eq!(asked.0.take(), [manual]);

            controls.update(&view(SET, Some(Mode::Manual)), &numbers);
            controls.switch.set_active_name(Some("auto"));
            let automatic = ("set-fan-auto".to_owned(), "sys2".to_variant());
            assert_eq!(asked.0.take(), [automatic]);
        });
    }

    /// The panel of manual mode (A2.2), and its slider: one change for a
    /// drag, and none for what is shown. Needs a display.
    #[test]
    fn slider_sets_the_speed() {
        crate::gtk_test::run("slider_sets_the_speed", || {
            let numbers = Numbers::new(".");
            let (controls, asked, _window) = in_a_window();
            let panel = &controls.panel;
            let manual = view(SET, Some(Mode::Manual));
            controls.update(&manual, &numbers);
            assert!(panel.card.get_visible() && panel.stops.get_visible());
            assert_eq!(panel.value.label(), "45");
            assert_eq!(panel.rpm.label(), numbers.value(Kind::Fan, 905.0));
            assert_eq!(panel.scale.value(), 45.0);
            assert_eq!(panel.lowest.label(), percent(0));
            // On its way down: the slider has where to, the number where.
            let moving = View {
                target: Some(0),
                duty: Some(90),
                ..manual.clone()
            };
            controls.update(&moving, &numbers);
            assert_eq!(panel.scale.value(), 0.0);
            assert_eq!(panel.value.label(), "35");
            assert!(asked.0.borrow().is_empty());

            for value in [20.0, 40.0, 60.0] {
                panel.scale.set_value(value);
            }
            assert!(asked.0.borrow().is_empty());
            // A sample in between does not move it back.
            controls.update(&moving, &numbers);
            assert_eq!(panel.scale.value(), 60.0);
            crate::gtk_test::wait(REST * 2);
            let set = ("set-fan-manual".to_owned(), ("sys2", 153_u8).to_variant());
            assert_eq!(asked.0.take(), [set]);

            // Automatic right after the slider: no speed comes after it.
            controls.update(&manual, &numbers);
            panel.scale.set_value(70.0);
            controls.switch.set_active_name(Some("auto"));
            crate::gtk_test::wait(REST * 2);
            let automatic = ("set-fan-auto".to_owned(), "sys2".to_variant());
            assert_eq!(asked.0.take(), [automatic]);

            // A minimum: from there on, and nothing stops it.
            let minimum = View {
                access: Access::Set { min_duty: 127 },
                target: Some(140),
                ..manual
            };
            controls.update(&minimum, &numbers);
            assert_eq!(panel.scale.adjustment().lower(), 50.0);
            assert!(!panel.stops.get_visible());
            assert!(asked.0.borrow().is_empty());
        });
    }

    /// Without a helper nothing is there; a fan that cannot be changed has
    /// the reason and no switch. Needs a display.
    #[test]
    fn no_switch() {
        crate::gtk_test::run("no_switch", || {
            let numbers = Numbers::new(".");
            let (controls, _, _window) = in_a_window();
            controls.update(&view(Access::Hidden, Some(Mode::Manual)), &numbers);
            assert!(!controls.widget.get_visible());
            let read_only = Access::ReadOnly(ReadOnly::Untested);
            let cpu = View {
                role: FanRole::Cpu,
                notice: Some(FanNotice::OtherProgram),
                ..view(read_only, Some(Mode::Manual))
            };
            controls.update(&cpu, &numbers);
            assert!(controls.widget.get_visible() && controls.read_only_list.get_visible());
            let shown = [
                controls.switch.get_visible(),
                controls.sentence.get_visible(),
                controls.panel.card.get_visible(),
                controls.notice.widget.get_visible(),
            ];
            assert_eq!(shown, [false; 4]);
        });
    }
}

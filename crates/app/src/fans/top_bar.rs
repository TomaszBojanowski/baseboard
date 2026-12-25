// SPDX-License-Identifier: GPL-3.0-or-later

//! The one bar on top of the list of fans and of the page of a fan
//! (docs/PROJEKT.md §3.5.9): a CPU fan that stopped comes before what there
//! is to say of the system helper.

use baseboard_core::helper::control::Bar;
use gtk::prelude::*;

use super::notice::{Notice, View};
use crate::alert::{self, Alert};

/// What the bar says.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum Top {
    CpuFanStopped,
    Helper(Bar, Box<View>),
}

/// The widget: hidden until there is something to say.
pub(super) struct TopBar {
    pub widget: gtk::Box,
    alert: Alert,
    notice: Notice,
}

impl TopBar {
    pub fn new() -> Self {
        let widget = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .visible(false)
            .build();
        let alert = Alert::new();
        let notice = Notice::new();
        widget.append(&alert.widget);
        widget.append(&notice.widget);
        Self {
            widget,
            alert,
            notice,
        }
    }

    /// Shows `top`; `None` hides the bar.
    pub fn set(&self, top: Option<&Top>) {
        let (title, why) = (alert::cpu_fan_stopped(), alert::cpu_fan_stopped_why());
        let stopped = top == Some(&Top::CpuFanStopped);
        self.alert
            .set(stopped.then_some((title.as_str(), why.as_str())));
        self.notice.set(match top {
            Some(Top::Helper(_, view)) => Some(View::clone(view)),
            _ => None,
        });
        self.widget.set_visible(top.is_some());
    }

    pub fn set_narrow(&self, narrow: bool) {
        self.notice.set_narrow(narrow);
    }
}

#[cfg(test)]
mod tests {
    use super::super::helper_bar::{Names, Temp, view};
    use super::*;

    /// One bar at most, for a stopped CPU fan and for every state of the
    /// helper, and no room taken without one. Needs a display.
    #[test]
    fn one_bar_at_most() {
        crate::gtk_test::run("one_bar_at_most", || {
            let names = Names {
                fan: &|key| key.to_owned(),
                temp: &|_| Temp::Processor,
            };
            let bar = TopBar::new();
            let shown = || {
                [&bar.widget, &bar.alert.widget, &bar.notice.widget]
                    .map(|widget| widget.get_visible())
            };
            assert!(!bar.widget.get_visible());
            for helper in [
                Bar::Stopped { back: true },
                Bar::Permission,
                Bar::NoResponse,
                Bar::Install,
            ] {
                let text = view(&helper, &names);
                bar.set(Some(&Top::Helper(helper, Box::new(text))));
                assert_eq!(shown(), [true, false, true]);
                bar.set(Some(&Top::CpuFanStopped));
                assert_eq!(shown(), [true, true, false]);
            }
            bar.set(None);
            assert!(!bar.widget.get_visible());
        });
    }
}

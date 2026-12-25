// SPDX-License-Identifier: GPL-3.0-or-later

//! Debug builds only: `BASEBOARD_DEBUG_TOUR=1` walks through the window as
//! a user would (docs/PROJEKT.md §8, Z10). It clicks every row of the
//! sidebar; on the Overview, Fans and System pages it clicks every card,
//! tile and row that can be clicked, and checks that each one opens what
//! its text names, that the status sentence says what the tree shows,
//! that nothing expected is missing, and that no text of a page or subpage
//! is cut off; with a helper on its bus (`tests/fake_helper.py`) it sets
//! fans and gives them back; from the main menu it opens
//! Preferences (a switch, "Visible Readings" and a switch there), the
//! keyboard shortcuts and About; it copies the system information, checks
//! the clipboard and quits. It prints a line for each check and
//! "baseboard: tour done" when all of them passed. `tests/tour.sh` runs it
//! on an invisible X server, tells it how many fans of the tree open their
//! curve (`BASEBOARD_TOUR_CURVES`) and whether its processor is close to
//! its limit (`BASEBOARD_TOUR_HOT`), and also fails on any warning of GTK
//! or GLib.
//!
//! The tour looks at the window only as it is drawn (`Tour::on_screen`):
//! right after a frame, when GTK has laid out all that changed before it,
//! as a user sees it. What comes a moment later, as the readings of the
//! next second, a reply of the helper or the click a button sends after
//! it has shown itself pressed, the tour waits for up to five seconds,
//! asking on each drawn frame (`Tour::until`); it never waits a fixed
//! time.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::task::{Poll, Waker};
use std::time::{Duration, Instant};

use adw::prelude::*;
use baseboard_core::profile::FanRole;
use baseboard_core::readings::{GroupKind, Name};
use baseboard_core::units::Numbers;
use gettextrs::{gettext, pgettext};
use gtk::{gdk, gio, glib, pango};

use crate::config;
use crate::fans::FansPage;
use crate::overview::{self, OverviewPage, SensorsView};
use crate::system::SystemPage;
use crate::window::{BaseboardWindow, Page};

/// How long the tour waits for a frame of the window, and for what comes
/// a moment later.
const DEADLINE: Duration = Duration::from_secs(5);
/// How long a page may take to get its first readings and what a helper
/// says of them.
const FIRST_READINGS: Duration = Duration::from_secs(10);

/// What a large number or a row of the Overview opens.
#[derive(Debug, Clone, Copy)]
enum Opens {
    /// "All Sensors" on a group, or at its top.
    Sensors(Option<GroupKind>),
    FansPage,
}

/// What the cards, tiles and rows of the Overview open, from what they
/// say (D67).
fn overview_expected() -> [(String, Opens); 7] {
    let sensors = |kind| Opens::Sensors(Some(kind));
    [
        (gettext("Processor"), sensors(GroupKind::Cpu)),
        (gettext("Graphics card"), sensors(GroupKind::Gpu)),
        (gettext("Motherboard"), sensors(GroupKind::Board)),
        (gettext("Fans"), Opens::FansPage),
        (
            pgettext("system memory", "Memory"),
            sensors(GroupKind::Memory),
        ),
        (gettext("Disks"), sensors(GroupKind::Disks)),
        (gettext("All sensors"), Opens::Sensors(None)),
    ]
}

/// The tree has a processor close to its limit (`tests/tour.sh`).
fn hot() -> bool {
    std::env::var_os("BASEBOARD_TOUR_HOT").is_some_and(|hot| !hot.is_empty())
}

/// The bus of the tour has a helper (`tests/fake_helper.py`).
fn helper() -> bool {
    std::env::var_os("BASEBOARD_TOUR_HELPER").is_some_and(|helper| !helper.is_empty())
}

/// The status sentence of the tree: the processor close to its limit, or
/// all fine; it is a row to click only when it warns.
fn status_says(texts: &[String]) -> bool {
    match texts.first() {
        Some(title) if hot() => {
            let words = gettext("Processor is very hot: {value}");
            let start = words.split("{value}").next().unwrap_or_default();
            title.starts_with(start)
        }
        Some(title) => *title == crate::alert::everything_fine(),
        None => false,
    }
}

/// The row of the status sentence on the Overview and the System page.
fn is_status(widget: &gtk::Widget) -> bool {
    widget.has_css_class("status-row")
}

/// The bar of the Fans page that says how to install the system helper.
fn installs_helper(widget: &gtk::Widget) -> bool {
    widget
        .dynamic_cast_ref::<gtk::Actionable>()
        .and_then(|actionable| actionable.action_name())
        .as_deref()
        == Some("win.install-helper")
}

/// Starts the tour when `BASEBOARD_DEBUG_TOUR` is set.
pub fn start(app: &adw::Application, window: &BaseboardWindow) {
    if std::env::var_os("BASEBOARD_DEBUG_TOUR").is_none() {
        return;
    }
    // Pages open at once, without animations to wait for.
    if let Some(settings) = gtk::Settings::default() {
        settings.set_gtk_enable_animations(false);
    }
    let tour = Tour {
        app: app.clone(),
        window: window.clone(),
        failed: Rc::default(),
    };
    glib::MainContext::default().spawn_local(async move {
        tour.sidebar().await;
        tour.overview().await;
        tour.fans().await;
        if helper() {
            tour.control().await;
        }
        tour.system().await;
        tour.menu().await;
        tour.copy().await;
        if helper() {
            tour.stopped_helper().await;
        }
        tour.end();
    });
}

/// The tour; its copies count the failed checks together.
#[derive(Clone)]
struct Tour {
    app: adw::Application,
    window: BaseboardWindow,
    failed: Rc<Cell<u32>>,
}

impl Tour {
    fn check(&self, ok: bool, what: &str) {
        if ok {
            eprintln!("baseboard: tour: ok: {what}");
        } else {
            self.failed.set(self.failed.get() + 1);
            eprintln!("baseboard: tour: FAILED: {what}");
        }
    }

    /// Says how the tour went and quits.
    fn end(&self) {
        match self.failed.get() {
            0 => eprintln!("baseboard: tour done"),
            failed => eprintln!("baseboard: tour failed: {failed} checks"),
        }
        self.app.quit();
    }

    /// `look` at the window right after its next frame is drawn (`drawn`).
    /// Without a frame in five seconds no check after this one would mean
    /// anything: the tour fails once and ends, and this never returns.
    async fn on_screen<T: 'static>(&self, look: impl FnOnce(&Tour) -> T + 'static) -> T {
        let tour = self.clone();
        match drawn(self.window.upcast_ref(), move || look(&tour)).await {
            Some(seen) => seen,
            None => {
                self.check(false, "the window draws a frame in 5 s");
                self.end();
                std::future::pending().await
            }
        }
    }

    /// Checks `ok` on the window as it is drawn.
    async fn shows(&self, what: &str, ok: impl FnOnce(&Tour) -> bool + 'static) -> bool {
        let ok = self.on_screen(ok).await;
        self.check(ok, what);
        ok
    }

    /// Waits up to `deadline` for `there`, asked on each drawn frame.
    async fn wait_for(&self, deadline: Duration, there: impl Fn(&Tour) -> bool + 'static) -> bool {
        let there = Rc::new(there);
        let start = Instant::now();
        loop {
            let ask = there.clone();
            if self.on_screen(move |tour| ask(tour)).await {
                return true;
            }
            if start.elapsed() >= deadline {
                return false;
            }
        }
    }

    /// Waits up to five seconds for `there` and checks that it came: the
    /// values of the fans come once a second, the replies of the helper a
    /// moment after a call.
    async fn until(&self, what: &str, there: impl Fn(&Tour) -> bool + 'static) -> bool {
        let ok = self.wait_for(DEADLINE, there).await;
        self.check(ok, what);
        ok
    }

    /// Shows `page` and waits up to ten seconds for its readings and for
    /// what can be clicked on it to be `complete`: some of it comes with
    /// the first readings, some with what the helper says a moment later.
    /// What can be clicked then, complete or not.
    async fn open(
        &self,
        page: Page,
        complete: impl Fn(&[gtk::Widget]) -> bool + 'static,
    ) -> Vec<gtk::Widget> {
        self.window.close_subpages();
        self.window.select_page(page);
        let complete = Rc::new(complete);
        let start = Instant::now();
        loop {
            let complete = complete.clone();
            let (found, done) = self
                .on_screen(move |tour| {
                    let found = tour.clickables();
                    let done = tour.loaded() && complete(&found);
                    (found, done)
                })
                .await;
            if done || start.elapsed() >= FIRST_READINGS {
                return found;
            }
        }
    }

    /// The page shown has its readings: its stack shows them, not the
    /// status page of before the first ones.
    fn loaded(&self) -> bool {
        self.window
            .shown()
            .0
            .and_then(|page| find::<gtk::Stack>(&page))
            .is_some_and(|stack| stack.visible_child_name().as_deref() != Some("status"))
    }

    fn clickables(&self) -> Vec<gtk::Widget> {
        self.window
            .shown()
            .0
            .map(|page| clickables(&page))
            .unwrap_or_default()
    }

    /// Clicks `widget` and waits up to five seconds for `opened`. A button
    /// sends its click only once it has shown itself pressed, a quarter of
    /// a second later, and what was open before must not count. `None`
    /// when the widget cannot be clicked.
    async fn click(
        &self,
        widget: &gtk::Widget,
        what: &str,
        opened: impl Fn(&Tour) -> bool + 'static,
    ) -> Option<bool> {
        let landed = Rc::new(Cell::new(!widget.is::<gtk::Button>()));
        let button = widget.downcast_ref::<gtk::Button>().cloned();
        let handler = button.as_ref().map(|button| {
            let landed = landed.clone();
            button.connect_clicked(move |_| landed.set(true))
        });
        let ok = if widget.is_sensitive() && widget.activate() {
            let ok = self
                .wait_for(DEADLINE, move |tour| landed.get() && opened(tour))
                .await;
            Some(ok)
        } else {
            self.check(false, &format!("{what} can be clicked"));
            None
        };
        if let (Some(button), Some(handler)) = (button, handler) {
            button.disconnect(handler);
        }
        ok
    }

    /// The title of the subpage shown.
    fn subpage(&self) -> Option<String> {
        self.window.shown().1.map(|page| page.title().to_string())
    }

    /// The page shown and its subpage, in words; for "All Sensors" also
    /// where it is scrolled to.
    fn seen(&self) -> String {
        let (page, subpage) = self.window.shown();
        let name = page.as_ref().map_or("no page", |p| p.type_().name());
        let Some(subpage) = subpage else {
            return name.to_owned();
        };
        let mut seen = format!("{name} > {:?}", subpage.title());
        if let Some(view) = page
            .and_downcast::<OverviewPage>()
            .map(|overview| overview.sensors_view())
        {
            seen += &format!(
                ", scrolled to {:.0} of {:.0}, groups at {:?}",
                view.value, view.max, view.groups
            );
        }
        seen
    }

    fn opened(&self, opens: Opens) -> bool {
        let (page, subpage) = self.window.shown();
        match opens {
            Opens::FansPage => page.is_some_and(|p| p.is::<FansPage>()) && subpage.is_none(),
            Opens::Sensors(group) => {
                subpage.is_some_and(|p| p.title() == gettext("All Sensors"))
                    && page
                        .and_downcast::<OverviewPage>()
                        .is_some_and(|overview| shows(&overview.sensors_view(), group))
            }
        }
    }

    /// Each row of the sidebar shows its page, also in a narrow window,
    /// where the sidebar and the page take turns.
    async fn sidebar(&self) {
        let pages = [Page::Overview, Page::Fans, Page::System];
        for (index, page) in pages.into_iter().enumerate() {
            self.window.close_subpages();
            self.window.show_sidebar();
            let rows = self
                .on_screen(|tour| {
                    find::<adw::Sidebar>(tour.window.upcast_ref())
                        .map(|sidebar| clickables(sidebar.upcast_ref()))
                        .unwrap_or_default()
                })
                .await;
            self.check(rows.len() == pages.len(), "the sidebar has a row per page");
            let Some(row) = rows.get(index) else {
                continue;
            };
            let what = format!(
                "sidebar {:?}",
                texts(row).first().cloned().unwrap_or_default()
            );
            let shown = move |tour: &Tour| tour.window.shown().0.is_some_and(|w| is_page(&w, page));
            if let Some(ok) = self.click(row, &what, shown).await {
                self.check(ok, &format!("{what} shows {page:?}"));
            }
        }
    }

    /// Every text of the window shows whole, in `place`, as drawn.
    async fn whole_texts(&self, place: &str) {
        let cut = self
            .on_screen(|tour| cut_texts(tour.window.upcast_ref()))
            .await;
        self.check(
            cut.is_empty(),
            &format!("no text is cut on {place}: {cut:?}"),
        );
    }

    /// The row of the status sentence of the page shown.
    fn status_row(&self) -> Option<gtk::Widget> {
        let page = self.window.shown().0?;
        find_all::<adw::ActionRow>(&page)
            .into_iter()
            .map(|row| row.upcast::<gtk::Widget>())
            .find(|row| row.is_mapped() && is_status(row))
    }

    async fn overview(&self) {
        let expected = overview_expected();
        let wanted: Vec<String> = expected.iter().map(|(text, _)| text.clone()).collect();
        // The processor warns after three readings close to its limit.
        let clickables = self
            .open(Page::Overview, move |found| {
                let shown: Vec<String> = found.iter().flat_map(texts).collect();
                wanted.iter().all(|text| shown.contains(text))
                    && (!hot() || found.iter().any(is_status))
            })
            .await;
        let status = self
            .on_screen(|tour| tour.status_row().map(|row| texts(&row)))
            .await;
        self.check(
            status.as_deref().is_some_and(status_says),
            &format!("the Overview says what the tree shows: {status:?}"),
        );
        self.whole_texts("the Overview").await;
        let mut found = Vec::new();
        let mut warned = false;
        for widget in clickables {
            let texts = texts(&widget);
            let what = format!("Overview {:?}", texts.first().cloned().unwrap_or_default());
            let opens = if is_status(&widget) {
                // Only a warning is a row to click: it opens the group of
                // the processor.
                warned = true;
                Opens::Sensors(Some(GroupKind::Cpu))
            } else if let Some((text, opens)) =
                expected.iter().find(|(text, _)| texts.contains(text))
            {
                found.push(text.clone());
                *opens
            } else {
                self.check(false, &format!("{what}: nothing expected of {texts:?}"));
                continue;
            };
            let opened = move |tour: &Tour| tour.opened(opens);
            let Some(ok) = self.click(&widget, &what, opened).await else {
                continue;
            };
            let seen = self.on_screen(Tour::seen).await;
            self.check(ok, &format!("{what} opens {opens:?} (seen: {seen})"));
            self.whole_texts(&seen).await;
            self.window.close_subpages();
            self.window.select_page(Page::Overview);
        }
        self.check(
            warned == hot(),
            "the status sentence is a row to click when it warns, and only then",
        );
        // Nothing expected is missing.
        for (text, _) in &expected {
            self.check(
                found.contains(text),
                &format!("the Overview shows {text:?}"),
            );
        }
    }

    /// Every clickable row of the Fans page opens the curve page named as
    /// the row; as many rows as the tree has fans with curves
    /// (`BASEBOARD_TOUR_CURVES`; none with the driver of the kernel). The
    /// bar about the system helper opens how to install it.
    async fn fans(&self) {
        let curves = std::env::var("BASEBOARD_TOUR_CURVES")
            .ok()
            .and_then(|count| count.parse::<usize>().ok());
        // Without a helper on the bus of the tour (`tests/tour.sh`) a driver
        // that controls fans says how to install it; the one of the kernel
        // says nothing of it.
        let bars = curves.map(|curves| usize::from(curves > 0 && !helper()));
        let clickables = self
            .open(Page::Fans, move |found| {
                let installs = found
                    .iter()
                    .filter(|widget| installs_helper(widget))
                    .count();
                bars == Some(installs) && curves == Some(found.len() - installs)
            })
            .await;
        self.whole_texts("the Fans page").await;
        let mut opened = 0;
        let mut installs = 0;
        for widget in clickables {
            if installs_helper(&widget) {
                installs += 1;
                self.install_helper(&widget).await;
                continue;
            }
            let texts = texts(&widget);
            let what = format!("Fans {:?}", texts.first().cloned().unwrap_or_default());
            let shown =
                move |tour: &Tour| tour.subpage().is_some_and(|title| texts.contains(&title));
            let Some(ok) = self.click(&widget, &what, shown).await else {
                continue;
            };
            let seen = self.on_screen(Tour::seen).await;
            self.check(ok, &format!("{what} opens its curve page (seen: {seen})"));
            self.whole_texts(&seen).await;
            opened += usize::from(ok);
            self.window.close_subpages();
        }
        self.check(
            curves == Some(opened),
            &format!("{opened} fans open their curve, {curves:?} expected"),
        );
        self.check(
            bars == Some(installs),
            &format!("{installs} bars about the system helper, {bars:?} expected"),
        );
    }

    /// Opens the page of the fan with this name, over the list.
    async fn open_fan(&self, name: &str) {
        let is_it = {
            let name = name.to_owned();
            move |row: &gtk::Widget| texts(row).iter().any(|text| simple(text) == name)
        };
        let rows = {
            let is_it = is_it.clone();
            self.open(Page::Fans, move |found| found.iter().any(&is_it))
                .await
        };
        let Some(row) = rows.into_iter().find(is_it) else {
            self.check(false, &format!("the list has {name:?}"));
            return;
        };
        let title = name.to_owned();
        let shown = move |tour: &Tour| tour.subpage().is_some_and(|t| simple(&t) == title);
        let opened = self.click(&row, name, shown).await;
        self.check(opened == Some(true), &format!("{name:?} opens its page"));
    }

    /// The widgets of one type on screen.
    fn mapped<W: IsA<gtk::Widget>>(&self) -> Vec<W> {
        let mut found = find_all::<W>(self.window.upcast_ref());
        found.retain(|widget| widget.is_mapped() && widget.height() > 0);
        found
    }

    fn says(&self, text: &str) -> bool {
        let labels = self.mapped::<gtk::Label>();
        labels.iter().any(|label| label.label() == text)
    }

    /// The button on screen with this text.
    fn button(&self, text: &str) -> Option<gtk::Button> {
        let mut buttons = self.mapped::<gtk::Button>();
        buttons.retain(|button| texts(button.upcast_ref()).iter().any(|t| t == text));
        buttons.pop()
    }

    /// Presses the button on screen with this text.
    async fn press(&self, text: &str) {
        let wanted = text.to_owned();
        let button = self.on_screen(move |tour| tour.button(&wanted)).await;
        match button {
            Some(button) if button.is_sensitive() => button.emit_clicked(),
            other => self.check(false, &format!("{text:?} can be clicked: {other:?}")),
        }
    }

    async fn choose_mode(&self, name: &str) {
        let switch = self
            .on_screen(|tour| tour.mapped::<adw::ToggleGroup>().into_iter().next())
            .await;
        match switch {
            Some(switch) if switch.is_sensitive() => switch.set_active_name(Some(name)),
            other => self.check(false, &format!("the switch of the mode: {other:?}")),
        }
    }

    /// The switch is at this mode, and no change is under way.
    fn mode_is(&self, name: &str) -> bool {
        let switches = self.mapped::<adw::ToggleGroup>();
        switches.first().is_some_and(|switch| {
            switch.is_sensitive() && switch.active_name().as_deref() == Some(name)
        })
    }

    async fn move_slider(&self, percent: f64) {
        let scale = self
            .on_screen(|tour| tour.mapped::<gtk::Scale>().into_iter().next())
            .await;
        match scale {
            Some(scale) if scale.is_sensitive() => scale.set_value(percent),
            other => self.check(false, &format!("the slider of the speed: {other:?}")),
        }
    }

    /// The speed in large type is this.
    fn speed_is(&self, percent: &str) -> bool {
        let labels = self.mapped::<gtk::Label>();
        labels
            .iter()
            .any(|label| label.has_css_class("fan-duty") && label.label() == percent)
    }

    /// With a helper (`tests/fake_helper.py`): the switch, the slider, the
    /// banner, what cannot be set and what goes wrong (`control_sys1`),
    /// another program, and an `emergency`.
    async fn control(&self) {
        let name = |role, number| {
            let name = Name::Fan { role, number };
            simple(&overview::name(&name, &Numbers::new(".")))
        };
        let cpu = name(FanRole::Cpu, 1);
        let (sys1, sys2) = (name(FanRole::Sys, 1), name(FanRole::Sys, 2));
        self.open(Page::Fans, |found| !found.is_empty()).await;
        let footer = gettext("Select a system fan to set its speed.");
        let says_open = move |tour: &Tour| {
            let labels = tour.mapped::<gtk::Label>();
            labels.iter().any(|label| simple(&label.label()) == footer)
        };
        self.until(
            "the list says what opens the speed of a fan",
            says_open.clone(),
        )
        .await;
        let not_controlled = gettext("The driver cannot control this header.");
        self.shows(
            "the list says why the extra fan cannot be set",
            move |tour| {
                let rows = tour.mapped::<gtk::Inscription>();
                rows.iter().any(|line| {
                    let text = line.text();
                    text.is_some_and(|text| text.contains(not_controlled.as_str()))
                })
            },
        )
        .await;
        self.whole_texts("the Fans page with a helper").await;

        self.open_fan(&cpu).await;
        let why = gettext("Controlling this fan has not been tested on this board.");
        self.shows(
            "the processor's fan is read only, and its page says why",
            move |tour| tour.says(&why) && tour.mapped::<adw::ToggleGroup>().is_empty(),
        )
        .await;
        self.whole_texts(&cpu).await;

        let sys4 = name(FanRole::Sys, 4);
        self.open_fan(&sys4).await;
        let unchecked = gettext("Controlling this header has not been tested on this board.");
        self.shows("the last system fan can be set", move |tour| {
            let switches = tour.mapped::<adw::ToggleGroup>();
            !tour.says(&unchecked) && switches.first().is_some_and(|switch| switch.is_sensitive())
        })
        .await;

        self.control_sys1(&sys1).await;

        let other = gettext("Another program changed this fan");
        // Said before the reply to the call, which unlocks the switch.
        let taken = move |tour: &Tour| {
            let switches = tour.mapped::<adw::ToggleGroup>();
            tour.says(&other) && switches.first().is_some_and(|switch| switch.is_sensitive())
        };
        self.open_fan(&sys2).await;
        self.choose_mode("manual").await;
        let manual = |tour: &Tour| tour.mode_is("manual");
        self.until("another fan in manual mode", manual).await;
        self.choose_mode("auto").await;
        self.until("another program's change is said", taken.clone())
            .await;
        self.whole_texts(&format!("{sys2}, changed by another program"))
            .await;
        // Automatic again: the fake helper hands it to another program at
        // once.
        self.choose_mode("auto").await;
        self.until("another program has the fan again", taken).await;

        self.emergency(&cpu, &sys1, &sys2, says_open).await;
    }

    /// An emergency, on the list and on the pages of the fans; another
    /// program has `sys2`. `says_open`: the list says what opens the speed
    /// of a fan.
    async fn emergency(
        &self,
        cpu: &str,
        sys1: &str,
        sys2: &str,
        says_open: impl Fn(&Tour) -> bool + Clone + 'static,
    ) {
        let manual = |tour: &Tour| tour.mode_is("manual");
        self.open_fan(sys1).await;
        self.choose_mode("manual").await;
        self.until("manual mode before an emergency", manual).await;
        self.move_slider(100.0).await;
        self.until("full speed", |tour| tour.speed_is("100")).await;
        self.open(Page::Fans, |found| !found.is_empty()).await;
        let hot = gettext("Fans in manual mode run at full speed");
        let says_hot = move |tour: &Tour| tour.says(&hot);
        self.until("an emergency is said", says_hot.clone()).await;
        let full_speed = pgettext("fan state", "Full speed");
        self.shows("the row of the fan says full speed", move |tour| {
            let rows = tour.mapped::<gtk::Inscription>();
            rows.iter().any(|line| {
                let text = line.text();
                text.is_some_and(|text| text.contains(full_speed.as_str()))
            })
        })
        .await;
        let asks = says_open.clone();
        self.shows("the list asks for no speed in an emergency", move |tour| {
            !asks(tour)
        })
        .await;
        self.whole_texts("the Fans page, an emergency").await;
        self.clear_waits("on the list").await;
        let (width, height) = self.window.default_size();
        for (width, height) in [(1200, 800), (370, 720), (width, height)] {
            self.window.set_default_size(width, height);
            self.until("the button of the bar has its place", move |tour| {
                let button = tour.button(&gettext("Clear Lock"));
                let under_the_text = |b: gtk::Button| b.halign() == gtk::Align::Start;
                button.map(under_the_text) == Some(width < 600)
            })
            .await;
            self.clear_waits(&format!("on the list, {width} pixels wide"))
                .await;
        }

        self.open_fan(cpu).await;
        self.shows(
            "the page of a read-only fan says the emergency",
            says_hot.clone(),
        )
        .await;
        self.whole_texts(&format!("{cpu}, an emergency")).await;
        self.clear_waits(cpu).await;
        self.open_fan(sys1).await;
        let locked = {
            let says_hot = says_hot.clone();
            move |tour: &Tour| {
                let switches = tour.mapped::<adw::ToggleGroup>();
                says_hot(tour)
                    && switches
                        .first()
                        .is_some_and(|switch| !switch.is_sensitive())
            }
        };
        self.shows("the page of a locked fan says the emergency", locked)
            .await;
        self.whole_texts(&format!("{sys1}, an emergency")).await;
        self.clear_waits(sys1).await;
        let stopped =
            gettext("Baseboard stopped controlling it and will not overwrite the change.");
        let choose = format!(
            "{stopped} {}",
            gettext("Choose a mode to control it again.")
        );
        self.open_fan(sys2).await;
        self.shows(
            "the page of a fan that another program changed asks for no mode in an emergency",
            move |tour| tour.says(&stopped),
        )
        .await;
        self.whole_texts(&format!("{sys2}, an emergency")).await;
        self.open_fan(sys1).await;
        // The processor of the fake helper cools down when it is asked.
        let asked = WidgetExt::activate_action(&self.window, "win.ask-helper", None);
        self.check(asked.is_ok(), "the helper is asked again");
        self.until("the emergency can be cleared", |tour| {
            let button = tour.button(&gettext("Clear Lock"));
            button.is_some_and(|button| button.is_sensitive())
        })
        .await;
        self.press(&gettext("Clear Lock")).await;
        self.until(
            "the emergency is cleared on the page of a fan",
            move |tour| !says_hot(tour) && tour.mode_is("auto"),
        )
        .await;
        self.open_fan(sys2).await;
        self.shows(
            "the page of a fan that another program changed asks for a mode again",
            move |tour| tour.says(&choose),
        )
        .await;
        self.open(Page::Fans, |found| !found.is_empty()).await;
        self.shows("the list says again what opens the speed", says_open)
            .await;
    }

    /// "Clear Lock" is there, and cannot be clicked while it is too hot.
    async fn clear_waits(&self, place: &str) {
        let what = format!("\"Clear Lock\" cannot be clicked while it is too hot, {place}");
        self.until(&what, |tour| {
            let button = tour.button(&gettext("Clear Lock"));
            button.is_some_and(|button| !button.is_sensitive())
        })
        .await;
    }

    /// The helper stops while a fan is in manual mode: the pages of the
    /// fans say it as the list does, with "Try Again". The last part of the
    /// tour, because the fake helper stays away.
    async fn stopped_helper(&self) {
        let name = |role, number| {
            let name = Name::Fan { role, number };
            simple(&overview::name(&name, &Numbers::new(".")))
        };
        // Not the first one, which is still at the 100 % of the emergency.
        let (cpu, sys3) = (name(FanRole::Cpu, 1), name(FanRole::Sys, 3));
        self.open_fan(&sys3).await;
        self.choose_mode("manual").await;
        self.until("manual mode before the helper stops", |tour| {
            tour.mode_is("manual")
        })
        .await;
        self.move_slider(96.0).await;
        let title = gettext("The system helper stopped");
        let stopped = move |tour: &Tour| tour.says(&title);
        // The app waits five seconds for a restart of the helper first.
        let said = self.wait_for(FIRST_READINGS, stopped.clone()).await;
        self.check(
            said,
            "the page of a system fan says that the helper stopped",
        );
        self.whole_texts(&format!("{sys3}, the helper stopped"))
            .await;
        self.open_fan(&cpu).await;
        self.shows(
            "the page of a read-only fan says that the helper stopped",
            stopped,
        )
        .await;
        self.whole_texts(&format!("{cpu}, the helper stopped"))
            .await;
        let try_again = gettext("Try Again");
        self.shows(
            "the page of a fan can ask for the helper again",
            move |tour| {
                tour.button(&try_again)
                    .is_some_and(|button| button.is_sensitive())
            },
        )
        .await;
    }

    /// The first system fan: the switch and the slider, the banner, no
    /// permission, a controller that refuses, and another program.
    async fn control_sys1(&self, sys1: &str) {
        self.open_fan(sys1).await;
        let automatic = gettext("The board sets the speed using its own curve.");
        self.shows(
            "a system fan has a switch, in automatic mode",
            move |tour| tour.mode_is("auto") && tour.says(&automatic),
        )
        .await;
        self.whole_texts(sys1).await;
        self.choose_mode("manual").await;
        let keeps = gettext("The fan runs at a fixed speed, whatever the temperature.");
        let manual = move |tour: &Tour| tour.mode_is("manual") && tour.says(&keeps);
        self.until("the switch sets manual mode", manual).await;
        self.move_slider(45.0).await;
        self.until("the slider sets the speed", |tour| tour.speed_is("45"))
            .await;
        self.until("the banner says that changes stay", |tour| {
            tour.mapped::<adw::Banner>().iter().any(|b| b.is_revealed())
        })
        .await;
        let folded = gettext("Curve in the board’s controller");
        self.shows("the curve is folded in manual mode", move |tour| {
            tour.says(&folded)
        })
        .await;
        self.whole_texts(&format!("{sys1}, manual")).await;

        self.move_slider(98.0).await;
        let refused = gettext("Not changed: permission denied");
        self.until("no permission is said", move |tour| tour.says(&refused))
            .await;
        self.until("the slider goes back without a permission", |tour| {
            let scales = tour.mapped::<gtk::Scale>();
            scales.first().is_some_and(|scale| scale.value() == 45.0)
        })
        .await;

        self.move_slider(99.0).await;
        let rejected = gettext("The board’s controller did not accept the setting");
        let said = {
            let rejected = rejected.clone();
            move |tour: &Tour| tour.says(&rejected)
        };
        self.until("a controller that refuses is said", said.clone())
            .await;
        self.until("the fan is automatic again", |tour| tour.mode_is("auto"))
            .await;
        self.whole_texts(&format!("{sys1}, refused")).await;
        self.press(&gettext("Try Again")).await;
        // The notice stays on screen while the helper is asked again: only
        // the switch, locked until the reply, tells the second refusal.
        let refused_again = {
            let said = said.clone();
            move |tour: &Tour| tour.mode_is("auto") && said(tour)
        };
        self.until("refused again", refused_again).await;

        self.choose_mode("manual").await;
        let again = {
            let said = said.clone();
            move |tour: &Tour| tour.mode_is("manual") && !said(tour)
        };
        self.until("manual mode without the notice", again).await;

        self.move_slider(97.0).await;
        let other = gettext("Another program changed this fan");
        let says_other = move |tour: &Tour| tour.says(&other);
        let taken = {
            let says_other = says_other.clone();
            move |tour: &Tour| tour.mode_is("auto") && says_other(tour)
        };
        self.until("another program's change is said when it is refused", taken)
            .await;
        let not_refused = {
            let says_other = says_other.clone();
            move |tour: &Tour| says_other(tour) && !said(tour)
        };
        self.shows("it is not the controller that refused", not_refused)
            .await;
        let try_again = gettext("Try Again");
        self.shows(
            "nothing to try again over another program's change",
            move |tour| tour.button(&try_again).is_none(),
        )
        .await;
        self.choose_mode("manual").await;
        let again = move |tour: &Tour| tour.mode_is("manual") && !says_other(tour);
        self.until("manual mode after another program", again).await;
        self.press(&gettext("Restore Automatic BIOS")).await;
        self.until("the banner takes everything back", |tour| {
            let banners = tour.mapped::<adw::Banner>();
            tour.mode_is("auto") && !banners.iter().any(|banner| banner.is_revealed())
        })
        .await;
    }

    /// "How to Install" opens its dialog, whose sections unfold and whose
    /// buttons copy their commands.
    async fn install_helper(&self, button: &gtk::Widget) {
        let title = gettext("Install the System Helper");
        let dialog = {
            let title = title.clone();
            move |tour: &Tour| {
                tour.window
                    .visible_dialog()
                    .filter(|dialog| dialog.title() == title)
            }
        };
        let opened = {
            let dialog = dialog.clone();
            move |tour: &Tour| dialog(tour).is_some()
        };
        let Some(ok) = self.click(button, "Fans \"How to Install\"", opened).await else {
            return;
        };
        self.check(ok, "Fans \"How to Install\" opens its dialog");
        let Some(dialog) = self.on_screen(dialog).await else {
            return;
        };
        self.whole_texts(&title).await;
        let sections = find_all::<adw::ExpanderRow>(dialog.upcast_ref());
        for section in &sections {
            section.set_expanded(true);
        }
        self.whole_texts(&title).await;
        self.check(
            texts(dialog.upcast_ref()).contains(&crate::helper_dialog::left_behind()),
            &format!("{title:?} says what a removal leaves behind"),
        );
        let buttons = {
            let dialog = dialog.clone();
            self.on_screen(move |_| {
                let mut buttons = find_all::<gtk::Button>(dialog.upcast_ref());
                buttons.retain(|button| {
                    button.is_mapped()
                        && button.icon_name().as_deref() == Some("edit-copy-symbolic")
                });
                buttons
            })
            .await
        };
        let mut copied = Vec::new();
        for button in buttons {
            button.emit_clicked();
            let text = self.window.clipboard().read_text_future().await;
            copied.extend(text.ok().flatten().map(|text| text.to_string()));
        }
        let begins = |start: &str| copied.iter().any(|command| command.starts_with(start));
        self.check(
            sections.len() == 2
                && copied.len() == 3
                && begins("sudo dnf copr enable ")
                && begins("sudo dnf remove ")
                && begins("sudo /usr/libexec/baseboard-helper "),
            &format!("{title:?} copies its commands: {copied:?}"),
        );
        dialog.close();
        self.until(&format!("{title:?} closes"), |tour| {
            tour.window.visible_dialog().is_none()
        })
        .await;
    }

    /// The status row says what the Overview says (a system that only
    /// reads the fans: that the readings work) and opens "Diagnostics",
    /// "Technical details" its page; both are there.
    async fn system(&self) {
        let diagnostics = gettext("Diagnostics");
        let details = gettext("Technical Details");
        let details_row = gettext("Technical details");
        let clickables = {
            let details_row = details_row.clone();
            self.open(Page::System, move |found| {
                found.iter().any(is_status)
                    && found
                        .iter()
                        .any(|widget| texts(widget).contains(&details_row))
            })
            .await
        };
        let status = self
            .on_screen(|tour| tour.status_row().map(|row| texts(&row)))
            .await;
        let says = status.as_deref().is_some_and(|texts| {
            status_says(texts) || (!hot() && texts.first() == Some(&crate::alert::readings_work()))
        });
        self.check(
            says,
            &format!("the System page says what the tree shows: {status:?}"),
        );
        self.whole_texts("the System page").await;
        let mut opened = Vec::new();
        for widget in clickables {
            let texts = texts(&widget);
            let what = format!("System {:?}", texts.first().cloned().unwrap_or_default());
            let page = if is_status(&widget) {
                diagnostics.clone()
            } else if texts.contains(&details_row) {
                details.clone()
            } else {
                self.check(false, &format!("{what}: nothing expected of {texts:?}"));
                continue;
            };
            let shown = {
                let page = page.clone();
                move |tour: &Tour| tour.subpage().as_ref() == Some(&page)
            };
            let Some(ok) = self.click(&widget, &what, shown).await else {
                continue;
            };
            let seen = self.on_screen(Tour::seen).await;
            self.check(ok, &format!("{what} opens {page:?} (seen: {seen})"));
            self.whole_texts(&seen).await;
            if page == diagnostics {
                self.helper_row().await;
                self.library_row().await;
            }
            opened.extend(self.subpage());
            self.window.close_subpages();
        }
        self.check(
            opened.contains(&diagnostics) && opened.contains(&details),
            "the System page opens both of its views",
        );
    }

    /// "Diagnostics" says that libsensors is not used, because it does not
    /// read the tree of the tour; the row unfolds the original message.
    async fn library_row(&self) {
        let title = gettext("lm-sensors library");
        let find = move |tour: &Tour| {
            tour.mapped::<adw::ExpanderRow>()
                .into_iter()
                .find(|row| row.title() == title)
        };
        let Some(row) = self.on_screen(find).await else {
            self.check(
                false,
                "\"Diagnostics\" has a row of libsensors that unfolds",
            );
            return;
        };
        let says = |tour: &Tour| {
            let rows = tour.mapped::<adw::ActionRow>();
            let message = rows
                .iter()
                .find(|row| row.title() == gettext("Original message"));
            message
                .and_then(adw::ActionRow::subtitle)
                .is_some_and(|text| text.ends_with(" is not /sys, which libsensors reads"))
        };
        let folded = !self.on_screen(says).await;
        let header = find_all::<adw::ActionRow>(row.upcast_ref())
            .into_iter()
            .next();
        let clicked = header.is_some_and(|header| WidgetExt::activate(&header));
        let unfolded = self.wait_for(DEADLINE, says).await;
        self.check(
            row.subtitle() == gettext("Not used") && folded && clicked && unfolded,
            "the row of libsensors unfolds the original message",
        );
        self.whole_texts("the unfolded row of libsensors").await;
    }

    /// "Diagnostics" says whether the bus of the tour has a system helper
    /// (`tests/tour.sh`), once the helper answered.
    async fn helper_row(&self) {
        let says = |tour: &Tour| {
            let (_, subpage) = tour.window.shown();
            let title = gettext("System helper");
            subpage
                .map(|page| find_all::<adw::ActionRow>(page.upcast_ref()))
                .unwrap_or_default()
                .into_iter()
                .find(|row| row.title() == title)
                .and_then(|row| row.subtitle())
                .map(|says| says.to_string())
        };
        let right = |says: Option<&str>| {
            let not_installed = says == Some(gettext("Not installed").as_str());
            let version = says.is_some_and(|says| says.contains("0.3.0"));
            not_installed != helper() && version == helper()
        };
        let ok = self
            .wait_for(DEADLINE, move |tour| right(says(tour).as_deref()))
            .await;
        let seen = self.on_screen(says).await;
        self.check(ok, &format!("what the system helper is: {seen:?}"));
    }

    /// The items of the main menu: each one's action opens its dialog, as
    /// a click on the item does. (A popover of the menu on the invisible X
    /// server warns of its frames, so the tour reads the menu's model.)
    async fn menu(&self) {
        let actions = ["app.preferences", "app.shortcuts", "app.about"];
        let model = find::<gtk::MenuButton>(self.window.upcast_ref())
            .and_then(|button| button.menu_model());
        let items = model.map(|model| menu_actions(&model)).unwrap_or_default();
        self.check(
            items == actions,
            &format!("the main menu has {actions:?}: {items:?}"),
        );
        for action in items {
            let Some(name) = action.strip_prefix("app.") else {
                continue;
            };
            self.app.activate_action(name, None);
            self.until(&format!("main menu {action} opens a dialog"), |tour| {
                tour.window.visible_dialog().is_some()
            })
            .await;
            let dialog = self.on_screen(|tour| tour.window.visible_dialog()).await;
            if let Some(preferences) = dialog.clone().and_downcast::<adw::PreferencesDialog>() {
                self.preferences(&preferences).await;
            }
            if let Some(dialog) = dialog {
                dialog.close();
            }
            self.until(&format!("the dialog of {action} closes"), |tour| {
                tour.window.visible_dialog().is_none()
            })
            .await;
        }
    }

    /// The switch "Names from lm-sensors" changes its setting, or is off in
    /// a Flatpak sandbox without the host's /etc; "Visible readings" opens
    /// its subpage, where a switch hides a reading. Both switches are put
    /// back. "Custom names" opens an outside app, so it is only looked for.
    async fn preferences(&self, preferences: &adw::PreferencesDialog) {
        use crate::preferences::{HIDDEN, SENSORS_LABELS, row_titled};

        let settings = gio::Settings::new(config::APP_ID);
        let row = |title: &str| row_titled(preferences, &gettext(title));
        let click = |title: &str| row(title).is_some_and(|row| WidgetExt::activate(&row));
        // The setting as the window has it after the last change.
        let names_now = |settings: &gio::Settings| {
            let settings = settings.clone();
            move |_: &Tour| settings.boolean(SENSORS_LABELS)
        };
        self.whole_texts("Preferences").await;

        let names = settings.boolean(SENSORS_LABELS);
        if config::sandbox().is_some_and(|sandbox| !sandbox.host_etc) {
            // There is no configuration to take names from: the switch is
            // off and a click leaves the setting as it is.
            let off = row("Names from lm-sensors").is_some_and(|row| !row.is_sensitive());
            click("Names from lm-sensors");
            let after = self.on_screen(names_now(&settings)).await;
            self.check(
                off && after == names,
                "Preferences \"Names from lm-sensors\" is off in Flatpak without the host's /etc",
            );
        } else {
            let clicked = click("Names from lm-sensors");
            let changed = self.on_screen(names_now(&settings)).await != names;
            let clicked = clicked && click("Names from lm-sensors");
            let back = self.on_screen(names_now(&settings)).await == names;
            self.check(
                clicked && changed && back,
                "Preferences \"Names from lm-sensors\" changes its setting and back",
            );
        }
        self.check(
            row("Custom names").is_some(),
            "Preferences has \"Custom names\"",
        );

        let clicked = click("Visible readings");
        // The rows of the readings, each with its switch.
        let rows = {
            let preferences = preferences.clone();
            self.on_screen(move |_| {
                find_all::<gtk::Switch>(preferences.upcast_ref())
                    .into_iter()
                    .filter(|switch| switch.is_mapped())
                    .filter_map(|switch| switch.ancestor(adw::ActionRow::static_type()))
                    .collect::<Vec<gtk::Widget>>()
            })
            .await
        };
        self.check(
            clicked && !rows.is_empty(),
            "Preferences \"Visible readings\" opens its subpage with switches",
        );
        self.whole_texts("Visible readings").await;
        if let Some(row) = rows.first() {
            let hidden = |settings: &gio::Settings| {
                let settings = settings.clone();
                move |_: &Tour| settings.strv(HIDDEN).len()
            };
            let before = settings.strv(HIDDEN).len();
            row.activate();
            let changed = self.on_screen(hidden(&settings)).await != before;
            row.activate();
            let back = self.on_screen(hidden(&settings)).await == before;
            self.check(
                changed && back,
                "a switch of \"Visible readings\" hides its reading and shows it again",
            );
        }
        preferences.pop_subpage();
    }

    /// "Copy system information" puts the text of a report on the
    /// clipboard, once the System page has its data.
    async fn copy(&self) {
        self.open(Page::System, |_| true).await;
        let copied = WidgetExt::activate_action(&self.window, "win.copy-system-info", None);
        let text = self.window.clipboard().read_text_future().await;
        let text = text.ok().flatten().unwrap_or_default();
        self.check(
            copied.is_ok() && text.starts_with("Baseboard ") && text.contains("\nBoard\n"),
            "the system information is copied to the clipboard",
        );
        let helper = if helper() { "0.3.0" } else { "not installed" };
        self.check(
            text.ends_with(&format!("\n  System helper: {helper}\n")),
            "the copied information says what the system helper is",
        );
    }
}

/// A text with simple spaces.
fn simple(text: &str) -> String {
    text.replace('\u{a0}', " ")
}

/// The page of the sidebar `widget` is.
fn is_page(widget: &gtk::Widget, page: Page) -> bool {
    match page {
        Page::Overview => widget.is::<OverviewPage>(),
        Page::Fans => widget.is::<FansPage>(),
        Page::System => widget.is::<SystemPage>(),
    }
}

/// The actions of the items of `menu` and of its sections, in order.
fn menu_actions(menu: &gio::MenuModel) -> Vec<String> {
    let mut actions = Vec::new();
    for item in 0..menu.n_items() {
        let action = menu.item_attribute_value(item, "action", Some(glib::VariantTy::STRING));
        actions.extend(action.and_then(|value| value.get::<String>()));
        for link in [gio::MENU_LINK_SECTION, gio::MENU_LINK_SUBMENU] {
            if let Some(inner) = menu.item_link(item, link) {
                actions.extend(menu_actions(&inner));
            }
        }
    }
    actions
}

/// The first widget of type `W` under `root`, depth first.
fn find<W: IsA<gtk::Widget>>(root: &gtk::Widget) -> Option<W> {
    find_all(root).into_iter().next()
}

/// Every widget of type `W` under `root`, depth first.
fn find_all<W: IsA<gtk::Widget>>(root: &gtk::Widget) -> Vec<W> {
    let mut found = Vec::new();
    let mut child = root.first_child();
    while let Some(widget) = child {
        if let Some(wanted) = widget.downcast_ref::<W>() {
            found.push(wanted.clone());
        }
        found.extend(find_all::<W>(&widget));
        child = widget.next_sibling();
    }
    found
}

/// The widgets on screen under `root` that can be clicked: those with an
/// action and the rows that can be activated. A banner that is not shown
/// has no height.
fn clickables(root: &gtk::Widget) -> Vec<gtk::Widget> {
    let mut found = Vec::new();
    let mut child = root.first_child();
    while let Some(widget) = child {
        if widget.is_mapped() && widget.width() > 0 && widget.height() > 0 {
            let action = widget
                .dynamic_cast_ref::<gtk::Actionable>()
                .and_then(|actionable| actionable.action_name());
            let row = widget
                .downcast_ref::<gtk::ListBoxRow>()
                .is_some_and(|row| row.is_activatable());
            if action.is_some() || row {
                found.push(widget.clone());
            }
            found.extend(clickables(&widget));
        }
        child = widget.next_sibling();
    }
    found
}

/// Calls `look` right after the next frame of `window` is drawn, when GTK
/// has laid out all that changed before it: a page shown again is laid
/// out only in that frame, and a widget shown a moment ago has no size
/// until then, though GTK never draws either so. `look` runs in the frame
/// itself, before anything else can change the window. `None` when the
/// window draws no frame in five seconds, as one that is not shown.
async fn drawn<T: 'static>(window: &gtk::Window, look: impl FnOnce() -> T + 'static) -> Option<T> {
    let clock = window.frame_clock()?;
    // What `look` saw, and the task that waits for it.
    let seen = Rc::new(RefCell::new(None));
    let task = Rc::new(Cell::new(None::<Waker>));
    let look = Cell::new(Some(look));
    let handler = clock.connect_after_paint({
        let (seen, task) = (seen.clone(), task.clone());
        move |_| {
            if let Some(look) = look.take() {
                seen.replace(Some(look()));
                if let Some(task) = task.take() {
                    task.wake();
                }
            }
        }
    });
    clock.request_phase(gdk::FrameClockPhase::AFTER_PAINT);
    let found = std::future::poll_fn(|context| match seen.take() {
        Some(found) => Poll::Ready(found),
        None => {
            task.set(Some(context.waker().clone()));
            Poll::Pending
        }
    });
    let found = glib::future_with_timeout(DEADLINE, found).await.ok();
    clock.disconnect(handler);
    found
}

/// The texts on screen under `root` that do not show whole: a label cut
/// with an ellipsis, an inscription whose text needs more lines than it has
/// room for (D67: no text ends in an ellipsis), or the title of a fact on a
/// card (its first label) broken or narrower than on one line (D67: the
/// card changes its layout instead), or the range beside a temperature cut,
/// broken or over the number (D81). A few pixels of the metrics of the font
/// are no missing line.
fn cut_texts(root: &gtk::Widget) -> Vec<String> {
    let mut cut = Vec::new();
    let mut child = root.first_child();
    while let Some(widget) = child {
        if widget.is_mapped() && widget.width() > 0 {
            if let Some(label) = widget.downcast_ref::<gtk::Label>()
                && label.layout().is_ellipsized()
            {
                cut.push(label.label().to_string());
            }
            if widget.has_css_class("part-fact")
                && let Some(title) = widget.first_child().and_downcast::<gtk::Label>()
            {
                let (_, whole, _, _) = title.measure(gtk::Orientation::Horizontal, -1);
                if title.layout().line_count() > 1 || title.width() < whole {
                    cut.push(title.label().to_string());
                }
            }
            if widget.has_css_class("part-range") {
                cut.extend(cut_range(&widget));
            }
            if let Some(line) = widget.downcast_ref::<gtk::Inscription>()
                && let Some(text) = line.text()
            {
                let layout = line.create_pango_layout(Some(&text));
                layout.set_width(line.width() * pango::SCALE);
                layout.set_wrap(pango::WrapMode::Word);
                if layout.pixel_size().1 > line.height() + 4 {
                    cut.push(text.to_string());
                }
            }
            cut.extend(cut_texts(&widget));
        }
        child = widget.next_sibling();
    }
    cut
}

/// The texts of the range beside a temperature that do not show whole: a
/// label broken or narrower than on one line, or the range over the number
/// on its left or past the right edge of the card's content.
fn cut_range(range: &gtk::Widget) -> Vec<String> {
    let mut cut = Vec::new();
    let mut child = range.first_child();
    while let Some(widget) = child {
        if let Some(label) = widget.downcast_ref::<gtk::Label>() {
            let (_, whole, _, _) = label.measure(gtk::Orientation::Horizontal, -1);
            if label.layout().line_count() > 1 || label.width() < whole {
                cut.push(label.label().to_string());
            }
        }
        child = widget.next_sibling();
    }
    if let (Some(line), Some(number)) = (range.parent(), range.prev_sibling())
        && let (Some(place), Some(beside)) =
            (range.compute_bounds(&line), number.compute_bounds(&line))
        && (place.x() < beside.x() + beside.width()
            || place.x() + place.width() > line.width() as f32)
    {
        cut.extend(texts(range));
    }
    cut
}

/// The texts of the labels in `widget`, in order.
fn texts(widget: &gtk::Widget) -> Vec<String> {
    let mut found = Vec::new();
    if let Some(label) = widget.downcast_ref::<gtk::Label>()
        && !label.label().is_empty()
    {
        found.push(label.label().to_string());
    }
    let mut child = widget.first_child();
    while let Some(current) = child {
        found.extend(texts(&current));
        child = current.next_sibling();
    }
    found
}

/// "All Sensors" shows `group` on top, or as far down as it scrolls with
/// the group in view; `None`: the top of the page.
fn shows(view: &SensorsView, group: Option<GroupKind>) -> bool {
    let Some(kind) = group else {
        return view.value < 1.0;
    };
    view.groups.iter().any(|&(other, top)| {
        other == kind
            && ((top - view.value).abs() < 1.0
                || (view.value >= view.max - 1.0
                    && top >= view.value - 1.0
                    && top < view.value + view.height))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A window of `width` with two pages, as the sidebar shows them: the
    /// Overview, and the range of a fan as on its card, "Last 1 s", which
    /// can break into lines when it `wraps`.
    struct Pages {
        window: gtk::Window,
        stack: gtk::Stack,
        range: gtk::Label,
    }

    impl Pages {
        fn new(width: i32, wraps: bool) -> Self {
            let range = gtk::Label::builder()
                .label("Last 1 s")
                .xalign(1.0)
                .wrap(wraps)
                .build();
            let line = gtk::Box::builder()
                .orientation(gtk::Orientation::Vertical)
                .halign(gtk::Align::End)
                .css_classes(["part-range"])
                .build();
            line.append(&range);
            let page = gtk::Box::new(gtk::Orientation::Horizontal, 0);
            page.append(&line);
            let stack = gtk::Stack::new();
            stack.add_named(&gtk::Label::new(Some("Overview")), Some("overview"));
            stack.add_named(&page, Some("fans"));
            let window = gtk::Window::new();
            window.set_default_size(width, 100);
            window.set_child(Some(&stack));
            window.present();
            Self {
                window,
                stack,
                range,
            }
        }

        /// Shows the page `name` and lets the window draw it.
        fn show(&self, name: &str) {
            self.stack.set_visible_child_name(name);
            crate::gtk_test::draw(&self.window, 1);
        }

        /// The fans page, hidden while its range gets "Last 59 seconds", as
        /// every second of the first minute brings a wider one, and shown
        /// again: as the tour finds it right after a click. Hidden, it is
        /// not laid out, so the range keeps the width of its old text until
        /// the next frame. The texts that do not show whole, as the tour
        /// sees them.
        fn shown_again(&self) -> Option<Vec<String>> {
            self.show("fans");
            self.show("overview");
            self.range.set_label("Last 59 seconds");
            crate::gtk_test::draw(&self.window, 1);
            self.stack.set_visible_child_name("fans");
            let (_, whole, _, _) = self.range.measure(gtk::Orientation::Horizontal, -1);
            assert!(
                self.range.is_mapped() && self.range.width() < whole,
                "on screen with the width of the old text: {} of {whole} px",
                self.range.width()
            );
            let window = self.window.clone();
            let look = move || cut_texts(window.upcast_ref());
            let cut = glib::MainContext::default().block_on(drawn(&self.window, look));
            self.window.destroy();
            cut
        }
    }

    /// A page shown again is looked at as GTK draws it: the range with
    /// room for its new text is whole. Needs a display.
    #[test]
    fn page_shown_again_as_drawn() {
        crate::gtk_test::run("page_shown_again_as_drawn", || {
            let pages = Pages::new(400, false);
            assert_eq!(pages.shown_again(), Some(Vec::new()));
        });
    }

    /// A text without room is found on a page shown again too: in a window
    /// as narrow as its pages allow, the range breaks. Needs a display.
    #[test]
    fn text_without_room_on_a_page_shown_again() {
        crate::gtk_test::run("text_without_room_on_a_page_shown_again", || {
            let pages = Pages::new(1, true);
            assert_eq!(
                pages.shown_again(),
                Some(vec!["Last 59 seconds".to_owned()])
            );
        });
    }

    /// A widget shown together with a new text in a label that is laid out
    /// already, as the slider with the sentence of manual mode: right after
    /// the change the text is there but the widget has no height yet, so a
    /// look at once misses it; on the window as drawn both are there. Needs
    /// a display.
    #[test]
    fn widget_shown_with_a_new_text() {
        crate::gtk_test::run("widget_shown_with_a_new_text", || {
            let sentence = gtk::Label::new(Some("The board sets the speed."));
            let slider = gtk::Scale::with_range(gtk::Orientation::Horizontal, 0.0, 100.0, 1.0);
            slider.set_visible(false);
            let column = gtk::Box::new(gtk::Orientation::Vertical, 0);
            column.append(&sentence);
            column.append(&slider);
            let window = gtk::Window::builder()
                .default_width(300)
                .default_height(200)
                .child(&column)
                .build();
            window.present();
            crate::gtk_test::draw(&window, 1);
            sentence.set_label("The fan keeps one speed.");
            slider.set_visible(true);
            // What `Tour::mapped` asks of each.
            let there = |sentence: &gtk::Label, slider: &gtk::Scale| {
                (
                    sentence.is_mapped() && sentence.height() > 0,
                    slider.is_mapped() && slider.height() > 0,
                )
            };
            let at_once = there(&sentence, &slider);
            let look = {
                let (sentence, slider) = (sentence.clone(), slider.clone());
                move || there(&sentence, &slider)
            };
            let drawn = glib::MainContext::default().block_on(drawn(&window, look));
            window.destroy();
            assert_eq!(
                at_once,
                (true, false),
                "the text at once, the slider not yet"
            );
            assert_eq!(drawn, Some((true, true)));
        });
    }

    /// A window that is not shown draws no frame: nothing is looked at, and
    /// the tour fails and ends instead of waiting for it. Needs a display.
    #[test]
    fn no_frame_no_look() {
        crate::gtk_test::run("no_frame_no_look", || {
            let window = gtk::Window::new();
            let seen = glib::MainContext::default().block_on(drawn(&window, || true));
            window.destroy();
            assert_eq!(seen, None);
        });
    }
}

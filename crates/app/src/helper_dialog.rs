// SPDX-License-Identifier: GPL-3.0-or-later

//! How to install the system helper (D93): the command on top, removing it,
//! with what that leaves behind (D155), and an installation from source in
//! folded sections.

use adw::prelude::*;
use gettextrs::gettext;

use crate::widgets::command_block;

const INSTALL: &str =
    "sudo dnf copr enable tbojanowski/baseboard\nsudo dnf install baseboard-helper";
const REMOVE: &str = "sudo dnf remove baseboard-helper\nsudo dnf copr remove tbojanowski/baseboard";
// With the build folder of the README.
const REMOVE_SOURCE: &str =
    "sudo /usr/libexec/baseboard-helper --restore-all\nsudo ninja -C build/helper uninstall";

pub fn dialog() -> adw::Dialog {
    let content = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(12)
        .margin_top(6)
        .margin_bottom(24)
        .margin_start(18)
        .margin_end(18)
        .build();
    content.append(&text(&gettext(
        "The helper is a small system service that changes fan speeds for Baseboard. You are \
         asked for your password when you set a fan speed, but not again for the next few \
         minutes. The fans return to Automatic BIOS when the helper stops.",
    )));
    content.append(
        &gtk::Label::builder()
            .label("Fedora")
            .xalign(0.0)
            .margin_top(6)
            .css_classes(["heading"])
            .build(),
    );
    content.append(&command_block(INSTALL));
    content.append(&text(&gettext(
        "Baseboard detects the helper automatically.",
    )));

    let sections = adw::PreferencesGroup::builder().margin_top(6).build();
    let remove = section(&gettext("Remove the helper completely"), REMOVE);
    remove.add_row(&text_row(&gettext(
        "The fans go back to Automatic BIOS first.",
    )));
    remove.add_row(&text_row(&left_behind()));
    sections.add(&remove);
    sections.add(&section(
        &gettext("Remove a helper installed from source"),
        REMOVE_SOURCE,
    ));
    content.append(&sections);

    let scrolled = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .propagate_natural_height(true)
        .child(&content)
        .build();
    let view = adw::ToolbarView::new();
    view.add_top_bar(&adw::HeaderBar::new());
    view.set_content(Some(&scrolled));
    // The toasts of the copied commands are above the dialog.
    let toasts = adw::ToastOverlay::new();
    toasts.set_child(Some(&view));
    adw::Dialog::builder()
        .title(gettext("Install the System Helper"))
        .content_width(520)
        .child(&toasts)
        .build()
}

/// What stays in the system after the commands of the removal.
pub fn left_behind() -> String {
    gettext(
        "Only the helper’s entries in the system log, the repository’s signing key and any board \
         profile you added in /etc are left behind.",
    )
}

fn text(text: &str) -> gtk::Label {
    gtk::Label::builder()
        .label(text)
        .xalign(0.0)
        .wrap(true)
        .natural_wrap_mode(gtk::NaturalWrapMode::Word)
        .build()
}

/// A folded section with a command.
fn section(title: &str, command: &str) -> adw::ExpanderRow {
    let row = adw::ExpanderRow::builder().title(title).build();
    let block = command_block(command);
    block.set_margin_top(12);
    block.set_margin_bottom(12);
    block.set_margin_start(12);
    block.set_margin_end(12);
    row.add_row(&plain_row(&block));
    row
}

fn text_row(words: &str) -> adw::PreferencesRow {
    let label = text(words);
    label.set_margin_top(12);
    label.set_margin_bottom(12);
    label.set_margin_start(12);
    label.set_margin_end(12);
    plain_row(&label)
}

/// A row that holds `child` and opens nothing.
fn plain_row(child: &impl IsA<gtk::Widget>) -> adw::PreferencesRow {
    adw::PreferencesRow::builder()
        .activatable(false)
        .focusable(false)
        .child(child)
        .build()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The dialog and the README remove the same installation, the fans
    /// first.
    #[test]
    fn same_build_folder_as_the_readme() {
        let readme = include_str!("../../../README.md");
        let place = |line: &str| {
            let place = readme.lines().position(|l| l == line);
            place.unwrap_or_else(|| panic!("{line}"))
        };
        let [restore, uninstall] = REMOVE_SOURCE.split('\n').collect::<Vec<_>>()[..] else {
            panic!("{REMOVE_SOURCE}");
        };
        let folder = uninstall
            .strip_prefix("sudo ninja -C ")
            .and_then(|rest| rest.strip_suffix(" uninstall"))
            .unwrap();
        place(&format!("meson compile -C {folder}"));
        place(&format!("sudo meson install -C {folder} --no-rebuild"));
        assert!(readme.contains(&format!("\nmeson setup {folder} -Dapp=false ")));
        assert!(place("sudo systemctl stop baseboard-helper.service") < place(restore));
        assert!(place(restore) < place(uninstall));
    }
}

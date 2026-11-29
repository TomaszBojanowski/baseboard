// SPDX-License-Identifier: GPL-3.0-or-later

//! The fake sysfs trees in `tests/fixtures/`, for the tests of the core and
//! of the helper.
//!
//! Git keeps no write bits, so each tree has a `tryby` file with the file
//! modes. A test copies the tree to a temporary folder, makes every file
//! 0444 and then applies `tryby` (and, for the mixed case, one more file).

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../tests/fixtures");

pub const FEDORA: &str = "sysfs-ms7e61-fedora-7.3.3";
pub const HWMON_NEXT: &str = "sysfs-ms7e61-hwmon-next";
pub const V1: &str = "sysfs-ms7e61-v1";

/// A copy of one fixture tree with its file modes applied, removed at the
/// end of the test.
pub struct Tree {
    pub root: PathBuf,
}

impl Tree {
    /// Copies fixture `name`, then applies its `tryby` and the mode files
    /// in `extra`, in this order (later lines win).
    pub fn new(name: &str, extra: &[&str]) -> Self {
        static COUNT: AtomicUsize = AtomicUsize::new(0);
        let root = std::env::temp_dir().join(format!(
            "baseboard-tree-{}-{}",
            std::process::id(),
            COUNT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&root);
        let source = Path::new(FIXTURES).join(name);
        for part in ["class", "devices"] {
            copy(&source.join(part), &root.join(part));
        }
        let tree = Self { root };
        for modes in std::iter::once("tryby").chain(extra.iter().copied()) {
            let text = std::fs::read_to_string(source.join(modes)).unwrap();
            tree.apply(&text);
        }
        tree
    }

    /// Applies lines of the form `0644 path/to/file`; the file name may
    /// have one `*`. Every line must match at least one file.
    fn apply(&self, modes: &str) {
        for line in modes.lines().map(str::trim) {
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let (mode, pattern) = line.split_once(' ').unwrap();
            let mode = u32::from_str_radix(mode, 8).unwrap();
            let pattern = Path::new(pattern);
            let dir = self.root.join(pattern.parent().unwrap());
            let file = pattern.file_name().unwrap().to_str().unwrap();
            let matched: Vec<PathBuf> = match file.split_once('*') {
                None => vec![dir.join(file)],
                Some((prefix, suffix)) => std::fs::read_dir(&dir)
                    .unwrap()
                    .map(|entry| entry.unwrap().path())
                    .filter(|path| {
                        let name = path.file_name().unwrap().to_str().unwrap();
                        name.len() >= prefix.len() + suffix.len()
                            && name.starts_with(prefix)
                            && name.ends_with(suffix)
                    })
                    .collect(),
            };
            assert!(!matched.is_empty(), "no file for: {line}");
            for path in matched {
                assert!(path.symlink_metadata().unwrap().is_file(), "{line}");
                std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode)).unwrap();
            }
        }
    }
}

impl Drop for Tree {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

/// Copies a folder, keeping symbolic links as they are; files become 0444.
fn copy(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        let kind = entry.file_type().unwrap();
        if kind.is_symlink() {
            let link = std::fs::read_link(entry.path()).unwrap();
            std::os::unix::fs::symlink(link, &target).unwrap();
        } else if kind.is_dir() {
            copy(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), &target).unwrap();
            std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o444)).unwrap();
        }
    }
}

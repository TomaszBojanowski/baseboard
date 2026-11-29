# SPDX-License-Identifier: GPL-3.0-or-later
# Cargo.toml without the app: baseboard-helper.spec and srpm.sh use it, so
# that the vendored sources hold only the crates of the helper.
s|^members = .*|members = ["crates/core", "crates/helper"]|

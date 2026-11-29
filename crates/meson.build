# SPDX-License-Identifier: GPL-3.0-or-later

cargo_options = [
  '--manifest-path', meson.project_source_root() / 'Cargo.toml',
  '--target-dir', meson.project_build_root() / 'cargo',
]

if get_option('buildtype') == 'release'
  rust_target = 'release'
  cargo_build_options = cargo_options + ['--release']
else
  rust_target = 'debug'
  cargo_build_options = cargo_options
endif

cargo_env = [
  'BASEBOARD_LOCALEDIR=' + localedir,
  'BASEBOARD_PKGDATADIR=' + datadir / 'baseboard',
]

tested_packages = ['--package', 'baseboard-core']
if with_app
  subdir('app')
  tested_packages += ['--package', 'baseboard']
endif
if with_helper
  subdir('helper')
  tested_packages += ['--package', 'baseboard-helper']
endif

# No test is skipped silently: a missing tool, library or display fails
# (docs/PROJEKT.md §8, Z12).
test(
  'cargo-test',
  cargo,
  args: ['test', cargo_build_options, tested_packages],
  env: cargo_env + ['BASEBOARD_TESTS_STRICT=1'],
  timeout: 600,
)

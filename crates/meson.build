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

# Which packages may have the code that writes to sysfs (B1).
tested_packages = {'core': 'baseboard-core'}
write_code = []
if with_app
  subdir('app')
  tested_packages += {'app': 'baseboard'}
  write_code += 'baseboard=no'
endif
if with_helper
  subdir('helper')
  tested_packages += {'helper': 'baseboard-helper'}
  write_code += 'baseboard-helper=yes'
endif

# One run for each package, as each program is built: with several at once
# cargo builds core with the features of all of them, and the app would be
# tested with the code that writes. No test is skipped silently: a missing
# tool, library or display fails (docs/PROJEKT.md §8, Z12). The tests of the
# app, some with widgets, run on an invisible X server, never on the
# desktop (tests/gtk-tests.sh, D145).
foreach name, package : tested_packages
  runner = cargo
  arguments = ['test', cargo_build_options, '--package', package]
  if name == 'app'
    runner = find_program(meson.project_source_root() / 'tests' / 'gtk-tests.sh')
    arguments = [cargo.full_path()] + arguments
  endif
  test(
    'cargo-test-' + name,
    runner,
    args: arguments,
    env: cargo_env + ['BASEBOARD_TESTS_STRICT=1'],
    timeout: 600,
  )
endforeach

test(
  'write-code',
  find_program('python3'),
  args: [
    meson.project_source_root() / 'tests' / 'write_code.py',
    meson.project_source_root(), cargo.full_path(), write_code,
  ],
)

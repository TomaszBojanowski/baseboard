# SPDX-License-Identifier: GPL-3.0-or-later

app = custom_target(
  'cargo-build',
  build_by_default: true,
  build_always_stale: true,
  output: 'baseboard',
  console: true,
  install: true,
  install_dir: bindir,
  command: [
    'env', cargo_env,
    cargo, 'build', cargo_build_options, '--package', 'baseboard',
    '&&',
    'cp', meson.project_build_root() / 'cargo' / rust_target / 'baseboard', '@OUTPUT@',
  ],
)

# The tour of every page and subpage on an invisible X server
# (tests/tour.sh); only debug builds have it. `meson test` builds only
# what the tests depend on: the app, its settings schema and its
# translations.
if rust_target == 'debug'
  test(
    'tour',
    find_program(meson.project_source_root() / 'tests' / 'tour.sh'),
    args: [app],
    depends: [app, compiled_schemas, translations[0]],
    env: [
      'GSETTINGS_SCHEMA_DIR=' + meson.project_build_root() / 'data',
      'BASEBOARD_LOCALEDIR=' + meson.project_build_root() / 'po',
      'BASEBOARD_BOARDS_DIR=' + meson.project_source_root() / 'data' / 'boards',
      'BASEBOARD_TESTS_STRICT=1',
    ],
    timeout: 900,
  )
endif

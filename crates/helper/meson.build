# SPDX-License-Identifier: GPL-3.0-or-later

custom_target(
  'cargo-build-helper',
  build_by_default: true,
  build_always_stale: true,
  output: 'baseboard-helper',
  console: true,
  install: true,
  install_dir: libexecdir,
  command: [
    cargo, 'build', cargo_build_options, '--package', 'baseboard-helper',
    '&&',
    'cp', meson.project_build_root() / 'cargo' / rust_target / 'baseboard-helper', '@OUTPUT@',
  ],
)

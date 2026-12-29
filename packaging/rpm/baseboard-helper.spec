# SPDX-License-Identifier: GPL-3.0-or-later

# The system helper alone, without the app (docs/PROJEKT.md §10.4, §10.5).
# `sh packaging/rpm/srpm.sh OUTDIR` makes the source package. Packages for
# tests are built locally or in the COPR project for tests; the project of
# the releases builds only their tags.

Name:           baseboard-helper
# srpm.sh puts the version of meson.build here.
Version:        0
Release:        1%{?dist}
Summary:        System helper of Baseboard that sets fan speeds

# The helper is GPL-3.0-or-later; the rest are the crates linked into it.
# %%cargo_license_summary prints them during the build.
License:        GPL-3.0-or-later AND MIT AND (MIT OR Apache-2.0) AND Unicode-3.0 AND (Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT) AND (MIT OR Apache-2.0 OR LGPL-2.1-or-later) AND (Unlicense OR MIT)
URL:            https://baseboard.bojanowski.me
Source0:        https://github.com/TomaszBojanowski/baseboard/archive/v%{version}/baseboard-%{version}.tar.gz
# The crates of the helper from crates.io in the versions of Cargo.lock,
# made by packaging/rpm/srpm.sh: the package is built without the network.
Source1:        baseboard-helper-%{version}-vendor.tar.xz

BuildRequires:  cargo-rpm-macros >= 26
# The tests run the helper on a private bus, with a mock of polkit on it;
# %%meson_test allows no skipped test.
BuildRequires:  dbus-daemon
BuildRequires:  gcc
BuildRequires:  gettext
BuildRequires:  meson >= 1.1.0
# The rules with which msgfmt translates the polkit actions.
BuildRequires:  polkit-devel
BuildRequires:  python3
BuildRequires:  python3-dbusmock
BuildRequires:  rust >= 1.92
# systemd-analyze: without it the test of the unit's sandbox is left out.
BuildRequires:  systemd
BuildRequires:  systemd-rpm-macros

Requires:       dbus-common
Requires:       polkit
%{?systemd_requires}

%description
Baseboard shows the sensors and fans of the motherboard. Its system helper
is the only part that changes fan speeds: a small service that starts when
the app needs it and asks polkit for permission. When the helper stops,
fans it set to a fixed speed go back to the automatic control of the board.


%prep
%autosetup -n baseboard-%{version} -a 1
sed -i -f packaging/rpm/helper-only.sed Cargo.toml
%cargo_prep -v vendor


%build
# %%meson asks for the build type "plain", with which meson.build makes a
# debug build of the Rust code.
%meson --buildtype=release -Dapp=false
%meson_build
# Of the whole workspace, which helper-only.sed has left with the helper and
# the core it uses: the crates of the helper.
%{cargo_license_summary}
%{cargo_license} > LICENSE.dependencies
%{cargo_vendor_manifest}


%install
%meson_install


%check
%meson_test


%post
%systemd_post baseboard-helper.service


%preun
# Removal only, not an upgrade: the service stops first and takes its fans
# back to automatic control, then --restore-all does the same for whatever
# is left, curves included. The files of the package go only after that.
%systemd_preun baseboard-helper.service
if [ $1 -eq 0 ]; then
    %{_libexecdir}/baseboard-helper --restore-all || \
        echo "baseboard-helper: some fans may not be back in automatic control. Restart the computer: its BIOS settings apply again." >&2
fi


%postun
# An upgrade restarts the helper if it runs.
%systemd_postun_with_restart baseboard-helper.service


%files
%license LICENSE
%license LICENSE.dependencies
%license cargo-vendor.txt
%{_libexecdir}/baseboard-helper
%{_unitdir}/baseboard-helper.service
%{_datadir}/dbus-1/system-services/me.bojanowski.Baseboard.Helper.service
%{_datadir}/dbus-1/system.d/me.bojanowski.Baseboard.Helper.conf
%{_datadir}/polkit-1/actions/me.bojanowski.Baseboard.policy
%dir %{_datadir}/baseboard
%dir %{_datadir}/baseboard/boards
%{_datadir}/baseboard/boards/*.toml
# What the running helper keeps until the next start of the computer, with
# the modes that systemd and the helper give it; rpm deletes it with the
# package.
%ghost %attr(0755,root,root) %dir %{_rundir}/baseboard
%ghost %attr(0644,root,root) %{_rundir}/baseboard/claimed
%ghost %attr(0644,root,root) %{_rundir}/baseboard/emergency
%ghost %attr(0644,root,root) %{_rundir}/baseboard/original-curves.json


%changelog
* Tue Dec 29 2026 Tomasz Bojanowski <tomasz@bojanowski.me> - 0.3.2-1
- Update zbus to 6.11.0: any user of the computer could stop the helper
  or make it use a lot of memory (GHSA-v9rf-3vmw-55xv)

* Sun Dec 27 2026 Tomasz Bojanowski <tomasz@bojanowski.me> - 0.3.1-1
- Update zbus to 6.9.0: any user of the computer could stop the helper
  (RUSTSEC-2026-0724)
- Update serde_json to 1.0.157

* Sat Dec 26 2026 Tomasz Bojanowski <tomasz@bojanowski.me> - 0.3.0-1
- First package

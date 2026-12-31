<p align="center">
  <img src="data/icons/hicolor/scalable/apps/me.bojanowski.Baseboard.svg" width="128" height="128" alt="">
</p>

<h1 align="center">Baseboard</h1>

<p align="center">A native GNOME app for the sensors and fans of MSI motherboards on Linux.</p>

<p align="center">Sensor readings work on any board. Fan header names and fan control need a board profile; one is verified today: MAG B850M MORTAR WIFI. Fan control also needs the system helper, a separate package.</p>

<p align="center">Unofficial and independent: not affiliated with, endorsed by or supported by MSI.</p>

> [!IMPORTANT]
> **Fan control needs Linux 7.5, which is not out yet.** It has been tested on Linux 7.3 with the same fan control changes, but not on 7.5 itself. Sensor readings already work on current kernels.

<p align="center">
  <a href="https://baseboard.bojanowski.me">Website</a> ·
  <a href="#install">Install</a> ·
  <a href="#report-your-board">Report a board</a>
</p>

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="website/screenshots/0.3.0/readme/manual-dark-en.png">
    <img src="website/screenshots/0.3.0/readme/manual-en.png" width="800" alt="The page of a system fan in manual mode: a switch between Automatic BIOS and Manual, a slider set to 60 % with the fan’s speed beside it, and below it the curve in the board’s controller, marked as not used in manual mode.">
  </picture>
</p>

> **Early version.** The current release is 0.3.2 (see [Install](#install)). It shows readings, fan curves and system information, and can run the system fans of the verified board at a fixed speed. The design document, in Polish, is [docs/PROJEKT.md](docs/PROJEKT.md).

## What it does

- A native GNOME app (GTK 4, libadwaita) for MSI motherboards on Linux. Its point of reference is the sensor and fan features of MSI Center on Windows.
- For sensors and fans it relies only on the kernel drivers and their standard hwmon interface in sysfs. It has no hardware access of its own: no I/O ports, `/dev/port` or `/dev/mem`, and nothing in user space writes to the embedded controller (EC). The app runs as a normal user. Only the system helper changes fan settings, and it does so through the same kernel driver.
- What it does today (0.3.2):
  - an Overview page with the temperatures of the processor, graphics card and board over the last five minutes, the fans, memory and disks, and a single sentence that tells you whether everything is fine; it warns you when the processor gets very hot, the CPU fan stops or a voltage is outside its tolerance;
  - a Fans page with every fan, named after the header printed on the board: its speed and, if the kernel driver reports them, its duty cycle and the curve the board uses for it (see [Roadmap and kernel support](#roadmap-and-kernel-support)); the driver in Linux 7.4 or older reports no curves, and the duty cycle of only some fans;
  - manual mode for the system fans of the verified board: set a fixed speed in percent, or go back to Automatic BIOS; this needs the system helper (see [System helper for fan control](#system-helper-for-fan-control));
  - an All Sensors page with every temperature, fan speed and voltage, its source, its range since the app started and, for voltages, how it compares with the tolerance;
  - a System page with the board, BIOS, processor, memory, graphics card and disks, with technical details and the state of the fan driver one click away;
  - a "Copy Information" button that copies the system information as text for bug reports, without serial numbers or MAC addresses;
  - an interface in English and Polish.
- One board is verified: **MAG B850M MORTAR WIFI (MS-7E61)**, PCB revision 1. On other computers Baseboard runs in a generic mode: you get the readings, but no header names and no fan control. On the verified board, Baseboard can control SYS_FAN1 to SYS_FAN4; CPU_FAN1, PUMP_SYS1 and EZ Conn (JAF_1) are read only.

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="website/screenshots/0.3.0/readme/overview-dark-en.png">
    <img src="website/screenshots/0.3.0/readme/overview-en.png" width="700" alt="The Overview page: “Everything is fine” at the top; cards for the processor and graphics card, each with its temperature, a chart of the last five minutes and the highest value since the app started.">
  </picture>
</p>

## Install

Baseboard comes as a Flatpak. A Flathub release will be considered once Baseboard has a curve editor.

1. **From the bojanowski.me repository (recommended).** It is signed and shared with the author's other apps. Updates come with `flatpak update` or in GNOME Software; the GNOME runtime comes from Flathub.

   ```sh
   flatpak install --user https://flatpak.bojanowski.me/me.bojanowski.Baseboard.flatpakref
   ```

   Or add the repository once and install from it:

   ```sh
   flatpak remote-add --user --if-not-exists flathub https://dl.flathub.org/repo/flathub.flatpakrepo
   flatpak remote-add --user --if-not-exists bojanowski https://flatpak.bojanowski.me/bojanowski.flatpakrepo
   flatpak install --user bojanowski me.bojanowski.Baseboard
   ```

2. **From the release file.** Download `me.bojanowski.Baseboard.flatpak` from the [latest release](https://github.com/TomaszBojanowski/baseboard/releases/latest) and install it. Flatpak gets the GNOME runtime from Flathub. A package installed this way does not update itself; install newer releases the same way.

   ```sh
   flatpak install --user me.bojanowski.Baseboard.flatpak
   ```

3. **From source:** see [Building](#building).

To read the sensors and system information, the Flatpak has read-only access to the udev database (`/run/udev`). Differences from a native installation:

- It cannot see the system's lm-sensors configuration, so the labels and the `ignore` and `compute` statements from `/etc/sensors.d` do not apply; the board's readings are still scaled and named according to its profile. To use that configuration, give the app read-only access to all of `/etc`:

  ```sh
  flatpak override --user --filesystem=host-etc:ro me.bojanowski.Baseboard
  ```

- It cannot see other programs that control fans, and Diagnostics, opened from the System page, says so.
- Its settings and custom names are kept separate from those of a native installation, under `~/.var/app/me.bojanowski.Baseboard/`.

### System helper for fan control

The helper is a small system service that changes fan speeds for Baseboard. It cannot be part of a Flatpak, so it is a separate package, for now only for Fedora. You are asked for your password when you set a fan speed, but not again for the next few minutes. The fans return to Automatic BIOS when the helper stops.

On a kernel older than 7.5 you can install the helper, but it cannot change any fan.

```sh
sudo dnf copr enable tbojanowski/baseboard
sudo dnf install baseboard-helper
```

Baseboard detects the helper automatically. To remove it completely:

```sh
sudo dnf remove baseboard-helper
sudo dnf copr remove tbojanowski/baseboard
```

The fans go back to Automatic BIOS first. Only the helper's entries in the system log, the repository's signing key and any board profile you added in `/etc` are left behind.

The helper follows fixed safety rules:

- headers in manual mode go back to Automatic BIOS when the helper exits or crashes, and before shutdown;
- when a temperature reaches its emergency threshold (and, for the processor, stays there for a minute), headers in manual mode run at 100 % and manual mode is locked; once every temperature is at least 10 °C below its threshold you can clear the lock in Baseboard, and the headers go back to Automatic BIOS;
- settings last until the computer restarts;
- fan control works only on a board that matches its profile, including the PCB revision, and only on headers where changing the fan has been tested on that board.

Once Baseboard can also control the CPU fan and the pump, these rules will apply too:

- minimum duty cycles for the CPU fan and the pump;
- the pump never stops;
- the pump's curve must reach 100 % at or below the emergency temperature.

## Roadmap and kernel support

Fan control on these boards depends on the `nct6683` kernel driver. Baseboard does not check the kernel version. Instead, it reads the sysfs attributes of each fan channel to work out what the driver allows, and shows this level in Diagnostics, opened from the status row at the top of the System page. Baseboard has shown fan curves since 0.2.0, if the driver reports them. Manual mode was added in 0.3.0 and needs the system helper. Manual mode and the curve preview unlock by themselves once the kernel supports them, without a new Baseboard release. Curve editing and the choice of temperature source will come in later versions.

The choice of temperature source will use the interface coming in Linux 7.5, and will be added only after it has been tested on this board.

| Level | What Baseboard does | What it needs from the kernel | Kernel status |
|---|---|---|---|
| Read only | Shows temperatures, voltages and fan speeds (since Baseboard 0.1.0) | The `nct6683` driver | In current kernels (checked with Fedora's 7.3.11 kernel) |
| Manual mode | Lets you set system fans to a fixed speed, in percent (since Baseboard 0.3.0) | Writable `pwmN` and `pwmN_enable` | Coming in Linux 7.5 |
| Curve preview | Shows the fan curves stored in the board and the temperature each one follows (since Baseboard 0.2.0) | Readable `pwmN_auto_point*` and `pwmN_auto_channels_temp` | Coming in Linux 7.5 |
| Curve editing | Lets you change the fan curves; the board keeps running them even when the app is closed (in a later Baseboard version) | Writable `pwmN_auto_point*` | Coming in Linux 7.5 |
| Temperature source | Lets you choose the temperature a fan curve follows (in a later Baseboard version) | Writable `pwmN_auto_channels_temp` | Coming in Linux 7.5 |

These changes are in the mainline kernel and will be part of Linux 7.5. Distributions will pick them up on their own schedule; until yours has them, Baseboard shows the fans, but cannot control them or show their curves. The kernel cannot control the extra fan header EZ Conn (JAF_1), `pwm4`, at all yet. Writing fan curves, manual mode and the return to automatic control have been tested on the MAG B850M MORTAR WIFI with test builds of the driver.

### Next

- **M2, fans:** the curve preview came in 0.2.0, and manual mode in 0.3.0 with a small system helper (D-Bus and polkit), the only part allowed to change fan settings. Next comes a curve editor.
- **More boards:** profiles for other boards will be based only on their manuals, public sources and tests on the hardware. Until the header mapping has been tested on a board, its profile provides readings and names, but no fan control.

### Under consideration

These are ideas without a schedule, and they may not happen:

- onboard RGB lighting (M3);
- power profiles and restarting into the firmware setup (M4);
- help with BIOS updates, but no flashing from the running system (M5).

## Kernel work

Support for this board in the Linux kernel is being developed alongside the app, in the mainline kernel tree.

hwmon (sensors and fans):

- In released kernels: [hwmon: (nct6683) Add MSI B850M to list of tested boards](https://git.kernel.org/pub/scm/linux/kernel/git/torvalds/linux.git/commit/?id=f9c5d495e22f77c0455dacfca627e06219f05881) in the documentation (`f9c5d495e22f`).
- In the mainline tree, coming in Linux 7.5:
  - [hwmon: Add driver for MSI Mystic Light controller voltage sensors](https://patch.msgid.link/20261107082821.8257-1-tomasz@bojanowski.me) (the RGB controller, `msi_mystic_light`; with documentation and a MAINTAINERS entry)
  - [hwmon: (nct6683) Remove the 32 mV voltage scale](https://patch.msgid.link/20261107150619.297999-1-tomasz@bojanowski.me)
  - [hwmon: (nct6683) Report the fan curves of MSI boards with NCT6687D-R](https://patch.msgid.link/20261109015759.24284-1-tomasz@bojanowski.me) (with documentation)
  - [hwmon: (nct6683) Restore manual fan control after resume](https://patch.msgid.link/20261109163328.61787-1-tomasz@bojanowski.me)
  - [hwmon: (nct6683) Factor out the NCT6687D-R fan configuration transaction](https://patch.msgid.link/20261109223442.509238-2-tomasz@bojanowski.me)
  - [hwmon: (nct6683) Make the fan curves of NCT6687D-R writable](https://patch.msgid.link/20261109223442.509238-3-tomasz@bojanowski.me) (with documentation)
  - [hwmon: (nct6683) Make pwmN_auto_channels_temp of NCT6687D-R writable](https://patchwork.kernel.org/project/linux-hwmon/patch/20261117071645.587863-1-tomasz@bojanowski.me/) (v2)
  - [hwmon: (nct6683) Document manual mode on unload and MSI-only fan curves](https://patchwork.kernel.org/project/linux-hwmon/patch/20261128205511.177514-2-tomasz@bojanowski.me/)
  - [hwmon: (nct6683) Report the step up and step down times of NCT6687D-R fans](https://patchwork.kernel.org/project/linux-hwmon/patch/20261128205511.177514-3-tomasz@bojanowski.me/) (with documentation)
  - [hwmon: (nct6683) Return -EBUSY if a fan curve is no longer supported](https://patch.msgid.link/20261129174305.813063-1-tomasz@bojanowski.me) (with documentation)
  - [hwmon: (nct6683) Keep the manual duty cycle if manual mode is set again](https://patch.msgid.link/20261208000115.37425-1-tomasz@bojanowski.me)
  - Tested-by: [four changes to the `msi_mystic_light` driver](https://patchwork.kernel.org/series/1205153/) (tested on this board)

Sound:

- In released kernels: [ALSA: usb-audio: Add mixer mapping for MSI MAG B850M MORTAR WIFI](https://git.kernel.org/pub/scm/linux/kernel/git/torvalds/linux.git/commit/?id=7b457ae8cf711831f19d20963f5ed2fdf4842d3a) (`7b457ae8cf71`).

## Report your board

Open an issue at <https://github.com/TomaszBojanowski/baseboard/issues> and paste the text from **System → Copy Information**. It includes:

- the Baseboard version and how it is installed (native or Flatpak, with the runtime);
- the operating system and the kernel version;
- the board: vendor, model, revision, board code, PCB revision and board profile;
- the BIOS vendor, version, date and release;
- the processor model and its frequency driver;
- the memory slots, with the size, type, speed, part number and manufacturer of each module;
- the graphics cards, with their PCI IDs and VBIOS version;
- the disks, except removable ones, with their size and firmware version;
- the network cards and their drivers;
- the hwmon devices, the state of the `nct6683` driver, the level of fan control it allows and the state of the system helper.

It contains no serial numbers or MAC addresses.

## Building

Requires Rust 1.92 or newer, GTK 4.22, libadwaita 1.9 and Meson 1.1. `meson test` also needs `xvfb-run` and `xauth` (on Fedora `xorg-x11-server-Xvfb` and `xorg-x11-xauth`): the widget tests and the app tour run on an invisible X server, never on your desktop. Without these packages, `meson test` fails and tells you what to install; a plain `cargo test` skips the widget tests.

```sh
git clone https://github.com/TomaszBojanowski/baseboard.git
cd baseboard
meson setup build
meson compile -C build
meson test -C build
# run without installing, with the settings schema from the build directory
meson devenv -C build ./crates/app/baseboard
```

Two Meson options control what is built, both on by default: `app` and `helper`. `-Dhelper=false` builds only the app, and `-Dapp=false` builds only the system helper, without GTK and libadwaita.

### System helper from source

`baseboard-helper` is the system service that sets fan speeds and monitors the fans it controls. On Fedora, install the package instead (see [System helper for fan control](#system-helper-for-fan-control)); do not install both, because they use the same files. The helper has been tried on real hardware, on SYS_FAN1 to SYS_FAN4 of an MSI MAG B850M MORTAR WIFI with a test build of the kernel driver; CPU_FAN1 and PUMP_SYS1 stay read only. It needs the prefix `/usr`, because the policy that lets the helper take its bus name is read only from `/usr/share/dbus-1/system.d` and `/etc/dbus-1/system.d`.

```sh
meson setup build/helper -Dapp=false --prefix=/usr --buildtype=release
meson compile -C build/helper
sudo meson install -C build/helper --no-rebuild
sudo systemctl daemon-reload
sudo systemctl reload dbus.service
sudo systemctl reload polkit.service
```

The D-Bus and polkit reloads are needed with SELinux: `meson install` copies the files with the label of the build directory and corrects it only at the end, but D-Bus and polkit try to read their new files before that. Until polkit is reloaded, it does not know the helper's actions, and even going back to Automatic BIOS is refused.

Nothing is running at this point: the first D-Bus call starts the helper, and it exits after 30 seconds without a call unless it is controlling a fan.

```sh
busctl --system introspect me.bojanowski.Baseboard.Helper /me/bojanowski/Baseboard/Helper me.bojanowski.Baseboard.Fans1
busctl --system call me.bojanowski.Baseboard.Helper /me/bojanowski/Baseboard/Helper me.bojanowski.Baseboard.Fans1 GetChannels
busctl --system call me.bojanowski.Baseboard.Helper /me/bojanowski/Baseboard/Helper me.bojanowski.Baseboard.Fans1 GetState
```

To remove it completely, using the same build directory:

```sh
sudo systemctl stop baseboard-helper.service
sudo /usr/libexec/baseboard-helper --restore-all
sudo ninja -C build/helper uninstall
sudo systemctl daemon-reload
sudo systemctl reload dbus.service
sudo systemctl reload polkit.service
sudo rm -rf /run/baseboard
```

### Flatpak

The manifest is in `build-aux/flatpak/`. It uses the GNOME 51 runtime and builds libsensors from lm-sensors. The Rust dependencies come from `cargo-sources.json`, so Cargo does not need the network during the build. After changing `Cargo.lock`, regenerate that file with `flatpak-cargo-generator.py` from [flatpak-builder-tools](https://github.com/flatpak/flatpak-builder-tools).

```sh
flatpak-builder --user --install --install-deps-from=flathub --force-clean \
    build/flatpak build-aux/flatpak/me.bojanowski.Baseboard.json
flatpak run me.bojanowski.Baseboard
```

The differences from a native installation are listed under [Install](#install).

## How Baseboard is developed

Baseboard is developed with the help of an AI assistant (Claude Code). The direction, the design decisions, the review of changes and the tests on the hardware are by Tomasz Bojanowski.

## License

GPL-3.0-or-later, see [LICENSE](LICENSE).

## Trademarks

MSI, MSI Center and MSI product names are trademarks of Micro-Star International Co., Ltd. Baseboard is an independent project and is not affiliated with or endorsed by MSI.

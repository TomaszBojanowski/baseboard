#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
#
# The system helper as the tour of the app knows it (docs/PROJEKT.md
# §3.5.3): the methods, the properties and the signals of Fans1, on a copy
# of a fake sysfs tree. It is no helper: it checks nothing, asks nobody for
# a password and never touches the real /sys.
#
# sys1 to sys4 can be set. To set 100 % is an emergency: the processor has
# 91 °C until the app asks for all properties again. To set 99 % is refused
# by the controller, and 98 % by polkit. Another program gets in between at
# 97 %, which the driver refuses too, and after SetAuto of sys2. After 96 %
# is set the helper stops: it gives the fans back and has its name no more.
#
# Usage: fake_helper.py TREE PROFILE (on the bus of
# DBUS_SYSTEM_BUS_ADDRESS); prints "ready" once it has its name.

import hashlib
import pathlib
import sys

import dbus
import dbus.mainloop.glib
import dbus.service
from gi.repository import GLib

NAME = "me.bojanowski.Baseboard.Helper"
PATH = "/me/bojanowski/Baseboard/Helper"
FANS = "me.bojanowski.Baseboard.Fans1"
PROPERTIES = "org.freedesktop.DBus.Properties"
ERROR = "me.bojanowski.Baseboard.Error."
PWM = {"cpu1": 1, "pump1": 2, "sys1": 16, "sys2": 15, "sys3": 14, "sys4": 13, "ezconn": 4}
REASONS = {"sys1": "", "sys2": "", "sys3": "", "sys4": "", "ezconn": "driver"}


def error(name):
    return dbus.exceptions.DBusException("why", name=ERROR + name)


class Helper(dbus.service.Object):
    def __init__(self, bus, hwmon, profile):
        super().__init__(bus, PATH)
        self.hwmon = hwmon
        self.digest = hashlib.sha256(profile.read_bytes()).hexdigest()
        self.targets = {}
        self.lost = {}
        self.emergency = False
        self.temp = hwmon / "temp1_input"
        self.cool = self.temp.read_text()

    def file(self, key, name=""):
        return self.hwmon / f"pwm{PWM[key]}{name}"

    def mode(self, key):
        file = self.file(key, "_enable")
        if not file.exists():
            return "unknown"
        return {"1": "manual", "2": "auto"}[file.read_text().strip()]

    def write(self, key, mode, duty=None):
        self.file(key, "_enable").write_text(f"{mode}\n")
        if duty is not None:
            self.file(key).write_text(f"{duty}\n")

    def state(self, key):
        state = {
            "key": key,
            "mode": self.mode(key),
            "duty": dbus.Byte(int(self.file(key).read_text())),
            "controlled": key in self.targets,
            "emergency": self.emergency and key in self.targets,
            "curve-modified": False,
            "lost": self.lost.get(key, ""),
        }
        if key in self.targets:
            state["target"] = dbus.Byte(self.targets[key])
        if key in self.lost:
            state["last-target"] = dbus.Byte(120)
        return dbus.Dictionary(state, signature="sv")

    def changed(self, key):
        self.ChannelChanged(key, self.state(key))

    def reason(self):
        if not self.emergency:
            return dbus.Dictionary({}, signature="sv")
        return dbus.Dictionary(
            {
                "sensor": "cpu",
                "value": 96.0,
                "threshold": 95.0,
                "clear-below": 85.0,
                "unreadable": dbus.Array([], signature="s"),
            },
            signature="sv",
        )

    def lock(self, emergency):
        self.emergency = emergency
        changed = {"Emergency": emergency, "EmergencyReason": self.reason()}
        self.PropertiesChanged(FANS, changed, [])

    def all(self):
        return {
            "ApiVersion": dbus.UInt32(2),
            "HelperVersion": "0.3.0",
            "BoardId": "ms-7e61",
            "ProfileDigest": self.digest,
            "DriverLevel": "curves",
            "Emergency": self.emergency,
            "EmergencyReason": self.reason(),
        }

    @dbus.service.method(PROPERTIES, in_signature="s", out_signature="a{sv}")
    def GetAll(self, _interface):
        self.temp.write_text(self.cool)
        return self.all()

    @dbus.service.method(FANS, out_signature="aa{sv}")
    def GetChannels(self):
        return [
            dbus.Dictionary(
                {
                    "key": key,
                    "controllable": key != "ezconn",
                    "read-only": REASONS.get(key, "untested"),
                    "min-duty": dbus.Byte(0),
                },
                signature="sv",
            )
            for key in PWM
        ]

    @dbus.service.method(FANS, out_signature="aa{sv}")
    def GetState(self):
        return [self.state(key) for key in PWM]

    @dbus.service.method(FANS, in_signature="sy", out_signature="y")
    def SetManual(self, key, duty):
        duty = int(duty)
        if duty == 249:
            raise error("NotAuthorized")
        if duty in (247, 252):
            self.give_back(key)
            self.lost[key] = "external-change" if duty == 247 else "driver-error"
            self.changed(key)
            raise error("DriverRejected")
        self.lost.pop(key, None)
        self.targets[key] = duty
        self.write(key, 1, duty)
        if duty == 255:
            self.temp.write_text("91000\n")
            self.lock(True)
        self.changed(key)
        if duty == 244:
            GLib.idle_add(self.stop)
        return dbus.Byte(duty)

    def stop(self):
        for key in list(self.targets):
            self.give_back(key)
        self.connection.release_name(NAME)

    def give_back(self, key):
        self.targets.pop(key, None)
        self.write(key, 2)

    @dbus.service.method(FANS, in_signature="s")
    def SetAuto(self, key):
        key = str(key)
        self.lost.pop(key, None)
        self.give_back(key)
        self.changed(key)
        if key == "sys2":
            self.write(key, 1, 80)
            self.lost[key] = "external-change"
            self.changed(key)

    @dbus.service.method(FANS)
    def SetAllAuto(self):
        for key in list(self.targets):
            self.give_back(key)
            self.changed(key)

    @dbus.service.method(FANS)
    def AcknowledgeEmergency(self):
        self.SetAllAuto()
        self.lock(False)

    @dbus.service.signal(FANS, signature="sa{sv}")
    def ChannelChanged(self, key, state):
        pass

    @dbus.service.signal(PROPERTIES, signature="sa{sv}as")
    def PropertiesChanged(self, interface, changed, invalidated):
        pass


def main():
    tree, profile = (pathlib.Path(argument) for argument in sys.argv[1:])
    dbus.mainloop.glib.DBusGMainLoop(set_as_default=True)
    bus = dbus.SystemBus()
    hwmon = tree / "devices/platform/nct6683.2592/hwmon/hwmon7"
    helper = Helper(bus, hwmon, profile)
    name = dbus.service.BusName(NAME, bus)
    print("ready", flush=True)
    GLib.MainLoop().run()
    return helper, name


if __name__ == "__main__":
    main()

// SPDX-License-Identifier: GPL-3.0-or-later

//! Tells systemd that the helper is alive (`WatchdogSec` of the unit, B13):
//! a datagram to the socket systemd names in `NOTIFY_SOCKET`, as
//! sd_notify(3) describes.

use std::ffi::OsStr;
use std::os::linux::net::SocketAddrExt;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::net::{SocketAddr, UnixDatagram};

/// Does nothing without a watchdog.
pub struct Watchdog(Option<(UnixDatagram, SocketAddr)>);

impl Watchdog {
    /// The watchdog of the unit the process runs in.
    pub fn from_env() -> Self {
        if std::env::var_os("WATCHDOG_USEC").is_none() {
            return Self(None);
        }
        std::env::var_os("NOTIFY_SOCKET").map_or(Self(None), |socket| Self::at(&socket))
    }

    /// `socket` is a path, or a name in the abstract namespace after "@".
    pub fn at(socket: &OsStr) -> Self {
        let address = match socket.as_bytes().strip_prefix(b"@") {
            Some(name) => SocketAddr::from_abstract_name(name),
            None => SocketAddr::from_pathname(socket),
        };
        Self(unbound().ok().zip(address.ok()))
    }

    /// A lost datagram is no error here: systemd restarts the unit after
    /// several of them, which is what the watchdog is for.
    pub fn ping(&self) {
        if let Some((datagram, address)) = &self.0 {
            let _ = datagram.send_to_addr(b"WATCHDOG=1", address);
        }
    }
}

/// A full queue must not hold up the loop, which has fans to watch.
fn unbound() -> std::io::Result<UnixDatagram> {
    let datagram = UnixDatagram::unbound()?;
    datagram.set_nonblocking(true)?;
    Ok(datagram)
}

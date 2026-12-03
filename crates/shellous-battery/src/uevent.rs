//! Kernel uevents: the kernel announces changes to devices, power supplies
//! included (charger plugged, battery status or level changed), on a
//! netlink multicast group any process may join. A message only tells us to
//! read sysfs again; its contents are not trusted beyond that.

use std::io;
use std::os::fd::OwnedFd;

use rustix::net::netlink::{self, SocketAddrNetlink};
use rustix::net::{AddressFamily, RecvFlags, SocketFlags, SocketType};

/// Multicast group of uevents sent by the kernel (udev's own are group 2).
const KERNEL_GROUP: u32 = 1;

/// A non-blocking socket receiving the kernel's uevents.
pub(crate) fn socket() -> io::Result<OwnedFd> {
    let fd = rustix::net::socket_with(
        AddressFamily::NETLINK,
        SocketType::DGRAM,
        SocketFlags::CLOEXEC | SocketFlags::NONBLOCK,
        Some(netlink::KOBJECT_UEVENT),
    )?;
    rustix::net::bind(&fd, &SocketAddrNetlink::new(0, KERNEL_GROUP))?;
    Ok(fd)
}

/// Reads every queued message; true if one was about a power supply.
pub(crate) fn drain(fd: &OwnedFd, buf: &mut [u8]) -> io::Result<bool> {
    let mut power = false;
    loop {
        match rustix::net::recv(fd, &mut *buf, RecvFlags::DONTWAIT) {
            Ok((_, 0)) => return Ok(power),
            // Kernel uevents are at most 2 KiB (UEVENT_BUFFER_SIZE), so the
            // buffer holds a whole message.
            Ok((read, _)) => power |= is_power_supply(&buf[..read]),
            Err(rustix::io::Errno::AGAIN) => return Ok(power),
            Err(rustix::io::Errno::INTR) => {}
            // The kernel dropped messages: the socket buffer overflowed. Read
            // sysfs anyway, something may have been missed.
            Err(rustix::io::Errno::NOBUFS) => power = true,
            Err(e) => return Err(e.into()),
        }
    }
}

/// `action@devpath\0KEY=value\0...` with `SUBSYSTEM=power_supply`.
fn is_power_supply(message: &[u8]) -> bool {
    tracing::trace!(event = %String::from_utf8_lossy(message.split(|&b| b == 0).next().unwrap_or_default()), "uevent");
    message.split(|&b| b == 0).any(|field| field == b"SUBSYSTEM=power_supply")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognizes_power_supply_messages() {
        let msg = b"change@/devices/LNXSYSTM:00/PNP0C0A:00/power_supply/BAT0\0ACTION=change\0\
            DEVPATH=/devices/LNXSYSTM:00/PNP0C0A:00/power_supply/BAT0\0SUBSYSTEM=power_supply\0\
            POWER_SUPPLY_NAME=BAT0\0";
        assert!(is_power_supply(msg));
        assert!(!is_power_supply(b"add@/devices/usb1\0ACTION=add\0SUBSYSTEM=usb\0"));
    }
}

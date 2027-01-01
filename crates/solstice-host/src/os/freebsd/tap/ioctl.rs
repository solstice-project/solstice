//! The tap(4) control device's requests (net/if_tap.h), and an interface's address and state
//! over a socket's requests (sys/sockio.h).  The numbers and layouts are FreeBSD's.

use crate::os::abi::{AF_INET, IFF_UP, IFREQ_SIZE, IN_ALIASREQ_SIZE, SIOCAIFADDR, SIOCGIFFLAGS, SIOCSIFFLAGS, SOCK_DGRAM, TAPGIFNAME, TAPSTRANSIENT};
use crate::os::unix::{ffi, os_error};
use std::os::raw::{c_int, c_ulong, c_void};

/// A step of giving a freshly made interface its address and bringing it up: the one that
/// failed, which [`configure_interface`] answers with its error.
#[derive(Debug)]
pub(super) enum ConfigureStep {
    Address,
    Up,
}

/// A buffer that starts with the interface's name (IFNAMSIZ, 16 bytes with its terminator).
fn named<const N: usize>(name: &str) -> [u8; N] {
    let mut req = [0u8; N];
    for (i, b) in name.bytes().take(15).enumerate() {
        req[i] = b;
    }
    req
}

/// The name of the interface whose tap(4) control device `fd` is; refused (ENOTTY) by a
/// device that is not tap(4)'s, a tun(4) device among them.
pub(super) fn tap_name(fd: i32) -> std::io::Result<String> {
    let mut req = [0u8; IFREQ_SIZE];
    // SAFETY: `req` is a live `struct ifreq`, which the request writes within.
    if unsafe { ffi::ioctl(fd, TAPGIFNAME as c_ulong, req.as_mut_ptr() as *mut c_void) } < 0 {
        return Err(os_error());
    }
    let end = req[..16].iter().position(|&b| b == 0).unwrap_or(16);
    Ok(String::from_utf8_lossy(&req[..end]).into_owned())
}

/// Mark the tap(4) interface of `fd` transient: it is destroyed when its device last closes.
pub(super) fn set_transient(fd: i32) -> std::io::Result<()> {
    let mut on: c_int = 1;
    // SAFETY: the request reads one `int`, which `on` is.
    if unsafe { ffi::ioctl(fd, TAPSTRANSIENT as c_ulong, &mut on as *mut c_int as *mut c_void) } < 0 {
        return Err(os_error());
    }
    Ok(())
}

/// Run `f` with a datagram socket of our own, closed after.
fn with_socket<T>(f: impl FnOnce(i32) -> Result<T, std::io::Error>) -> Result<T, std::io::Error> {
    // SAFETY: the socket is ours to make and close.
    let s = unsafe { ffi::socket(AF_INET, SOCK_DGRAM, 0) };
    if s < 0 {
        return Err(os_error());
    }
    let outcome = f(s);
    // SAFETY: as above.
    unsafe { ffi::close(s) };
    outcome
}

fn get_flags(s: i32, name: &str) -> std::io::Result<u16> {
    let mut req: [u8; IFREQ_SIZE] = named(name);
    // SAFETY: `req` is a live `struct ifreq`, which the request reads and writes within.
    if unsafe { ffi::ioctl(s, SIOCGIFFLAGS as c_ulong, req.as_mut_ptr() as *mut c_void) } < 0 {
        return Err(os_error());
    }
    Ok(u16::from_ne_bytes([req[16], req[17]]))
}

/// The interface's flags (`ifr_flags`): the error the host answers when it has no such
/// interface (ENXIO).
pub(super) fn interface_flags(name: &str) -> std::io::Result<u16> {
    with_socket(|s| get_flags(s, name))
}

fn sockaddr_in(addr: [u8; 4]) -> [u8; 16] {
    let mut sa = [0u8; 16];
    sa[0] = 16; // sin_len
    sa[1] = AF_INET as u8; // sin_family
    sa[4..8].copy_from_slice(&addr);
    sa
}

/// Give the interface `name` the IPv4 address and mask, if any, and bring it up.
pub(super) fn configure_interface(name: &str, address: Option<([u8; 4], [u8; 4])>) -> Result<(), (ConfigureStep, std::io::Error)> {
    let mut failed = ConfigureStep::Up;
    let step = &mut failed;
    with_socket(|s| {
        if let Some((ip, mask)) = address {
            *step = ConfigureStep::Address;
            let mut req: [u8; IN_ALIASREQ_SIZE] = named(name);
            req[16..32].copy_from_slice(&sockaddr_in(ip));
            req[48..64].copy_from_slice(&sockaddr_in(mask));
            // SAFETY: `req` is a live `struct in_aliasreq`, which the request reads.
            if unsafe { ffi::ioctl(s, SIOCAIFADDR as c_ulong, req.as_mut_ptr() as *mut c_void) } < 0 {
                return Err(os_error());
            }
        }
        *step = ConfigureStep::Up;
        let flags = get_flags(s, name)? | IFF_UP;
        let mut req: [u8; IFREQ_SIZE] = named(name);
        req[16..18].copy_from_slice(&flags.to_ne_bytes());
        // SAFETY: `req` is a live `struct ifreq`, which the request reads.
        if unsafe { ffi::ioctl(s, SIOCSIFFLAGS as c_ulong, req.as_mut_ptr() as *mut c_void) } < 0 {
            return Err(os_error());
        }
        Ok(())
    })
    .map_err(|e| (failed, e))
}

extern "C" {
    fn if_nametoindex(name: *const std::os::raw::c_char) -> std::os::raw::c_uint;
    fn sysctlbyname(name: *const std::os::raw::c_char, old: *mut c_void, oldlen: *mut usize, new: *const c_void, newlen: usize) -> c_int;
}

/// Whether the host has an interface `name`.
pub(super) fn has_interface(name: &str) -> bool {
    let Ok(c) = std::ffi::CString::new(name) else { return false };
    // SAFETY: `c` is NUL-terminated and outlives the call.
    unsafe { if_nametoindex(c.as_ptr()) != 0 }
}

/// The integer sysctl `name`, or `None` when the kernel has no such variable.
pub(super) fn sysctl_int(name: &str) -> Option<i32> {
    let c = std::ffi::CString::new(name).ok()?;
    let mut value: c_int = 0;
    let mut len = std::mem::size_of::<c_int>();
    // SAFETY: `value` is a live int and `len` its size; nothing is written to the kernel.
    let r = unsafe { sysctlbyname(c.as_ptr(), &mut value as *mut c_int as *mut c_void, &mut len, std::ptr::null(), 0) };
    (r == 0 && len == std::mem::size_of::<c_int>()).then_some(value)
}

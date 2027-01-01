//! The FreeBSD LP64 ABI from the system headers.

#![allow(dead_code)]

use std::os::raw::{c_char, c_int, c_long};

pub(crate) const LOCK_EX: c_int = 2;
pub(crate) const LOCK_NB: c_int = 4;
pub(crate) const LOCK_UN: c_int = 8;
/// SEEK_DATA and SEEK_HOLE from sys/unistd.h.
pub(crate) const SEEK_DATA_HOLE: Option<(c_int, c_int)> = Some((3, 4));
pub(crate) const ENXIO: i32 = 6;
pub(crate) const ENOLCK: i32 = 77;
pub(crate) const ENOSYS: i32 = 78;
pub(crate) const EOPNOTSUPP: i32 = 45;
/// `flock`'s answers for a file system that takes no lock (an NFS mount without its lock
/// service, a FUSE file system that refuses it), where any other refusal is another holder's.
pub(crate) const LOCK_UNSUPPORTED: &[i32] = &[ENOLCK, ENOSYS, EOPNOTSUPP];

pub(crate) const F_GETFL: c_int = 3;
pub(crate) const F_SETFL: c_int = 4;
pub(crate) const O_NONBLOCK: c_int = 0x4;
pub(crate) const O_RDWR: c_int = 2;
pub(crate) const O_NOCTTY: c_int = 0x8000;
/// `open` refuses a symbolic link as the last component.
pub(crate) const O_NOFOLLOW: c_int = 0x100;

pub(crate) const SIGINT: c_int = 2;
pub(crate) const SIGTERM: c_int = 15;

/// `struct tm`.
#[repr(C)]
pub(crate) struct Tm {
    pub(crate) tm_sec: c_int,
    pub(crate) tm_min: c_int,
    pub(crate) tm_hour: c_int,
    pub(crate) tm_mday: c_int,
    pub(crate) tm_mon: c_int,
    pub(crate) tm_year: c_int,
    pub(crate) tm_wday: c_int,
    pub(crate) tm_yday: c_int,
    pub(crate) tm_isdst: c_int,
    pub(crate) tm_gmtoff: c_long,
    pub(crate) tm_zone: *const c_char,
}

/// Seconds east of UTC of the local time `tm`, which `localtime_r` made of the instant `secs`.
pub(crate) fn tm_offset(tm: &Tm, _secs: i64) -> i64 {
    tm.tm_gmtoff
}

pub(crate) type TcFlag = u32;
pub(crate) const NCCS: usize = 20;

/// FreeBSD uses 32-bit flags and speeds, including on 64-bit hosts.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Termios {
    pub(crate) c_iflag: TcFlag,
    pub(crate) c_oflag: TcFlag,
    pub(crate) c_cflag: TcFlag,
    pub(crate) c_lflag: TcFlag,
    pub(crate) c_cc: [u8; NCCS],
    pub(crate) c_ispeed: u32,
    pub(crate) c_ospeed: u32,
}

pub(crate) const TCSANOW: c_int = 0;
pub(crate) const TIOCGWINSZ: u64 = 0x4008_7468;
// c_iflag
pub(crate) const BRKINT: TcFlag = 0x2;
pub(crate) const INPCK: TcFlag = 0x10;
pub(crate) const ISTRIP: TcFlag = 0x20;
pub(crate) const ICRNL: TcFlag = 0x100;
pub(crate) const IXON: TcFlag = 0x200;
// c_lflag
pub(crate) const ECHO: TcFlag = 0x8;
pub(crate) const ISIG: TcFlag = 0x80;
pub(crate) const ICANON: TcFlag = 0x100;
pub(crate) const IEXTEN: TcFlag = 0x400;
/// `c_lflag` bits the kernel may change by itself, which are no part of a mode: PENDIN, set
/// after tcsetattr.
pub(crate) const LFLAG_NOISE: TcFlag = 0x2000_0000;
// c_cc
pub(crate) const VTIME: usize = 17;
pub(crate) const VMIN: usize = 16;

/// `dlopen`'s mode: resolve every symbol now.
pub(crate) const RTLD_NOW: c_int = 2;

pub(crate) const NON_UTF8_NAMES: bool = true;

// errno values the TAP wire tells apart
pub(crate) const EPERM: i32 = 1;
pub(crate) const ENOENT: i32 = 2;
pub(crate) const EIO: i32 = 5;
pub(crate) const EACCES: i32 = 13;
pub(crate) const EBUSY: i32 = 16;
pub(crate) const EEXIST: i32 = 17;
pub(crate) const ENODEV: i32 = 19;
pub(crate) const EINVAL: i32 = 22;
pub(crate) const ENOTTY: i32 = 25;
pub(crate) const EADDRINUSE: i32 = 48;
pub(crate) const ENETDOWN: i32 = 50;
pub(crate) const EHOSTDOWN: i32 = 64;

// An interface's address and state over a socket's requests (sys/sockio.h, net/if.h), and the
// tap(4) control device's (net/if_tap.h).
pub(crate) const AF_INET: c_int = 2;
pub(crate) const SOCK_DGRAM: c_int = 2;
/// `struct ifreq`: the name (IFNAMSIZ 16), then a 16-byte union.
pub(crate) const IFREQ_SIZE: usize = 32;
/// `struct in_aliasreq`: the name, then the address, broadcast and mask (`sockaddr_in`s), then
/// the CARP vhid.
pub(crate) const IN_ALIASREQ_SIZE: usize = 68;
pub(crate) const SIOCGIFFLAGS: u64 = 0xc020_6911;
pub(crate) const SIOCSIFFLAGS: u64 = 0x8020_6910;
pub(crate) const SIOCAIFADDR: u64 = 0x8044_692b;
pub(crate) const IFF_UP: u16 = 0x1;
/// tap(4): the interface's name, into a `struct ifreq`; a tun(4) device does not take it.
pub(crate) const TAPGIFNAME: u64 = 0x4020_745d;
/// tap(4): destroy the interface on the device's last close.
pub(crate) const TAPSTRANSIENT: u64 = 0x8004_7462;

//! FreeBSD's tap(4) driver as the wire: an interface attached or made, through its control
//! device `/dev/<name>` (a renamed interface's is a link devfs makes to its `/dev/tapN`), and
//! every way that fails told in words -- what failed, why, and what to do.
//!
//! What differs from Linux's TUN/TAP: the control device is the interface's own, opened
//! exclusively; it is root's alone unless `net.link.tap.user_open` is set and the device is
//! open to the user; a device that is opened clones the interface it names (only `tapN`, and
//! only as root); and a transient interface (TAPSTRANSIENT) is destroyed on its last close,
//! which is how a made interface goes when the machine stops.

mod ioctl;
pub(crate) mod port;

use crate::net::tap::{Tap, TapError};
use crate::net::{Address, EthernetPort, Waker, NO_WIRE};
use crate::os::abi::{EACCES, EADDRINUSE, EBUSY, EEXIST, ENODEV, ENOENT, ENOTTY, ENXIO, EPERM, IFF_UP};
use crate::os::unix::fd::set_nonblocking;
use ioctl::ConfigureStep;
use std::fs::File;
use std::os::unix::io::AsRawFd;

/// FreeBSD's networks around a tap interface are the user's own (a bridge, a route).
pub(crate) const CARRIES_MODES: bool = false;

/// An interface is named as the kernel takes it (IFNAMSIZ is 16 here too).
pub(crate) const NAMES: crate::net::tap::Names = crate::net::tap::Names::Kernel;

/// The sysctl that opens a tap device to a user other than root.
const USER_OPEN: &str = "net.link.tap.user_open";

/// What the host lacks for a tap interface: the driver, when the kernel has none loaded.
pub(crate) fn missing(_name: &str) -> Option<String> {
    ioctl::sysctl_int(USER_OPEN).is_none().then(|| {
        "this host's kernel has no tap(4) driver loaded -- load it, as root (kldload if_tuntap; if_tuntap_load=\"YES\" in \
         /boot/loader.conf keeps it)"
            .to_string()
    })
}

pub(crate) fn exists(name: &str) -> bool {
    ioctl::has_interface(name)
}

pub(crate) fn is_up(name: &str) -> bool {
    ioctl::interface_flags(name).is_ok_and(|f| f & IFF_UP != 0)
}

fn user() -> String {
    crate::user::login().or_else(|| crate::user::user_name(crate::user::euid())).unwrap_or_else(|| "$USER".to_string())
}

/// The error's words without the number the standard library adds.
fn strerror(e: &std::io::Error) -> String {
    let text = e.to_string();
    match text.rfind(" (os error ") {
        Some(at) => text[..at].to_string(),
        None => text,
    }
}

/// Whether `name` is one devfs cloning makes: `tap` and a number.
fn clonable(name: &str) -> bool {
    name.strip_prefix("tap").is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

/// A name to suggest for a tap interface of the machine's own: the first tapN that is neither
/// `name` nor an interface already.
fn free_name(name: &str, has: &dyn Fn(&str) -> bool) -> String {
    let mut n = 0;
    while format!("tap{n}") == name || has(&format!("tap{n}")) {
        n += 1;
    }
    format!("tap{n}")
}

/// How to make the tap interface `name` once and open it to `user`, as root.
fn make_once(name: &str, user: &str) -> String {
    format!(
        "as root: ifconfig {name} create up; sysctl {USER_OPEN}=1; chown {user} /dev/{name} -- {USER_OPEN}=1 in \
         /etc/sysctl.conf, cloned_interfaces=\"{name}\" in /etc/rc.conf and a devfs.rules(5) rule giving the user /dev/{name} \
         keep it across boots"
    )
}

/// What to say before the device is opened, from the host's interfaces (`has`): a made
/// interface's name is free and one devfs cloning makes, an attached one's is there.
fn before_open(name: &str, create: bool, user: &str, has: &dyn Fn(&str) -> bool) -> Result<(), TapError> {
    if create && has(name) {
        return Err(TapError(format!(
            "tap {name}: an interface of that name exists already -- the machine makes only one of its own; attach to it with \
             [lan] create = false, or pick another name"
        )));
    }
    if create && !clonable(name) {
        return Err(TapError(format!(
            "tap {name}: cannot make it: FreeBSD makes a tap interface by opening its device, and only a name tapN is made so -- \
             name it {} instead, or make it once and rename it (as root: ifconfig tap create name {name} up) and set [lan] create = \
             false{NO_WIRE}",
            free_name(name, has)
        )));
    }
    if !create && !has(name) {
        return Err(TapError(format!(
            "tap {name}: no such interface -- make it once ({}) or let the machine make it for each run ([lan] create = true, \
             which needs root){NO_WIRE}",
            make_once(name, user)
        )));
    }
    Ok(())
}

/// The refusal for `/dev/<name>` failing to open with `e`.  `user_open`: the sysctl's value.
fn explain_open(name: &str, create: bool, e: &std::io::Error, user: &str, user_open: Option<i32>, has: &dyn Fn(&str) -> bool) -> TapError {
    let why = match e.raw_os_error() {
        Some(EPERM) | Some(EACCES) if create => format!(
            "cannot make it: making an interface needs root, and this run is not root's -- make it once, and the machine \
             attaches to it as {user} ({}), then set [lan] create = false",
            make_once(name, user)
        ),
        Some(EPERM) | Some(EACCES) if user_open == Some(0) => format!(
            "its device is root's alone: {USER_OPEN} is 0 -- as root: sysctl {USER_OPEN}=1 (and in /etc/sysctl.conf), and \
             chown {user} /dev/{name}"
        ),
        Some(EPERM) | Some(EACCES) => format!(
            "/dev/{name} is not open to {user} (devfs makes it mode 0600) -- as root: chown {user} /dev/{name}; a devfs.rules(5) \
             rule keeps it across boots"
        ),
        Some(EBUSY) => {
            let new = free_name(name, has);
            format!(
                "in use: another process has /dev/{name} open (fstat /dev/{name} names it: another machine, a VM or a VPN), and a \
                 tap device takes one reader -- stop that one, or give this machine an interface of its own (as root: ifconfig \
                 {new} create up; chown {user} /dev/{new}) and set [lan] tap to it"
            )
        }
        Some(ENOENT) | Some(ENXIO) | Some(ENODEV) => {
            let new = free_name(name, has);
            format!(
                "it has no tap(4) device (/dev/{name}): it is not a tap interface -- a bridge, an Ethernet card or another kind; \
                 the port's wire is a tap interface of its own -- make one (as root: ifconfig {new} create up; chown {user} \
                 /dev/{new}), set [lan] tap to it, and add it to {name}'s bridge (ifconfig <bridge> addm {new}) or route to it"
            )
        }
        _ => format!("/dev/{name} cannot be opened ({})", strerror(e)),
    };
    TapError(format!("tap {name}: {why}{NO_WIRE}"))
}

/// The refusal for a device that does not answer TAPGIFNAME with `e`: a tun(4) device.
fn explain_not_tap(name: &str, e: &std::io::Error, user: &str) -> TapError {
    let why = if e.raw_os_error() == Some(ENOTTY) {
        format!(
            "a TUN interface -- it carries IP packets, and the port's wire is a tap interface, which carries Ethernet frames: \
             make a tap ({})",
            make_once(&free_name(name, &|n: &str| ioctl::has_interface(n)), user)
        )
    } else {
        format!("its device does not say which interface it is ({})", strerror(e))
    };
    TapError(format!("tap {name}: {why}{NO_WIRE}"))
}

/// The refusal for a made interface's configuration failing at `step` with `e`.
fn explain_configure(name: &str, host_address: Option<&Address<'_>>, step: ConfigureStep, e: &std::io::Error) -> TapError {
    let host_address = host_address.map_or("", |a| a.text);
    match step {
        ConfigureStep::Address => {
            let hint = if matches!(e.raw_os_error(), Some(EEXIST) | Some(EADDRINUSE)) {
                "another interface holds it (ifconfig -a): pick another [lan] host_address".to_string()
            } else {
                format!("setting it by hand says why (as root: ifconfig {name} inet {host_address})")
            };
            TapError(format!(
                "tap {name}: made, but cannot give it the address {host_address} ({}) -- {hint}; the interface is removed again",
                strerror(e)
            ))
        }
        ConfigureStep::Up => TapError(format!(
            "tap {name}: made, but cannot bring it up ({}) -- bringing it up by hand says why (as root: ifconfig {name} up); the \
             interface is removed again",
            strerror(e)
        )),
    }
}

/// Give a freshly made interface its address, if any, and bring it up.
fn configure(name: &str, host_address: Option<&Address<'_>>) -> Result<(), TapError> {
    let address = match host_address {
        None => None,
        Some(a) => {
            let (ip, prefix) = a.interface().ok_or_else(|| TapError(format!("tap {name}: {} is not an IPv4 address and prefix", a.text)))?;
            let mask = u32::MAX.checked_shl(32 - prefix).unwrap_or(0);
            Some((ip.octets(), mask.to_be_bytes()))
        }
    };
    ioctl::configure_interface(name, address).map_err(|(step, e)| explain_configure(name, host_address, step, &e))
}

pub(crate) fn open(name: &str, create: bool, host_address: Option<&Address<'_>>) -> Result<Tap, TapError> {
    let user = user();
    let has = |n: &str| ioctl::has_interface(n);
    before_open(name, create, &user, &has)?;
    // a descriptor that fails below is closed as `file` drops: a made (transient) interface
    // goes with it
    let device = format!("/dev/{name}");
    let file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(&device)
        .map_err(|e| explain_open(name, create, &e, &user, ioctl::sysctl_int(USER_OPEN), &has))?;
    let fd = file.as_raw_fd();
    ioctl::tap_name(fd).map_err(|e| explain_not_tap(name, &e, &user))?;
    if create {
        ioctl::set_transient(fd).map_err(|e| TapError(format!("tap {name}: made, but cannot mark it transient ({}); the interface is removed again", strerror(&e))))?;
        configure(name, host_address)?;
    }
    // the port's reader polls, so it can stop at release
    set_nonblocking(fd).map_err(|e| TapError(format!("tap {name}: opened, but cannot use it ({}){NO_WIRE}", strerror(&e))))?;
    Ok(Tap { name: name.to_string(), created: create, file: Some(file) })
}

pub(crate) fn port(name: &str, file: File, waker: Waker) -> std::io::Result<Box<dyn EthernetPort>> {
    Ok(Box::new(port::TapPort::with_waker(name, file, waker)?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::net::address;

    fn os(errno: i32) -> std::io::Error {
        std::io::Error::from_raw_os_error(errno)
    }

    #[test]
    fn a_made_interface_must_be_a_free_tap_n_and_an_attached_one_must_exist() {
        let has = |n: &str| n == "tap0" || n == "bridge0";
        assert!(before_open("tap1", true, "op", &has).is_ok());
        assert!(before_open("tap0", true, "op", &has).unwrap_err().0.contains("exists already"));
        let msg = before_open("sol0", true, "op", &has).unwrap_err().0;
        assert!(msg.contains("only a name tapN is made so -- name it tap1 instead"), "{msg}");
        assert!(msg.contains("ifconfig tap create name sol0 up") && msg.ends_with(NO_WIRE), "{msg}");
        assert!(before_open("tap0", false, "op", &has).is_ok());
        let msg = before_open("tap3", false, "op", &has).unwrap_err().0;
        assert!(msg.contains("no such interface -- make it once (as root: ifconfig tap3 create up; sysctl net.link.tap.user_open=1; chown op /dev/tap3"), "{msg}");
    }

    #[test]
    fn a_device_that_will_not_open_names_the_sysctl_the_owner_the_holder_or_the_kind() {
        let has = |n: &str| n == "tap0" || n == "tap1";
        let msg = explain_open("tap0", false, &os(EACCES), "op", Some(0), &has).0;
        assert!(msg.contains("net.link.tap.user_open is 0 -- as root: sysctl net.link.tap.user_open=1"), "{msg}");
        let msg = explain_open("tap0", false, &os(EACCES), "op", Some(1), &has).0;
        assert!(msg.contains("/dev/tap0 is not open to op (devfs makes it mode 0600) -- as root: chown op /dev/tap0"), "{msg}");
        let msg = explain_open("tap5", true, &os(EPERM), "op", Some(1), &has).0;
        assert!(msg.contains("cannot make it: making an interface needs root") && msg.contains("[lan] create = false"), "{msg}");
        let msg = explain_open("tap0", false, &os(EBUSY), "op", Some(1), &has).0;
        assert!(msg.contains("in use: another process has /dev/tap0 open (fstat /dev/tap0 names it") && msg.contains("ifconfig tap2 create up"), "{msg}");
        let msg = explain_open("bridge0", false, &os(ENOENT), "op", Some(1), &has).0;
        assert!(msg.contains("it is not a tap interface") && msg.contains("ifconfig <bridge> addm tap2"), "{msg}");
        assert!(msg.ends_with(NO_WIRE));
    }

    #[test]
    fn a_tun_device_is_told_apart_from_a_tap() {
        let msg = explain_not_tap("tun0", &os(ENOTTY), "op").0;
        assert!(msg.starts_with("tap tun0: a TUN interface -- it carries IP packets"), "{msg}");
    }

    #[test]
    fn a_made_interface_that_will_not_take_its_address_or_come_up_is_named() {
        let msg = explain_configure("tap1", Some(&address("10.99.0.1/24")), ConfigureStep::Address, &os(EEXIST)).0;
        assert!(msg.contains("cannot give it the address 10.99.0.1/24 (File exists) -- another interface holds it"), "{msg}");
        let msg = explain_configure("tap1", None, ConfigureStep::Up, &os(ENXIO)).0;
        assert!(msg.contains("cannot bring it up") && msg.contains("ifconfig tap1 up"), "{msg}");
        for text in ["10.99.0.x/24", ""] {
            assert_eq!(configure("tap1", Some(&address(text))).unwrap_err().0, format!("tap tap1: {text} is not an IPv4 address and prefix"));
        }
    }

    #[test]
    fn the_host_answers_for_its_own_interfaces() {
        assert!(exists("lo0") && is_up("lo0"));
        assert!(!exists("nosuchif0") && !is_up("nosuchif0"));
        assert_eq!(missing("tap0"), None, "the driver is in GENERIC");
    }
}

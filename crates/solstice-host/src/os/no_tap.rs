//! A family with no TUN/TAP driver: a TAP interface is refused, in words that say so.

use crate::net::tap::{Tap, TapError};
use crate::net::{Address, EthernetPort, Waker, NO_WIRE};
use std::fs::File;

/// Why the host `name` (its family's name) cannot carry a TAP interface, with what to do.
fn host_support_on(name: &str) -> String {
    format!(
        "this host is {name}, and the requested wire is a Linux TAP interface: Linux TAP needs Linux (or FreeBSD's tap(4)) -- run the machine \
         on a Linux host (a Linux VM or WSL 2 will do) or a FreeBSD host, or on macOS choose a vmnet mode{NO_WIRE}"
    )
}

fn host_support() -> String {
    host_support_on(crate::platform::current().family.name())
}

pub(crate) fn open(name: &str, _create: bool, _address: Option<&Address<'_>>) -> Result<Tap, TapError> {
    Err(TapError(format!("tap {name}: {}", host_support())))
}

pub(crate) fn port(name: &str, _file: File, _waker: Waker) -> std::io::Result<Box<dyn EthernetPort>> {
    Err(std::io::Error::new(std::io::ErrorKind::Unsupported, format!("tap {name}: {}", host_support())))
}

pub(crate) const CARRIES_MODES: bool = false;

/// An interface is named as Linux's kernel takes it.
pub(crate) const NAMES: crate::net::tap::Names = crate::net::tap::Names::Kernel;

pub(crate) fn missing(_name: &str) -> Option<String> {
    None
}

pub(crate) fn exists(_name: &str) -> bool {
    false
}

pub(crate) fn is_up(_name: &str) -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn another_platform_is_told_ethernet_needs_linux() {
        for words in ["macOS", "AIX"] {
            let why = host_support_on(words);
            assert!(why.starts_with(&format!("this host is {words}")), "{why}");
            assert!(why.contains("Linux TAP needs Linux") && why.ends_with(NO_WIRE), "{why}");
        }
    }
}

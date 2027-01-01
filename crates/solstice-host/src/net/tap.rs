//! A TAP interface of the host's kernel: attached (it exists) or made for the run, its frames
//! read and written through one descriptor.  Linux's TUN/TAP driver and FreeBSD's tap(4) carry
//! it; on any other host [`open`] refuses, saying so.  Every refusal says what failed, why, and what to do.

use super::{Address, EthernetPort, Waker};
use crate::os::imp;
use std::fs::File;

/// Why a TAP interface cannot be the wire, in words, with what to do.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TapError(pub String);

impl std::fmt::Display for TapError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for TapError {}

/// An open TAP interface: its descriptor, until a port takes it, and whether this machine made
/// it (and so removes it when it stops: a made interface goes with its last descriptor).
#[derive(Debug)]
pub struct Tap {
    pub name: String,
    pub created: bool,
    pub(crate) file: Option<File>,
}

impl Tap {
    pub fn describe(&self) -> String {
        format!(
            "tap {} ({}{})",
            self.name,
            if self.created { "made for this run, removed when it stops" } else { "attached" },
            if is_up(&self.name) { "" } else { "; the interface is DOWN" }
        )
    }

    /// Close the descriptor, if no port has taken it.  A made interface goes with it.
    pub fn close(&mut self) {
        self.file = None;
    }

    /// The port that reads and writes the interface's frames, taking the descriptor: `waker`
    /// is called when a frame arrives and when the link changes.  `None` when a port has taken
    /// it already.
    pub fn port(&mut self, waker: Waker) -> Option<std::io::Result<Box<dyn EthernetPort>>> {
        let file = self.file.take()?;
        Some(imp::net::tap::port(&self.name, file, waker))
    }
}

/// The TAP interface `name`, attached (`create` false: it must exist) or made (it must not),
/// a made one given `address` and brought up.  Refused naming the cause and what to do --
/// whatever fails, from the host to the interface's address; a made interface that fails is
/// gone again (its only descriptor closes).
pub fn open(name: &str, create: bool, address: Option<&Address<'_>>) -> Result<Tap, TapError> {
    imp::net::tap::open(name, create, address)
}

/// Why this host lacks what a TAP interface `name` needs -- the driver, an adapter of that name
/// -- and what to do, when it lacks it: what the user installs or makes once, not a fault of
/// this run.  `None` when nothing is missing, or the host says so when the interface is opened
/// (Linux).
pub fn missing(name: &str) -> Option<String> {
    imp::net::tap::missing(name)
}

/// Whether this host makes the networks a declaration names -- shared NAT, host-only, bridged
/// -- around a TAP interface set up for them once (Windows: its NAT, a bridge), so a `[lan]
/// mode` opens a TAP interface; else (Linux) a mode is not a TAP interface's.
pub fn carries_modes() -> bool {
    imp::net::tap::CARRIES_MODES
}

/// The TAP interface a `[lan] mode` opens where the declaration names none.
pub const DEFAULT_INTERFACE: &str = "solstice0";

/// How a host's interface names are made.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Names {
    /// Linux's kernel (net/core/dev.c, dev_valid_name): 1..15 ASCII characters, not "." or
    /// "..", no '/', ':' or whitespace -- and no '%', which asks the kernel to pick a name
    /// (sol%d), so the interface made would not be the one named.
    Kernel,
    /// Windows' network adapter: 1..256 UTF-16 units, no control characters.
    #[allow(dead_code)] // Windows' alone
    Adapter,
}

/// The longest interface name Linux's kernel takes, with its terminator.
const IFNAMSIZ: usize = 16;

/// The longest name of a Windows network adapter, in UTF-16 units.
const ADAPTER_NAME: usize = 256;

impl Names {
    /// Why `name` is no interface name of this kind, in words: `Ok` when it is one.
    pub(crate) fn check(self, name: &str) -> Result<(), String> {
        match self {
            Names::Kernel => {
                let bad = name.is_empty()
                    || name.len() >= IFNAMSIZ
                    || name == "."
                    || name == ".."
                    || name.contains('?')
                    || name.chars().any(|c| !c.is_ascii() || matches!(c, '/' | ':' | '%' | '\0') || c.is_whitespace());
                if bad {
                    return Err(format!(
                        "an interface name is 1..{} ASCII characters, not \".\" or \"..\", no '/', ':', '%' or whitespace (the \
                         kernel takes no other name as it is)",
                        IFNAMSIZ - 1
                    ));
                }
            }
            Names::Adapter => {
                if name.is_empty() || name.encode_utf16().count() > ADAPTER_NAME || name.chars().any(char::is_control) {
                    return Err(format!("an adapter name is 1..{ADAPTER_NAME} UTF-16 units, no control characters (Windows takes no other name)"));
                }
            }
        }
        Ok(())
    }
}

/// Why `name` cannot name an interface on this host, in words: `Ok` when it can.
pub fn check_name(name: &str) -> Result<(), String> {
    imp::net::tap::NAMES.check(name)
}

/// Whether the host has an interface `name`.
pub fn exists(name: &str) -> bool {
    imp::net::tap::exists(name)
}

/// Whether the host's interface `name` is up.
pub fn is_up(name: &str) -> bool {
    imp::net::tap::is_up(name)
}

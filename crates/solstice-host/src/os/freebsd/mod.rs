//! FreeBSD on 64-bit hosts. Use the shared Unix implementation and no guest LAN backend.

pub(crate) mod abi;
#[cfg(test)]
mod tests;

pub(crate) mod imp {
    pub(crate) use super::super::unix::{display, dylib, fs, process, random, sockets, sysinfo, term, thread, time, user};
    pub(crate) use super::super::no_hugepages as memory;

    pub(crate) mod platform {
        pub(crate) fn detect() -> crate::platform::Platform {
            super::super::super::unix::platform::detect_as(crate::platform::Family::FreeBsd)
        }
    }

    pub(crate) mod tools {
        use crate::tool::Tool;
        pub(crate) const EXPECTED: &[Tool] = &[Tool::Gzip, Tool::Bzip2, Tool::Tar];
        pub(crate) fn remedy(tool: Tool) -> String {
            match tool {
                Tool::Bwrap => "bubblewrap requires Linux".to_string(),
                Tool::QemuImg | Tool::QemuIo => "install QEMU with pkg install qemu".to_string(),
                Tool::Curl => "install curl with pkg install curl".to_string(),
                _ => format!("put /usr/bin on the search path for {}", tool.program()),
            }
        }
    }

    pub(crate) mod net {
        use crate::net::Wire;
        pub(crate) use super::super::super::no_tap as tap;
        pub(crate) use super::super::super::no_vmnet as vmnet;
        pub(crate) use super::super::super::unix::net::REFUSAL;
        pub(crate) const WIRES: &[Wire] = &[];
        pub(crate) const LOOPBACK_NET: bool = false;
        pub(crate) fn no_network() -> Option<String> {
            Some(
                "Solstice has no FreeBSD guest LAN backend yet -- use TAP on Linux or Windows, or vmnet on macOS"
                    .to_string(),
            )
        }
    }
}

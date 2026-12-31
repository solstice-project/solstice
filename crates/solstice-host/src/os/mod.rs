//! The host's family, chosen here and nowhere else: `imp` is the family's calls, `abi` its
//! structures and numbers.  A family the crate does not know is a build error that names it,
//! not a build that silently takes another family's numbers.

#[cfg(unix)]
mod unix;

// What a family without them answers: one of these for each the family lacks.
#[allow(dead_code)]
pub(crate) mod no_hugepages;
#[allow(dead_code)]
pub(crate) mod no_tap;
#[allow(dead_code)]
pub(crate) mod no_vmnet;
#[allow(dead_code)]
pub(crate) mod no_window;

#[cfg(target_os = "linux")]
pub(crate) mod linux;
#[cfg(target_os = "linux")]
pub(crate) use linux as family;

#[cfg(target_os = "macos")]
pub(crate) mod macos;
#[cfg(target_os = "macos")]
pub(crate) use macos as family;

#[cfg(target_os = "aix")]
pub(crate) mod aix;
#[cfg(target_os = "aix")]
pub(crate) use aix as family;

#[cfg(target_os = "freebsd")]
pub(crate) mod freebsd;
#[cfg(target_os = "freebsd")]
pub(crate) use freebsd as family;

#[cfg(windows)]
pub(crate) mod windows;
#[cfg(windows)]
pub(crate) use windows as family;

#[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "aix", target_os = "freebsd", windows)))]
compile_error!("solstice-host does not know this host's family: add it under crates/solstice-host/src/os/");

pub(crate) use family::abi;
pub(crate) use family::imp;

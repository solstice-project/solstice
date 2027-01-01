//! **solstice-host** — the host the emulator runs on.  Every call into the host's operating
//! system is made here, and nowhere else in the workspace: its C library, its system calls,
//! its device files and `/proc`-like trees, its tools, the layout of its structures and the
//! numbering of its constants.
//!
//! The rest of the workspace calls the portable functions of the modules below and never asks
//! which host it is on.  `crates/solstice-host/tests/boundary.rs` holds the workspace to that.
//!
//! * [`fs`]: an advisory lock on a file; a file made sparse, its data extents, and a copy
//!   that keeps its holes; a file's identity, allocation and mode; a symbolic link.
//! * [`term`]: a terminal's mode (raw or cooked) and its size; a pseudo-terminal for tests.
//! * [`process`]: the signals that ask the run to stop; another process interrupted, alive,
//!   ended by a signal, or started in a group of its own.
//! * [`time`]: the host's offset from UTC at an instant.
//! * [`user`]: the user and groups this process runs as, their names, the home directory and
//!   the host's name.
//! * [`platform`]: which host this is -- its family and variant -- for a report.
//! * [`net`]: the LAN port's wire: a Linux or FreeBSD TAP interface, macOS vmnet, or none.
//! * [`display`]: whether a window has a display to go to, and the environment that names one.
//! * [`dylib`]: a shared library, opened by name, and its functions.
//! * [`random`]: random bytes, fit for a secret.
//! * [`sysinfo`]: the host's kernel, load, memory and processor; this process's memory.
//! * [`memory`]: large zeroed memory for a guest's main store, on huge pages where the host has them.
//! * [`thread`]: the calling thread's timer slack.
//! * [`tool`]: the host's programs the run uses (gzip, bzip2, tar, bubblewrap).
//!
//! The host is a *family* -- the operating system, chosen when the crate is built -- and within
//! it a *variant*: the CPU it is built for, or a flavour of the system told apart when the
//! program runs.  `os/mod.rs` is the one place a family is chosen; `os/<family>/` holds that
//! family's calls, and `os/<family>/abi.rs` its structures and numbers, each copied from that
//! system's own headers and from no other's.  Families of one tradition share their calls
//! (`os/unix/`), never their numbers.

pub mod display;
pub mod dylib;
pub mod fs;
pub mod memory;
pub mod net;
pub mod platform;
pub mod process;
pub mod random;
pub mod sysinfo;
pub mod term;
pub mod thread;
pub mod time;
pub mod tool;
pub mod user;

mod os;

#[cfg(test)]
mod tests;

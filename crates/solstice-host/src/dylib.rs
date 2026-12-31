//! The host's shared libraries, opened by name and read for their functions.

use crate::os::imp;
use std::os::raw::c_void;

/// The name the library `base` of interface version `major` goes by on this host, as its
/// loader is asked for it: `versioned("gtk-4", 1)` is `libgtk-4.so.1` on Linux, FreeBSD and AIX,
/// `libgtk-4.1.dylib` on macOS, and `libgtk-4-1.dll` on Windows (as MSYS2 builds it).
pub fn versioned(base: &str, major: u32) -> String {
    imp::dylib::versioned(base, major)
}

/// A library of the host, opened for good (it is never closed).
pub struct Library {
    name: String,
    handle: *mut c_void,
}

// The handle names a library loaded for the life of the process; the loader's calls on it are
// thread-safe.
unsafe impl Send for Library {}
unsafe impl Sync for Library {}

impl Library {
    /// The library `name` (as the host's loader finds it), or what the loader said.
    pub fn open(name: &str) -> Result<Library, String> {
        imp::dylib::open(name).map(|handle| Library { name: name.to_string(), handle })
    }

    /// The name it was opened by.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The address of the function or object `symbol`, when the library has it.
    pub fn symbol(&self, symbol: &str) -> Option<*mut c_void> {
        imp::dylib::symbol(self.handle, symbol)
    }
}

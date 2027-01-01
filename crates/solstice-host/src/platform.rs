//! Which host this is: its family, chosen when the crate is built, and its variant -- the CPU it
//! is built for, or a flavour of the family told apart when the program runs (IBM i's PASE is
//! AIX's runtime on OS/400: one build, two systems).  For a report, and for a call whose
//! answer differs between a family's variants.

use crate::os::imp;

/// The operating system the crate is built for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Family {
    Linux,
    FreeBsd,
    MacOs,
    Windows,
    Aix,
}

/// A family's variant.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Variant {
    /// The family itself, on this CPU (`std::env::consts::ARCH`'s words: x86_64, aarch64,
    /// powerpc64 ...).
    Cpu(&'static str),
    /// IBM i's PASE: AIX's runtime on OS/400, on this CPU.
    Os400(&'static str),
}

/// The host: its family and variant.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Platform {
    pub family: Family,
    pub variant: Variant,
}

impl Family {
    /// The family's name, as a report gives it.
    pub fn name(self) -> &'static str {
        match self {
            Family::Linux => "Linux",
            Family::FreeBsd => "FreeBSD",
            Family::MacOs => "macOS",
            Family::Windows => "Windows",
            Family::Aix => "AIX",
        }
    }
}

impl Platform {
    /// Whether this is IBM i's PASE.
    pub fn is_os400(&self) -> bool {
        matches!(self.variant, Variant::Os400(_))
    }
}

impl std::fmt::Display for Platform {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match (self.family, self.variant) {
            (_, Variant::Os400(cpu)) => write!(f, "IBM i (OS/400) PASE on {cpu}"),
            (family, Variant::Cpu(cpu)) => write!(f, "{} on {cpu}", family.name()),
        }
    }
}

/// The host this runs on (its variant read once, when first asked).
pub fn current() -> Platform {
    static PLATFORM: std::sync::OnceLock<Platform> = std::sync::OnceLock::new();
    *PLATFORM.get_or_init(imp::platform::detect)
}

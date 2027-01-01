//! `solstice <command>`: the machine's command line.
//!
//!     solstice init DIR [--chassis CHASSIS.toml] [--serial PP-SSSSS] [--unique-id HEX12 [--any-unique-id]]
//!                   [--factory-blank] [--model M] [--feature F] [--main-store MB] [--disk-unit N=TYPE[-MODEL] ...]
//!                   [--load-source N] [--station P.S=TYPE-MODEL:PORT ...] [--printer P.S[=TYPE-MODEL] ...]
//!                   [--ethernet TAP] [--no-tape] [--no-printer] [--force]
//!     solstice info DIR | IMAGE
//!     solstice boot DIR --ipl A|B|C|D --keyswitch M|N [--cdrom ISO] [--tape TAP]
//!                   [--stop N] [--terminal operator|trace] [--no-panel]
//!                   [--log-level quiet|verbose] [--wall-clock | --no-wall-clock]
//!                   [--trace | --no-trace]
//!                   [--bus-trace | --no-bus-trace] [--lan-trace silent|quiet|verbose]
//!                   [--twinax-trace silent|quiet|verbose]
//!                   [--show-hidden-input | --no-show-hidden-input]
//!     solstice plugin DIR [the flags of boot but --resume, --ipl, --keyswitch]
//!     solstice pluginpanel [--boot] DIR [the flags of plugin, or with --boot of boot]
//!     solstice config [--md] | --config CHASSIS.toml
//!     solstice panel DIR [--once | --raw]
//!
//! What each does is `solstice_system::cli`.  This binary adds no flag and no observer; it
//! says what it was built from (build.rs stamps the build in).

use std::process::ExitCode;

use solstice_system::cli::{self, Extension};
use solstice_system::version::Build;

struct Program;

impl Extension for Program {
    fn build(&self) -> Build {
        Build {
            commit: env!("SOLSTICE_COMMIT").to_string(),
            dirty: env!("SOLSTICE_DIRTY").to_string(),
            branch: env!("SOLSTICE_BRANCH").to_string(),
            profile: env!("SOLSTICE_PROFILE").to_string(),
            built: env!("SOLSTICE_BUILT").to_string(),
            rustc: env!("SOLSTICE_RUSTC").to_string(),
        }
    }
}

fn main() -> ExitCode {
    let code = cli::main(std::env::args().collect(), &mut Program);
    ExitCode::from(code.clamp(0, 255) as u8)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `text` has the shape of `like`: a digit where it has `0`, else the same character.
    fn shaped(text: &str, like: &str) -> bool {
        text.len() == like.len() && text.bytes().zip(like.bytes()).all(|(t, l)| if l == b'0' { t.is_ascii_digit() } else { t == l })
    }

    /// Why a build is not one the build script may stamp: a field that is not the one thing it
    /// says, and so could carry something else.
    fn refused(b: &Build) -> Option<&'static str> {
        let hex = |c: u8| c.is_ascii_digit() || (b'a'..=b'f').contains(&c);
        let path = |word: &str| word.starts_with(['/', '~']) || word.contains('\\');
        [
            ("commit", b.commit == "unknown" || (b.commit.len() >= 12 && b.commit.bytes().all(hex))),
            ("dirty", ["", "+dirty"].contains(&b.dirty.as_str())),
            // a branch may be named after anyone; git allows none of these in it, and a path has one
            ("branch", !b.branch.is_empty() && !path(&b.branch) && !b.branch.contains([':', ' '])),
            ("profile", ["debug", "release"].contains(&b.profile.as_str())),
            ("built", shaped(&b.built, "0000-00-00T00:00Z")),
            // the compiler's own words, a distribution's after them
            ("rustc", b.rustc.strip_prefix("rustc ").is_some_and(|v| v.starts_with(|c: char| c.is_ascii_digit()))
                && !b.rustc.split([' ', '(']).any(path)),
        ]
        .into_iter()
        .find_map(|(field, good)| (!good).then_some(field))
    }

    /// The build the program says it came from leaves the host: it must not name the user who
    /// built it, or the host, or carry a path.  Each field is held to its own shape.  The
    /// branch and the compiler's version are git's and rustc's own words, so of those only a path
    /// is refused.  The line is not searched for the names: a user may be called `rust` or `main`.
    #[test]
    fn the_build_names_no_user_no_host_and_no_path() {
        let b = Program.build();
        assert_eq!(refused(&b), None, "{b:?}");
    }

    #[test]
    fn a_build_field_that_carries_something_else_is_refused() {
        let good = || Build {
            commit: "9df828a6c0de".into(),
            dirty: "+dirty".into(),
            branch: "rust/main".into(),
            profile: "release".into(),
            built: "2026-12-24T21:33Z".into(),
            rustc: "rustc 1.88.0 (6b00bc388 2025-06-23) (Fedora 1.88.0-1.fc42)".into(),
        };
        assert_eq!(refused(&good()), None);
        assert_eq!(refused(&Build { commit: "unknown".into(), dirty: String::new(), branch: "unknown".into(), ..good() }), None);
        for (field, b) in [
            ("commit", Build { commit: "9df828a6c0de someone".into(), ..good() }),
            ("dirty", Build { dirty: "+dirty@myhost".into(), ..good() }),
            ("branch", Build { branch: "/home/someone/solstice".into(), ..good() }),
            ("branch", Build { branch: "C:\\solstice".into(), ..good() }),
            ("profile", Build { profile: "/home/someone/target/release".into(), ..good() }),
            ("built", Build { built: "2026-12-24T21:33Z by someone".into(), ..good() }),
            ("built", Build { built: "unknown".into(), ..good() }),
            ("rustc", Build { rustc: "/home/someone/.cargo/bin/rustc 1.88.0".into(), ..good() }),
            ("rustc", Build { rustc: "rustc 1.88.0 (/home/someone/rust)".into(), ..good() }),
        ] {
            assert_eq!(refused(&b), Some(field), "{b:?}");
        }
    }
}

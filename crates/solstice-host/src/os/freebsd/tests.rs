//! Check the declarations against the headers of the FreeBSD host running the tests.

use super::abi::*;
use std::fmt::Write as _;
use std::io::Write as _;
use std::mem::{align_of, size_of, MaybeUninit};
use std::process::Stdio;

#[test]
fn abi_matches_freebsd_headers() {
    let mut source = String::from(
        "#include <sys/ioctl.h>
         #include <dlfcn.h>
         #include <errno.h>
         #include <fcntl.h>
         #include <signal.h>
         #include <stddef.h>
         #include <termios.h>
         #include <time.h>
         #include <unistd.h>\n",
    );
    macro_rules! check {
        ($expr:expr, $value:expr) => {
            writeln!(source, "_Static_assert({0} == {1}, \"{0}\");", $expr, $value).unwrap()
        };
    }
    macro_rules! constants {
        ($($name:ident),*) => { $(check!(stringify!($name), $name);)* };
    }
    constants!(LOCK_EX, LOCK_NB, LOCK_UN, ENXIO, ENOLCK, ENOSYS, EOPNOTSUPP);
    constants!(F_GETFL, F_SETFL, O_NONBLOCK, O_RDWR, O_NOCTTY, O_NOFOLLOW, SIGINT, SIGTERM, RTLD_NOW);
    constants!(TCSANOW, TIOCGWINSZ, BRKINT, INPCK, ISTRIP, ICRNL, IXON, ECHO, ISIG, ICANON, IEXTEN, VTIME, VMIN);
    let (data, hole) = SEEK_DATA_HOLE.unwrap();
    check!("SEEK_DATA", data);
    check!("SEEK_HOLE", hole);
    check!("PENDIN", LFLAG_NOISE);
    check!("sizeof(tcflag_t)", size_of::<TcFlag>());
    check!("sizeof(speed_t)", size_of::<u32>());
    check!("NCCS", NCCS);

    macro_rules! layout {
        ($rust:ty, $c:literal, $($field:ident),*) => {{
            check!(concat!("sizeof(struct ", $c, ")"), size_of::<$rust>());
            check!(concat!("_Alignof(struct ", $c, ")"), align_of::<$rust>());
            let storage = MaybeUninit::<$rust>::uninit();
            let base = storage.as_ptr();
            $(
                // SAFETY: the field is inside storage. Only its address is taken, without a read.
                let field = unsafe { std::ptr::addr_of!((*base).$field) };
                check!(concat!("offsetof(struct ", $c, ", ", stringify!($field), ")"), field as usize - base as usize);
            )*
        }};
    }
    layout!(Termios, "termios", c_iflag, c_oflag, c_cflag, c_lflag, c_cc, c_ispeed, c_ospeed);
    layout!(Tm, "tm", tm_sec, tm_min, tm_hour, tm_mday, tm_mon, tm_year, tm_wday, tm_yday, tm_isdst, tm_gmtoff, tm_zone);

    let mut cc = crate::process::program("cc")
        .args(["-x", "c", "-fsyntax-only", "-"])
        .stdin(Stdio::piped())
        .spawn()
        .expect("run FreeBSD's C compiler");
    cc.stdin.take().unwrap().write_all(source.as_bytes()).unwrap();
    assert!(cc.wait().unwrap().success());
}

//! The host's calls, against the host the tests run on.

use crate::fs::Duplicate;
use crate::fs::{copy_sparse, data_extents, lock_exclusive, make_sparse};
use crate::term::{open_pty, set_terminal_mode, terminal_mode, Tty};
use crate::time::local_offset;
use std::fs::File;

#[test]
fn a_raw_read_returns_what_is_typed_at_once_and_nothing_after_its_wait() {
    use std::io::{Read, Write};
    let (mut master, slave) = match open_pty() {
        Err(e) if e.kind() == std::io::ErrorKind::Unsupported => return, // (Windows has none)
        other => other.unwrap(),
    };
    let before = terminal_mode(Tty::of(&slave)).unwrap();
    set_terminal_mode(Tty::of(&slave), &before.raw(1)).unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    let mut keyboard = slave.duplicate().unwrap();
    std::thread::spawn(move || loop {
        let mut buf = [0u8; 16];
        let n = keyboard.read(&mut buf).unwrap_or(0);
        if tx.send(buf[..n].to_vec()).is_err() {
            break;
        }
    });
    let wait = std::time::Duration::from_secs(2);
    // VMIN 0, VTIME 1: with nothing typed the read gives up after a tenth of a second
    let quiet = rx.recv_timeout(wait);
    if quiet.is_err() {
        master.write_all(b"x").unwrap(); // let the reader go
    }
    assert_eq!(quiet, Ok(Vec::new()), "a read with nothing typed returns nothing, soon");
    master.write_all(b"k").unwrap();
    let typed = std::iter::from_fn(|| rx.recv_timeout(wait).ok()).find(|b| !b.is_empty());
    assert_eq!(typed, Some(b"k".to_vec()), "a key, read as typed (no line editing)");
    set_terminal_mode(Tty::of(&slave), &before).unwrap();
}

#[test]
fn a_sparse_copy_has_the_bytes_and_keeps_the_holes() {
    use std::io::{Seek, SeekFrom, Write};
    let dir = std::env::temp_dir();
    let (src, dst) = (dir.join(format!("solstice-sparse-a-{}", std::process::id())), dir.join(format!("solstice-sparse-b-{}", std::process::id())));
    let mut file = File::create(&src).unwrap();
    let _ = make_sparse(&file);
    file.set_len(64 << 20).unwrap();
    file.seek(SeekFrom::Start(32 << 20)).unwrap();
    file.write_all(b"the data").unwrap();
    drop(file);
    copy_sparse(&src, &dst).unwrap();
    let (a, b) = (std::fs::read(&src).unwrap(), std::fs::read(&dst).unwrap());
    assert!(a == b, "the copy reads the same");
    // sparse where the file system keeps holes; never more than the original where it does not
    // (a host that does not say what a file allocates says nothing here)
    let allocated = |p: &std::path::Path| crate::fs::allocated(&File::open(p).unwrap());
    if let (Some(a_src), Some(a_dst)) = (allocated(&src), allocated(&dst)) {
        if crate::fs::keeps_holes(&dir) {
            assert!(a_dst < 8 << 20, "the copy is sparse: {a_dst} bytes allocated");
        }
        assert!(a_dst <= a_src + (1 << 20), "the copy allocates no more than the original");
    }
    std::fs::remove_file(src).unwrap();
    std::fs::remove_file(dst).unwrap();
}

#[test]
fn a_sparse_files_allocation_by_its_name_is_its_allocation_open() {
    use std::io::{Seek, SeekFrom, Write};
    let dir = std::env::temp_dir();
    let path = dir.join(format!("solstice-allocated-at-{}", std::process::id()));
    let mut file = std::fs::OpenOptions::new().read(true).write(true).create(true).truncate(true).open(&path).unwrap();
    let _ = make_sparse(&file);
    file.set_len(64 << 20).unwrap();
    file.seek(SeekFrom::Start(32 << 20)).unwrap();
    file.write_all(b"page").unwrap();
    file.sync_all().unwrap();
    let open = crate::fs::allocated(&file);
    drop(file);
    let named = crate::fs::allocated_at(&path).unwrap();
    eprintln!("64 MiB with a page written: {named} bytes allocated by name, {open:?} open");
    assert!(named <= (64 << 20) + (1 << 20), "{named} bytes allocated for 64 MiB");
    // Unix says both from the file's blocks; Wine's GetCompressedFileSizeW gives a sparse file's
    // length, where Windows' gives its allocation
    if let (false, Some(open)) = (cfg!(windows), open) {
        assert!(named.abs_diff(open) <= 1 << 20, "by name {named}, open {open}");
        if crate::fs::keeps_holes(&dir) {
            assert!(named < 8 << 20, "{named} bytes allocated for 64 MiB, most of it holes");
        }
    } else if let Some(open) = open {
        assert!(named + (1 << 20) >= open, "by name {named}, open {open}");
    }
    assert!(crate::fs::allocated_at(&dir.join(format!("solstice-allocated-at-none-{}", std::process::id()))).is_err(), "no file");
    std::fs::remove_file(path).unwrap();
}

#[test]
fn sparse_extents_include_the_written_page() {
    use std::io::{Seek, SeekFrom, Write};
    let path = std::env::temp_dir().join(format!("solstice-extents-{}", std::process::id()));
    let mut file = File::create(&path).unwrap();
    let _ = make_sparse(&file);
    file.set_len(1 << 20).unwrap();
    file.seek(SeekFrom::Start(1 << 16)).unwrap();
    file.write_all(b"page").unwrap();
    let extents = data_extents(&file, 1 << 20);
    assert!(extents.iter().any(|(start, end)| *start <= 1 << 16 && *end > 1 << 16), "{extents:?}");
    drop(file);
    std::fs::remove_file(path).unwrap();
}

#[test]
fn a_file_made_sparse_and_lengthened_allocates_far_less_than_its_length() {
    let dir = std::env::temp_dir();
    let path = dir.join(format!("solstice-made-sparse-{}", std::process::id()));
    // read too: NTFS tells a file's allocated ranges to a reader only
    let file = std::fs::OpenOptions::new().read(true).write(true).create(true).truncate(true).open(&path).unwrap();
    let marked = make_sparse(&file);
    file.set_len(64 << 20).unwrap();
    let bytes = crate::fs::allocated(&file);
    let holes = crate::fs::keeps_holes(&dir);
    eprintln!("64 MiB made sparse ({marked:?}): {bytes:?} bytes allocated; the file system keeps holes: {holes}");
    if let (true, Some(bytes)) = (holes, bytes) {
        assert!(bytes < 1 << 20, "{bytes} bytes allocated for 64 MiB of holes");
    }
    assert_eq!(file.metadata().unwrap().len(), 64 << 20);
    let mut file = file;
    std::io::Seek::seek(&mut file, std::io::SeekFrom::Start(32 << 20)).unwrap();
    std::io::Write::write_all(&mut file, b"page").unwrap();
    file.sync_all().unwrap();
    let extents = data_extents(&file, 64 << 20);
    eprintln!("a page written at 32 MiB: extents {extents:x?}, {:?} bytes allocated", crate::fs::allocated(&file));
    assert!(extents.iter().any(|(start, end)| *start <= 32 << 20 && *end > 32 << 20), "{extents:?}");
    drop(file);
    std::fs::remove_file(path).unwrap();
}

#[test]
fn the_hosts_zone_is_within_14_hours_of_utc_as_every_zone_is() {
    assert!(local_offset(1_790_517_787).abs() <= 14 * 3_600);
}

#[test]
fn a_lock_has_one_holder_and_is_free_once_it_is_closed() {
    let path = std::env::temp_dir().join(format!("solstice-host-lock-{}", std::process::id()));
    let first = File::create(&path).unwrap();
    assert!(lock_exclusive(&first));
    // open for writing, as a lock file is: AIX's lock is fcntl's write lock, refused (EBADF) on
    // a descriptor open for reading only
    let second = std::fs::OpenOptions::new().read(true).write(true).open(&path).unwrap();
    // (where the lock is the process's, the other holder can only be another process)
    assert_eq!(lock_exclusive(&second), !crate::fs::locks_exclude_within_process());
    drop(first);
    assert!(lock_exclusive(&second));
    std::fs::remove_file(path).unwrap();
}

#[test]
fn a_short_timed_park_keeps_near_its_time() {
    // an idle machine naps this way, tens of microseconds at a time, thousands of times a
    // second: a park taken to a coarse tick (PASE's standard library, 18 ms) slows it a
    // hundredfold
    let t = std::time::Instant::now();
    for _ in 0..50 {
        crate::thread::park_timeout(std::time::Duration::from_micros(50));
    }
    let each = t.elapsed() / 50;
    eprintln!("a 50 us park took {each:?}");
    assert!(each < std::time::Duration::from_millis(5), "a 50 us park took {each:?}");
}

#[test]
fn a_process_is_alive_and_a_pid_of_none_is_refused() {
    assert!(crate::process::process_alive(std::process::id() as i32));
    assert!(!crate::process::process_alive(0));
    assert!(crate::process::interrupt(0).is_err());
}

#[test]
fn a_files_identity_is_the_same_by_each_of_its_names_and_another_files_differs() {
    let dir = std::env::temp_dir().join(format!("solstice-host-identity-{}", std::process::id()));
    let _ = crate::fs::remove_tree(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let (a, b, c) = (dir.join("a"), dir.join("b"), dir.join("c"));
    std::fs::write(&a, b"one").unwrap();
    std::fs::hard_link(&a, &b).unwrap();
    std::fs::write(&c, b"two").unwrap();
    let id = |p: &std::path::Path| crate::fs::identity(&File::open(p).unwrap()).expect("the host says");
    eprintln!("a file's identity: {:x?}", id(&a));
    assert_eq!(id(&a), id(&a), "one file, two handles");
    assert_eq!(id(&a), id(&b), "one file, two names");
    assert_ne!(id(&a), id(&c), "two files");
    crate::fs::remove_tree(&dir).unwrap();
}

#[test]
fn a_tree_is_removed_with_its_files_and_a_link_in_it_is_not_followed() {
    let root = std::env::temp_dir().join(format!("solstice-host-tree-{}", std::process::id()));
    let outside = std::env::temp_dir().join(format!("solstice-host-tree-outside-{}", std::process::id()));
    let _ = crate::fs::remove_tree(&root);
    let _ = crate::fs::remove_tree(&outside);
    std::fs::create_dir_all(root.join("a/b")).unwrap();
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::write(root.join("f"), b"one").unwrap();
    std::fs::write(root.join("a/b/g"), b"two").unwrap();
    std::fs::write(outside.join("kept"), b"three").unwrap();
    // Windows makes a symbolic link only for a user granted the privilege (or in Developer Mode)
    assert_eq!(crate::fs::anyone_links(), !cfg!(windows));
    match crate::fs::symlink(&outside, root.join("a/link")) {
        Ok(()) => {}
        Err(e) if !crate::fs::anyone_links() => eprintln!("no link in the tree: {e}"),
        Err(e) => panic!("{e}"),
    }
    assert!(crate::fs::remove_tree(&root.join("f")).is_err(), "a file is no tree");
    crate::fs::remove_tree(&root).unwrap();
    assert!(!root.exists());
    assert!(outside.join("kept").exists(), "the link's target stays");
    crate::fs::remove_tree(&outside).unwrap();
}

#[test]
fn the_home_is_expanded_after_either_separator_the_host_takes() {
    use crate::user::{expand_home, home};
    use std::path::MAIN_SEPARATOR;
    let Some(home) = home() else { return };
    let home = home.display().to_string();
    assert_eq!(expand_home("~"), home);
    assert_eq!(expand_home("~/discs/a.iso"), format!("{home}/discs/a.iso"));
    assert_eq!(expand_home(&format!("~{MAIN_SEPARATOR}discs")), format!("{home}{MAIN_SEPARATOR}discs"));
    assert_eq!(expand_home("~op/discs"), "~op/discs", "another user's home is not ours");
    assert_eq!(expand_home("/srv/~/a"), "/srv/~/a");
}

#[test]
fn a_library_is_named_as_its_family_names_it_and_a_missing_one_is_named_back() {
    use crate::dylib::{versioned, Library};
    use crate::platform::Family;
    let gtk: Vec<String> = [("gtk-4", 1), ("cairo", 2), ("gio-2.0", 0)].iter().map(|(b, m)| versioned(b, *m)).collect();
    let want: [&str; 3] = match crate::platform::current().family {
        Family::Linux | Family::FreeBsd | Family::Aix => ["libgtk-4.so.1", "libcairo.so.2", "libgio-2.0.so.0"],
        Family::MacOs => ["libgtk-4.1.dylib", "libcairo.2.dylib", "libgio-2.0.0.dylib"],
        Family::Windows => ["libgtk-4-1.dll", "libcairo-2.dll", "libgio-2.0-0.dll"],
    };
    assert_eq!(gtk, want);
    let missing = versioned("solstice-no-such-library", 9);
    let e = Library::open(&missing).err().expect("not there");
    assert!(e.contains(&missing), "{e}");
}

#[test]
fn a_display_the_environment_names_is_reachable_and_one_it_hides_is_not() {
    use crate::display::{hide, reachable_from};
    let named = |k: &str| (k == "DISPLAY" || k == "WAYLAND_DISPLAY").then(|| ":0".to_string());
    assert_eq!(reachable_from(&named), Ok(()));
    let variables = crate::display::variables();
    // a host whose display the environment names has none without it; another, its session's
    let none = reachable_from(&|_| None);
    let empty = reachable_from(&|k| variables.contains(&k).then(String::new));
    if variables.is_empty() {
        assert_eq!((none, empty), (Ok(()), Ok(())));
    } else {
        let why = none.expect_err("no display named");
        assert!(variables.iter().all(|v| why.contains(v)), "{why}");
        assert!(empty.is_err(), "empty is unset");
    }
    let mut command = crate::process::program("solstice-no-such-program");
    command.env("DISPLAY_KEPT", "1");
    hide(&mut command);
    let removed: Vec<String> = command.get_envs().filter(|(_, v)| v.is_none()).map(|(k, _)| k.to_string_lossy().into_owned()).collect();
    assert_eq!(removed.len(), variables.len(), "{removed:?}");
    assert!(variables.iter().all(|v| removed.iter().any(|r| r == v)), "{removed:?}");
}

#[test]
fn a_refused_bind_is_explained_where_the_host_explains_it() {
    // WSAEACCES: Windows' answer to a bind in a range of ports it reserves
    let reserved = crate::net::bind_refusal(&std::io::Error::from_raw_os_error(10013));
    assert_eq!(reserved.is_some(), cfg!(windows), "{reserved:?}");
    if let Some(why) = reserved {
        assert!(why.contains("excludedportrange"), "{why}");
    }
    let taken = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let again = std::net::TcpListener::bind(taken.local_addr().unwrap()).unwrap_err();
    assert_eq!(crate::net::bind_refusal(&again), None, "a port in use says so itself");
}

#[test]
fn the_loopback_net_is_bound_where_the_host_says_so() {
    let second = std::net::TcpListener::bind("127.0.0.2:0");
    assert_eq!(second.is_ok(), crate::net::loopback_net(), "{second:?}");
}

#[test]
fn a_tool_the_host_is_expected_to_have_is_on_its_search_path() {
    use crate::tool::Tool;
    assert!(!Tool::Bwrap.expected(), "bubblewrap is installed by choice");
    for tool in [Tool::Gzip, Tool::Bzip2, Tool::Curl, Tool::Tar] {
        assert!(!tool.expected() || tool.found(), "{} is expected and missing", tool.program());
    }
}

#[test]
fn an_interface_name_is_checked_by_the_hosts_rule() {
    use crate::net::tap::Names;
    let kernel = "an interface name is 1..15 ASCII characters, not \".\" or \"..\", no '/', ':', '%' or whitespace (the kernel takes no other name as it is)";
    let sixteen = "a".repeat(16);
    for bad in ["", ".", "..", "eth%d", "a b", "a/b", "a:b", "a?", "\u{e9}th0", "a\0", sixteen.as_str()] {
        assert_eq!(Names::Kernel.check(bad), Err(kernel.to_string()), "{bad:?}");
    }
    let fifteen = "a".repeat(15);
    for good in ["sol0", fifteen.as_str()] {
        assert_eq!(Names::Kernel.check(good), Ok(()), "{good:?}");
    }
    let adapter = "an adapter name is 1..256 UTF-16 units, no control characters (Windows takes no other name)";
    let (long, wide) = ("a".repeat(257), "\u{1F600}".repeat(129));
    for bad in ["", "a\tb", "a\0", long.as_str(), wide.as_str()] {
        assert_eq!(Names::Adapter.check(bad), Err(adapter.to_string()), "{bad:?}");
    }
    let most = "a".repeat(256);
    for good in ["Ethernet 3", "sol%d", "r\u{e9}seau", most.as_str()] {
        assert_eq!(Names::Adapter.check(good), Ok(()), "{good:?}");
    }
    assert_eq!(crate::net::tap::check_name("sol0"), Ok(()));
}

/// A zeroed buffer reads as zeros and takes writes over its whole length; on Linux a large one is
/// its own mapping aligned to a huge page, a small one the heap's.
#[test]
fn a_zeroed_buffer_is_zero_and_writable() {
    for len in [4096usize, (2 << 20) - 1, 2 << 20, (64 << 20) + 12345] {
        let mut b = crate::memory::ZeroedBuffer::new(len);
        assert_eq!(b.len(), len);
        let p = b.as_mut_ptr();
        // SAFETY: the buffer's own `len` bytes, while it lives.
        let s = unsafe { std::slice::from_raw_parts_mut(p, len) };
        assert!(s.iter().step_by(4093).all(|&x| x == 0) && s[len - 1] == 0, "zeroed ({len})");
        s[0] = 1;
        s[len / 2] = 2;
        s[len - 1] = 3;
        assert_eq!((s[0], s[len / 2], s[len - 1]), (1, 2, 3));
        if cfg!(target_os = "linux") && len >= 2 << 20 {
            assert_eq!(p as usize % (2 << 20), 0, "a large buffer is aligned to a huge page ({len})");
        }
        if len < 2 << 20 {
            assert!(!b.huge_pages_advised(), "a small buffer is not advised ({len})");
        }
    }
}

#[test]
fn a_lock_refused_for_want_of_support_is_told_from_one_another_holds() {
    use crate::fs::LockAttempt;
    let unsupported = crate::os::abi::LOCK_UNSUPPORTED;
    assert!(!unsupported.is_empty());
    for &code in unsupported {
        let got = LockAttempt::refused(std::io::Error::from_raw_os_error(code), unsupported);
        assert!(matches!(got, LockAttempt::Unsupported(_)), "{code}: {got:?}");
    }
    // another holder's answer (EWOULDBLOCK, ERROR_LOCK_VIOLATION), and any answer this table does
    // not know, is a holder: a lock is never thought free by mistake
    for code in [11, 35, 33, 13, 9] {
        if unsupported.contains(&code) {
            continue;
        }
        let got = LockAttempt::refused(std::io::Error::from_raw_os_error(code), unsupported);
        assert!(matches!(got, LockAttempt::Held), "{code}: {got:?}");
    }
    let got = LockAttempt::refused(std::io::Error::new(std::io::ErrorKind::Other, "no code"), unsupported);
    assert!(matches!(got, LockAttempt::Held));
}

/// A file written whole replaces the one there, leaves no temporary file, and a write that
/// fails (its directory gone) leaves nothing behind either (#396).
#[test]
fn a_file_written_whole_replaces_the_old_one_and_leaves_no_temporary_file() {
    let dir = std::env::temp_dir().join(format!("solstice-host-whole-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("store.json");
    crate::fs::write_whole(&path, b"old").unwrap();
    crate::fs::write_whole(&path, b"new").unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), b"new");
    let names: Vec<_> = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().file_name()).collect();
    assert_eq!(names, ["store.json"]);
    assert!(crate::fs::write_whole(&dir.join("gone").join("x"), b"no").is_err());
    let _ = std::fs::remove_dir_all(&dir);
}

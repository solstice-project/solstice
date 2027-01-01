//! Files: an advisory lock, and a sparse file's data.

use crate::os::imp;
use std::fs::File;

/// Take the exclusive advisory lock on `file` without waiting.  False when another holder has
/// it.  The lock is the open file's: it is released when the file is closed.  Where the host's
/// locks are the process's ([`locks_exclude_within_process`] false: AIX), another process is
/// the only other holder, and closing any of the process's descriptors of the file releases it;
/// there the lock is `fcntl`'s write lock, which a file open for reading only cannot take: open
/// a lock file for writing.  Any refusal is false, a file system that takes no lock too: to
/// tell that apart, [`try_lock_exclusive`].
pub fn lock_exclusive(file: &File) -> bool {
    matches!(try_lock_exclusive(file), LockAttempt::Taken)
}

/// [`lock_exclusive`], with what a refusal was: another holder's lock, or a file system that
/// takes none at all (an NFS mount without its lock service, a FUSE file system that refuses
/// `flock`).  Only the host's own answers for "not supported" are [`LockAttempt::Unsupported`];
/// any other refusal is [`LockAttempt::Held`], so a lock is never thought free by mistake.
pub fn try_lock_exclusive(file: &File) -> LockAttempt {
    imp::fs::try_lock_exclusive(file)
}

/// What [`try_lock_exclusive`] found.
#[derive(Debug)]
pub enum LockAttempt {
    /// This open holds the lock now.
    Taken,
    /// Another holder has it (or the host refused it for a reason other than support).
    Held,
    /// The file system takes no lock on this file: nobody holds it, and nobody can.
    Unsupported(std::io::Error),
}

impl LockAttempt {
    /// A refusal, `error`, sorted by the host's answers for a file system without locks.
    pub(crate) fn refused(error: std::io::Error, unsupported: &[i32]) -> LockAttempt {
        match error.raw_os_error() {
            Some(code) if unsupported.contains(&code) => LockAttempt::Unsupported(error),
            _ => LockAttempt::Held,
        }
    }
}

/// Whether two opens of one file in this process exclude each other's lock: true where the
/// lock is the open file's (Linux, FreeBSD, macOS), false where it is the process's (AIX, whose `flock`
/// is `fcntl`'s record lock).
pub fn locks_exclude_within_process() -> bool {
    imp::fs::LOCKS_EXCLUDE_WITHIN_PROCESS
}

/// Release the advisory lock `file` holds.
pub fn unlock(file: &File) {
    imp::fs::unlock(file)
}

/// The (start, end) byte ranges of `file` that hold data, in order: a sparse file's holes are
/// left out.  The rest of the file from where the file system cannot tell; the whole file on a
/// host that cannot tell a hole at all.
pub fn data_extents(file: &File, size: u64) -> Vec<(u64, u64)> {
    imp::fs::data_extents(file, size)
}

/// Ask that `file` keep holes: that lengthening it, or leaving a range of it unwritten,
/// allocates nothing there.  A Unix file keeps them by itself (where its file system keeps any:
/// [`keeps_holes`]); NTFS keeps them in a file marked sparse only.  An error where the file
/// system has no sparse files (FAT): the file stays whole, which costs room and nothing else.
pub fn make_sparse(file: &File) -> std::io::Result<()> {
    imp::fs::make_sparse(file)
}

/// `src` copied to `dst` (created, or truncated), its holes kept: only the data extents
/// ([`data_extents`]) are read, and of them only what is not all zeros is written, so a sparse
/// disk image stays sparse -- on a host that cannot tell a hole too.
pub fn copy_sparse(src: &std::path::Path, dst: &std::path::Path) -> std::io::Result<()> {
    use std::io::{Read, Seek, SeekFrom, Write};
    let mut from = File::open(src)?;
    let size = from.metadata()?.len();
    let mut to = File::create(dst)?;
    let _ = make_sparse(&to); // a file system without holes copies whole
    to.set_len(size)?;
    let mut buf = vec![0u8; 1 << 20];
    for (start, end) in data_extents(&from, size) {
        from.seek(SeekFrom::Start(start))?;
        to.seek(SeekFrom::Start(start))?;
        let mut left = end - start;
        while left > 0 {
            let n = left.min(buf.len() as u64) as usize;
            from.read_exact(&mut buf[..n])?;
            if buf[..n].iter().all(|b| *b == 0) {
                // the copy, its length set, already reads zeros here: leave it a hole
                to.seek(SeekFrom::Current(n as i64))?;
            } else {
                to.write_all(&buf[..n])?;
            }
            left -= n as u64;
        }
    }
    Ok(())
}

/// A file's identity on the host: the device it is on and its number there.  The number is
/// 128 bits where the host's is (Windows' file ID): `inode` is its low half and `inode_high`
/// its high half, zero where the host's number is 64 bits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FileId {
    pub device: u64,
    pub inode: u64,
    pub inode_high: u64,
}

/// The bytes the host has allocated for the open file `file`: less than its length when it is
/// sparse.  `None` when the host does not say.
pub fn allocated(file: &File) -> Option<u64> {
    imp::fs::allocated(file)
}

/// The bytes the host has allocated for the file at `path`, as [`allocated`] says them, without
/// opening it.
pub fn allocated_at(path: &std::path::Path) -> std::io::Result<u64> {
    imp::fs::allocated_at(path)
}

/// The identity of the open file `file`: two names with one identity are one file.  `None`
/// when the host does not say.
pub fn identity(file: &File) -> Option<FileId> {
    imp::fs::identity(file)
}

/// When the file `meta` describes was last written, in nanoseconds since the epoch.
pub fn modified_ns(meta: &std::fs::Metadata) -> i64 {
    imp::fs::modified_ns(meta)
}

/// A file `options` makes is its owner's alone (mode 0600).
pub fn owner_only(options: &mut std::fs::OpenOptions) {
    imp::fs::owner_only(options)
}

/// The file's mode, when others than its owner may read or write it (its group, the world).
pub fn open_to_others(meta: &std::fs::Metadata) -> Option<u32> {
    imp::fs::open_to_others(meta)
}

/// The file's permission bits (`0o644`), when the host keeps them.
pub fn mode(meta: &std::fs::Metadata) -> Option<u32> {
    imp::fs::mode(meta)
}

/// Give the file at `path` the permission bits `mode`.
pub fn set_mode(path: &std::path::Path, mode: u32) -> std::io::Result<()> {
    imp::fs::set_mode(path, mode)
}

/// Whether every user of the host may make a symbolic link ([`symlink`]): yes on a Unix host;
/// no on Windows, where it takes a privilege or Developer Mode.
pub fn anyone_links() -> bool {
    imp::fs::ANYONE_LINKS
}

/// A symbolic link at `link` to `target` (taken relative to the link's directory unless it is
/// absolute).
pub fn symlink(target: impl AsRef<std::path::Path>, link: impl AsRef<std::path::Path>) -> std::io::Result<()> {
    imp::fs::symlink(target.as_ref(), link.as_ref())
}

/// The file name whose bytes are `bytes`, UTF-8 or not, where the host's names are bytes;
/// `None` where they are not.
pub fn name_from_bytes(bytes: &[u8]) -> Option<std::ffi::OsString> {
    imp::fs::name_from_bytes(bytes)
}

/// Whether the host's file systems take a file name that is not UTF-8.
pub fn accepts_non_utf8_names() -> bool {
    imp::fs::accepts_non_utf8_names()
}

/// The host's block for the file `meta` describes: the least it allocates at once.  `None`
/// when the host does not say.
pub fn block_size(meta: &std::fs::Metadata) -> Option<u64> {
    imp::fs::block_size(meta)
}

/// Make sure the directory `dir`'s entries -- a file made, renamed or removed in it -- are on
/// the disk.  Nothing where the host keeps them safe itself or cannot be asked.
pub fn sync_dir(dir: &std::path::Path) -> std::io::Result<()> {
    imp::fs::sync_dir(dir)
}

/// The directory holding `path` synced ([`sync_dir`]): a file made, renamed or removed in it is
/// on the disk once this returns.
pub fn sync_parent(path: &std::path::Path) -> std::io::Result<()> {
    let dir = path.parent().filter(|d| !d.as_os_str().is_empty()).unwrap_or(std::path::Path::new("."));
    sync_dir(dir)
}

/// Write `bytes` to `path` whole or not at all, across a host crash too: a temporary file beside
/// it (`NAME.tmp`), synced, renamed over it, and the directory synced after the rename.  A
/// reader finds the old file or the new one, never part of one; the temporary file is removed
/// when a step fails.
pub fn write_whole(path: &std::path::Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let mut tmp = path.as_os_str().to_os_string();
    tmp.push(".tmp");
    let tmp = std::path::PathBuf::from(tmp);
    let r = (|| {
        let mut f = File::create(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()
    })()
    .and_then(|_| std::fs::rename(&tmp, path));
    if r.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    r?;
    sync_parent(path)
}

/// Remove the directory `path` and everything in it, as `std::fs::remove_dir_all` does: a
/// symbolic link is removed, never followed.  IBM i's PASE opens a file asked for as a directory
/// (`O_DIRECTORY`) as if it were one, so the standard library's walk, which opens each entry that
/// way to learn what it is, fails there on the first file (ENOTDIR); PASE walks by each entry's
/// own metadata instead.
pub fn remove_tree(path: &std::path::Path) -> std::io::Result<()> {
    imp::fs::remove_tree(path)
}

/// A second handle on the same open file or socket, closed when a child is started: what
/// `try_clone` gives, made the way the host takes it (IBM i's PASE refuses the standard
/// library's `fcntl(F_DUPFD_CLOEXEC)`).
pub trait Duplicate: Sized {
    fn duplicate(&self) -> std::io::Result<Self>;
}

macro_rules! duplicate {
    ($($t:ty),*) => {$(
        impl Duplicate for $t {
            fn duplicate(&self) -> std::io::Result<$t> {
                imp::fs::duplicate(self, <$t>::try_clone)
            }
        }
    )*};
}

duplicate!(File, std::net::TcpStream, std::net::TcpListener);

/// Whether the file system `dir` is on keeps a file's holes: a file made there and lengthened
/// without being written allocates (nearly) nothing.  IBM i's root file system allocates the
/// whole length, as does a Windows file system without sparse files (FAT).  Asked by making,
/// marking sparse ([`make_sparse`]) and removing a 1 MiB file.
pub fn keeps_holes(dir: &std::path::Path) -> bool {
    let probe = dir.join(format!(".solstice-holes-{}", std::process::id()));
    let kept = File::create(&probe)
        .map(|f| {
            let _ = make_sparse(&f);
            f.set_len(1 << 20).ok().and_then(|()| allocated(&f))
        })
        .ok()
        .flatten()
        .is_some_and(|bytes| bytes < 1 << 19);
    let _ = std::fs::remove_file(probe);
    kept
}

/// A pointer at `at` to the name `target` (a sibling of it): a symbolic link on a Unix host,
/// a file that names it on Windows.  [`read_pointer`] reads either.
pub fn point(target: &str, at: &std::path::Path) -> std::io::Result<()> {
    imp::fs::point(target, at)
}

/// What the pointer at `at` names ([`point`]): a symbolic link's target, or what a pointer
/// file says.
pub fn read_pointer(at: &std::path::Path) -> Option<std::path::PathBuf> {
    imp::fs::read_pointer(at)
}

/// Whether a file still open can be removed, and the directory it was in with it: yes on a
/// Unix host (the name goes, the file lives on while it is open); no on Windows (the name
/// stays until the last handle closes, and the directory is not empty).
pub fn removes_open_files() -> bool {
    imp::fs::REMOVES_OPEN_FILES
}

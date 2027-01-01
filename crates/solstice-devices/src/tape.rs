//! The 6382 tape unit: variable-length records and tape marks over a SIMH
//! `.tap` or an AWSTAPE `.aws` image, read and written in sequence, and a
//! cartridge the operator can change while the machine runs.
//!
//! The command shapes are the controller's business; what is here is the unit:
//! the records on the tape, where the tape is, and whether there is a cartridge
//! at all.
//!
//! **The container** is SIMH's `.tap`, the framing a real OS/400 save tape
//! uses:
//!
//! ```text
//! u32 LE length | data | one pad byte when the length is odd | u32 LE length
//! ```
//!
//! Some images leave the pad byte out: such an image is written back the same way
//! ([`Framing`]).  The walk that indexes an image is [`solstice_formats::tape::Walker`], the one
//! every reader of a tape's files uses.
//!
//! A tape mark is a lone `00000000` word.  A volume ends with two consecutive
//! tape marks.  An `FFFFFFFF` word is SIMH's end of medium: the index stops
//! there.  The high byte of a length word is SIMH's error flags and is masked
//! off (`0x00FFFFFF`); any other SIMH marker is not decoded and the image is
//! refused rather than guessed at.
//!
//! **An image named `.aws`** is an AWSTAPE image instead (the P/390's tape
//! container, the one Hercules reads and writes): a record is one or more
//! chunks, each behind a 6-byte header:
//!
//! ```text
//! u16 LE this chunk's length | u16 LE the previous chunk's length | flags | 00
//! ```
//!
//! Flag `80` opens a record and `20` closes it (both on a record in one chunk);
//! `40` is a tape mark, a header of length 0.  A chunk holds at most 65,535
//! bytes, so a longer record is several chunks and the index keeps the record
//! whole.  Nothing pads an odd length and no word ends the image: the end of
//! the file is the end of data.  The name decides the container ([`is_aws`]):
//! an image is never guessed at, and a blank cartridge takes the form its name
//! gives.
//!
//! **The position** is a record index: 0 is the beginning of tape, and the
//! number of records is the end of data.  A data record and a tape mark are one
//! record each.  Labels (VOL1, HDR1, ...) are just 80-byte records here: the
//! guest reads and writes them itself.
//!
//! **Writes are a real tape's:** a write at record `p` loses everything from
//! `p` on.  The file is truncated at that record, the new record (or mark) is
//! appended, and the file is then closed with whatever tape marks it takes to
//! END in two consecutive marks.  Those closing marks are NOT in the index
//! (reading on past the last write is end of data, as on a real tape, where
//! nothing was written there) and the next write overwrites them.  A guest
//! that closes its own volume with a double mark therefore gets exactly the
//! records it wrote, byte for byte; one that stops mid-file still leaves an
//! image any `.tap` (or `.aws`) reader walks to a clean end.
//!
//! The `0x0200` Report Status record is the optical's shape: byte 0 bit `0x01`
//! is "media in the device", derived from the cartridge; every other bit is zero
//! and stays zero until a consumer of one is decoded.

use std::fs::{File, OpenOptions};
use std::io::{self, ErrorKind, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use solstice_formats::tape as aws;
pub use solstice_formats::tape::{is_aws, Framing, END_OF_MEDIUM, LENGTH_MASK};

use crate::traits::{SpaceStop, StorageUnit, TapeGeometry, TapeRead, TapeSpace, TapeUnit, UnitKind};

/// The longest block the 6382-001 writes: 28,672 bytes (56 x 512): the largest
/// block on a save tape written by one (HDR2 advertises 32,760).
pub const MAX_BLOCK: usize = 28_672;

/// Media present, byte 0 bit `0x01`.
pub const STATUS_MEDIA_PRESENT: u8 = 0x01;

/// An AWSTAPE chunk header: this chunk's length, the previous chunk's, two flag bytes
/// ([`solstice_formats::tape`]).
const AWS_HEADER: u64 = aws::HEADER as u64;

/// The most one AWSTAPE chunk carries: its length is a halfword.
pub const AWS_CHUNK: usize = aws::CHUNK;

/// AWSTAPE flags, the first flag byte: a chunk that opens a record, a tape mark, a chunk
/// that closes a record.
const AWS_NEW: u8 = aws::NEW;
const AWS_MARK: u8 = aws::MARK;
const AWS_END: u8 = aws::END;

/// `VOL1` in EBCDIC (cp037).
const VOL1: [u8; 4] = [0xE5, 0xD6, 0xD3, 0xF1];

/// One entry of the index: where on the file a record's first length word is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Entry {
    Block { offset: u64, len: u32 },
    Mark { offset: u64 },
}

impl Entry {
    fn offset(&self) -> u64 {
        match *self {
            Entry::Block { offset, .. } | Entry::Mark { offset } => offset,
        }
    }

    fn is_mark(&self) -> bool {
        matches!(self, Entry::Mark { .. })
    }
}

/// What a write puts at the position.
enum Put<'a> {
    Block(&'a [u8]),
    Mark,
    /// Erase: nothing, from here to the end.
    Nothing,
}

/// A 6382 tape drive.
#[derive(Debug)]
pub struct Tape6382 {
    path: Option<PathBuf>,
    media: Option<File>,
    index: Vec<Entry>,
    /// The file offset just past the last indexed record: where the closing
    /// marks (or an end-of-medium word) start.
    end: u64,
    /// The position, a record index into `index`.
    pos: usize,
    write_protected: bool,
    /// The `0x0200` record; only bit `0x01` of byte 0 is derived.
    status: [u8; 4],
    /// The VOL1 volume id, for traces — `SAVSYS` and friends.
    volume: Option<String>,
    /// The image's framing: a blank cartridge's is SIMH's.
    framing: Framing,
}

impl Default for Tape6382 {
    fn default() -> Self {
        Tape6382::empty()
    }
}

impl Tape6382 {
    /// A drive with no cartridge in it.
    pub fn empty() -> Tape6382 {
        Tape6382 {
            path: None,
            media: None,
            index: Vec::new(),
            end: 0,
            pos: 0,
            write_protected: false,
            status: [0; 4],
            volume: None,
            framing: Framing::Padded,
        }
    }

    /// A drive with a cartridge in it at boot.
    pub fn with_media(path: &Path) -> io::Result<Tape6382> {
        let mut d = Tape6382::empty();
        d.mount(Some(path))?;
        Ok(d)
    }

    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    /// Move to record `p` (0 = the beginning of tape, the record count = the end of data), as
    /// a drive's locate does.
    pub fn seek_record(&mut self, p: usize) -> io::Result<()> {
        if self.media.is_none() {
            return Err(Tape6382::no_media("locate"));
        }
        if p > self.index.len() {
            return Err(io::Error::new(ErrorKind::InvalidInput, format!("6382 tape locate to record {p}: the tape has {}", self.index.len())));
        }
        self.pos = p;
        Ok(())
    }

    /// How the mounted image frames odd-length records.
    pub fn framing(&self) -> Framing {
        self.framing
    }

    /// The file offset of record `p` (the end of data when `p` is past the last).
    fn offset_of(&self, p: usize) -> u64 {
        self.index.get(p).map_or(self.end, Entry::offset)
    }

    fn no_media(what: &str) -> io::Error {
        io::Error::new(ErrorKind::NotFound, format!("6382 tape {what}: no cartridge in the drive"))
    }

    fn file(&mut self, what: &str) -> io::Result<&mut File> {
        self.media.as_mut().ok_or_else(|| Tape6382::no_media(what))
    }

    /// The first `max` bytes of the data record `e`.
    fn read_entry(&mut self, e: Entry, max: usize) -> io::Result<TapeRead> {
        let Entry::Block { offset, len } = e else {
            return Ok(TapeRead::Mark);
        };
        let len = len as usize;
        let take = len.min(max);
        let framing = self.framing;
        let f = self.file("read")?;
        let mut data = vec![0u8; take];
        match framing {
            Framing::Aws => read_aws_record(f, offset, &mut data)?,
            Framing::Padded | Framing::Unpadded => {
                f.seek(SeekFrom::Start(offset + 4))?;
                f.read_exact(&mut data)?;
            }
        }
        Ok(TapeRead::Block {
            data,
            overlength: (len > max).then_some(len),
        })
    }

    /// Everything a write does: refuse it if the drive cannot, truncate at the
    /// position, append `put`, close the file with the marks it needs to end in
    /// a double mark, and only then move the index and the position.
    fn put(&mut self, put: Put<'_>, what: &str) -> io::Result<()> {
        if self.media.is_none() {
            return Err(Tape6382::no_media(what));
        }
        if self.write_protected {
            return Err(io::Error::new(
                ErrorKind::PermissionDenied,
                format!("6382 tape {what}: the cartridge is write-protected"),
            ));
        }
        let at = self.offset_of(self.pos);
        if let Put::Block(data) = put {
            if data.is_empty() || data.len() > LENGTH_MASK as usize {
                return Err(io::Error::new(
                    ErrorKind::InvalidInput,
                    format!("6382 tape write of a {}-byte block: outside 1..={LENGTH_MASK}", data.len()),
                ));
            }
        }
        // AWSTAPE's headers chain: each names the length of the chunk before it.
        let mut prev = match self.framing {
            Framing::Aws => self.aws_chunk_before(self.pos)?,
            Framing::Padded | Framing::Unpadded => 0,
        };
        let framing = self.framing;
        let mut buf = Vec::new();
        // A tape mark in the image's form; on AWSTAPE it names the chunk before it.
        fn mark(framing: Framing, buf: &mut Vec<u8>, prev: &mut u16) {
            match framing {
                Framing::Aws => {
                    buf.extend_from_slice(&aws_header(0, *prev, AWS_MARK));
                    *prev = 0;
                }
                Framing::Padded | Framing::Unpadded => buf.extend_from_slice(&0u32.to_le_bytes()),
            }
        }
        let entry = match put {
            Put::Block(data) => {
                let n = data.len() as u32;
                match framing {
                    Framing::Aws => {
                        let last = data.chunks(AWS_CHUNK).count() - 1;
                        for (i, chunk) in data.chunks(AWS_CHUNK).enumerate() {
                            let flags = if i == 0 { AWS_NEW } else { 0 } | if i == last { AWS_END } else { 0 };
                            buf.extend_from_slice(&aws_header(chunk.len() as u16, prev, flags));
                            buf.extend_from_slice(chunk);
                            prev = chunk.len() as u16;
                        }
                    }
                    Framing::Padded | Framing::Unpadded => {
                        buf.extend_from_slice(&n.to_le_bytes());
                        buf.extend_from_slice(data);
                        buf.resize(buf.len() + framing.pad(n) as usize, 0);
                        buf.extend_from_slice(&n.to_le_bytes());
                    }
                }
                Some(Entry::Block { offset: at, len: n })
            }
            Put::Mark => {
                mark(framing, &mut buf, &mut prev);
                Some(Entry::Mark { offset: at })
            }
            Put::Nothing => None,
        };
        let new_end = at + buf.len() as u64;
        // Marks already ending the tape (the kept records plus the new one).
        let kept = &self.index[..self.pos];
        let trailing = match entry {
            Some(Entry::Mark { .. }) => 1 + kept.iter().rev().take(1).filter(|e| e.is_mark()).count(),
            Some(Entry::Block { .. }) => 0,
            None => kept.iter().rev().take(2).take_while(|e| e.is_mark()).count(),
        };
        for _ in trailing..2 {
            mark(framing, &mut buf, &mut prev);
        }
        let f = self.file(what)?;
        f.set_len(at)?;
        f.seek(SeekFrom::Start(at))?;
        f.write_all(&buf)?;
        f.flush()?;

        self.index.truncate(self.pos);
        if let Some(e) = entry {
            self.index.push(e);
            self.pos += 1;
        }
        self.end = new_end;
        if at == 0 {
            self.volume = self.read_volume()?;
        }
        Ok(())
    }

    /// On an AWSTAPE image, the length of the chunk just before record `p`: 0 at the beginning
    /// of tape and after a tape mark, else the last chunk of the record before.
    fn aws_chunk_before(&mut self, p: usize) -> io::Result<u16> {
        let Some(&Entry::Block { offset, .. }) = p.checked_sub(1).and_then(|i| self.index.get(i)) else {
            return Ok(0);
        };
        let f = self.file("write")?;
        let mut at = offset;
        loop {
            let (n, flags) = read_aws_header(f, at)?;
            if flags & AWS_END != 0 {
                return Ok(n);
            }
            at += AWS_HEADER + u64::from(n);
        }
    }

    /// The VOL1 volume id at record 0, if record 0 is a VOL1 label.
    fn read_volume(&mut self) -> io::Result<Option<String>> {
        let Some(&Entry::Block { offset, len: 80 }) = self.index.first() else {
            return Ok(None);
        };
        let framing = self.framing;
        let f = self.file("volume")?;
        let mut label = [0u8; 10];
        match framing {
            Framing::Aws => read_aws_record(f, offset, &mut label)?,
            Framing::Padded | Framing::Unpadded => {
                f.seek(SeekFrom::Start(offset + 4))?;
                f.read_exact(&mut label)?;
            }
        }
        if label[..4] != VOL1 {
            return Ok(None);
        }
        let id: String = label[4..10].iter().map(|b| cp037(*b)).collect();
        Ok(Some(id.trim_end().to_string()))
    }
}

/// The VOL1 volume id of an image without indexing it: the first record, when it
/// is an 80-byte VOL1 label.  `Ok(None)` for an empty, unlabeled or too-short
/// image; an error only when the file cannot be read.
pub fn volume_id_of(path: &Path) -> io::Result<Option<String>> {
    let mut f = File::open(path)?;
    let header = if is_aws(path) { AWS_HEADER as usize } else { 4 };
    let mut head = [0u8; 6 + 10];
    match f.read_exact(&mut head[..header + 10]) {
        Ok(()) => {}
        Err(e) if e.kind() == ErrorKind::UnexpectedEof => return Ok(None),
        Err(e) => return Err(e),
    }
    let labeled = if is_aws(path) {
        u16::from_le_bytes([head[0], head[1]]) == 80 && head[4] & (AWS_NEW | AWS_MARK) == AWS_NEW
    } else {
        u32::from_le_bytes([head[0], head[1], head[2], head[3]]) & LENGTH_MASK == 80
    };
    if !labeled || head[header..header + 4] != VOL1 {
        return Ok(None);
    }
    let id: String = head[header + 4..header + 10].iter().map(|b| cp037(*b)).collect();
    Ok(Some(id.trim_end().to_string()))
}

/// The cp037 characters a volume id is made of: A-Z, 0-9 and blank.  Anything
/// else reads as `?`.
fn cp037(b: u8) -> char {
    match b {
        0x40 => ' ',
        0xC1..=0xC9 => (b'A' + (b - 0xC1)) as char,
        0xD1..=0xD9 => (b'J' + (b - 0xD1)) as char,
        0xE2..=0xE9 => (b'S' + (b - 0xE2)) as char,
        0xF0..=0xF9 => (b'0' + (b - 0xF0)) as char,
        _ => '?',
    }
}

/// An AWSTAPE chunk header: this chunk's length, the one before it, the flags.
fn aws_header(len: u16, prev: u16, flags: u8) -> [u8; aws::HEADER] {
    aws::Header::encode(len, prev, flags)
}

/// The chunk header at `at`: the chunk's length and its first flag byte.
fn read_aws_header(f: &mut File, at: u64) -> io::Result<(u16, u8)> {
    let mut h = [0u8; AWS_HEADER as usize];
    f.seek(SeekFrom::Start(at))?;
    f.read_exact(&mut h)?;
    Ok((u16::from_le_bytes([h[0], h[1]]), h[4]))
}

/// The first `buf.len()` bytes of the AWSTAPE record whose first chunk header is at `at`,
/// gathered across its chunks.
fn read_aws_record(f: &mut File, mut at: u64, buf: &mut [u8]) -> io::Result<()> {
    let mut got = 0;
    while got < buf.len() {
        let (n, _) = read_aws_header(f, at)?;
        let take = usize::from(n).min(buf.len() - got);
        f.read_exact(&mut buf[got..got + take])?;
        got += take;
        at += AWS_HEADER + u64::from(n);
    }
    Ok(())
}

/// The cartridge file after the read-write open `rw`: that file, or, when the
/// host refused it for any reason, the file opened to read only and the
/// cartridge write-protected.  A host refuses a read-write open in more ways
/// than `EACCES`: `EROFS` on a read-only mount and `EOPNOTSUPP` on a GVFS or
/// SMB share, neither of them `ErrorKind::PermissionDenied`.  When the
/// file will not open even to read, the read-write error is the one reported.
fn open_cartridge(rw: io::Result<File>, path: &Path) -> io::Result<(File, bool)> {
    match rw {
        Ok(f) => Ok((f, false)),
        Err(e) => File::open(path).map(|f| (f, true)).map_err(|_| e),
    }
}

/// Walk the whole image ([`aws::Walker`]): the index, the offset just past the last record and
/// the framing.  An empty file is a blank cartridge.
fn index(path: &Path) -> io::Result<(Vec<Entry>, u64, Framing)> {
    let mut walk = aws::Walker::open(path)?;
    let index = walk
        .by_ref()
        .map(|r| {
            r.map(|r| match r {
                aws::Record::Mark(offset) => Entry::Mark { offset },
                aws::Record::Data(b) => Entry::Block { offset: b.at, len: b.len() as u32 },
            })
        })
        .collect::<io::Result<_>>()?;
    Ok((index, walk.end(), walk.framing()))
}

impl StorageUnit for Tape6382 {
    fn kind(&self) -> UnitKind {
        UnitKind::Tape
    }

    fn status(&self) -> [u8; 4] {
        self.status
    }

    fn describe(&self) -> String {
        match &self.path {
            Some(p) => format!(
                "6382 tape unit, {} ({}, volume {}), {} records, at record {}{}",
                p.display(),
                self.framing.name(),
                self.volume.as_deref().unwrap_or("?"),
                self.index.len(),
                self.pos,
                if self.write_protected { ", write-protected" } else { "" }
            ),
            None => "6382 tape unit, no cartridge".to_string(),
        }
    }

    /// The cartridge by path, where on it the head stands, its index (a cartridge whose index
    /// differs from the saved one has changed since, and is refused by name) and the status.
    fn save_state(&self, w: &mut solstice_formats::state::Writer) -> Result<(), solstice_formats::state::StateError> {
        w.put(&self.path);
        w.put(&self.index);
        w.u64(self.end);
        w.put(&self.pos);
        w.bool(self.write_protected);
        w.put(&self.status);
        w.put(&self.volume);
        Ok(())
    }

    fn load_state(&mut self, r: &mut solstice_formats::state::Reader) -> Result<(), solstice_formats::state::StateError> {
        let path: Option<std::path::PathBuf> = r.get()?;
        if path != self.path || (path.is_some() && self.media.is_none()) {
            self.mount(path.as_deref())
                .map_err(|e| r.error(&format!("the cartridge {:?} the state names cannot be opened: {e}", path)))?;
        }
        let index: Vec<Entry> = r.get()?;
        let end = r.u64()?;
        if index != self.index || end != self.end {
            return Err(r.error(&format!(
                "the cartridge {:?} has changed since the state was saved ({} records ending at {}, then {} ending at {end})",
                path,
                self.index.len(),
                self.end,
                index.len()
            )));
        }
        self.pos = r.get()?;
        self.write_protected = r.bool()?;
        self.status = r.get()?;
        self.volume = r.get()?;
        Ok(())
    }
}

impl TapeUnit for Tape6382 {
    fn geometry(&self) -> TapeGeometry {
        TapeGeometry {
            max_block: MAX_BLOCK,
            media_present: self.media_present(),
            write_protected: self.write_protected(),
        }
    }

    /// Opened read-write when the file is writable; read-only, and the
    /// cartridge write-protected, when it is not.  A refused mount leaves the
    /// drive empty.
    fn mount(&mut self, path: Option<&Path>) -> io::Result<()> {
        // The old cartridge is out the moment the operator asks.
        self.media = None;
        self.path = None;
        self.volume = None;
        self.index.clear();
        self.end = 0;
        self.pos = 0;
        self.write_protected = false;
        self.framing = Framing::Padded;
        self.status[0] &= !STATUS_MEDIA_PRESENT;
        let Some(path) = path else {
            return Ok(()); // unload
        };
        let (f, protected) = open_cartridge(OpenOptions::new().read(true).write(true).open(path), path)?;
        let (index, end, framing) = index(path)?;
        self.media = Some(f);
        self.framing = framing;
        self.index = index;
        self.end = end;
        self.volume = match self.read_volume() {
            Ok(v) => v,
            Err(e) => {
                self.media = None;
                self.index.clear();
                self.end = 0;
                return Err(e);
            }
        };
        self.write_protected = protected;
        self.path = Some(path.to_path_buf());
        self.status[0] |= STATUS_MEDIA_PRESENT;
        Ok(())
    }

    fn read_forward(&mut self, max: usize) -> io::Result<TapeRead> {
        if self.media.is_none() {
            return Ok(TapeRead::NoMedia);
        }
        let Some(&e) = self.index.get(self.pos) else {
            return Ok(TapeRead::EndOfData);
        };
        let r = self.read_entry(e, max)?;
        self.pos += 1;
        Ok(r)
    }

    /// The record is returned in forward byte order and, when longer than
    /// `max`, cut to its first `max` bytes, as a forward read does.
    fn read_backward(&mut self, max: usize) -> io::Result<TapeRead> {
        if self.media.is_none() {
            return Ok(TapeRead::NoMedia);
        }
        if self.pos == 0 {
            return Ok(TapeRead::BeginningOfTape);
        }
        let e = self.index[self.pos - 1];
        let r = self.read_entry(e, max)?;
        self.pos -= 1;
        Ok(r)
    }

    fn space(&mut self, count: i64, files: bool) -> io::Result<TapeSpace> {
        if self.media.is_none() {
            return Err(Tape6382::no_media("space"));
        }
        let want = count.unsigned_abs();
        let forward = count > 0;
        let mut spaced = 0u64;
        while spaced < want {
            let e = if forward {
                let Some(&e) = self.index.get(self.pos) else {
                    return Ok(TapeSpace { spaced, stop: SpaceStop::EndOfData });
                };
                self.pos += 1;
                e
            } else {
                if self.pos == 0 {
                    return Ok(TapeSpace { spaced, stop: SpaceStop::BeginningOfTape });
                }
                self.pos -= 1;
                self.index[self.pos]
            };
            match (files, e.is_mark()) {
                (false, true) => return Ok(TapeSpace { spaced, stop: SpaceStop::MarkHit }),
                (false, false) | (true, true) => spaced += 1,
                (true, false) => {}
            }
        }
        Ok(TapeSpace { spaced, stop: SpaceStop::Done })
    }

    fn space_to_end_of_data(&mut self) -> io::Result<()> {
        if self.media.is_none() {
            return Err(Tape6382::no_media("space to end of data"));
        }
        self.pos = self.index.len();
        Ok(())
    }

    fn rewind(&mut self) -> io::Result<()> {
        if self.media.is_none() {
            return Err(Tape6382::no_media("rewind"));
        }
        self.pos = 0;
        Ok(())
    }

    /// Unloading an empty drive is not an error: it is already empty.
    fn unload(&mut self) -> io::Result<()> {
        self.mount(None)
    }

    fn write_block(&mut self, data: &[u8]) -> io::Result<()> {
        self.put(Put::Block(data), "write")
    }

    fn write_mark(&mut self) -> io::Result<()> {
        self.put(Put::Mark, "write tape mark")
    }

    fn erase(&mut self) -> io::Result<()> {
        self.put(Put::Nothing, "erase")
    }

    fn position(&self) -> u64 {
        self.pos as u64
    }

    fn records(&self) -> u64 {
        self.index.len() as u64
    }

    fn at_bot(&self) -> bool {
        self.media_present() && self.pos == 0
    }

    fn at_eod(&self) -> bool {
        self.media_present() && self.pos == self.index.len()
    }

    fn write_protected(&self) -> bool {
        self.write_protected
    }

    fn media_present(&self) -> bool {
        self.status[0] & STATUS_MEDIA_PRESENT != 0
    }

    fn volume(&self) -> Option<&str> {
        self.volume.as_deref()
    }
}

// ------------------------------------------------------------------- tests


// -- the state file (`solstice_formats::state`)
impl solstice_formats::state::State for Entry {
    fn put(&self, w: &mut solstice_formats::state::Writer) {
        match *self {
            Entry::Block { offset, len } => {
                w.u8(0);
                w.u64(offset);
                w.u32(len);
            }
            Entry::Mark { offset } => {
                w.u8(1);
                w.u64(offset);
            }
        }
    }
    fn get(r: &mut solstice_formats::state::Reader) -> Result<Self, solstice_formats::state::StateError> {
        Ok(match r.u8()? {
            0 => Entry::Block { offset: r.u64()?, len: r.u32()? },
            1 => Entry::Mark { offset: r.u64()? },
            _ => return Err(r.error("not a tape entry")),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    static SEQ: AtomicU64 = AtomicU64::new(0);

    fn temp_path(tag: &str) -> PathBuf {
        temp_path_named(tag, "tap")
    }

    fn temp_path_named(tag: &str, ext: &str) -> PathBuf {
        let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
        let n = SEQ.fetch_add(1, Ordering::Relaxed);
        std::env::temp_dir().join(format!("solstice-{tag}-{}-{nanos}-{n}.{ext}", std::process::id()))
    }

    /// One framed record, the way SIMH (and every reader of the format) frames it.
    fn rec(data: &[u8]) -> Vec<u8> {
        let n = (data.len() as u32).to_le_bytes();
        let mut v = n.to_vec();
        v.extend_from_slice(data);
        if data.len() % 2 == 1 {
            v.push(0);
        }
        v.extend_from_slice(&n);
        v
    }

    const TM: [u8; 4] = [0; 4];

    /// An 80-byte label: the EBCDIC tag, then `text` in EBCDIC for the
    /// characters [`cp037`] knows, blank-padded.
    fn label(text: &str) -> Vec<u8> {
        let mut v = vec![0x40u8; 80];
        for (i, c) in text.bytes().enumerate() {
            v[i] = match c {
                b'A'..=b'I' => 0xC1 + (c - b'A'),
                b'J'..=b'R' => 0xD1 + (c - b'J'),
                b'S'..=b'Z' => 0xE2 + (c - b'S'),
                b'0'..=b'9' => 0xF0 + (c - b'0'),
                _ => 0x40,
            };
        }
        v
    }

    /// Three data blocks: a full one, a short one and an odd one (the pad byte).
    fn block(i: usize) -> Vec<u8> {
        let len = [MAX_BLOCK, 512, 1001][i];
        (0..len).map(|b| (b as u8) ^ (0x10 * (i as u8 + 1))).collect()
    }

    /// VOL1 HDR1 HDR2 TM b0 b1 b2 TM EOF1 EOF2 TM TM — one labeled file, twelve records.
    #[test]
    fn the_volume_id_of_a_path_reads_only_the_first_record() {
        let dir = std::env::temp_dir();
        let labeled = dir.join(format!("solstice-volid-{}-a.tap", std::process::id()));
        std::fs::write(&labeled, volume_bytes()).unwrap();
        assert_eq!(volume_id_of(&labeled).unwrap().as_deref(), Some("TEST01"));
        let unlabeled = dir.join(format!("solstice-volid-{}-b.tap", std::process::id()));
        std::fs::write(&unlabeled, [9u8, 0, 0, 0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 0, 9, 0, 0, 0]).unwrap();
        assert_eq!(volume_id_of(&unlabeled).unwrap(), None);
        let empty = dir.join(format!("solstice-volid-{}-c.tap", std::process::id()));
        std::fs::write(&empty, b"").unwrap();
        assert_eq!(volume_id_of(&empty).unwrap(), None);
        assert!(volume_id_of(&dir.join("solstice-volid-none.tap")).is_err());
        for p in [labeled, unlabeled, empty] {
            let _ = std::fs::remove_file(p);
        }
    }

    fn volume_bytes() -> Vec<u8> {
        let mut v = Vec::new();
        v.extend(rec(&label("VOL1TEST01")));
        v.extend(rec(&label("HDR1QFILE")));
        v.extend(rec(&label("HDR2U")));
        v.extend(TM);
        for i in 0..3 {
            v.extend(rec(&block(i)));
        }
        v.extend(TM);
        v.extend(rec(&label("EOF1QFILE")));
        v.extend(rec(&label("EOF2U")));
        v.extend(TM);
        v.extend(TM);
        v
    }

    fn fake_tap(tag: &str, bytes: &[u8]) -> PathBuf {
        let path = temp_path(tag);
        fs::write(&path, bytes).unwrap();
        path
    }

    fn block_of(r: TapeRead) -> Vec<u8> {
        match r {
            TapeRead::Block { data, overlength: None } => data,
            other => panic!("expected a whole block, got {other:?}"),
        }
    }

    #[test]
    fn an_empty_drive_reports_no_cartridge_and_refuses_everything_but_unload() {
        let mut d = Tape6382::empty();
        assert_eq!(d.kind(), UnitKind::Tape);
        assert_eq!(d.status(), [0, 0, 0, 0]);
        let g = d.geometry();
        assert_eq!(g, TapeGeometry { max_block: 28_672, media_present: false, write_protected: false });
        assert_eq!(d.read_forward(100).unwrap(), TapeRead::NoMedia);
        assert_eq!(d.read_backward(100).unwrap(), TapeRead::NoMedia);
        assert_eq!(d.space(1, false).unwrap_err().kind(), ErrorKind::NotFound);
        assert_eq!(d.rewind().unwrap_err().kind(), ErrorKind::NotFound);
        assert_eq!(d.space_to_end_of_data().unwrap_err().kind(), ErrorKind::NotFound);
        assert_eq!(d.write_block(b"x").unwrap_err().kind(), ErrorKind::NotFound);
        assert_eq!(d.write_mark().unwrap_err().kind(), ErrorKind::NotFound);
        assert_eq!(d.erase().unwrap_err().kind(), ErrorKind::NotFound);
        assert!(!d.at_bot() && !d.at_eod());
        assert_eq!(d.volume(), None);
        d.unload().unwrap();
        assert!(d.describe().contains("no cartridge"));
    }

    #[test]
    fn mounting_indexes_every_record_and_mark_and_sits_at_the_beginning_of_tape() {
        let path = fake_tap("index", &volume_bytes());
        let d = Tape6382::with_media(&path).unwrap();
        assert_eq!(d.records(), 12);
        assert_eq!(d.position(), 0);
        assert!(d.at_bot() && !d.at_eod());
        assert_eq!(d.status(), [0x01, 0, 0, 0]);
        assert!(d.media_present() && !d.write_protected());
        assert_eq!(d.volume(), Some("TEST01"));
        // the odd block carries its pad byte, and the index lands on the next record
        let marks: Vec<usize> = d.index.iter().enumerate().filter(|(_, e)| e.is_mark()).map(|(i, _)| i).collect();
        assert_eq!(marks, vec![3, 7, 10, 11]);
        assert_eq!(d.index[7].offset() - d.index[6].offset(), 4 + 1001 + 1 + 4);
        assert_eq!(d.end, fs::metadata(&path).unwrap().len());
        let s = d.describe();
        assert!(s.contains("TEST01") && s.contains("12 records") && s.contains("at record 0"), "{s}");
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn reading_forward_returns_every_record_and_mark_then_end_of_data_without_moving() {
        let path = fake_tap("forward", &volume_bytes());
        let mut d = Tape6382::with_media(&path).unwrap();
        assert_eq!(block_of(d.read_forward(MAX_BLOCK).unwrap()), label("VOL1TEST01"));
        assert_eq!(block_of(d.read_forward(MAX_BLOCK).unwrap()), label("HDR1QFILE"));
        assert_eq!(block_of(d.read_forward(MAX_BLOCK).unwrap()), label("HDR2U"));
        assert_eq!(d.read_forward(MAX_BLOCK).unwrap(), TapeRead::Mark);
        for i in 0..3 {
            assert_eq!(block_of(d.read_forward(MAX_BLOCK).unwrap()), block(i), "block {i}");
        }
        assert_eq!(d.read_forward(MAX_BLOCK).unwrap(), TapeRead::Mark);
        assert_eq!(block_of(d.read_forward(MAX_BLOCK).unwrap()), label("EOF1QFILE"));
        assert_eq!(block_of(d.read_forward(MAX_BLOCK).unwrap()), label("EOF2U"));
        assert_eq!(d.read_forward(MAX_BLOCK).unwrap(), TapeRead::Mark);
        assert_eq!(d.read_forward(MAX_BLOCK).unwrap(), TapeRead::Mark);
        assert!(d.at_eod());
        assert_eq!(d.read_forward(MAX_BLOCK).unwrap(), TapeRead::EndOfData);
        assert_eq!(d.read_forward(MAX_BLOCK).unwrap(), TapeRead::EndOfData);
        assert_eq!(d.position(), 12, "end of data does not move");
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn reading_backward_returns_the_records_in_reverse_down_to_the_beginning_of_tape() {
        let path = fake_tap("backward", &volume_bytes());
        let mut d = Tape6382::with_media(&path).unwrap();
        d.space(6, false).unwrap(); // VOL1 HDR1 HDR2, then the mark stops it
        assert_eq!(d.position(), 4);
        d.space(3, false).unwrap(); // the three data blocks
        assert_eq!(d.position(), 7);
        for i in (0..3).rev() {
            assert_eq!(block_of(d.read_backward(MAX_BLOCK).unwrap()), block(i), "block {i}");
        }
        assert_eq!(d.read_backward(MAX_BLOCK).unwrap(), TapeRead::Mark);
        assert_eq!(block_of(d.read_backward(80).unwrap()), label("HDR2U"));
        assert_eq!(block_of(d.read_backward(80).unwrap()), label("HDR1QFILE"));
        assert_eq!(block_of(d.read_backward(80).unwrap()), label("VOL1TEST01"));
        assert!(d.at_bot());
        assert_eq!(d.read_backward(80).unwrap(), TapeRead::BeginningOfTape);
        assert_eq!(d.position(), 0);
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn a_record_longer_than_the_request_returns_its_head_and_its_true_length() {
        let path = fake_tap("overlength", &volume_bytes());
        let mut d = Tape6382::with_media(&path).unwrap();
        d.space(1, true).unwrap(); // past the first mark: block 0 is next
        match d.read_forward(4096).unwrap() {
            TapeRead::Block { data, overlength } => {
                assert_eq!(overlength, Some(MAX_BLOCK));
                assert_eq!(data, block(0)[..4096]);
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(d.position(), 5, "the whole record is passed, not just the part returned");
        // a shorter record is returned as is: wrong length is the controller's call
        assert_eq!(block_of(d.read_forward(4096).unwrap()).len(), 512);
        match d.read_backward(100).unwrap() {
            TapeRead::Block { data, overlength } => {
                assert_eq!(overlength, Some(512));
                assert_eq!(data, block(1)[..100]);
            }
            other => panic!("{other:?}"),
        }
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn spacing_blocks_stops_past_a_mark_in_either_direction_and_does_not_count_it() {
        let path = fake_tap("space-blocks", &volume_bytes());
        let mut d = Tape6382::with_media(&path).unwrap();
        assert_eq!(d.space(10, false).unwrap(), TapeSpace { spaced: 3, stop: SpaceStop::MarkHit });
        assert_eq!(d.position(), 4, "after the mark going forward");
        assert_eq!(d.space(2, false).unwrap(), TapeSpace { spaced: 2, stop: SpaceStop::Done });
        assert_eq!(d.space(-5, false).unwrap(), TapeSpace { spaced: 2, stop: SpaceStop::MarkHit });
        assert_eq!(d.position(), 3, "before the mark going backward");
        assert_eq!(d.space(-5, false).unwrap(), TapeSpace { spaced: 3, stop: SpaceStop::BeginningOfTape });
        assert!(d.at_bot());
        assert_eq!(d.space(0, false).unwrap(), TapeSpace { spaced: 0, stop: SpaceStop::Done });
        d.space_to_end_of_data().unwrap();
        assert!(d.at_eod());
        assert_eq!(d.space(1, false).unwrap(), TapeSpace { spaced: 0, stop: SpaceStop::EndOfData });
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn spacing_files_counts_marks_and_stops_at_either_end() {
        let path = fake_tap("space-files", &volume_bytes());
        let mut d = Tape6382::with_media(&path).unwrap();
        assert_eq!(d.space(2, true).unwrap(), TapeSpace { spaced: 2, stop: SpaceStop::Done });
        assert_eq!(d.position(), 8, "past the mark after the data");
        assert_eq!(block_of(d.read_forward(80).unwrap()), label("EOF1QFILE"));
        assert_eq!(d.space(-1, true).unwrap(), TapeSpace { spaced: 1, stop: SpaceStop::Done });
        assert_eq!(d.position(), 7, "on the beginning-of-tape side of the mark");
        assert_eq!(d.space(9, true).unwrap(), TapeSpace { spaced: 3, stop: SpaceStop::EndOfData });
        assert!(d.at_eod());
        assert_eq!(d.space(-9, true).unwrap(), TapeSpace { spaced: 4, stop: SpaceStop::BeginningOfTape });
        assert!(d.at_bot());
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn rewind_goes_back_to_the_beginning_and_unload_ejects_leaving_the_file_intact() {
        let bytes = volume_bytes();
        let path = fake_tap("rewind", &bytes);
        let mut d = Tape6382::with_media(&path).unwrap();
        d.space_to_end_of_data().unwrap();
        assert_eq!(d.position(), 12);
        d.rewind().unwrap();
        assert!(d.at_bot());
        assert_eq!(block_of(d.read_forward(80).unwrap()), label("VOL1TEST01"));
        d.unload().unwrap();
        assert!(!d.media_present());
        assert_eq!(d.status()[0] & 0x01, 0);
        assert_eq!(d.records(), 0);
        assert!(d.path().is_none() && d.volume().is_none());
        assert_eq!(d.read_forward(80).unwrap(), TapeRead::NoMedia);
        assert_eq!(fs::read(&path).unwrap(), bytes, "unloading writes nothing");
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn a_trailer_that_does_not_match_its_header_is_refused_naming_the_offset() {
        let mut bytes = volume_bytes();
        let hdr1_at = rec(&label("VOL1")).len();
        let trailer = hdr1_at + 4 + 80;
        bytes[trailer] = 81;
        let path = fake_tap("mismatch", &bytes);
        let mut d = Tape6382::empty();
        let e = d.mount(Some(&path)).unwrap_err();
        assert_eq!(e.kind(), ErrorKind::InvalidData);
        assert!(e.to_string().contains(&format!("offset {hdr1_at}")), "{e}");
        assert!(!d.media_present(), "a refused mount leaves the drive empty");
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn a_file_that_is_not_a_tap_image_is_refused() {
        let mut d = Tape6382::empty();
        // an ISO's first bytes are zeros, but an ISO is not the only thing in the world:
        let huge = fake_tap("huge", b"\x00\x00\x00\x40 and some text");
        let e = d.mount(Some(&huge)).unwrap_err();
        assert_eq!(e.kind(), ErrorKind::InvalidData);
        assert!(e.to_string().contains("not a SIMH .tap"), "{e}");
        let short = fake_tap("short", &[0x00, 0x02, 0, 0, 1, 2, 3]);
        let e = d.mount(Some(&short)).unwrap_err();
        assert_eq!(e.kind(), ErrorKind::InvalidData);
        assert!(e.to_string().contains("runs past the end"), "{e}");
        let stray = fake_tap("stray", &[0, 0, 0, 0, 0, 0]);
        assert_eq!(d.mount(Some(&stray)).unwrap_err().kind(), ErrorKind::InvalidData);
        assert!(!d.media_present());
        assert_eq!(d.mount(Some(&temp_path("absent"))).unwrap_err().kind(), ErrorKind::NotFound);
        for p in [huge, short, stray] {
            let _ = fs::remove_file(&p);
        }
    }

    #[test]
    fn simh_error_flags_are_masked_and_an_end_of_medium_word_ends_the_index() {
        let mut bytes = rec(&label("VOL1FLAGS"));
        let mut flagged = rec(&[7u8; 33]);
        flagged[3] = 0x80; // the error flag on the header ...
        let n = flagged.len();
        flagged[n - 1] = 0x80; // ... and on the trailer
        bytes.extend(flagged);
        bytes.extend(TM);
        bytes.extend(0xFFFF_FFFFu32.to_le_bytes());
        bytes.extend(b"whatever follows the end of medium");
        let path = fake_tap("eom", &bytes);
        let mut d = Tape6382::with_media(&path).unwrap();
        assert_eq!(d.records(), 3);
        assert_eq!(d.volume(), Some("FLAGS"));
        assert_eq!(block_of(d.read_forward(80).unwrap()).len(), 80);
        assert_eq!(block_of(d.read_forward(80).unwrap()), vec![7u8; 33]);
        assert_eq!(d.read_forward(80).unwrap(), TapeRead::Mark);
        assert_eq!(d.read_forward(80).unwrap(), TapeRead::EndOfData);
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn a_write_mid_tape_drops_the_tail_and_the_file_ends_in_a_double_mark() {
        let path = fake_tap("write", &volume_bytes());
        let mut d = Tape6382::with_media(&path).unwrap();
        d.space(1, true).unwrap();
        d.space(1, false).unwrap(); // after block 0
        assert_eq!(d.position(), 5);
        let odd = vec![0xAB; 777];
        d.write_block(&odd).unwrap();
        assert_eq!(d.position(), 6);
        assert_eq!(d.records(), 6, "everything after the write is gone");
        assert!(d.at_eod());
        assert_eq!(d.read_forward(MAX_BLOCK).unwrap(), TapeRead::EndOfData);

        // the file: the kept records, the new one (padded), and the closing double mark
        let kept = d.index[5].offset() as usize;
        let mut want = volume_bytes()[..kept].to_vec();
        want.extend(rec(&odd));
        want.extend(TM);
        want.extend(TM);
        assert_eq!(fs::read(&path).unwrap(), want);

        // a mark next: one closing mark is enough now
        d.write_mark().unwrap();
        want.truncate(want.len() - 8);
        want.extend(TM);
        want.extend(TM);
        assert_eq!(fs::read(&path).unwrap(), want, "the file still ends in exactly two marks");
        // and a second mark closes the volume: no closing marks are added at all
        d.write_mark().unwrap();
        assert_eq!(fs::read(&path).unwrap(), want);
        assert_eq!(d.records(), 8);

        // re-mounting finds what was written, and nothing else
        d.mount(Some(&path)).unwrap();
        assert_eq!(d.records(), 8);
        d.space(1, true).unwrap();
        assert_eq!(block_of(d.read_forward(MAX_BLOCK).unwrap()), block(0));
        assert_eq!(block_of(d.read_forward(MAX_BLOCK).unwrap()), odd);
        assert_eq!(d.read_forward(80).unwrap(), TapeRead::Mark);
        assert_eq!(d.read_forward(80).unwrap(), TapeRead::Mark);
        assert_eq!(d.read_forward(80).unwrap(), TapeRead::EndOfData);
        assert_eq!(d.volume(), Some("TEST01"), "record 0 was not rewritten");
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn a_blank_cartridge_takes_a_volume_written_from_the_beginning() {
        let path = fake_tap("blank", &[]);
        let mut d = Tape6382::with_media(&path).unwrap();
        assert_eq!(d.records(), 0);
        assert!(d.at_bot() && d.at_eod());
        assert_eq!(d.volume(), None);
        assert_eq!(d.read_forward(80).unwrap(), TapeRead::EndOfData);
        assert_eq!(d.read_backward(80).unwrap(), TapeRead::BeginningOfTape);
        d.write_block(&label("VOL1NEWVOL")).unwrap();
        assert_eq!(d.volume(), Some("NEWVOL"), "the label just written is the volume");
        assert_eq!(d.write_block(&[]).unwrap_err().kind(), ErrorKind::InvalidInput);
        d.write_mark().unwrap();
        d.write_mark().unwrap();
        let mut want = rec(&label("VOL1NEWVOL"));
        want.extend(TM);
        want.extend(TM);
        assert_eq!(fs::read(&path).unwrap(), want);

        // erase from the beginning: nothing on the tape but the closing double mark
        d.rewind().unwrap();
        d.erase().unwrap();
        assert_eq!(d.records(), 0);
        assert_eq!(d.volume(), None);
        assert_eq!(fs::read(&path).unwrap(), [TM, TM].concat());
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn a_read_only_file_is_a_write_protected_cartridge_that_still_reads() {
        let bytes = volume_bytes();
        let path = fake_tap("protected", &bytes);
        let writable = fs::metadata(&path).unwrap().permissions();
        let mut perms = writable.clone();
        perms.set_readonly(true);
        fs::set_permissions(&path, perms).unwrap();
        if OpenOptions::new().write(true).open(&path).is_ok() {
            // root writes through a read-only mode: nothing to test here
            let _ = fs::set_permissions(&path, writable);
            let _ = fs::remove_file(&path);
            return;
        }
        let mut d = Tape6382::with_media(&path).unwrap();
        assert!(d.write_protected() && d.geometry().write_protected);
        assert!(d.describe().contains("write-protected"));
        assert_eq!(block_of(d.read_forward(80).unwrap()), label("VOL1TEST01"));
        assert_eq!(d.write_block(b"no").unwrap_err().kind(), ErrorKind::PermissionDenied);
        assert_eq!(d.write_mark().unwrap_err().kind(), ErrorKind::PermissionDenied);
        assert_eq!(d.erase().unwrap_err().kind(), ErrorKind::PermissionDenied);
        assert_eq!(d.position(), 1, "a refused write does not move the tape");
        assert_eq!(d.records(), 12);
        assert_eq!(fs::read(&path).unwrap(), bytes);
        fs::set_permissions(&path, writable).unwrap();
        let _ = fs::remove_file(&path);
    }

    /// What a capture left after the tape's end of volume is not the tape's: the image mounts
    /// and reads to its marks, where a write would carry on.
    #[test]
    fn filler_after_the_end_of_volume_is_not_the_tapes() {
        let mut bytes = rec(&label("VOL1FILLER"));
        bytes.extend(rec(&[7u8; 311]));
        bytes.extend([TM, TM].concat());
        let tape_end = bytes.len() as u64;
        bytes.extend([0xFF, 0xFF, 0, 0].repeat(61));
        let path = fake_tap("filler", &bytes);
        let mut d = Tape6382::with_media(&path).unwrap();
        assert_eq!((d.records(), d.volume(), d.end), (4, Some("FILLER"), tape_end));
        assert_eq!(block_of(d.read_forward(80).unwrap()).len(), 80);
        assert_eq!(block_of(d.read_forward(MAX_BLOCK).unwrap()), vec![7u8; 311]);
        assert_eq!(d.read_forward(80).unwrap(), TapeRead::Mark);
        assert_eq!(d.read_forward(80).unwrap(), TapeRead::Mark);
        assert_eq!(d.read_forward(80).unwrap(), TapeRead::EndOfData);
        let _ = fs::remove_file(&path);
    }

    /// A host that refuses the read-write open with something other than
    /// EACCES (GVFS/SMB gives EOPNOTSUPP, a read-only mount EROFS) still
    /// mounts the cartridge, write-protected; a file that will not open
    /// at all reports the read-write error.
    #[test]
    fn any_refused_read_write_open_falls_back_to_a_protected_read() {
        let bytes = volume_bytes();
        let path = fake_tap("eopnotsupp", &bytes);
        for errno in [95, 30, 13] {
            let (f, protected) = open_cartridge(Err(io::Error::from_raw_os_error(errno)), &path).unwrap();
            assert!(protected, "errno {errno}");
            assert_eq!(f.metadata().unwrap().len(), bytes.len() as u64);
        }
        let (_, protected) = open_cartridge(OpenOptions::new().read(true).write(true).open(&path), &path).unwrap();
        assert!(!protected);
        let absent = temp_path("absent-rw");
        let e = open_cartridge(Err(io::Error::from_raw_os_error(95)), &absent).unwrap_err();
        assert_eq!(e.raw_os_error(), Some(95), "the read-write error is the one reported");
        let _ = fs::remove_file(&path);
    }

    /// An image without SIMH's pad byte reads record by record, and a write on it keeps that
    /// framing.
    #[test]
    fn an_unpadded_image_reads_and_writes_without_the_pad_byte() {
        let unpadded = |data: &[u8]| {
            let n = (data.len() as u32).to_le_bytes();
            let mut v = n.to_vec();
            v.extend_from_slice(data);
            v.extend_from_slice(&n);
            v
        };
        let odd: Vec<u8> = (0..643u32).map(|b| b as u8).collect();
        let mut bytes = unpadded(&label("VOL1UNPAD1"));
        bytes.extend_from_slice(&unpadded(&odd));
        bytes.extend_from_slice(&unpadded(&[7; 311]));
        bytes.extend_from_slice(&TM);
        let path = fake_tap("unpadded", &bytes);
        let mut d = Tape6382::with_media(&path).unwrap();
        assert_eq!(d.framing(), Framing::Unpadded);
        assert_eq!((d.records(), d.volume()), (4, Some("UNPAD1")));
        assert_eq!(block_of(d.read_forward(80).unwrap()), label("VOL1UNPAD1"));
        assert_eq!(block_of(d.read_forward(MAX_BLOCK).unwrap()), odd);
        assert_eq!(block_of(d.read_forward(MAX_BLOCK).unwrap()), vec![7; 311]);
        d.write_block(&[9; 3]).unwrap();
        let mut want = bytes[..bytes.len() - 4].to_vec();
        want.extend_from_slice(&unpadded(&[9; 3]));
        want.extend_from_slice(&TM);
        want.extend_from_slice(&TM);
        assert_eq!(fs::read(&path).unwrap(), want, "no pad byte after the odd write");
        let _ = fs::remove_file(&path);
        // a padded image still walks padded
        let path = fake_tap("padded", &volume_bytes());
        assert_eq!(Tape6382::with_media(&path).unwrap().framing(), Framing::Padded);
        let _ = fs::remove_file(&path);
    }

    // -- AWSTAPE

    /// A record in one chunk, as every writer of the format puts out a record under 64 KB.
    fn aws_rec(data: &[u8], prev: u16) -> Vec<u8> {
        let mut v = aws_header(data.len() as u16, prev, AWS_NEW | AWS_END).to_vec();
        v.extend_from_slice(data);
        v
    }

    fn aws_mark(prev: u16) -> Vec<u8> {
        aws_header(0, prev, AWS_MARK).to_vec()
    }

    /// A record longer than a chunk: 70,000 bytes in two.
    fn long_block() -> Vec<u8> {
        (0..70_000u32).map(|b| (b % 251) as u8).collect()
    }

    /// VOL1 HDR1 HDR2 TM b0 b1 b2 long TM EOF1 EOF2 TM TM -- one labeled file, thirteen
    /// records, the long one in two chunks.
    fn aws_volume_bytes() -> Vec<u8> {
        let mut v = aws_rec(&label("VOL1TEST02"), 0);
        v.extend(aws_rec(&label("HDR1QFILE"), 80));
        v.extend(aws_rec(&label("HDR2U"), 80));
        v.extend(aws_mark(80));
        v.extend(aws_rec(&block(0), 0));
        v.extend(aws_rec(&block(1), MAX_BLOCK as u16));
        v.extend(aws_rec(&block(2), 512));
        let long = long_block();
        v.extend(aws_header(AWS_CHUNK as u16, 1001, AWS_NEW));
        v.extend_from_slice(&long[..AWS_CHUNK]);
        v.extend(aws_header((long.len() - AWS_CHUNK) as u16, AWS_CHUNK as u16, AWS_END));
        v.extend_from_slice(&long[AWS_CHUNK..]);
        v.extend(aws_mark((long.len() - AWS_CHUNK) as u16));
        v.extend(aws_rec(&label("EOF1QFILE"), 0));
        v.extend(aws_rec(&label("EOF2U"), 80));
        v.extend(aws_mark(80));
        v.extend(aws_mark(0));
        v
    }

    fn fake_aws(tag: &str, bytes: &[u8]) -> PathBuf {
        let path = temp_path_named(tag, "aws");
        fs::write(&path, bytes).unwrap();
        path
    }

    #[test]
    fn an_aws_image_reads_each_record_whole_however_it_is_chunked() {
        let path = fake_aws("aws", &aws_volume_bytes());
        assert_eq!(volume_id_of(&path).unwrap().as_deref(), Some("TEST02"));
        let mut d = Tape6382::with_media(&path).unwrap();
        assert_eq!(d.framing(), Framing::Aws);
        assert_eq!((d.records(), d.volume()), (13, Some("TEST02")));
        assert!(d.describe().contains("AWSTAPE"), "{}", d.describe());
        assert_eq!(block_of(d.read_forward(80).unwrap()), label("VOL1TEST02"));
        assert_eq!(d.space(1, true).unwrap().stop, SpaceStop::Done);
        assert_eq!(block_of(d.read_forward(MAX_BLOCK).unwrap()), block(0));
        assert_eq!(block_of(d.read_forward(MAX_BLOCK).unwrap()), block(1));
        assert_eq!(block_of(d.read_forward(MAX_BLOCK).unwrap()), block(2), "an odd length has no pad byte");
        // the two-chunk record: whole, and cut to its head when the request is shorter
        assert_eq!(d.read_forward(MAX_BLOCK).unwrap(), TapeRead::Block { data: long_block()[..MAX_BLOCK].to_vec(), overlength: Some(70_000) });
        assert_eq!(d.read_backward(80_000).unwrap(), TapeRead::Block { data: long_block(), overlength: None });
        d.space(1, false).unwrap();
        assert_eq!(d.read_forward(80).unwrap(), TapeRead::Mark);
        assert_eq!(block_of(d.read_forward(80).unwrap()), label("EOF1QFILE"));
        d.space_to_end_of_data().unwrap();
        assert_eq!(d.read_backward(80).unwrap(), TapeRead::Mark);
        assert_eq!(d.position(), 12);
        // the same bytes under a `.tap` name are not a SIMH image: the name decides
        let as_tap = fake_tap("aws-as-tap", &aws_volume_bytes());
        let e = Tape6382::empty().mount(Some(&as_tap)).unwrap_err();
        assert_eq!(e.kind(), ErrorKind::InvalidData);
        assert!(e.to_string().contains("header length 80 but trailer"), "{e}");
        for p in [path, as_tap] {
            let _ = fs::remove_file(p);
        }
    }

    #[test]
    fn a_write_on_an_aws_image_chains_its_headers_and_chunks_a_long_record() {
        let path = fake_aws("aws-write", &aws_volume_bytes());
        let mut d = Tape6382::with_media(&path).unwrap();
        d.space(1, true).unwrap();
        d.space(1, false).unwrap(); // after block 0
        let odd = vec![0xAB; 777];
        d.write_block(&odd).unwrap();
        assert_eq!((d.position(), d.records()), (6, 6));
        // the kept bytes, the new record naming block 0's length, and the closing marks
        // naming the chunk before each
        let kept = d.index[5].offset() as usize;
        let mut want = aws_volume_bytes()[..kept].to_vec();
        want.extend(aws_rec(&odd, MAX_BLOCK as u16));
        want.extend(aws_mark(777));
        want.extend(aws_mark(0));
        assert_eq!(fs::read(&path).unwrap(), want);
        // a long record goes out in two chunks, the second continuing the first
        let long = long_block();
        d.write_block(&long).unwrap();
        want.truncate(want.len() - 12);
        want.extend(aws_header(AWS_CHUNK as u16, 777, AWS_NEW));
        want.extend_from_slice(&long[..AWS_CHUNK]);
        want.extend(aws_header(4465, AWS_CHUNK as u16, AWS_END));
        want.extend_from_slice(&long[AWS_CHUNK..]);
        want.extend(aws_mark(4465));
        want.extend(aws_mark(0));
        assert_eq!(fs::read(&path).unwrap(), want);
        d.write_mark().unwrap();
        d.write_mark().unwrap();
        assert_eq!(fs::read(&path).unwrap(), want, "the guest's own double mark closes the volume as the unit did");
        // re-mounting finds what was written: the long record whole
        d.mount(Some(&path)).unwrap();
        assert_eq!((d.records(), d.volume()), (9, Some("TEST02")));
        d.space(1, true).unwrap();
        assert_eq!(block_of(d.read_forward(MAX_BLOCK).unwrap()), block(0));
        assert_eq!(block_of(d.read_forward(MAX_BLOCK).unwrap()), odd);
        assert_eq!(block_of(d.read_forward(80_000).unwrap()), long);
        assert_eq!(d.read_forward(80).unwrap(), TapeRead::Mark);
        assert_eq!(d.read_forward(80).unwrap(), TapeRead::Mark);
        assert_eq!(d.read_forward(80).unwrap(), TapeRead::EndOfData);
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn a_blank_aws_cartridge_takes_a_volume_in_aws_form() {
        let path = fake_aws("aws-blank", &[]);
        let mut d = Tape6382::with_media(&path).unwrap();
        assert_eq!((d.framing(), d.records()), (Framing::Aws, 0));
        d.write_block(&label("VOL1NEWVOL")).unwrap();
        assert_eq!(d.volume(), Some("NEWVOL"));
        d.write_mark().unwrap();
        let mut want = aws_rec(&label("VOL1NEWVOL"), 0);
        want.extend(aws_mark(80));
        want.extend(aws_mark(0));
        assert_eq!(fs::read(&path).unwrap(), want);
        assert_eq!(volume_id_of(&path).unwrap().as_deref(), Some("NEWVOL"));
        d.rewind().unwrap();
        d.erase().unwrap();
        assert_eq!(fs::read(&path).unwrap(), [aws_mark(0), aws_mark(0)].concat());
        assert_eq!(volume_id_of(&path).unwrap(), None);
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn an_aws_image_that_does_not_chain_is_refused_naming_the_offset() {
        let mut d = Tape6382::empty();
        let refused = |tag: &str, bytes: &[u8], says: &str| {
            let path = fake_aws(tag, bytes);
            let e = Tape6382::empty().mount(Some(&path)).unwrap_err();
            assert_eq!(e.kind(), ErrorKind::InvalidData, "{tag}: {e}");
            assert!(e.to_string().contains(says) && e.to_string().contains("AWSTAPE"), "{tag}: {e}");
            let _ = fs::remove_file(&path);
        };
        // a SIMH image under an `.aws` name: its length word's high bytes are no flags
        refused("simh-as-aws", &volume_bytes(), "undecoded chunk flags E5D6");
        let mut orphan = aws_header(3, 0, AWS_END).to_vec();
        orphan.extend_from_slice(&[1, 2, 3]);
        refused("orphan", &orphan, "continues a record none began at offset 0");
        let mut reopened = aws_header(2, 0, AWS_NEW).to_vec();
        reopened.extend_from_slice(&[1, 2]);
        reopened.extend(aws_rec(&[3], 2));
        refused("reopened", &reopened, "begun at offset 0 is open at offset 8");
        let mut cut = aws_header(2, 0, AWS_NEW).to_vec();
        cut.extend_from_slice(&[1, 2]);
        cut.extend(aws_mark(2));
        refused("cut", &cut, "cuts the record begun at offset 0 at offset 8");
        refused("never-closed", &aws_header(0, 0, AWS_NEW), "never closed at offset 0");
        refused("empty", &aws_header(0, 0, AWS_NEW | AWS_END), "an empty record at offset 0");
        refused("mark-with-data", &[aws_header(1, 0, AWS_MARK).to_vec(), vec![9]].concat(), "carrying 1 bytes at offset 0");
        refused("truncated", &aws_header(9, 0, AWS_NEW | AWS_END), "runs past the end of the file (6 bytes) at offset 0");
        refused("stray", &[aws_mark(0).to_vec(), vec![0, 0, 0]].concat(), "3 stray byte(s) after the last chunk at offset 6");
        assert!(!d.media_present());
        assert_eq!(d.mount(Some(&temp_path_named("absent", "aws"))).unwrap_err().kind(), ErrorKind::NotFound);
    }
}

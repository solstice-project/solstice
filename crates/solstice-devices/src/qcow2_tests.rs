use super::*;
use std::sync::atomic::{AtomicU64, Ordering};

static SEQ: AtomicU64 = AtomicU64::new(0);

fn temp_dir(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("solstice-qcow2-{tag}-{}-{}", std::process::id(), SEQ.fetch_add(1, Ordering::Relaxed)));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// 520-byte sectors, as a DASD image has them: none lines up with a cluster.
const SS: u64 = 520;
/// A small unit: 0x1000 sectors, 2 MiB and a bit, in 4 KiB clusters (many L2 tables).
const SECTORS: u64 = 0x1000;
const BITS: u32 = 12;

fn read(q: &mut Qcow2, off: u64, len: usize) -> Vec<u8> {
    let mut b = vec![0xEE; len];
    q.read(off, &mut b, &mut zeros).unwrap();
    b
}

fn consistent(q: &mut Qcow2) {
    assert_eq!(q.check().unwrap(), vec![], "every cluster counted as its references call for");
    assert_eq!(q.check_copied().unwrap(), vec![], "every active entry's COPIED flag as its count says");
}

/// No cluster counted less than its references call for, and none used more than once flagged
/// as used once: at worst clusters counted more than they are used, and COPIED flags left
/// clear, as a write that failed part way may leave (`qemu-img check -r leaks` repairs both).
fn at_worst_leaks(q: &mut Qcow2) {
    let wrong = q.check().unwrap();
    assert!(wrong.iter().all(|(_, has, should)| has > should), "a cluster in use is counted short: {wrong:x?}");
    let shared: Vec<_> = q.check_copied().unwrap().into_iter().filter(|(_, e, uses)| e & OFLAG_COPIED != 0 && *uses > 1).collect();
    assert_eq!(shared, vec![], "a cluster used more than once is flagged COPIED: a write would go in place");
}

/// `qemu-img`, when the host has it: a second reader of what the engine writes.
fn qemu_img() -> Option<solstice_host::tool::Tool> {
    let t = solstice_host::tool::Tool::QemuImg;
    t.found().then_some(t)
}

fn qemu(args: &[&str]) -> (bool, String) {
    let out = qemu_img().unwrap().command().args(args).output().unwrap();
    (out.status.success(), format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr)))
}

#[test]
fn a_new_image_reads_zeros_and_takes_four_clusters() {
    let d = temp_dir("new");
    let p = d.join("disk.qcow2");
    let mut q = Qcow2::create(&p, SECTORS * SS, BITS, None).unwrap();
    assert!(probe(&p).unwrap());
    assert_eq!(q.size(), SECTORS * SS);
    assert_eq!(read(&mut q, 0, 4096), vec![0; 4096]);
    assert_eq!(q.file_len().unwrap(), 4 << BITS, "header, refcount table and block, L1");
    consistent(&mut q);
    assert!(Qcow2::create(&p, 1 << 20, BITS, None).is_err(), "an existing file is never replaced");
}

#[test]
fn sectors_straddling_clusters_read_back_and_survive_a_reopen() {
    let d = temp_dir("straddle");
    let p = d.join("disk.qcow2");
    let mut q = Qcow2::create(&p, SECTORS * SS, BITS, None).unwrap();
    // sector 7 lies across the first cluster boundary (3640..4160 over 4096)
    let sector: Vec<u8> = (0..SS).map(|i| i as u8 | 1).collect();
    q.write(7 * SS, &sector, &mut zeros).unwrap();
    q.write((SECTORS - 1) * SS, &sector, &mut zeros).unwrap();
    assert_eq!(read(&mut q, 7 * SS, SS as usize), sector);
    assert_eq!(read(&mut q, 6 * SS, SS as usize), vec![0; SS as usize]);
    consistent(&mut q);
    drop(q);
    let mut q = Qcow2::open(&p, true).unwrap();
    assert_eq!(read(&mut q, 7 * SS, SS as usize), sector);
    assert_eq!(read(&mut q, (SECTORS - 1) * SS, SS as usize), sector);
    assert!(q.write(SECTORS * SS - 1, &[1, 2], &mut zeros).is_err(), "past the end");
}

#[test]
fn blank_writes_allocate_nothing_and_a_cluster_left_blank_is_released() {
    let d = temp_dir("blank");
    let p = d.join("disk.qcow2");
    let mut q = Qcow2::create(&p, SECTORS * SS, BITS, None).unwrap();
    let empty = q.file_len().unwrap();
    q.write(0, &vec![0; 64 * 1024], &mut zeros).unwrap();
    q.write_zeroes(0, SECTORS * SS, &mut zeros).unwrap();
    assert_eq!(q.file_len().unwrap(), empty, "zeros over zeros cost nothing");
    assert_eq!(q.data_clusters().unwrap(), 0);

    // a page of data, then the page written blank: the cluster goes, and the file with it
    let page = vec![0x5A; 8 * SS as usize];
    q.write(100 * SS, &page, &mut zeros).unwrap();
    assert!(q.data_clusters().unwrap() >= 1);
    assert!(q.file_len().unwrap() > empty);
    q.write(100 * SS, &vec![0; page.len()], &mut zeros).unwrap();
    assert_eq!(q.data_clusters().unwrap(), 0, "a blank page holds no cluster");
    consistent(&mut q);
    // its L2 table maps nothing else: it goes too, and the file is as it was made
    assert_eq!(q.file_len().unwrap(), empty);

    // half a cluster blank, half data: the cluster stays, and reads as written
    q.write(0, &[7u8; 100], &mut zeros).unwrap();
    q.write(0, &[0u8; 50], &mut zeros).unwrap();
    let mut want = vec![0u8; 100];
    want[50..].fill(7);
    assert_eq!(read(&mut q, 0, 100), want);
    assert_eq!(q.data_clusters().unwrap(), 1);
    consistent(&mut q);
}

#[test]
fn a_released_cluster_is_the_next_one_taken() {
    let d = temp_dir("reuse");
    let p = d.join("disk.qcow2");
    let mut q = Qcow2::create(&p, SECTORS * SS, BITS, None).unwrap();
    for i in 0..4u64 {
        q.write(i << BITS, &[1u8; 16], &mut zeros).unwrap();
    }
    let full = q.file_len().unwrap();
    q.write(1 << BITS, &[0u8; 16], &mut zeros).unwrap();
    assert_eq!(q.file_len().unwrap(), full, "a cluster freed inside the file leaves its length");
    q.write(9 << BITS, &[2u8; 16], &mut zeros).unwrap();
    assert_eq!(q.file_len().unwrap(), full, "the next allocation takes the freed cluster");
    consistent(&mut q);
}

#[test]
fn snapshots_keep_what_they_saved_and_apply_and_delete() {
    let d = temp_dir("snap");
    let p = d.join("disk.qcow2");
    let mut q = Qcow2::create(&p, SECTORS * SS, BITS, None).unwrap();
    q.write(0, &[1u8; 6000], &mut zeros).unwrap();
    let one = q.snapshot_create("one").unwrap();
    assert_eq!(one, "1");
    consistent(&mut q);
    // overwrite in place would change the snapshot: the write copies the shared cluster
    q.write(10, &[2u8; 10], &mut zeros).unwrap();
    q.write(SS * 2000, &[3u8; 10], &mut zeros).unwrap();
    consistent(&mut q);
    let mut snap = vec![0u8; 30];
    q.read_snapshot("one", 0, &mut snap, &mut zeros).unwrap();
    assert_eq!(snap, vec![1u8; 30]);
    assert_eq!(read(&mut q, 10, 10), vec![2u8; 10]);
    assert!(q.snapshot_create("one").is_err(), "names are unique");
    let two = q.snapshot_create("two").unwrap();
    assert_eq!(two, "2");
    // a blank write over a shared cluster leaves the snapshot's copy
    q.write(0, &vec![0u8; 1 << BITS], &mut zeros).unwrap();
    consistent(&mut q);
    assert_eq!(read(&mut q, 0, 4), vec![0; 4]);

    q.apply("one").unwrap();
    consistent(&mut q);
    assert_eq!(read(&mut q, 0, 30), vec![1u8; 30]);
    assert_eq!(read(&mut q, SS * 2000, 10), vec![0u8; 10]);
    q.apply("2").unwrap();
    assert_eq!(read(&mut q, 10, 10), vec![2u8; 10]);
    assert_eq!(read(&mut q, SS * 2000, 10), vec![3u8; 10]);

    q.snapshot_delete("one").unwrap();
    consistent(&mut q);
    drop(q);
    let mut q = Qcow2::open(&p, true).unwrap();
    assert_eq!(q.snapshots().iter().map(|s| s.name.as_str()).collect::<Vec<_>>(), ["two"]);
    assert!(q.find("one").is_none());
    assert_eq!(read(&mut q, 10, 10), vec![2u8; 10]);
    q.snapshot_delete("two").unwrap();
    consistent(&mut q);
    q.reset(SECTORS * SS).unwrap();
    consistent(&mut q);
    assert_eq!(q.data_clusters().unwrap(), 0);
    assert_eq!(q.file_len().unwrap(), 4 << BITS, "everything released: the file is as made");
}

#[test]
fn what_lies_below_shows_through_and_a_partial_write_copies_it_up() {
    let d = temp_dir("below");
    let p = d.join("overlay.qcow2");
    let base: Vec<u8> = (0..SECTORS * SS).map(|i| (i % 251) as u8).collect();
    let mut below = |off: u64, buf: &mut [u8]| {
        buf.copy_from_slice(&base[off as usize..off as usize + buf.len()]);
        Ok(())
    };
    let mut q = Qcow2::create(&p, SECTORS * SS, BITS, Some("disk.img")).unwrap();
    assert_eq!(q.backing(), Some("disk.img"));
    let mut b = vec![0u8; 9000];
    q.read(3000, &mut b, &mut below).unwrap();
    assert_eq!(b, base[3000..12000]);
    q.write(5000, &[0xFF; 20], &mut below).unwrap();
    q.read(4096, &mut b[..4096], &mut below).unwrap();
    let mut want = base[4096..8192].to_vec();
    want[904..924].fill(0xFF);
    assert_eq!(&b[..4096], &want[..]);
    // zeros over a base that is not zeros: the zero flag, no data
    q.write(16384, &[0u8; 4096], &mut below).unwrap();
    q.read(16384, &mut b[..4096], &mut below).unwrap();
    assert_eq!(&b[..4096], &[0u8; 4096][..]);
    assert_eq!(q.data_clusters().unwrap(), 1);
    assert_eq!(q.held_ranges(None, false).unwrap(), vec![(4096, 8192), (16384, 20480)]);
    consistent(&mut q);
}

#[test]
fn a_snapshot_exported_is_a_new_image_of_what_it_saved() {
    let d = temp_dir("export");
    let p = d.join("disk.qcow2");
    let mut q = Qcow2::create(&p, SECTORS * SS, BITS, None).unwrap();
    q.write(SS * 3, &[5u8; 600], &mut zeros).unwrap();
    q.write(SS * 4000, &[6u8; 10], &mut zeros).unwrap();
    q.snapshot_create("keep").unwrap();
    let saved = read(&mut q, 0, (SECTORS * SS) as usize);
    q.write(SS * 3, &[7u8; 600], &mut zeros).unwrap();
    let out = d.join("out.qcow2");
    let copied = q.export("keep", &out).unwrap();
    assert_eq!(copied, 2 << BITS, "the two stored clusters, nothing else");
    let mut e = Qcow2::open(&out, false).unwrap();
    assert_eq!(read(&mut e, 0, (SECTORS * SS) as usize), saved);
    assert!(e.snapshots().is_empty());
    assert_eq!(read(&mut q, SS * 3, 1), vec![7], "the source's active state untouched");
    assert!(q.export("gone", &d.join("x.qcow2")).is_err());
    assert!(q.export("keep", &out).is_err(), "an existing file is never replaced");
}

#[test]
fn growing_moves_the_l1_table_when_it_must() {
    let d = temp_dir("grow");
    let p = d.join("disk.qcow2");
    let mut q = Qcow2::create(&p, 1 << 20, 9, None).unwrap();
    q.write(1000, &[9u8; 10], &mut zeros).unwrap();
    q.snapshot_create("small").unwrap();
    q.grow(64 << 20).unwrap();
    assert_eq!(q.size(), 64 << 20);
    q.write((64 << 20) - 10, &[8u8; 10], &mut zeros).unwrap();
    consistent(&mut q);
    assert_eq!(read(&mut q, 1000, 10), vec![9u8; 10]);
    q.apply("small").unwrap();
    assert_eq!(q.size(), 1 << 20, "a snapshot keeps its own size");
    consistent(&mut q);
    // the smaller snapshot's table fills the larger room with unallocated entries: the file's
    // header still counts the whole room, so nothing is lost on a reopen
    q.sync().unwrap();
    drop(q);
    let mut q = Qcow2::open(&p, true).unwrap();
    consistent(&mut q);
    assert_eq!(read(&mut q, 1000, 10), vec![9u8; 10]);
    q.reset(1 << 19).unwrap();
    q.sync().unwrap();
    drop(q);
    let mut q = Qcow2::open(&p, true).unwrap();
    consistent(&mut q);
    assert_eq!(q.size(), 1 << 19);
    drop(q);
    if qemu_img().is_some() {
        let (ok, out) = qemu(&["check", p.to_str().unwrap()]);
        assert!(ok && out.contains("No errors"), "{out}");
    }
}

/// Every write, zero write, snapshot, apply and delete mirrored on plain byte vectors; the
/// image must read as the model after each, and its counts must hold.
#[test]
fn a_long_random_run_matches_a_model() {
    let d = temp_dir("model");
    let p = d.join("disk.qcow2");
    let size = SECTORS * SS;
    let mut q = Qcow2::create(&p, size, BITS, None).unwrap();
    let mut model = vec![0u8; size as usize];
    let mut snaps: Vec<(String, Vec<u8>)> = Vec::new();
    let mut seed = 0x2545_F491_4F6C_DD1Du64;
    let mut rnd = |n: u64| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed % n
    };
    for step in 0..600 {
        match rnd(20) {
            0..=10 => {
                let s = rnd(SECTORS - 16);
                let n = 1 + rnd(16);
                let byte = if rnd(3) == 0 { 0 } else { rnd(255) as u8 + 1 };
                let data = vec![byte; (n * SS) as usize];
                q.write(s * SS, &data, &mut zeros).unwrap();
                model[(s * SS) as usize..((s + n) * SS) as usize].copy_from_slice(&data);
            }
            11..=12 => {
                let s = rnd(SECTORS - 64);
                let n = 1 + rnd(64);
                q.write_zeroes(s * SS, n * SS, &mut zeros).unwrap();
                model[(s * SS) as usize..((s + n) * SS) as usize].fill(0);
            }
            13..=14 if snaps.len() < 6 => {
                let name = format!("s{step}");
                q.snapshot_create(&name).unwrap();
                snaps.push((name, model.clone()));
            }
            15..=16 if !snaps.is_empty() => {
                let (name, saved) = snaps[rnd(snaps.len() as u64) as usize].clone();
                q.apply(&name).unwrap();
                model = saved;
            }
            17 if !snaps.is_empty() => {
                let i = rnd(snaps.len() as u64) as usize;
                let (name, _) = snaps.remove(i);
                q.snapshot_delete(&name).unwrap();
            }
            18 => {
                drop(q);
                q = Qcow2::open(&p, true).unwrap();
            }
            _ => {}
        }
        if step % 25 == 0 || step == 599 {
            assert_eq!(read(&mut q, 0, size as usize), model, "step {step}");
            for (name, saved) in &snaps {
                let mut b = vec![0u8; size as usize];
                q.read_snapshot(name, 0, &mut b, &mut zeros).unwrap();
                assert!(b == *saved, "snapshot {name} at step {step}");
            }
            consistent(&mut q);
        }
    }
}

#[test]
fn qemu_img_checks_reads_and_lists_what_the_engine_writes() {
    if qemu_img().is_none() {
        eprintln!("no qemu-img on this host: the interchange is not checked");
        return;
    }
    let d = temp_dir("qemu");
    let p = d.join("disk.qcow2");
    let size = SECTORS * SS;
    let mut q = Qcow2::create(&p, size, fmt::CLUSTER_BITS, None).unwrap();
    let mut model = vec![0u8; size as usize];
    for (s, b) in [(0u64, 1u8), (126, 2), (127, 3), (2000, 4)] {
        q.write(s * SS, &vec![b; SS as usize], &mut zeros).unwrap();
        model[(s * SS) as usize..((s + 1) * SS) as usize].fill(b);
    }
    q.snapshot_create("before").unwrap();
    let saved = model.clone();
    q.write(126 * SS, &vec![9; SS as usize], &mut zeros).unwrap();
    model[(126 * SS) as usize..(127 * SS) as usize].fill(9);
    q.write(2000 * SS, &vec![0; SS as usize], &mut zeros).unwrap();
    model[(2000 * SS) as usize..(2001 * SS) as usize].fill(0);
    q.sync().unwrap();
    drop(q);

    let (ok, out) = qemu(&["check", p.to_str().unwrap()]);
    assert!(ok && out.contains("No errors"), "{out}");
    let (ok, out) = qemu(&["snapshot", "-l", p.to_str().unwrap()]);
    assert!(ok && out.contains("before"), "{out}");
    let raw = d.join("disk.raw");
    let (ok, out) = qemu(&["convert", "-O", "raw", p.to_str().unwrap(), raw.to_str().unwrap()]);
    assert!(ok, "{out}");
    assert!(std::fs::read(&raw).unwrap() == model, "qemu-img reads the active state as written");
    let (ok, out) = qemu(&["convert", "-l", "snapshot.name=before", "-O", "raw", p.to_str().unwrap(), raw.to_str().unwrap()]);
    assert!(ok, "{out}");
    assert!(std::fs::read(&raw).unwrap() == saved, "and the snapshot as saved");

    // the other way: an image qemu-img made, with a snapshot of its own
    let theirs = d.join("theirs.qcow2");
    std::fs::write(&raw, &model).unwrap();
    let (ok, out) = qemu(&["convert", "-f", "raw", "-O", "qcow2", raw.to_str().unwrap(), theirs.to_str().unwrap()]);
    assert!(ok, "{out}");
    let (ok, out) = qemu(&["snapshot", "-c", "q1", theirs.to_str().unwrap()]);
    assert!(ok, "{out}");
    let mut q = Qcow2::open(&theirs, true).unwrap();
    assert_eq!(read(&mut q, 0, size as usize), model);
    assert!(q.find("q1").is_some());
    q.write(5, &[0xAB; 3], &mut zeros).unwrap();
    q.apply("q1").unwrap();
    assert_eq!(read(&mut q, 0, size as usize), model);
    consistent(&mut q);
    drop(q);
    let (ok, out) = qemu(&["check", theirs.to_str().unwrap()]);
    assert!(ok && out.contains("No errors"), "{out}");
}

#[test]
fn a_compressed_image_is_refused_naming_the_compression() {
    if qemu_img().is_none() {
        eprintln!("no qemu-img on this host: a compressed image is not made");
        return;
    }
    let d = temp_dir("compressed");
    let raw = d.join("disk.raw");
    std::fs::write(&raw, vec![0x41u8; 1 << 20]).unwrap();
    let p = d.join("disk.qcow2");
    let (ok, out) = qemu(&["convert", "-c", "-f", "raw", "-O", "qcow2", raw.to_str().unwrap(), p.to_str().unwrap()]);
    assert!(ok, "{out}");
    let e = Qcow2::open(&p, false).unwrap_err();
    assert_eq!(e.kind(), ErrorKind::Unsupported);
    let text = e.to_string();
    assert!(text.contains("compressed") && text.contains("not supported yet") && text.contains("deflate"), "{text}");
}

/// An image marked dirty (here by hand, as a writer that stopped leaves it) is read, but not
/// opened to write: the engine says how to repair it, and the DASD image names every choice the
/// operator has.  Repaired, it opens to write; the corrupt bit is refused either way.
#[test]
fn a_dirty_image_is_read_and_refused_to_write_until_it_is_repaired() {
    let d = temp_dir("refused");
    let p = d.join("disk.qcow2");
    let mut q = Qcow2::create(&p, 1 << 20, BITS, None).unwrap();
    q.write(0, &[7; 100], &mut zeros).unwrap();
    drop(q);
    let clean = std::fs::read(&p).unwrap();
    assert_eq!(clean[72 + 7] & 1, 0, "a closed image is clean");
    let mut bytes = clean.clone();
    bytes[72 + 7] |= 1;
    std::fs::write(&p, &bytes).unwrap();
    let mut q = Qcow2::open(&p, false).unwrap();
    assert!(q.is_dirty());
    assert_eq!(read(&mut q, 0, 4), vec![7; 4]);
    drop(q);
    let e = Qcow2::open(&p, true).unwrap_err();
    assert!(e.to_string().contains("dirty") && e.to_string().contains("qemu-img check -r all"), "{e}");
    let e = crate::dasd::Store::open(&p, true).unwrap_err().to_string();
    for choice in ["solstice dasd repair", "--dry-run", "qemu-img check -r all", "solstice init DIR --from PACKAGE", "mid-update", "a run stopped", "a change to them failed part way"] {
        assert!(e.contains(choice), "{choice}: {e}");
    }
    assert!(crate::dasd::Store::open(&p, false).unwrap().is_dirty());
    assert!(std::fs::read(&p).unwrap() == bytes, "nothing written by the refusals");
    let r = Qcow2::repair(&p, true).unwrap();
    assert_eq!(r, Repair { was_dirty: true, ..Repair::default() });
    assert!(r.line(true).contains("would be cleared"), "{}", r.line(true));
    assert!(std::fs::read(&p).unwrap() == bytes, "a dry run changes nothing");
    assert!(Qcow2::repair(&p, false).unwrap().was_dirty);
    assert!(std::fs::read(&p).unwrap() == clean, "repaired: the bit cleared, nothing else changed");
    let mut q = Qcow2::open(&p, true).unwrap();
    consistent(&mut q);
    drop(q);
    bytes[72 + 7] = 2; // corrupt
    std::fs::write(&p, &bytes).unwrap();
    for writable in [false, true] {
        let e = Qcow2::open(&p, writable).unwrap_err();
        assert!(e.to_string().contains("corrupt"), "{e}");
    }
}

/// A DASD image reads zeros below its clusters, so one over a backing file is refused by name
/// where the unit opens it; the engine itself still opens it (an overlay is one).
#[test]
fn a_dasd_image_over_a_backing_file_is_refused_naming_it() {
    let d = temp_dir("backing");
    let p = d.join("overlay.qcow2");
    drop(Qcow2::create(&p, SECTORS * SS, BITS, Some("template.img")).unwrap());
    for writable in [false, true] {
        let e = crate::dasd::Store::open(&p, writable).unwrap_err();
        assert_eq!(e.kind(), ErrorKind::Unsupported);
        let text = e.to_string();
        assert!(text.contains("template.img") && text.contains("qemu-img convert"), "{text}");
    }
    assert_eq!(Qcow2::open(&p, true).unwrap().backing(), Some("template.img"));

    if qemu_img().is_none() {
        eprintln!("no qemu-img on this host: its overlay is not made");
        return;
    }
    let base = d.join("base.raw");
    std::fs::write(&base, vec![0x42u8; 1 << 20]).unwrap();
    let theirs = d.join("theirs.qcow2");
    let (ok, out) = qemu(&["create", "-f", "qcow2", "-b", base.to_str().unwrap(), "-F", "raw", theirs.to_str().unwrap()]);
    assert!(ok, "{out}");
    let text = crate::dasd::Store::open(&theirs, true).unwrap_err().to_string();
    assert!(text.contains("base.raw") && text.contains("qemu-img convert"), "{text}");
    assert_eq!(std::fs::read(&base).unwrap(), vec![0x42u8; 1 << 20]);
}

/// Distinct bytes for guest cluster `i` of `cs`, so a cluster read from the wrong place shows.
fn pattern(i: u64, cs: u64) -> Vec<u8> {
    (0..cs).map(|j| (i.wrapping_mul(31) + j / 7) as u8 | 1).collect()
}

/// An image of 512-byte clusters made here counts 8 MiB of file in its first refcount table: past
/// that the table moves to a larger one, and the image reads, reopens and checks as written.
#[test]
fn the_refcount_table_grows_when_the_file_outgrows_it() {
    let d = temp_dir("rtgrow");
    let p = d.join("disk.qcow2");
    let cs = 512u64;
    let n = 18 << 11; // 18 MiB of data clusters: the table moves twice
    let mut q = Qcow2::create(&p, 32 << 20, 9, None).unwrap();
    for i in 0..n {
        q.write(i * cs, &pattern(i, cs), &mut zeros).unwrap();
    }
    assert!(q.h.refcount_table_clusters >= 4, "the table has grown: {} cluster(s)", q.h.refcount_table_clusters);
    consistent(&mut q);
    q.snapshot_create("full").unwrap();
    q.write(0, &[0xAB; 600], &mut zeros).unwrap();
    consistent(&mut q);
    q.sync().unwrap();
    drop(q);
    let mut q = Qcow2::open(&p, true).unwrap();
    consistent(&mut q);
    for i in [2, n / 2, n - 1] {
        assert_eq!(read(&mut q, i * cs, cs as usize), pattern(i, cs), "cluster {i}");
    }
    assert_eq!(read(&mut q, 0, 600), vec![0xAB; 600]);
    drop(q);
    if qemu_img().is_some() {
        let (ok, out) = qemu(&["check", p.to_str().unwrap()]);
        assert!(ok && out.contains("No errors"), "{out}");
    }
}

/// A write that fails at any point while the refcount table is moving leaves the engine's counts
/// as the file's structures call for (but for the cluster it was taking, at worst), and the next
/// writes go on as if it had not been tried.
#[test]
fn a_failed_write_while_the_refcount_table_moves_leaves_the_counts_whole() {
    let d = temp_dir("rtfail");
    let base = d.join("base.qcow2");
    let cs = 512u64;
    let mut q = Qcow2::create(&base, 16 << 20, 9, None).unwrap();
    // filled to a few clusters short of what the first table counts
    let mut i = 0;
    while q.file_len().unwrap() < (8 << 20) - 8 * cs {
        q.write(i * cs, &pattern(i, cs), &mut zeros).unwrap();
        i += 1;
    }
    let filled = i;
    q.sync().unwrap();
    drop(q);
    let mut points = 0;
    for n in 0.. {
        let p = d.join(format!("try{n}.qcow2"));
        std::fs::copy(&base, &p).unwrap();
        let mut q = Qcow2::open(&p, true).unwrap();
        FAULT.with(|f| f.set(Some(n)));
        let r = (filled..filled + 32).try_for_each(|i| q.write(i * cs, &pattern(i, cs), &mut zeros));
        FAULT.with(|f| f.set(None));
        if r.is_ok() {
            assert!(q.h.refcount_table_clusters > 1);
            break;
        }
        points += 1;
        at_worst_leaks(&mut q);
        for i in filled..filled + 32 {
            q.write(i * cs, &pattern(i, cs), &mut zeros).unwrap();
        }
        at_worst_leaks(&mut q);
        q.sync().unwrap();
        drop(q);
        let mut q = Qcow2::open(&p, false).unwrap();
        at_worst_leaks(&mut q);
        for i in [0, filled - 1, filled, filled + 31] {
            assert_eq!(read(&mut q, i * cs, cs as usize), pattern(i, cs), "cluster {i} after a failure at write {n}");
        }
        drop(q);
        std::fs::remove_file(&p).unwrap();
    }
    assert!(points > 32, "every write of the move was failed in turn ({points})");
}

/// An image qemu-img made with 512-byte clusters has a refcount table sized for what it holds:
/// the engine grows it, and qemu-img checks and reads the result.
#[test]
fn a_qemu_image_of_small_clusters_outgrows_its_refcount_table() {
    if qemu_img().is_none() {
        eprintln!("no qemu-img on this host: its image is not made");
        return;
    }
    let d = temp_dir("rtqemu");
    let p = d.join("theirs.qcow2");
    let (ok, out) = qemu(&["create", "-q", "-f", "qcow2", "-o", "cluster_size=512", p.to_str().unwrap(), "32M"]);
    assert!(ok, "{out}");
    let cs = 512u64;
    let n = 16 << 11;
    let mut q = Qcow2::open(&p, true).unwrap();
    let mut model = vec![0u8; (n * cs) as usize];
    for i in 0..n {
        let b = pattern(i, cs);
        q.write(i * cs, &b, &mut zeros).unwrap();
        model[(i * cs) as usize..((i + 1) * cs) as usize].copy_from_slice(&b);
    }
    consistent(&mut q);
    q.sync().unwrap();
    drop(q);
    let (ok, out) = qemu(&["check", p.to_str().unwrap()]);
    assert!(ok && out.contains("No errors"), "{out}");
    let raw = d.join("theirs.raw");
    let (ok, out) = qemu(&["convert", "-O", "raw", p.to_str().unwrap(), raw.to_str().unwrap()]);
    assert!(ok, "{out}");
    assert!(std::fs::read(&raw).unwrap()[..model.len()] == model[..]);
}

/// The engine's own check counts what `qemu-img check` counts: the active L1 table by the
/// header's length, and the COPIED flag of every active entry.
#[test]
fn the_check_counts_the_l1_by_its_header_length_and_reads_the_copied_flags() {
    let d = temp_dir("check");
    let p = d.join("disk.qcow2");
    let mut q = Qcow2::create(&p, 4 << 20, 9, None).unwrap();
    q.write(0, &[1u8; 600], &mut zeros).unwrap();
    consistent(&mut q);
    // an L1 header length shorter than the room: the room's last clusters are counted for nothing
    let room = q.h.l1_size;
    q.h.l1_size = 64;
    let wrong = q.check().unwrap();
    assert!(!wrong.is_empty() && wrong.iter().all(|(_, has, should)| *has == 1 && *should == 0), "{wrong:?}");
    q.h.l1_size = room;
    consistent(&mut q);
    // a flag cleared on an entry counted once, then one set on a shared entry
    let t = q.l1[0] & OFFSET_MASK;
    q.l2.get_mut(&t).unwrap()[0] &= !OFLAG_COPIED;
    assert_eq!(q.check_copied().unwrap(), vec![(t, q.l2[&t][0], 1)]);
    q.fix_copied().unwrap();
    q.snapshot_create("s").unwrap();
    q.l1[0] |= OFLAG_COPIED;
    assert_eq!(q.check_copied().unwrap(), vec![(q.h.l1_table_offset, q.l1[0], 2)]);
}

/// Everything the engine does to a file, in a few steps: shared clusters copied, blank ones
/// released, L2 tables made and dropped, snapshots made, applied and deleted, the guest grown
/// and reset.
fn every_kind_of_write(q: &mut Qcow2) -> io::Result<()> {
    q.write(3 * SS, &[0x11; 3000], &mut zeros)?;
    q.snapshot_create("a")?;
    q.write(3 * SS + 7, &[0x22; 100], &mut zeros)?;
    q.write(200_000, &[0x33; 9000], &mut zeros)?;
    q.write(3 * SS, &[0; 3000], &mut zeros)?;
    q.snapshot_create("b")?;
    q.write(200_000, &[0; 9000], &mut zeros)?;
    q.apply("a")?;
    q.write(1_500_000, &[0x44; 5000], &mut zeros)?;
    q.snapshot_delete("a")?;
    q.grow(8 << 20)?;
    q.write((8 << 20) - 600, &[0x55; 600], &mut zeros)?;
    q.snapshot_delete("b")?;
    q.reset(8 << 20)?;
    Ok(())
}

/// The handle dropped as a process that stops drops it: every write it would make fails, so
/// nothing its `Drop` would flush reaches the file.
fn stop(q: Qcow2) {
    FAULT.with(|f| f.set(Some(0)));
    drop(q);
    FAULT.with(|f| f.set(None));
}

/// An image of 512-byte clusters filled to just short of what its first refcount table counts,
/// and the work that takes it past: the guest grown (its L1 table moved), and clusters written
/// past the table's last block, which takes a new refcount block and moves the table.
fn near_the_first_tables_end(base: &Path) -> u64 {
    let cs = 512u64;
    let mut q = Qcow2::create(base, 16 << 20, 9, None).unwrap();
    let limit = q.rt.len() as u64 * (cs / 2);
    let mut i = 0;
    while next_free(&q) < limit - 40 {
        q.write(i * cs, &pattern(i, cs), &mut zeros).unwrap();
        i += 1;
    }
    q.sync().unwrap();
    i
}

fn past_the_first_tables_end(q: &mut Qcow2, written: u64) -> io::Result<()> {
    let cs = 512u64;
    q.grow(64 << 20)?;
    for j in written..written + 40 {
        q.write(j * cs, &pattern(j + 7, cs), &mut zeros)?;
    }
    assert!(q.h.refcount_table_clusters > 1, "the work moved the refcount table");
    q.write(0, &[0x5A; 700], &mut zeros)
}

/// A process stopped at any write of the file leaves an image in which, read back from the file,
/// no cluster in use is counted short and no shared cluster is flagged as its own -- one left
/// clean is whole, one stopped mid-operation is marked dirty;
/// the image's repair (and `qemu-img check -r all`) makes it whole.  Small images, and one of
/// 512-byte clusters whose work crosses refcount blocks and moves the refcount table.
#[test]
fn a_process_stopped_at_any_write_leaves_at_worst_leaks() {
    let d = temp_dir("crash");
    let mut points = 0;
    let base = d.join("near.qcow2");
    let written = near_the_first_tables_end(&base);
    for case in ["9", "12", "16", "near"] {
        for n in 0.. {
            let p = d.join(format!("c{case}-{n}.qcow2"));
            let mut q = match case {
                "near" => {
                    std::fs::copy(&base, &p).unwrap();
                    Qcow2::open(&p, true).unwrap()
                }
                bits => Qcow2::create(&p, 2 << 20, bits.parse().unwrap(), None).unwrap(),
            };
            FAULT.with(|f| f.set(Some(n)));
            let r = if case == "near" { past_the_first_tables_end(&mut q, written) } else { every_kind_of_write(&mut q) };
            FAULT.with(|f| f.set(None));
            if r.is_ok() {
                drop(q);
                let q = Qcow2::open(&p, false).unwrap();
                assert!(!q.is_dirty(), "{case}: an image closed after its work is clean");
                break;
            }
            stop(q);
            points += 1;
            let at = format!("{case}, stopped at write {n}");
            let mut q = Qcow2::open(&p, false).unwrap_or_else(|e| panic!("{at}: {e}"));
            if !q.is_dirty() {
                // stopped between two operations, or at the first write of one
                consistent(&mut q);
            }
            at_worst_leaks(&mut q);
            drop(q);
            assert_eq!(qemu_errors(&p), Vec::<String>::new(), "{at}");
            let r = Qcow2::repair(&p, false).unwrap_or_else(|e| panic!("{at}: {e}"));
            assert!(r.short == 0, "{at}: {r:?}");
            let mut q = Qcow2::open(&p, true).unwrap_or_else(|e| panic!("{at}, repaired: {e}"));
            consistent(&mut q);
            drop(q);
            if qemu_img().is_some() {
                let (ok, out) = qemu(&["check", p.to_str().unwrap()]);
                assert!(ok && out.contains("No errors"), "{at}, repaired: {out}");
            }
            std::fs::remove_file(&p).unwrap();
        }
    }
    assert!(points > 300, "{points} writes stopped at");
}

/// A header asking for more than the format allows is refused at open, before the engine reads
/// or allocates what it asks for.
#[test]
fn a_header_asking_for_more_than_the_format_allows_is_refused_at_open() {
    let d = temp_dir("bounds");
    let p = d.join("disk.qcow2");
    drop(Qcow2::create(&p, 1 << 20, BITS, None).unwrap());
    let made = std::fs::read(&p).unwrap();
    for (at, value, what) in [(56usize, u32::MAX, "refcount table"), (60, u32::MAX, "snapshots"), (16, 1 << 30, "backing file name")] {
        let mut bytes = made.clone();
        bytes[at..at + 4].copy_from_slice(&value.to_be_bytes());
        if at == 16 {
            bytes[8..16].copy_from_slice(&120u64.to_be_bytes());
        }
        std::fs::write(&p, &bytes).unwrap();
        let e = Qcow2::open(&p, false).unwrap_err();
        assert_eq!(e.kind(), ErrorKind::Unsupported, "{what}: {e}");
        assert!(e.to_string().contains(what), "{e}");
    }
}

/// A long random run of writes, zero writes, snapshots made, applied and deleted, reopens and
/// growth, at 512-byte, 4 KiB and 64 KiB clusters: the image reads as a model after each step it
/// is looked at, the engine's check holds, and qemu-img (when the host has it) finds it clean.
#[test]
fn a_random_run_with_growth_holds_at_every_cluster_size() {
    let d = temp_dir("random");
    for (bits, seed0) in [(9u32, 1u64), (12, 2), (12, 3), (16, 4)] {
        let p = d.join(format!("r{bits}-{seed0}.qcow2"));
        let mut size = SECTORS * SS;
        let mut q = Qcow2::create(&p, size, bits, None).unwrap();
        let mut model = vec![0u8; size as usize];
        let mut snaps: Vec<(String, Vec<u8>)> = Vec::new();
        let mut seed = 0x2545_F491_4F6C_DD1Du64 ^ seed0.wrapping_mul(0x9E37_79B9_7F4A_7C15);
        let mut rnd = |n: u64| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed % n
        };
        for step in 0..500 {
            let sectors = size / SS;
            match rnd(22) {
                0..=10 => {
                    let s = rnd(sectors - 16);
                    let n = 1 + rnd(16);
                    let byte = if rnd(3) == 0 { 0 } else { rnd(255) as u8 + 1 };
                    let data = vec![byte; (n * SS) as usize];
                    q.write(s * SS, &data, &mut zeros).unwrap();
                    model[(s * SS) as usize..((s + n) * SS) as usize].copy_from_slice(&data);
                }
                11..=12 => {
                    let s = rnd(sectors - 64);
                    let n = 1 + rnd(64);
                    q.write_zeroes(s * SS, n * SS, &mut zeros).unwrap();
                    model[(s * SS) as usize..((s + n) * SS) as usize].fill(0);
                }
                13..=14 if snaps.len() < 6 => {
                    let name = format!("s{step}");
                    q.snapshot_create(&name).unwrap();
                    snaps.push((name, model.clone()));
                }
                15..=16 if !snaps.is_empty() => {
                    let (name, saved) = snaps[rnd(snaps.len() as u64) as usize].clone();
                    q.apply(&name).unwrap();
                    size = saved.len() as u64;
                    model = saved;
                }
                17 if !snaps.is_empty() => {
                    let i = rnd(snaps.len() as u64) as usize;
                    let (name, _) = snaps.remove(i);
                    q.snapshot_delete(&name).unwrap();
                }
                18 => {
                    drop(q);
                    q = Qcow2::open(&p, true).unwrap();
                }
                19 if size < 0x8000 * SS => {
                    size += (1 + rnd(0x2000)) * SS;
                    q.grow(size).unwrap();
                    model.resize(size as usize, 0);
                }
                _ => {}
            }
            if step % 20 == 0 || step == 499 {
                assert!(read(&mut q, 0, size as usize) == model, "{bits}-bit clusters, step {step}");
                for (name, saved) in &snaps {
                    let mut b = vec![0u8; saved.len()];
                    q.read_snapshot(name, 0, &mut b, &mut zeros).unwrap();
                    assert!(b == *saved, "snapshot {name}, {bits}-bit clusters, step {step}");
                }
                consistent(&mut q);
                if qemu_img().is_some() {
                    q.sync().unwrap();
                    let (ok, out) = qemu(&["check", p.to_str().unwrap()]);
                    assert!(ok && out.contains("No errors"), "{bits}-bit clusters, step {step}: {out}");
                }
            }
        }
    }
}

/// An image whose L2 table holds a compressed cluster, made here from the format's encoders: it
/// is refused at open, naming the compression the header gives, with or without qemu-img.
#[test]
fn a_synthetic_compressed_cluster_is_refused_naming_the_compression() {
    let d = temp_dir("synthetic");
    for (zstd, name) in [(false, "deflate"), (true, "zstd")] {
        let p = d.join(format!("{name}.qcow2"));
        let mut q = Qcow2::create(&p, SECTORS * SS, BITS, None).unwrap();
        q.write(0, &[0x41; 100], &mut zeros).unwrap();
        // the data cluster's entry made a compressed one over the same host bytes
        let t = q.l1[0] & OFFSET_MASK;
        let Cluster::Data { offset } = Cluster::decode(q.l2[&t][0], BITS) else { panic!("a data cluster") };
        drop(q);
        let mut bytes = std::fs::read(&p).unwrap();
        let e = Cluster::Compressed { offset, len: 300 }.encode(false, BITS);
        bytes[t as usize..t as usize + 8].copy_from_slice(&e.to_be_bytes());
        if zstd {
            let mut h = Header::parse(&bytes).unwrap();
            h.incompatible_features |= fmt::incompatible::COMPRESSION_TYPE;
            h.compression = Compression::Zstd;
            bytes[..fmt::HEADER_LENGTH as usize].copy_from_slice(&h.encode());
        }
        std::fs::write(&p, &bytes).unwrap();
        for writable in [false, true] {
            let e = Qcow2::open(&p, writable).unwrap_err();
            assert_eq!(e.kind(), ErrorKind::Unsupported);
            let text = e.to_string();
            assert!(text.contains("1 compressed cluster") && text.contains(name) && text.contains("qemu-img convert"), "{text}");
        }
    }
}

/// `qemu-io`, which comes with qemu-img.
fn qemu_io(args: &[&str]) -> (bool, String) {
    let out = solstice_host::tool::Tool::QemuIo.command().args(args).output().unwrap();
    (out.status.success(), format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr)))
}

/// Images qemu made with other cluster sizes and options: the engine reads what qemu wrote,
/// writes, snapshots and releases in them, and qemu finds them clean and reads the engine's
/// bytes; the options the engine does not keep are refused by name.
#[test]
fn qemu_images_of_other_cluster_sizes_and_options() {
    if qemu_img().is_none() {
        eprintln!("no qemu-img on this host: its images are not made");
        return;
    }
    let d = temp_dir("variants");
    for (tag, opts, refused) in [
        ("c512", "cluster_size=512", None),
        ("c4k", "cluster_size=4096", None),
        ("c2m", "cluster_size=2M", None),
        ("lazy", "lazy_refcounts=on", None),
        ("zstd", "compression_type=zstd", None),
        ("rc8", "refcount_bits=8", Some("8-bit refcounts")),
        ("v2", "compat=0.10", Some("version 2")),
        ("ext", "extended_l2=on", Some("extended L2")),
    ] {
        let p = d.join(format!("{tag}.qcow2"));
        let ps = p.to_str().unwrap();
        let (ok, out) = qemu(&["create", "-q", "-f", "qcow2", "-o", opts, ps, "16M"]);
        assert!(ok, "{out}");
        let (ok, out) = qemu_io(&["-c", "write -P 0x31 0 1M", "-c", "write -P 0x32 3M 4k", "-c", "write -P 0x33 8M 64k", "-c", "write -z 8M 32k", ps]);
        assert!(ok, "{out}");
        let mut q = match (Qcow2::open(&p, true), refused) {
            (Ok(q), None) => q,
            (Err(e), Some(what)) => {
                assert!(e.to_string().contains(what), "{tag}: {e}");
                continue;
            }
            (r, _) => panic!("{tag}: {:?}", r.map(|_| ())),
        };
        assert_eq!(read(&mut q, 0, 4), vec![0x31; 4], "{tag}");
        assert_eq!(read(&mut q, 8 << 20, 32 << 10), vec![0; 32 << 10], "{tag}");
        assert_eq!(read(&mut q, (8 << 20) + (32 << 10), 4), vec![0x33; 4], "{tag}");
        q.write(1000, &[0x41; 5000], &mut zeros).unwrap();
        q.write((3 << 20) + 100, &[0; 4], &mut zeros).unwrap();
        q.write(5 << 20, &[0x42; 300], &mut zeros).unwrap();
        q.snapshot_create("e1").unwrap();
        q.write(5 << 20, &[0x43; 300], &mut zeros).unwrap();
        q.write(0, &[0; 1000], &mut zeros).unwrap();
        consistent(&mut q);
        q.sync().unwrap();
        drop(q);
        let (ok, out) = qemu(&["check", ps]);
        assert!(ok && out.contains("No errors"), "{tag}: {out}");
        let (_, out) = qemu_io(&["-r", "-c", "read -P 0x43 5M 300", "-c", "read -P 0 0 1000", "-c", "read -P 0x41 1000 5000", "-c", "read -P 0x32 3M 100", ps]);
        assert!(!out.contains("verification failed"), "{tag}: {out}");
    }
}

/// An image qemu made with zero clusters that keep their host cluster, and forty snapshots of
/// long names: the engine reads both, snapshots, deletes and applies among them, and qemu finds
/// the result clean and lists every snapshot.
#[test]
fn a_qemu_image_with_kept_zero_clusters_and_many_snapshots() {
    if qemu_img().is_none() {
        eprintln!("no qemu-img on this host: its image is not made");
        return;
    }
    let d = temp_dir("zalloc");
    let p = d.join("z.qcow2");
    let ps = p.to_str().unwrap();
    let (ok, out) = qemu(&["create", "-q", "-f", "qcow2", "-o", "cluster_size=512", ps, "4M"]);
    assert!(ok, "{out}");
    // written, then zeroed without being unmapped: the zero flag over a kept host cluster
    let (ok, out) = qemu_io(&["-c", "write -P 0x51 0 64k", "-c", "write -z 0 32k", ps]);
    assert!(ok, "{out}");
    for i in 0..40 {
        let (ok, out) = qemu(&["snapshot", "-c", &format!("snapshot-with-a-long-name-{i:03}"), ps]);
        assert!(ok, "{out}");
    }
    let mut q = Qcow2::open(&p, true).unwrap();
    assert!(matches!(q.entry_in(&q.l1.clone(), 0).unwrap(), Cluster::Zero { offset } if offset != 0));
    assert!(q.table_room > 1, "the snapshot table spans clusters");
    assert_eq!(read(&mut q, 0, 32 << 10), vec![0; 32 << 10]);
    assert_eq!(read(&mut q, 32 << 10, 4), vec![0x51; 4]);
    q.write(100, &[1, 2, 3], &mut zeros).unwrap();
    q.snapshot_delete("snapshot-with-a-long-name-005").unwrap();
    q.snapshot_create("mine").unwrap();
    q.apply("snapshot-with-a-long-name-020").unwrap();
    consistent(&mut q);
    assert_eq!(read(&mut q, 100, 3), vec![0; 3]);
    q.sync().unwrap();
    drop(q);
    let (ok, out) = qemu(&["check", ps]);
    assert!(ok && out.contains("No errors"), "{out}");
    let (_, out) = qemu(&["snapshot", "-l", ps]);
    assert_eq!(out.matches("snapshot-with-a-long-name-").count(), 39, "{out}");
    assert!(out.contains("mine"), "{out}");
}

/// An image qemu made with a persistent bitmap and snapshots: the engine clears the bitmaps'
/// autoclear bit, as a writer that does not keep them must, and releases their clusters, so
/// qemu finds the image clean and reads the engine's bytes.
#[test]
fn a_qemu_image_with_a_bitmap_has_it_released_when_opened_to_write() {
    if qemu_img().is_none() {
        eprintln!("no qemu-img on this host: its image is not made");
        return;
    }
    let d = temp_dir("bitmap");
    let p = d.join("q.qcow2");
    let ps = p.to_str().unwrap();
    let (ok, out) = qemu(&["create", "-q", "-f", "qcow2", ps, "4M"]);
    assert!(ok, "{out}");
    let (ok, out) = qemu_io(&["-c", "write -P 0x61 0 1M", "-c", "write -z 2M 64k", ps]);
    assert!(ok, "{out}");
    for args in [&["bitmap", "--add", ps, "bm0"][..], &["snapshot", "-c", "q1", ps][..]] {
        let (ok, out) = qemu(args);
        assert!(ok, "{out}");
    }
    let (ok, out) = qemu_io(&["-c", "write -P 0x62 512k 4k", ps]);
    assert!(ok, "{out}");
    let (ok, out) = qemu(&["snapshot", "-c", "q2", ps]);
    assert!(ok, "{out}");
    let mut q = Qcow2::open(&p, true).unwrap();
    consistent(&mut q);
    assert_eq!(read(&mut q, 512 << 10, 4), vec![0x62; 4]);
    q.write(10, &[0xAB; 3], &mut zeros).unwrap();
    q.write(2 << 20, &[0xCD; 3], &mut zeros).unwrap();
    q.snapshot_create("mine").unwrap();
    q.snapshot_delete("q1").unwrap();
    q.write(20, &[0xEF; 3], &mut zeros).unwrap();
    q.apply("q2").unwrap();
    consistent(&mut q);
    q.sync().unwrap();
    drop(q);
    let (ok, out) = qemu(&["check", ps]);
    assert!(ok && out.contains("No errors"), "{out}");
    let (_, out) = qemu_io(&["-r", "-c", "read -P 0x62 512k 4k", "-c", "read -P 0x61 0 4k", ps]);
    assert!(!out.contains("verification failed"), "{out}");
}

/// The cluster past the last one counted.
fn next_free(q: &Qcow2) -> u64 {
    q.refs.iter().rposition(|c| *c != 0).map_or(1, |i| i as u64 + 1)
}

/// What a plain `qemu-img check` calls an error, but for COPIED flags that disagree with leaked
/// counts; nothing without qemu-img.
fn qemu_errors(p: &Path) -> Vec<String> {
    if qemu_img().is_none() {
        return Vec::new();
    }
    let (_, plain) = qemu(&["check", p.to_str().unwrap()]);
    plain.lines().filter(|l| l.starts_with("ERROR") && !l.starts_with("ERROR OFLAG_COPIED")).map(String::from).collect()
}

/// A new refcount block placed in a hole low in a block that is on the file already: the block
/// that covers it has its count before the refcount table names it, at whichever write the
/// process stops.
#[test]
fn a_new_refcount_block_in_a_hole_is_counted_before_it_is_named() {
    let d = temp_dir("hole");
    let base = d.join("base.qcow2");
    let cs = 512u64;
    let mut q = Qcow2::create(&base, 32 << 20, 9, None).unwrap();
    let mut i = 0;
    while next_free(&q) < 250 {
        q.write(i * cs, &pattern(i, cs), &mut zeros).unwrap();
        i += 1;
    }
    // a hole low in block 0, where the snapshot's new block goes
    q.write(5 * cs, &vec![0u8; cs as usize], &mut zeros).unwrap();
    q.sync().unwrap();
    drop(q);
    let mut bad = Vec::new();
    for n in 0.. {
        let p = d.join(format!("t{n}.qcow2"));
        std::fs::copy(&base, &p).unwrap();
        let mut q = Qcow2::open(&p, true).unwrap();
        FAULT.with(|f| f.set(Some(n)));
        let r = q.snapshot_create("s");
        FAULT.with(|f| f.set(None));
        drop(q);
        if r.is_ok() {
            break;
        }
        let mut q = Qcow2::open(&p, false).unwrap();
        let short: Vec<_> = q.check().unwrap().into_iter().filter(|(_, has, should)| has < should).collect();
        let qe = qemu_errors(&p);
        if !short.is_empty() || !qe.is_empty() {
            bad.push(format!("stopped at write {n}: counted short {short:x?}, qemu-img {qe:?}"));
        }
        drop(q);
        std::fs::remove_file(&p).unwrap();
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

/// A refcount block made while the refcount table moves under it (its own count needs a block
/// past the old table), and a write of it fails: the process closes the image, and the moved table on the
/// file names no block that was not written, so the next open uses no cluster twice.
#[test]
fn a_failed_block_write_while_the_table_moves_leaves_no_block_named_unwritten() {
    let d = temp_dir("rtmove");
    let base = d.join("base.qcow2");
    let cs = 512u64;
    let per = cs / 2;
    let mut q = Qcow2::create(&base, 16 << 20, 9, None).unwrap();
    let limit = q.rt.len() as u64 * per;
    let mut i = 0;
    while next_free(&q) < limit - per - 40 {
        q.write(i * cs, &pattern(i, cs), &mut zeros).unwrap();
        i += 1;
    }
    let written = i;
    // an L1 table that ends exactly at the end of what the first table counts
    let n = limit - next_free(&q);
    assert!(n > per && !q.has_block(q.rt.len() as u64 - 1));
    let new_size = n * 64 * 64 * cs;
    q.sync().unwrap();
    drop(q);
    let mut bad = Vec::new();
    for f in 0.. {
        let p = d.join(format!("t{f}.qcow2"));
        std::fs::copy(&base, &p).unwrap();
        let mut q = Qcow2::open(&p, true).unwrap();
        FAULT.with(|x| x.set(Some(f)));
        let r = q.grow(new_size);
        FAULT.with(|x| x.set(None));
        if r.is_ok() {
            assert!(q.h.refcount_table_clusters > 1, "the table moved");
            break;
        }
        // the process closes the image; the next one writes on, and makes a snapshot -- the
        // dirty bit the failure left cleared by hand, so that what the file says is what is
        // tested, not its repair
        q.sync().unwrap();
        drop(q);
        let mut bytes = std::fs::read(&p).unwrap();
        bytes[72 + 7] &= !1;
        std::fs::write(&p, &bytes).unwrap();
        let mut q = Qcow2::open(&p, true).unwrap();
        for j in written..written + 600 {
            q.write(j * cs, &pattern(j + 7, cs), &mut zeros).unwrap();
        }
        q.snapshot_create("later").unwrap();
        q.sync().unwrap();
        drop(q);
        let mut q = Qcow2::open(&p, false).unwrap();
        let short: Vec<_> = q.check().unwrap().into_iter().filter(|(_, h, s)| h < s).collect();
        let wrong = (written..written + 600).filter(|j| read(&mut q, j * cs, cs as usize) != pattern(j + 7, cs)).count();
        let qe = qemu_errors(&p);
        if !short.is_empty() || !qe.is_empty() || wrong > 0 {
            bad.push(format!("failed at write {f}: counted short {:x?}, qemu-img {qe:?}, {wrong} cluster(s) read wrong", &short[..short.len().min(3)]));
        }
        drop(q);
        std::fs::remove_file(&p).unwrap();
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

/// A qcow2 image over a backing file, with a persistent bitmap, opened as a DASD image to write:
/// refused before anything is written, so its bitmaps and their autoclear bit are as they were.
#[test]
fn a_refused_image_is_not_written_first() {
    if qemu_img().is_none() {
        eprintln!("no qemu-img on this host: its overlay is not made");
        return;
    }
    let d = temp_dir("refusedrw");
    let base = d.join("base.qcow2");
    let top = d.join("top.qcow2");
    for args in [
        &["create", "-q", "-f", "qcow2", base.to_str().unwrap(), "4M"][..],
        &["create", "-q", "-f", "qcow2", "-b", base.to_str().unwrap(), "-F", "qcow2", top.to_str().unwrap()][..],
        &["bitmap", "--add", top.to_str().unwrap(), "bm0"][..],
    ] {
        let (ok, out) = qemu(args);
        assert!(ok, "{out}");
    }
    let before = std::fs::read(&top).unwrap();
    assert!(crate::dasd::Store::open(&top, true).is_err(), "refused");
    assert!(std::fs::read(&top).unwrap() == before, "the refused image is as it was");
}

/// An image opened to read only, as a store or as a DASD image, is left byte for byte as it was:
/// a qemu image with a bitmap keeps it, and a write is refused.
#[test]
fn a_read_only_open_changes_nothing() {
    if qemu_img().is_none() {
        eprintln!("no qemu-img on this host: its image is not made");
        return;
    }
    let d = temp_dir("readonly");
    let p = d.join("q.qcow2");
    let ps = p.to_str().unwrap();
    let (ok, out) = qemu(&["create", "-q", "-f", "qcow2", ps, "4M"]);
    assert!(ok, "{out}");
    let (ok, out) = qemu_io(&["-c", "write -P 0x61 0 1M", ps]);
    assert!(ok, "{out}");
    let (ok, out) = qemu(&["bitmap", "--add", ps, "bm0"]);
    assert!(ok, "{out}");
    let before = std::fs::read(&p).unwrap();
    let mut s = crate::dasd::Store::open_read_only(&p).unwrap();
    let mut b = [0u8; 4];
    s.read_at(0, &mut b).unwrap();
    assert_eq!(b, [0x61; 4]);
    assert!(s.write_at(0, &[1]).is_err());
    drop(s);
    let g = crate::traits::DiskGeometry { sectors: 0x4000, sector_size: 520, header_bytes: 8 };
    let mut img = crate::dasd::DasdImage::open_read_only(&p, g).unwrap();
    img.read_at(0, &mut b).unwrap();
    assert_eq!(b, [0x61; 4]);
    assert_eq!(img.write_at(0, &[1]).unwrap_err().kind(), ErrorKind::PermissionDenied);
    assert!(img.clear(0, 520).is_err());
    img.sync().unwrap();
    drop(img);
    assert!(std::fs::read(&p).unwrap() == before, "the image is as it was");
    assert!(!crate::dasd::generation_path(&p).exists(), "no generation bumped");
    assert!(crate::dasd::DasdImage::open_read_only(&d.join("none.qcow2"), g).is_err(), "never made");
}

/// A snapshot delete or create whose snapshot table write fails leaves the table in memory as the
/// file has it: a later create keeps the entry a failed delete left, and the image checks clean;
/// a create failed at each of its writes in turn reaches the writes past the header, where the
/// snapshot is made and stays.
#[test]
fn a_failed_snapshot_table_write_leaves_memory_as_the_file() {
    let d = temp_dir("snapfail");
    let p = d.join("q.qcow2");
    let mut q = Qcow2::create(&p, 4 << 20, 12, None).unwrap();
    q.write(0, &[1; 100_000], &mut zeros).unwrap();
    q.snapshot_create("a").unwrap();
    q.write(0, &[2; 100_000], &mut zeros).unwrap();
    let names = |q: &Qcow2| q.snapshots().into_iter().map(|s| s.name).collect::<Vec<_>>();
    let on_file = |p: &Path| names(&Qcow2::open(p, false).unwrap());
    // the delete stopped at its first write, the table's header: the snapshot stays
    FAULT.with(|x| x.set(Some(0)));
    assert!(q.snapshot_delete("a").is_err());
    FAULT.with(|x| x.set(None));
    assert_eq!((names(&q), on_file(&p)), (vec!["a".to_string()], vec!["a".to_string()]));
    q.snapshot_create("b").unwrap();
    consistent(&mut q);
    q.sync().unwrap();
    drop(q);
    let mut q = Qcow2::open(&p, false).unwrap();
    assert_eq!(names(&q), ["a", "b"]);
    assert_eq!(read(&mut q, 0, 4), vec![2; 4]);
    let mut b = vec![0u8; 4];
    q.read_snapshot("a", 0, &mut b, &mut zeros).unwrap();
    assert_eq!(b, vec![1; 4]);
    drop(q);
    if qemu_img().is_some() {
        let (ok, out) = qemu(&["check", p.to_str().unwrap()]);
        assert!(ok && out.contains("No errors"), "{out}");
    }
    // the failed delete stopped at its first write, the dirty bit's: the image is clean and whole
    assert_eq!(Qcow2::repair(&p, false).unwrap(), Repair::default());
    // a create stopped at each of its writes in turn: memory lists what the file does
    let mut q = Qcow2::open(&p, true).unwrap();
    for n in 0.. {
        FAULT.with(|x| x.set(Some(n)));
        let r = q.snapshot_create("x");
        FAULT.with(|x| x.set(None));
        assert_eq!(names(&q), on_file(&p), "the create stopped at write {n}");
        at_worst_leaks(&mut q);
        if r.is_ok() {
            panic!("the create succeeded before a write past the header failed it");
        }
        if q.find("x").is_some() {
            // failed past the header: made, and kept
            break;
        }
    }
}

/// A refcount table that doubled would pass the largest the format's readers accept grows to
/// that largest one instead, when it is enough; an entry past it is refused.
#[test]
fn the_refcount_table_grows_to_the_formats_limit_and_no_further() {
    let d = temp_dir("rtlimit");
    let p = d.join("disk.qcow2");
    let mut q = Qcow2::create(&p, 1 << 20, 9, None).unwrap();
    let most = fmt::MAX_REFCOUNT_TABLE_BYTES / 8;
    // a table of more than half the limit, as the image would have it
    q.rt.resize(most as usize / 2 + 1000, 0);
    q.grow_refcount_table(most / 2 + 1000).unwrap();
    assert_eq!(q.rt.len() as u64, most, "clamped to the limit");
    assert_eq!(u64::from(q.h.refcount_table_clusters) * 512, fmt::MAX_REFCOUNT_TABLE_BYTES);
    let e = q.grow_refcount_table(most).unwrap_err();
    assert!(e.to_string().contains("outgrown"), "{e}");
}

/// What the engine would write past the format's bounds is refused, and what it reads past the
/// file is the file cut short: a snapshot name longer than its 16-bit length, a snapshot table
/// longer than open reads, a table past the end of the file, an entry naming a host cluster past
/// it.
#[test]
fn bounds_the_engine_writes_and_reads_within() {
    let d = temp_dir("bounds6");
    let p = d.join("disk.qcow2");
    let mut q = Qcow2::create(&p, 1 << 20, BITS, None).unwrap();
    q.write(0, &[1; 100], &mut zeros).unwrap();
    let e = q.snapshot_create(&"n".repeat(70_000)).unwrap_err();
    assert_eq!(e.kind(), ErrorKind::InvalidInput, "{e}");
    q.snapshot_create("s").unwrap();
    let mut long = q.snapshots.clone();
    let mut one = long[0].clone();
    one.name = "n".repeat(65_000);
    long.extend(std::iter::repeat(one).take(1040));
    let e = q.write_snapshot_table(long).unwrap_err();
    assert!(e.to_string().contains("snapshot table of"), "{e}");
    assert_eq!(q.snapshots().len(), 1);
    consistent(&mut q);
    q.sync().unwrap();
    let t = q.l1[0] & OFFSET_MASK;
    drop(q);
    let made = std::fs::read(&p).unwrap();

    // the snapshot table at the end of the file, more entries than are there
    let tail = Qcow2::open(&p, false).map(|q| q.h.snapshots_offset).unwrap();
    let table = made[tail as usize..tail as usize + 64].to_vec();
    let mut bytes = made.clone();
    let at = fmt::div_ceil(bytes.len() as u64, 1 << BITS) << BITS;
    bytes.resize(at as usize, 0);
    bytes.extend_from_slice(&table);
    bytes[60..64].copy_from_slice(&3u32.to_be_bytes());
    bytes[64..72].copy_from_slice(&at.to_be_bytes());
    std::fs::write(&p, &bytes).unwrap();
    let e = Qcow2::open(&p, false).unwrap_err();
    assert!(e.to_string().contains("cut short"), "{e}");

    // an L2 entry naming a host cluster far past the file
    let mut bytes = made.clone();
    let far = (1u64 << 52) | OFLAG_COPIED;
    bytes[t as usize..t as usize + 8].copy_from_slice(&far.to_be_bytes());
    std::fs::write(&p, &bytes).unwrap();
    let e = Qcow2::open(&p, false).unwrap_err();
    assert_eq!(e.kind(), ErrorKind::InvalidData);
    assert!(e.to_string().contains("past the end of the file"), "{e}");
}

/// One change made to an image, for a test to fail at each of its writes.
type Change = fn(&mut Qcow2) -> io::Result<()>;

/// Snapshot `name` as it reads, whole.
fn snap_bytes(q: &mut Qcow2, name: &str) -> Vec<u8> {
    let n = q.find(name).unwrap().disk_size as usize;
    let mut b = vec![0u8; n];
    q.read_snapshot(name, 0, &mut b, &mut zeros).unwrap();
    b
}

fn active_bytes(q: &mut Qcow2) -> Vec<u8> {
    let mut b = vec![0u8; q.size() as usize];
    q.read(0, &mut b, &mut zeros).unwrap();
    b
}

/// The clusters the file at `p` counts short of what refers to them.
fn short_on_file(p: &Path) -> Vec<(u64, u16, u16)> {
    let mut q = Qcow2::open(p, false).unwrap();
    q.check().unwrap().into_iter().filter(|(_, h, s)| h < s).collect()
}

/// A snapshot create whose write fails once the header names the new snapshot table (the old
/// table's release, the counts flushed after) has made the snapshot: nothing of it is rolled
/// back, the handle goes on, and a write over the guest copies the snapshot's clusters rather
/// than writing them in place.  The file opens, the snapshot reads as it was taken, and no
/// cluster is counted short.
#[test]
fn a_snapshot_create_failing_after_the_header_has_made_the_snapshot() {
    let d = temp_dir("createpost");
    let mut bad = Vec::new();
    for n in 0.. {
        let p = d.join(format!("t{n}.qcow2"));
        let mut q = Qcow2::create(&p, 1 << 20, 12, None).unwrap();
        for i in 0..16u64 {
            q.write(i * 4096, &[0x10 + i as u8; 4096], &mut zeros).unwrap();
        }
        q.snapshot_create("first").unwrap();
        q.sync().unwrap();
        let before = active_bytes(&mut q);
        FAULT.with(|f| f.set(Some(n)));
        let r = q.snapshot_create("s");
        FAULT.with(|f| f.set(None));
        if r.is_ok() {
            break;
        }
        let exists = q.find("s").is_some();
        for i in 0..16u64 {
            q.write(i * 4096, &[0xEE; 4096], &mut zeros).unwrap();
        }
        let _ = q.sync();
        drop(q);
        let mut q = match Qcow2::open(&p, false) {
            Ok(q) => q,
            Err(e) => {
                bad.push(format!("failed at write {n} (in memory {exists}): the image no longer opens: {e}"));
                continue;
            }
        };
        let on_file = q.find("s").is_some();
        if on_file != exists {
            bad.push(format!("failed at write {n}: the snapshot in memory {exists}, on the file {on_file}"));
        }
        let lost = on_file && snap_bytes(&mut q, "s") != before;
        drop(q);
        let short = short_on_file(&p);
        if lost || !short.is_empty() {
            bad.push(format!("failed at write {n} (on file {on_file}): the snapshot changed {lost}, counted short {:x?}", &short[..short.len().min(4)]));
        }
        std::fs::remove_file(&p).unwrap();
    }
    let _ = std::fs::remove_dir_all(&d);
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

/// Every kind of change failed at each of its writes in turn, and the handle goes on (as it
/// does after a transient error): more writes and a snapshot, then a sync.  Every snapshot made
/// before reads as it did, the one made after as it was taken, and the file counts no cluster
/// short.
#[test]
fn every_change_failed_at_any_write_and_the_handle_goes_on() {
    let d = temp_dir("goeson");
    let mut bad = Vec::new();
    let ops: [(&str, Change); 6] = [
        ("create", |q| q.snapshot_create("new").map(|_| ())),
        ("delete", |q| q.snapshot_delete("a")),
        ("apply", |q| q.apply("a")),
        ("reset", |q| q.reset(2 << 20)),
        ("grow", |q| q.grow(64 << 20)),
        ("write", |q| q.write(100_000, &[0x77; 70_000], &mut zeros)),
    ];
    for (name, op) in ops {
        for n in 0.. {
            let p = d.join(format!("{name}{n}.qcow2"));
            let mut q = Qcow2::create(&p, 2 << 20, 12, None).unwrap();
            q.write(0, &[0x11; 300_000], &mut zeros).unwrap();
            q.snapshot_create("a").unwrap();
            q.write(50_000, &[0x22; 100_000], &mut zeros).unwrap();
            q.snapshot_create("b").unwrap();
            q.write(150_000, &[0x33; 100_000], &mut zeros).unwrap();
            q.sync().unwrap();
            let (sa, sb) = (snap_bytes(&mut q, "a"), snap_bytes(&mut q, "b"));
            FAULT.with(|f| f.set(Some(n)));
            let r = op(&mut q);
            FAULT.with(|f| f.set(None));
            if r.is_ok() {
                break;
            }
            let goes_on = (|| -> io::Result<()> {
                q.write(0, &[0x99; 400_000], &mut zeros)?;
                q.snapshot_create("after")?;
                q.write(0, &[0x98; 400_000], &mut zeros)?;
                q.sync()
            })();
            drop(q);
            let mut q = match Qcow2::open(&p, false) {
                Ok(q) => q,
                Err(e) => {
                    bad.push(format!("{name} failed at write {n}: the image no longer opens: {e}"));
                    continue;
                }
            };
            let mut why = Vec::new();
            if let Err(e) = goes_on {
                why.push(format!("went on with an error: {e}"));
            }
            for (s, want) in [("a", &sa), ("b", &sb)] {
                if q.find(s).is_some() && &snap_bytes(&mut q, s) != want {
                    why.push(format!("snapshot {s} reads changed"));
                }
            }
            if q.find("after").is_none() || snap_bytes(&mut q, "after")[..400_000] != vec![0x99; 400_000][..] {
                why.push("the snapshot made after does not read as taken".into());
            }
            if read(&mut q, 0, 400_000) != vec![0x98; 400_000] {
                why.push("the guest does not read as last written".into());
            }
            drop(q);
            let short = short_on_file(&p);
            if !short.is_empty() {
                why.push(format!("counted short on file {:x?}", &short[..short.len().min(3)]));
            }
            if !why.is_empty() {
                bad.push(format!("{name} failed at write {n}: {}", why.join("; ")));
            }
            std::fs::remove_file(&p).unwrap();
        }
    }
    let _ = std::fs::remove_dir_all(&d);
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

/// An image whose counts are short of its tables (as a writer with lazy refcounts leaves it),
/// marked dirty: a writable open is refused and writes nothing -- in particular the file is not
/// cut short past its last counted cluster, which would drop the guest's data -- and a repair
/// raises the counts and keeps the data.
#[test]
fn a_refused_writable_open_of_an_image_counted_short_writes_nothing() {
    let d = temp_dir("shortopen");
    let p = d.join("lazy.qcow2");
    let mut q = Qcow2::create(&p, 4 << 20, 12, None).unwrap();
    q.write(0, &[0x5A; 300_000], &mut zeros).unwrap();
    let block = q.rt[0];
    drop(q);
    let mut b = std::fs::read(&p).unwrap();
    // every count past the image's first four clusters zeroed, and the dirty bit set
    for i in 4..(4096 / 2) {
        b[block as usize + i * 2..block as usize + i * 2 + 2].fill(0);
    }
    b[72 + 7] |= 1;
    std::fs::write(&p, &b).unwrap();
    for _ in 0..2 {
        assert!(Qcow2::open(&p, true).unwrap_err().to_string().contains("dirty"));
        assert!(crate::dasd::Store::open(&p, true).is_err());
        assert!(std::fs::read(&p).unwrap() == b, "a refused open changed the file");
    }
    assert!(Qcow2::repair(&p, true).unwrap().short > 0);
    assert!(std::fs::read(&p).unwrap() == b, "a dry run changed the file");
    let r = Qcow2::repair(&p, false).unwrap();
    assert!(r.was_dirty && r.short > 0, "{r:?}");
    let mut q = Qcow2::open(&p, true).unwrap();
    consistent(&mut q);
    assert_eq!(read(&mut q, 0, 300_000), vec![0x5A; 300_000]);
    drop(q);
    let _ = std::fs::remove_dir_all(&d);
}

/// The same with an image qemu left dirty, its refcounts lazy and the process killed: refused,
/// the file byte for byte as it was, and `qemu-img check -r all` still brings back every byte.
#[test]
fn a_refused_writable_open_of_a_lazy_refcounts_image_from_qemu_writes_nothing() {
    if qemu_img().is_none() {
        eprintln!("no qemu-img on this host: its image is not made");
        return;
    }
    let d = temp_dir("lazyqemu");
    let p = d.join("lazy.qcow2");
    let ps = p.to_str().unwrap();
    let (ok, out) = qemu(&["create", "-q", "-f", "qcow2", "-o", "lazy_refcounts=on", ps, "64M"]);
    assert!(ok, "{out}");
    // killed by its own signal, so that it leaves the image dirty (and no core file)
    let _ = qemu_io(&["-c", "write -P 0x5a 0 8M", "-c", "sigraise 9", ps]);
    let before = std::fs::read(&p).unwrap();
    assert!(Qcow2::open(&p, false).unwrap().is_dirty(), "qemu left it dirty");
    assert!(Qcow2::open(&p, true).is_err());
    assert!(crate::dasd::Store::open(&p, true).is_err());
    assert!(std::fs::read(&p).unwrap() == before, "a refused open changed the file");
    let (_, out) = qemu(&["check", "-r", "all", ps]);
    let (ok, read) = qemu_io(&["-r", "-c", "read -P 0x5a 0 8M", ps]);
    assert!(ok && !read.contains("Pattern verification failed"), "{out}\n{read}");
    let _ = std::fs::remove_dir_all(&d);
}

/// The dirty bit costs an operation that changes the image's structure two writes of the
/// header's feature bits, one to set it and one to clear it, whatever the operation does; a
/// guest write into a cluster of the image's own writes none.  Between operations the file is
/// clean.
#[test]
fn the_dirty_bit_is_set_and_cleared_once_by_each_operation() {
    let d = temp_dir("bitcost");
    let p = d.join("q.qcow2");
    let mut q = Qcow2::create(&p, 4 << 20, 12, None).unwrap();
    let on_file = |p: &Path| Qcow2::open(p, false).unwrap().is_dirty();
    let ops: [(&str, u64, Change); 11] = [
        ("a write into new clusters", 2, |q| q.write(0, &[1; 100_000], &mut zeros)),
        ("a write into the image's own clusters", 0, |q| q.write(4096, &[2; 50_000], &mut zeros)),
        ("a blank write over a hole", 0, |q| q.write(2 << 20, &[0; 9000], &mut zeros)),
        ("a snapshot made", 2, |q| q.snapshot_create("a").map(|_| ())),
        ("a write copying shared clusters", 2, |q| q.write(0, &[3; 10_000], &mut zeros)),
        ("a cluster written blank and released", 2, |q| q.write(0, &[0; 4096], &mut zeros)),
        ("a snapshot applied", 2, |q| q.apply("a")),
        ("the guest grown, its L1 table moved", 2, |q| q.grow(64 << 20)),
        ("a snapshot deleted", 2, |q| q.snapshot_delete("a")),
        ("the guest reset", 2, |q| q.reset(64 << 20)),
        ("a sync of a clean image", 0, |q| q.sync()),
    ];
    for (what, want, op) in ops {
        let before = BIT_WRITES.with(|c| c.get());
        op(&mut q).unwrap();
        let n = BIT_WRITES.with(|c| c.get()) - before;
        assert_eq!(n, want, "{what}: {n} writes of the feature bits");
        assert!(!q.is_dirty() && !on_file(&p), "{what}: clean once it is done");
    }
    drop(q);
    let _ = std::fs::remove_dir_all(&d);
}

/// While a run holds a DASD image and has written to it, a second reader (`info`, a boot's
/// check of its configuration) finds it clean, not left mid-update.
#[test]
fn a_running_image_reads_as_clean_between_writes() {
    let d = temp_dir("running");
    let p = d.join("dasd0.qcow2");
    let g = crate::DiskGeometry { sectors: 0x1000, sector_size: 520, header_bytes: 8 };
    let mut img = crate::dasd::DasdImage::open(&p, g, false).unwrap();
    img.write_at(0, &[1; 520]).unwrap();
    img.write_at(0x100 * 520, &[2; 5200]).unwrap();
    assert!(!crate::dasd::Store::open_read_only(&p).unwrap().is_dirty(), "a running image read as left mid-update");
    drop(img);
    let _ = std::fs::remove_dir_all(&d);
}

/// A refcount table entry naming, as a refcount block, a cluster that holds the guest's data:
/// the repair moves the block to a cluster of its own and keeps the data, as `qemu-img check -r
/// all` does, and the repaired image checks clean.
#[test]
fn a_repair_moves_a_refcount_block_off_the_guests_data() {
    let d = temp_dir("sharedblock");
    let p = d.join("x.qcow2");
    let mut q = Qcow2::create(&p, 4 << 20, 12, None).unwrap();
    q.write(0, &[0xAB; 4096], &mut zeros).unwrap();
    let Cluster::Data { offset } = ({
        let l1 = q.l1.clone();
        q.entry_in(&l1, 0).unwrap()
    }) else { panic!("written") };
    let rt_at = q.h.refcount_table_offset;
    drop(q);
    let mut b = std::fs::read(&p).unwrap();
    // the table's second entry (a block for clusters nothing uses) names the data cluster
    b[rt_at as usize + 8..rt_at as usize + 16].copy_from_slice(&offset.to_be_bytes());
    b[72 + 7] |= 1;
    std::fs::write(&p, &b).unwrap();
    if qemu_img().is_some() {
        let c = d.join("qemu.qcow2");
        std::fs::copy(&p, &c).unwrap();
        let (_, out) = qemu(&["check", "-r", "all", c.to_str().unwrap()]);
        let (ok, read) = qemu_io(&["-r", "-c", "read -P 0xab 0 4096", c.to_str().unwrap()]);
        assert!(ok && !read.contains("Pattern verification failed"), "qemu keeps the data:\n{out}\n{read}");
    }
    let dry = Qcow2::repair(&p, true).unwrap();
    assert_eq!(dry.moved, 1, "{dry:?}");
    assert!(dry.line(true).contains("1 refcount block(s) on a cluster other data uses would be moved"), "{}", dry.line(true));
    assert!(std::fs::read(&p).unwrap() == b, "a dry run changes nothing");
    let r = Qcow2::repair(&p, false).unwrap();
    assert_eq!(r.moved, 1, "{r:?}");
    let mut q = Qcow2::open(&p, true).unwrap();
    assert_eq!(read(&mut q, 0, 4096), vec![0xAB; 4096], "the guest's data kept");
    assert!(q.rt.iter().all(|o| *o != offset), "no block on the data cluster");
    consistent(&mut q);
    drop(q);
    if qemu_img().is_some() {
        let (ok, out) = qemu(&["check", p.to_str().unwrap()]);
        assert!(ok && out.contains("No errors"), "{out}");
    }
    // a refcount table on a cluster the guest's data uses is refused, nothing written
    let mut q = Qcow2::open(&p, true).unwrap();
    q.write(8192, &[0xCD; 4096], &mut zeros).unwrap();
    let Cluster::Data { offset } = ({
        let l1 = q.l1.clone();
        q.entry_in(&l1, 2).unwrap()
    }) else { panic!("written") };
    drop(q);
    let mut b = std::fs::read(&p).unwrap();
    b[48..56].copy_from_slice(&offset.to_be_bytes());
    let table = b[rt_at as usize..rt_at as usize + 4096].to_vec();
    b[offset as usize..offset as usize + 4096].copy_from_slice(&table);
    b[72 + 7] |= 1;
    std::fs::write(&p, &b).unwrap();
    let e = Qcow2::repair(&p, false).unwrap_err();
    assert!(e.to_string().contains("refcount table's cluster"), "{e}");
    assert!(std::fs::read(&p).unwrap() == b, "a refused repair changes nothing");
    let _ = std::fs::remove_dir_all(&d);
}

/// A repair of a whole image writes nothing: the file, and its modification time, are as they
/// were, and a qemu image's persistent bitmap is kept.
#[test]
fn a_repair_with_nothing_to_repair_writes_nothing() {
    let d = temp_dir("wholerepair");
    let p = d.join("w.qcow2");
    let mut q = Qcow2::create(&p, 1 << 20, 12, None).unwrap();
    q.write(0, &[1; 10_000], &mut zeros).unwrap();
    q.snapshot_create("a").unwrap();
    q.write(0, &[2; 5_000], &mut zeros).unwrap();
    drop(q);
    let mut images = vec![p.clone()];
    if qemu_img().is_some() {
        let b = d.join("bitmap.qcow2");
        let bs = b.to_str().unwrap();
        for args in [&["create", "-q", "-f", "qcow2", bs, "4M"][..], &["bitmap", "--add", bs, "bm0"][..]] {
            let (ok, out) = qemu(args);
            assert!(ok, "{out}");
        }
        images.push(b);
    }
    for p in images {
        let (m0, b0) = (std::fs::metadata(&p).unwrap().modified().unwrap(), std::fs::read(&p).unwrap());
        std::thread::sleep(std::time::Duration::from_millis(20));
        let r = Qcow2::repair(&p, false).unwrap();
        assert!(!r.changed(), "{r:?}");
        assert!(r.line(false).contains("nothing to repair"));
        assert!(std::fs::read(&p).unwrap() == b0, "{}: the file changed", p.display());
        assert_eq!(std::fs::metadata(&p).unwrap().modified().unwrap(), m0, "{}: its modification time moved", p.display());
    }
    let _ = std::fs::remove_dir_all(&d);
}

/// A refcount table entry naming a block past the end of the file is refused as damage, to read
/// and to repair alike, not read as a block of zeros.
#[test]
fn a_refcount_block_past_the_end_of_the_file_is_refused_as_damaged() {
    let d = temp_dir("blockpast");
    let p = d.join("x.qcow2");
    let mut q = Qcow2::create(&p, 4 << 20, 12, None).unwrap();
    q.write(0, &[1; 4096], &mut zeros).unwrap();
    let rt_at = q.h.refcount_table_offset;
    drop(q);
    let mut b = std::fs::read(&p).unwrap();
    let past = (b.len() as u64 + (16 << 12)).to_be_bytes();
    b[rt_at as usize + 8..rt_at as usize + 16].copy_from_slice(&past);
    std::fs::write(&p, &b).unwrap();
    for e in [Qcow2::open(&p, false).unwrap_err(), Qcow2::repair(&p, true).unwrap_err(), Qcow2::repair(&p, false).unwrap_err()] {
        assert_eq!(e.kind(), ErrorKind::InvalidData);
        assert!(e.to_string().contains("refcount block") && e.to_string().contains("damaged"), "{e}");
    }
    assert!(std::fs::read(&p).unwrap() == b, "nothing written");
    let _ = std::fs::remove_dir_all(&d);
}

/// The largest refcount table the format allows, its last entry used: what is set aside for the
/// counts follows what is counted, not the 2^35 clusters such a table reaches.  A block there
/// that counts something is damage; one of zeros counts nothing, and the image is used as it is.
#[test]
fn a_far_refcount_table_entry_asks_for_no_memory() {
    let d = temp_dir("rtfar");
    let p = d.join("x.qcow2");
    let (cs, rt_len) = (1u64 << 16, 8usize << 20);
    let mut q = Qcow2::create(&p, 4 << 20, 16, None).unwrap();
    q.write(0, &[1; 4096], &mut zeros).unwrap();
    let block = q.rt[0];
    drop(q);
    let good = std::fs::read(&p).unwrap();
    let end = fmt::div_ceil(good.len() as u64, cs) as usize * cs as usize;
    let image = |far: u64| {
        let mut b = good.clone();
        b.resize(end + rt_len + cs as usize, 0);
        b[end..end + 8].copy_from_slice(&block.to_be_bytes());
        b[end + rt_len - 8..end + rt_len].copy_from_slice(&far.to_be_bytes());
        b[at::REFCOUNT_TABLE_OFFSET as usize..][..8].copy_from_slice(&(end as u64).to_be_bytes());
        b[at::REFCOUNT_TABLE_OFFSET as usize + 8..][..4].copy_from_slice(&((rt_len as u64 / cs) as u32).to_be_bytes());
        b
    };

    std::fs::write(&p, image(block)).unwrap();
    let e = Qcow2::open(&p, false).unwrap_err();
    assert_eq!(e.kind(), ErrorKind::InvalidData);
    assert!(e.to_string().contains("far past the end of the file"), "{e}");

    // the entry's block the zeros after the table
    std::fs::write(&p, image((end + rt_len) as u64)).unwrap();
    let mut q = Qcow2::open(&p, false).unwrap();
    assert_eq!(q.refs.len() as u64, q.per_block(), "one block's counts");
    assert_eq!(read(&mut q, 0, 4096), vec![1; 4096]);
    drop(q);
    Qcow2::repair(&p, false).unwrap();
    let mut q = Qcow2::open(&p, true).unwrap();
    q.write(1 << 20, &[2; 4096], &mut zeros).unwrap();
    consistent(&mut q);
    drop(q);

    // more blocks named than the file has clusters
    let mut b = image(block);
    for e in b[end..end + rt_len].chunks_exact_mut(8) {
        e.copy_from_slice(&block.to_be_bytes());
    }
    std::fs::write(&p, &b).unwrap();
    let e = Qcow2::open(&p, false).unwrap_err();
    assert!(e.to_string().contains("refcount blocks in a file of"), "{e}");
    let _ = std::fs::remove_dir_all(&d);
}

/// A header naming its refcount table, or its active L1 table, past the end of the file is
/// refused as damage, not read as a table of nothing.
#[test]
fn a_table_past_the_end_of_the_file_is_refused_as_damaged() {
    let d = temp_dir("tablepast");
    let p = d.join("x.qcow2");
    let mut q = Qcow2::create(&p, 4 << 20, 12, None).unwrap();
    q.write(0, &[1; 4096], &mut zeros).unwrap();
    drop(q);
    let good = std::fs::read(&p).unwrap();
    for (field, what) in [(at::REFCOUNT_TABLE_OFFSET, "refcount table"), (at::L1_TABLE_OFFSET, "active L1 table")] {
        let mut b = good.clone();
        let f = field as usize;
        b[f..f + 8].copy_from_slice(&(1u64 << 40).to_be_bytes());
        std::fs::write(&p, &b).unwrap();
        for e in [Qcow2::open(&p, false).unwrap_err(), Qcow2::repair(&p, false).unwrap_err()] {
            assert_eq!(e.kind(), ErrorKind::InvalidData);
            assert!(e.to_string().contains(what) && e.to_string().contains("damaged"), "{e}");
        }
        assert!(std::fs::read(&p).unwrap() == b, "nothing written");
    }
    let _ = std::fs::remove_dir_all(&d);
}

/// A snapshot naming its L1 table past the end of the file (near the top of the range, where a
/// check that counted every cluster up to it would not end), or a disk larger than an L1 table
/// covers (which applying it would make the image's), is refused as damage at the open.
#[test]
fn a_snapshot_the_file_cannot_hold_is_refused_as_damaged() {
    let d = temp_dir("snappast");
    let p = d.join("x.qcow2");
    let mut q = Qcow2::create(&p, 4 << 20, 16, None).unwrap();
    q.write(0, &[1; 4096], &mut zeros).unwrap();
    q.snapshot_create("a").unwrap();
    let table = q.h.snapshots_offset as usize;
    drop(q);
    let good = std::fs::read(&p).unwrap();
    let past = (fmt::div_ceil(good.len() as u64, 1 << 16)) << 16;
    // an entry: the L1 table's offset, its entries (+8), the disk's size (+48, in the extra data)
    let cases: [(usize, &[u8], &str); 5] = [
        (0, &(1u64 << 62).to_be_bytes(), "past the end of the file"),
        (0, &(u64::MAX << 16).to_be_bytes(), "past the end of the file"),
        (0, &past.to_be_bytes(), "past the end of the file"),
        (8, &(4u32 << 20).to_be_bytes(), "past the end of the file"),
        (48, &u64::MAX.to_be_bytes(), "more than an L1 table covers"),
    ];
    for (field, bytes, what) in cases {
        let mut b = good.clone();
        b[table + field..table + field + bytes.len()].copy_from_slice(bytes);
        std::fs::write(&p, &b).unwrap();
        for e in [Qcow2::open(&p, false).unwrap_err(), Qcow2::repair(&p, true).unwrap_err(), Qcow2::repair(&p, false).unwrap_err()] {
            assert_eq!(e.kind(), ErrorKind::InvalidData);
            assert!(e.to_string().contains(what) && e.to_string().contains("damaged"), "{e}");
        }
        assert!(std::fs::read(&p).unwrap() == b, "nothing written");
    }
    let _ = std::fs::remove_dir_all(&d);
}

/// Thousands of snapshots all naming one L1 table: each fits the file, all of them do not.
#[test]
fn snapshots_naming_more_tables_than_the_file_holds_are_refused() {
    let d = temp_dir("snapmany");
    let p = d.join("x.qcow2");
    let cs = 1usize << 16;
    drop(Qcow2::create(&p, 4 << 20, 16, None).unwrap());
    let mut b = std::fs::read(&p).unwrap();
    let l1 = fmt::div_ceil(b.len() as u64, cs as u64) as usize * cs;
    let (table, count) = (l1 + cs, 4096u32);
    b.resize(table, 0);
    for _ in 0..count {
        b.extend_from_slice(&(l1 as u64).to_be_bytes());
        b.extend_from_slice(&(cs as u32 / 8).to_be_bytes());
        b.extend_from_slice(&[0; 28]);
    }
    b[at::NB_SNAPSHOTS as usize..][..4].copy_from_slice(&count.to_be_bytes());
    b[at::SNAPSHOTS_OFFSET as usize..][..8].copy_from_slice(&(table as u64).to_be_bytes());
    std::fs::write(&p, &b).unwrap();
    let e = Qcow2::open(&p, false).unwrap_err();
    assert!(e.to_string().contains("past the end of the file"), "{e}");
    let _ = std::fs::remove_dir_all(&d);
}

/// Snapshots of an image of no bytes hold no L1 entries, and the cluster kept for the table is
/// never written: they are at the end of the file, not past it.
#[test]
fn an_empty_images_snapshots_are_read_back() {
    let d = temp_dir("snapempty");
    let p = d.join("x.qcow2");
    let mut q = Qcow2::create(&p, 0, 12, None).unwrap();
    q.snapshot_create("a").unwrap();
    q.snapshot_create("b").unwrap();
    drop(q);
    let mut q = Qcow2::open(&p, true).unwrap();
    assert_eq!(q.snapshots().len(), 2);
    q.snapshot_delete("a").unwrap();
    consistent(&mut q);
    let _ = std::fs::remove_dir_all(&d);
}

/// A persistent bitmap whose table names a cluster far past the end of the file: that cluster is
/// nothing's, and a repair neither counts up to it nor fails.
#[test]
fn a_bitmap_naming_a_cluster_past_the_end_of_the_file_is_repaired() {
    let d = temp_dir("bitmappast");
    let p = d.join("x.qcow2");
    let cs = 1usize << 16;
    let mut q = Qcow2::create(&p, 4 << 20, 16, None).unwrap();
    q.write(0, &[1; 4096], &mut zeros).unwrap();
    let header = q.h.header_length as usize;
    drop(q);
    let good = std::fs::read(&p).unwrap();
    let dir = fmt::div_ceil(good.len() as u64, cs as u64) as usize * cs;
    for (table_at, names) in [((dir + cs) as u64, OFFSET_MASK & !0xffff), (u64::MAX << 16, 0), (1 << 62, 0)] {
        let mut b = good.clone();
        b.resize(dir + 2 * cs, 0);
        b[at::AUTOCLEAR_FEATURES as usize..][..8].copy_from_slice(&fmt::autoclear::BITMAPS.to_be_bytes());
        // the header extension: its type and length, one bitmap, the directory's size and place
        let mut ext = Vec::new();
        for w in [fmt::EXTENSION_BITMAPS, 24, 1, 0] {
            ext.extend_from_slice(&w.to_be_bytes());
        }
        ext.extend_from_slice(&32u64.to_be_bytes());
        ext.extend_from_slice(&(dir as u64).to_be_bytes());
        b[header..header + ext.len()].copy_from_slice(&ext);
        // the directory's one entry: a table of one entry, a name of one byte
        b[dir..dir + 8].copy_from_slice(&table_at.to_be_bytes());
        b[dir + 8..dir + 12].copy_from_slice(&1u32.to_be_bytes());
        b[dir + 19] = 1;
        b[dir + 24] = b'b';
        b[dir + cs..dir + cs + 8].copy_from_slice(&names.to_be_bytes());
        std::fs::write(&p, &b).unwrap();
        assert!(Qcow2::repair(&p, true).unwrap().changed(), "the bitmap's own clusters are not counted yet");
        Qcow2::repair(&p, false).unwrap();
        let mut q = Qcow2::open(&p, true).unwrap();
        assert_eq!(read(&mut q, 0, 4096), vec![1; 4096]);
        consistent(&mut q);
        drop(q);
    }
    let _ = std::fs::remove_dir_all(&d);
}

/// Every kind of change failed at each of its writes in turn, then the handle dropped as a
/// process that goes on to close it does (its drop's writes landing): read back from the file,
/// no cluster in use is counted short and no shared one is flagged as its own, an image left
/// clean is whole, every snapshot reads as it did, and the repair (and qemu's check, when the host has it) finds nothing worse than leaks.
#[test]
fn every_change_failed_at_any_write_then_a_normal_drop() {
    let d = temp_dir("faildrop");
    let ops: [(&str, Change); 6] = [
        ("create", |q| q.snapshot_create("new").map(|_| ())),
        ("delete", |q| q.snapshot_delete("a")),
        ("apply", |q| q.apply("a")),
        ("reset", |q| q.reset(2 << 20)),
        ("grow", |q| q.grow(64 << 20)),
        ("write", |q| q.write(100_000, &[0x77; 70_000], &mut zeros)),
    ];
    let mut points = 0;
    for (name, op) in ops {
        for n in 0.. {
            let p = d.join(format!("{name}{n}.qcow2"));
            let mut q = Qcow2::create(&p, 2 << 20, 12, None).unwrap();
            q.write(0, &[0x11; 300_000], &mut zeros).unwrap();
            q.snapshot_create("a").unwrap();
            q.write(50_000, &[0x22; 100_000], &mut zeros).unwrap();
            q.sync().unwrap();
            let sa = snap_bytes(&mut q, "a");
            FAULT.with(|f| f.set(Some(n)));
            let r = op(&mut q);
            FAULT.with(|f| f.set(None));
            if r.is_ok() {
                break;
            }
            points += 1;
            let unclean = q.unclean;
            drop(q);
            let at = format!("{name} failed at write {n}");
            let mut q = Qcow2::open(&p, false).unwrap_or_else(|e| panic!("{at}: {e}"));
            let dirty = q.is_dirty();
            assert_eq!(dirty, unclean, "{at}: the file is dirty when the failure left the handle unclean");
            if !dirty {
                // failed at the dirty bit's write, or at a guest write in place: nothing changed
                assert_eq!(q.check().unwrap(), vec![], "{at}: clean, and every cluster counted as its references call for");
                assert_eq!(q.check_copied().unwrap(), vec![], "{at}: clean, and every COPIED flag as its count says");
            }
            at_worst_leaks(&mut q);
            if q.find("a").is_some() {
                assert!(snap_bytes(&mut q, "a") == sa, "{at}: snapshot a changed");
            }
            drop(q);
            assert_eq!(qemu_errors(&p), Vec::<String>::new(), "{at}");
            let r = Qcow2::repair(&p, false).unwrap_or_else(|e| panic!("{at}: {e}"));
            assert_eq!(r.short, 0, "{at}: {r:?}");
            let mut q = Qcow2::open(&p, true).unwrap_or_else(|e| panic!("{at}, repaired: {e}"));
            consistent(&mut q);
            drop(q);
            if qemu_img().is_some() {
                let (ok, out) = qemu(&["check", p.to_str().unwrap()]);
                assert!(ok && out.contains("No errors"), "{at}, repaired: {out}");
            }
            std::fs::remove_file(&p).unwrap();
        }
    }
    assert!(points > 50, "{points} failures");
    let _ = std::fs::remove_dir_all(&d);
}

/// The image at `p` opened to write through one open, as an overlay is: repaired first when it is
/// marked dirty.
fn open_repairing(p: &Path) -> io::Result<(Qcow2, Option<Repair>)> {
    let mut q = Qcow2::open_file(p, OpenOptions::new().read(true).write(true).open(p)?, true)?;
    if !q.is_dirty() {
        q.open_to_write()?;
        return Ok((q, None));
    }
    let r = q.repair_to_write()?;
    Ok((q, Some(r)))
}

/// A clean image read in through one open is opened to write as `open` does, writing nothing;
/// a dirty one is repaired first through the same open, saying what it changed.
#[test]
fn a_dirty_image_is_repaired_to_write_and_a_clean_one_left_as_it_was() {
    let d = temp_dir("openrepair");
    let p = d.join("q.qcow2");
    let mut q = Qcow2::create(&p, 1 << 20, 12, None).unwrap();
    q.write(0, &[7; 10_000], &mut zeros).unwrap();
    drop(q);
    let clean = std::fs::read(&p).unwrap();
    let (q, r) = open_repairing(&p).unwrap();
    assert!(r.is_none());
    drop(q);
    assert!(std::fs::read(&p).unwrap() == clean, "a clean image is left as it was");
    let mut q = Qcow2::open(&p, true).unwrap();
    FAULT.with(|f| f.set(Some(3)));
    assert!(q.write(20_000, &[8; 10_000], &mut zeros).is_err());
    FAULT.with(|f| f.set(None));
    drop(q);
    assert!(Qcow2::open(&p, true).is_err(), "left dirty");
    let (mut q, r) = open_repairing(&p).unwrap();
    let r = r.expect("repaired");
    assert!(r.was_dirty && r.line(false).contains("the dirty bit cleared"), "{}", r.line(false));
    consistent(&mut q);
    assert_eq!(read(&mut q, 0, 10_000), vec![7; 10_000]);
    q.write(20_000, &[9; 10_000], &mut zeros).unwrap();
    drop(q);
    let q = Qcow2::open(&p, false).unwrap();
    assert!(!q.is_dirty());
    drop(q);
    let _ = std::fs::remove_dir_all(&d);
}

/// Random operations at 512-byte clusters with a write failing now and then; the handle goes
/// on after each failure, and is now and then closed and opened again (repaired when a failure
/// left it dirty).  At the end no count is short, qemu finds nothing but leaks, and every
/// cluster written since its last failure reads as written.
#[test]
fn a_random_run_with_failures_goes_on_and_reopens() {
    let d = temp_dir("randfail");
    let cs = 512u64;
    let mut bad = Vec::new();
    for seed0 in 1..=6u64 {
        let p = d.join(format!("r{seed0}.qcow2"));
        let mut size = 8u64 << 20;
        let mut q = Qcow2::create(&p, size, 9, None).unwrap();
        let mut seed = 0x9E37_79B9_7F4A_7C15u64.wrapping_mul(seed0) | 1;
        let mut rnd = |n: u64| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed % n
        };
        // per guest cluster: Some(byte) known, None unknown
        let mut model: Vec<Option<u8>> = vec![Some(0); (size / cs) as usize];
        let mut snaps: Vec<String> = Vec::new();
        let mut failures = 0;
        let mut mid_short: Vec<String> = Vec::new();
        for step in 0..2500 {
            if rnd(40) == 0 {
                FAULT.with(|x| x.set(Some(rnd(12))));
            }
            let op = rnd(100);
            let r: io::Result<()>;
            let mut touched: Option<(u64, u64)> = None;
            let mut all = false;
            if op < 80 {
                let c = rnd(size / cs);
                let n = 1 + rnd(40).min(size / cs - c - 1);
                let b = if rnd(4) == 0 { 0 } else { 1 + rnd(250) as u8 };
                r = q.write(c * cs, &vec![b; (n * cs) as usize], &mut zeros);
                touched = Some((c, n));
                if r.is_ok() {
                    for i in c..c + n {
                        model[i as usize] = Some(b);
                    }
                }
            } else if op < 88 {
                let name = format!("s{step}");
                r = q.snapshot_create(&name).map(|_| ());
                if q.find(&name).is_some() {
                    snaps.push(name);
                }
            } else if op < 93 && !snaps.is_empty() {
                let i = rnd(snaps.len() as u64) as usize;
                r = q.snapshot_delete(&snaps[i]);
                if r.is_ok() || q.find(&snaps[i]).is_none() {
                    snaps.remove(i);
                }
            } else if op < 95 && !snaps.is_empty() {
                let i = rnd(snaps.len() as u64) as usize;
                r = q.apply(&snaps[i].clone());
                all = true;
            } else if op < 97 {
                let new = size + (rnd(8) + 1) * (1 << 20);
                r = q.grow(new);
                if q.size() == new {
                    size = new;
                    model.resize((size / cs) as usize, Some(0));
                }
            } else {
                let _ = q.sync();
                drop(q);
                let s = short_on_file(&p);
                if !s.is_empty() {
                    mid_short.push(format!("step {step}: {} short {:x?}", s.len(), &s[..s.len().min(3)]));
                }
                // the reopen (and its repair) may fail too: then it is made again
                r = match open_repairing(&p) {
                    Ok((again, _)) => {
                        q = again;
                        Ok(())
                    }
                    Err(e) => {
                        FAULT.with(|x| x.set(None));
                        q = open_repairing(&p).unwrap().0;
                        Err(e)
                    }
                };
            }
            FAULT.with(|x| x.set(None));
            if r.is_err() {
                failures += 1;
                if let Some((c, n)) = touched {
                    for i in c..c + n {
                        model[i as usize] = None;
                    }
                }
            }
            if all {
                // the model does not follow snapshots: everything unknown after an apply
                for m in model.iter_mut() {
                    *m = None;
                }
                size = q.size();
                model.resize((size / cs) as usize, None);
            }
        }
        q.sync().unwrap();
        drop(q);
        let mut q = Qcow2::open(&p, false).unwrap();
        let short: Vec<_> = q.check().unwrap().into_iter().filter(|(_, h, s)| h < s).collect();
        let mut wrong = 0;
        for (i, m) in model.iter().enumerate() {
            if let Some(b) = m {
                if read(&mut q, i as u64 * cs, cs as usize) != vec![*b; cs as usize] {
                    wrong += 1;
                }
            }
        }
        drop(q);
        let qe = qemu_errors(&p);
        if !short.is_empty() || !qe.is_empty() || wrong > 0 || !mid_short.is_empty() {
            bad.push(format!("seed {seed0}: {failures} failures, short {} {:x?}, qemu {:?}, wrong clusters {wrong}; at reopens {mid_short:?}", short.len(), &short[..short.len().min(3)], &qe[..qe.len().min(3)]));
        }
    }
    let _ = std::fs::remove_dir_all(&d);
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

/// The file a writable open read is the one it writes: another file renamed over the path after
/// the image was read in is never written, whether the handle was opened to read only (it is
/// refused to write: the path is not opened again) or to write (its writes go to the file it
/// read, gone from the path).
#[test]
fn a_file_renamed_over_the_path_after_the_open_is_never_written() {
    let d = temp_dir("renamed");
    let a = d.join("disk.qcow2");
    let b = d.join("other.qcow2");
    let make_other = || {
        let mut q = Qcow2::create(&b, 4 << 20, 12, None).unwrap();
        for i in 0..200u64 {
            q.write(i * 4096, &[0x22; 4096], &mut zeros).unwrap();
        }
        drop(q);
        std::fs::read(&b).unwrap()
    };
    let mut q = Qcow2::create(&a, 4 << 20, 12, None).unwrap();
    q.write(0, &[0x11; 4096], &mut zeros).unwrap();
    drop(q);
    let other = make_other();
    let mut q = Qcow2::open(&a, false).unwrap();
    std::fs::rename(&b, &a).unwrap();
    assert_eq!(q.open_to_write().unwrap_err().kind(), ErrorKind::PermissionDenied, "a handle opened to read only stays one");
    drop(q);
    assert!(std::fs::read(&a).unwrap() == other, "the file now at the path is as it was");
    // opened to write: the image read is the one written, through the same file
    std::fs::remove_file(&a).unwrap();
    let mut q = Qcow2::create(&a, 4 << 20, 12, None).unwrap();
    q.write(0, &[0x11; 4096], &mut zeros).unwrap();
    drop(q);
    let other = make_other();
    let file = OpenOptions::new().read(true).write(true).open(&a).unwrap();
    let mut q = Qcow2::open_file(&a, file, true).unwrap();
    std::fs::rename(&b, &a).unwrap();
    q.open_to_write().unwrap();
    q.write(8192, &[0x33; 4096], &mut zeros).unwrap();
    q.snapshot_create("s").unwrap();
    assert_eq!(read(&mut q, 0, 4096), vec![0x11; 4096]);
    consistent(&mut q);
    drop(q);
    assert!(std::fs::read(&a).unwrap() == other, "the file now at the path is as it was");
    let _ = std::fs::remove_dir_all(&d);
}

/// Offsets not at the start of a cluster -- a refcount block the refcount table names, an L2
/// table an L1 entry names (the active table's or a snapshot's), a guest cluster stored whole,
/// a snapshot's L1 table -- are refused as damage when the image is opened, read only or to
/// write, and by a repair or its dry run, before anything is written: a block or table written
/// there whole would run over the next cluster.
#[test]
fn an_offset_off_a_cluster_boundary_is_refused_as_damaged() {
    let d = temp_dir("unaligned");
    let p = d.join("x.qcow2");
    let mut q = Qcow2::create(&p, 4 << 20, 12, None).unwrap();
    for i in 0..8u64 {
        q.write(i * 4096, &[0x40 + i as u8; 4096], &mut zeros).unwrap();
    }
    q.snapshot_create("s").unwrap();
    q.write(0, &[0x99; 4096], &mut zeros).unwrap();
    let (rt_at, l1_at, l2) = (q.h.refcount_table_offset, q.h.l1_table_offset, q.l1[0] & OFFSET_MASK);
    let snap_l1 = q.snapshots[0].l1_table_offset;
    let table_at = q.h.snapshots_offset;
    drop(q);
    let good = std::fs::read(&p).unwrap();
    let be = |b: &[u8], at: u64| u64::from_be_bytes(b[at as usize..at as usize + 8].try_into().unwrap());
    // (where the damaged entry is, what the refusal names; the dirty bit set too, for the repair)
    for (at, what) in [(rt_at, "refcount block"), (l1_at, "an L2 table"), (l2 + 8, "a guest cluster"), (snap_l1, "an L2 table"), (table_at, "the snapshot 1's L1 table")] {
        let mut b = good.clone();
        let e = be(&b, at);
        b[at as usize..at as usize + 8].copy_from_slice(&(e + 0x800).to_be_bytes());
        b[72 + 7] |= 1;
        std::fs::write(&p, &b).unwrap();
        for e in [Qcow2::open(&p, false).unwrap_err(), Qcow2::repair(&p, true).unwrap_err(), Qcow2::repair(&p, false).unwrap_err()] {
            assert_eq!(e.kind(), ErrorKind::InvalidData, "{what}: {e}");
            assert!(e.to_string().contains(what) && e.to_string().contains("not at the start of a cluster") && e.to_string().contains("damaged"), "{what}: {e}");
        }
        assert!(std::fs::read(&p).unwrap() == b, "{what}: the refused repair wrote nothing");
        b[72 + 7] &= !1;
        std::fs::write(&p, &b).unwrap();
        for e in [Qcow2::open(&p, true).unwrap_err(), crate::dasd::Store::open(&p, true).unwrap_err()] {
            assert!(e.to_string().contains(what) && e.to_string().contains("damaged"), "{what}: {e}");
        }
        assert!(std::fs::read(&p).unwrap() == b, "{what}: the refused open wrote nothing");
    }
    let _ = std::fs::remove_dir_all(&d);
}

/// Images qemu makes in ways the engine's own never are -- preallocated (metadata, falloc,
/// full; metadata with 2 MiB clusters), discarded from (and discarded keeping the clusters),
/// sparse and very large -- open to read and to write, take writes and a snapshot, and stay
/// whole: qemu-img checks them clean and reads both its bytes and the engine's.
#[test]
fn qemu_images_preallocated_discarded_and_sparse_open_and_stay_whole() {
    if qemu_img().is_none() {
        eprintln!("no qemu-img on this host: its images are not made");
        return;
    }
    let d = temp_dir("qemumade");
    let mut bad = Vec::new();
    for (tag, opts, size, prep) in [
        ("meta", "preallocation=metadata", "64M", vec![]),
        ("falloc", "preallocation=falloc", "64M", vec![]),
        ("full", "preallocation=full", "64M", vec![]),
        ("meta2m", "preallocation=metadata,cluster_size=2M", "256M", vec![]),
        ("discard", "cluster_size=65536", "64M", vec!["write -P 0x31 0 32M", "discard 0 31M", "write -P 0x32 40M 64k", "discard 40M 64k"]),
        ("nounref", "cluster_size=65536", "64M", vec!["write -P 0x31 0 8M", "discard 0 4M"]),
        ("sparse64t", "cluster_size=65536", "64T", vec!["write -P 0x33 63T 64k"]),
        ("sparse4t", "cluster_size=4096", "4T", vec!["write -P 0x33 3T 4k"]),
    ] {
        let p = d.join(format!("{tag}.qcow2"));
        let ps = p.to_str().unwrap();
        let (ok, out) = qemu(&["create", "-q", "-f", "qcow2", "-o", opts, ps, size]);
        // QEMU can reject falloc itself, or ZFS can refuse it with EINVAL (FreeBSD 14)
        // or EOPNOTSUPP.  Only accept these errors from the preallocation step.
        let no_falloc = tag == "falloc"
            && (out.contains("Could not preallocate new data: Operation not supported")
                || out.contains("Could not preallocate new data: Invalid argument"));
        if !ok && (out.contains("Unsupported preallocation mode") || no_falloc) {
            eprintln!("{tag}: qemu-img cannot make it on this host: {}", out.trim());
            continue;
        }
        assert!(ok, "{tag}: {out}");
        if !prep.is_empty() {
            let mut args: Vec<String> = Vec::new();
            if tag == "nounref" {
                args.push("--image-opts".into());
            }
            for c in &prep {
                args.push("-c".into());
                args.push(c.to_string());
            }
            args.push(if tag == "nounref" { format!("driver=qcow2,discard-no-unref=on,file.filename={ps}") } else { ps.to_string() });
            let a: Vec<&str> = args.iter().map(String::as_str).collect();
            let (ok, out) = qemu_io(&a);
            assert!(ok, "{tag}: {out}");
        }
        if let Err(e) = Qcow2::open(&p, false) {
            bad.push(format!("{tag}: refused to read: {e}"));
            continue;
        }
        match crate::dasd::Store::open(&p, true) {
            Ok(crate::dasd::Store::Qcow2(mut q)) => {
                q.write(4 << 20, &[0x55; 70_000], &mut zeros).unwrap();
                q.write(100, &[0x56; 10], &mut zeros).unwrap();
                q.snapshot_create("e").unwrap();
                q.write(100, &[0x57; 10], &mut zeros).unwrap();
                consistent(&mut q);
                q.sync().unwrap();
            }
            Ok(_) => panic!("{tag}: not opened as qcow2"),
            Err(e) => {
                bad.push(format!("{tag}: refused to write: {e}"));
                continue;
            }
        }
        let (ok, out) = qemu(&["check", ps]);
        let mut reads: Vec<String> = vec!["-r".into(), "-c".into(), "read -P 0x55 4M 70000".into(), "-c".into(), "read -P 0x57 100 10".into()];
        match tag {
            "discard" => reads.extend(["-c".into(), "read -P 0x31 31M 1M".into(), "-c".into(), "read -P 0 40M 64k".into()]),
            "nounref" => reads.extend(["-c".into(), "read -P 0x31 5M 3M".into(), "-c".into(), "read -P 0 1M 64k".into()]),
            "sparse64t" => reads.extend(["-c".into(), "read -P 0x33 63T 4k".into()]),
            "sparse4t" => reads.extend(["-c".into(), "read -P 0x33 3T 4k".into()]),
            _ => {}
        }
        reads.push(ps.to_string());
        let a: Vec<&str> = reads.iter().map(String::as_str).collect();
        let (_, rd) = qemu_io(&a);
        if !ok || !out.contains("No errors") || rd.contains("verification failed") || rd.contains("rror") {
            bad.push(format!("{tag}: check ok={ok} {out}\n{rd}"));
        }
    }
    let _ = std::fs::remove_dir_all(&d);
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

/// An apply whose snapshot's L1 table is longer than the active one's is written in place (it
/// fits the active table's room), the header's length after the table: failed at each of its
/// writes in turn, the handle's L1 table, its length and the guest's size are what the file
/// has, the failure between the table's write and the length's among them.
#[test]
fn an_apply_lengthening_the_l1_in_place_failed_at_any_write_leaves_memory_as_the_file() {
    let d = temp_dir("l1len");
    let base = d.join("base.qcow2");
    let mut q = Qcow2::create(&base, 4 << 20, 12, None).unwrap();
    q.write(0, &[0x31; 4096], &mut zeros).unwrap();
    q.write(3 << 20, &[0x32; 4096], &mut zeros).unwrap();
    q.snapshot_create("s").unwrap();
    // the snapshot saved as one of a guest of 64 MiB: its L1 table of 32 entries, the 30 past
    // the two the image has unallocated (the rest of its cluster reads as zeros)
    let mut t = q.snapshots.clone();
    (t[0].l1_size, t[0].disk_size) = (32, 64 << 20);
    let r = q.write_snapshot_table(t);
    q.finish(r).unwrap();
    q.write(0, &[0x33; 4096], &mut zeros).unwrap();
    assert_eq!((q.h.l1_size, q.l1_room), (2, 1));
    drop(q);
    let be = |b: &[u8], at: u64, n: usize| b[at as usize..at as usize + n].iter().fold(0u64, |v, x| v << 8 | u64::from(*x));
    let mut between = 0;
    for n in 0.. {
        let p = d.join(format!("a{n}.qcow2"));
        std::fs::copy(&base, &p).unwrap();
        let mut q = Qcow2::open(&p, true).unwrap();
        let snap = q.load_l1(q.snapshots[0].l1_table_offset, 32).unwrap();
        FAULT.with(|f| f.set(Some(n)));
        let r = q.apply("s");
        FAULT.with(|f| f.set(None));
        let b = std::fs::read(&p).unwrap();
        let on_file: Vec<u64> = (0..q.l1.len()).map(|i| be(&b, q.h.l1_table_offset + i as u64 * 8, 8)).collect();
        assert_eq!(on_file, q.l1, "failed at write {n}: the L1 table");
        assert_eq!(be(&b, at::L1_SIZE, 4), u64::from(q.h.l1_size), "failed at write {n}: its length");
        assert_eq!(be(&b, at::SIZE, 8), q.h.size, "failed at write {n}: the guest's size");
        if r.is_ok() {
            assert_eq!((q.h.l1_size, q.h.size), (32, 64 << 20));
            assert_eq!(read(&mut q, 0, 4), vec![0x31; 4]);
            consistent(&mut q);
            break;
        }
        let masked: Vec<u64> = (0..32).map(|i| be(&b, q.h.l1_table_offset + i * 8, 8) & OFFSET_MASK).collect();
        if masked == snap.iter().map(|e| e & OFFSET_MASK).collect::<Vec<_>>() && be(&b, at::L1_SIZE, 4) == 2 {
            between += 1;
        }
        at_worst_leaks(&mut q);
    }
    assert!(between > 0, "no failure fell between the table's write and its length's");
    let _ = std::fs::remove_dir_all(&d);
}

/// A handle writes nothing before its refusals have passed, whatever else would: an image with
/// clusters past its last counted one (which a writable handle's clean point cuts off) refused
/// for its backing file by a DASD unit's open is left as it was, the handle dropped unused.
#[test]
fn a_handle_refused_by_its_caller_writes_nothing_on_drop() {
    let d = temp_dir("callerrefused");
    let p = d.join("top.qcow2");
    let mut q = Qcow2::create(&p, 4 << 20, 12, None).unwrap();
    q.write(0, &[1; 4096], &mut zeros).unwrap();
    drop(q);
    // the backing file's name written into the header's cluster, as qemu-img create -b does
    let mut b = std::fs::read(&p).unwrap();
    let name = b"base.qcow2";
    let at = fmt::HEADER_LENGTH as usize + 8;
    b[at..at + name.len()].copy_from_slice(name);
    b[8..16].copy_from_slice(&(at as u64).to_be_bytes());
    b[16..20].copy_from_slice(&(name.len() as u32).to_be_bytes());
    b.extend_from_slice(&[0u8; 3 << 12]);
    std::fs::write(&p, &b).unwrap();
    assert_eq!(Qcow2::open(&p, false).unwrap().backing(), Some("base.qcow2"));
    let e = crate::dasd::Store::open(&p, true).unwrap_err();
    assert!(e.to_string().contains("backing file base.qcow2"), "{e}");
    assert!(std::fs::read(&p).unwrap() == b, "the refused image is as it was");
    let _ = std::fs::remove_dir_all(&d);
}

/// A handle that is unclean never cuts the file short: its counts may miss clusters in use.  A
/// dirty image whose last cluster, the guest's data, is counted short is let write without a
/// repair (as no open does) and closed: the cluster is still there.
#[test]
fn an_unclean_handle_never_cuts_the_file() {
    let d = temp_dir("uncleantrim");
    let p = d.join("x.qcow2");
    let mut q = Qcow2::create(&p, 4 << 20, 12, None).unwrap();
    q.write(0, &[1; 4096], &mut zeros).unwrap();
    q.write(1 << 20, &[2; 4096], &mut zeros).unwrap();
    let l1 = q.l1.clone();
    let Cluster::Data { offset } = q.entry_in(&l1, 256).unwrap() else { panic!("written") };
    let block = q.rt[0];
    assert_eq!(offset + 4096, q.file_len().unwrap(), "the data is the file's last cluster");
    drop(q);
    let mut b = std::fs::read(&p).unwrap();
    let at = (block + (offset >> 12) * 2) as usize;
    b[at..at + 2].copy_from_slice(&[0, 0]);
    b[72 + 7] |= 1;
    std::fs::write(&p, &b).unwrap();
    let mut q = Qcow2::load(&p, true).unwrap();
    assert!(q.unclean);
    q.writable = true;
    q.flush().unwrap();
    drop(q);
    assert!(std::fs::read(&p).unwrap() == b, "nothing cut, nothing written");
    let _ = std::fs::remove_dir_all(&d);
}

/// A repair of an image whose refcount table's first entry -- the block that counts every
/// cluster in use -- names a cluster of the guest's data moves that block to a cluster of its
/// own: the data and the snapshot are kept, and the image checks clean.
#[test]
fn a_repair_moves_the_live_refcount_block_off_the_guests_data() {
    let d = temp_dir("liveblock");
    let p = d.join("x.qcow2");
    let mut q = Qcow2::create(&p, 4 << 20, 12, None).unwrap();
    for i in 0..8u64 {
        q.write(i * 4096, &[0x40 + i as u8; 4096], &mut zeros).unwrap();
    }
    q.snapshot_create("s").unwrap();
    q.write(0, &[0x99; 4096], &mut zeros).unwrap();
    let l1 = q.l1.clone();
    let Cluster::Data { offset } = q.entry_in(&l1, 3).unwrap() else { panic!("written") };
    let rt_at = q.h.refcount_table_offset;
    drop(q);
    let mut b = std::fs::read(&p).unwrap();
    b[rt_at as usize..rt_at as usize + 8].copy_from_slice(&offset.to_be_bytes());
    b[72 + 7] |= 1;
    std::fs::write(&p, &b).unwrap();
    let r = Qcow2::repair(&p, false).unwrap();
    assert_eq!(r.moved, 1, "{r:?}");
    let mut q = Qcow2::open(&p, true).unwrap();
    assert!(q.rt[0] != 0 && q.rt[0] != offset, "the block moved");
    assert_eq!(read(&mut q, 0, 4096), vec![0x99; 4096]);
    for i in 1..8u64 {
        assert_eq!(read(&mut q, i * 4096, 4096), vec![0x40 + i as u8; 4096], "cluster {i}");
    }
    assert_eq!(snap_bytes(&mut q, "s")[..8 * 4096], (0..8u8).flat_map(|i| vec![0x40 + i; 4096]).collect::<Vec<_>>()[..]);
    consistent(&mut q);
    drop(q);
    if qemu_img().is_some() {
        let ps = p.to_str().unwrap();
        let (ok, out) = qemu(&["check", ps]);
        assert!(ok && out.contains("No errors"), "{out}");
        let (_, rd) = qemu_io(&["-r", "-c", "read -P 0x99 0 4k", "-c", "read -P 0x43 12k 4k", "-c", "read -P 0x47 28k 4k", ps]);
        assert!(!rd.contains("verification failed"), "{rd}");
    }
    let _ = std::fs::remove_dir_all(&d);
}

/// An image with nothing to repair is only read: a repair of one whose file cannot be written
/// says it is whole, and opens nothing to write.
#[test]
fn a_whole_image_is_repaired_without_being_opened_to_write() {
    let d = temp_dir("repair-ro");
    let p = d.join("ro.qcow2");
    let mut q = Qcow2::create(&p, 1 << 20, 16, None).unwrap();
    q.write(0, &[0x5a; 4096], &mut zeros).unwrap();
    q.sync().unwrap();
    drop(q);
    let mut perms = std::fs::metadata(&p).unwrap().permissions();
    perms.set_readonly(true);
    std::fs::set_permissions(&p, perms.clone()).unwrap();
    let r = Qcow2::repair(&p, false).unwrap();
    assert!(!r.changed(), "a whole image: {}", r.line(false));
    #[allow(clippy::permissions_set_readonly_false)]
    perms.set_readonly(false);
    std::fs::set_permissions(&p, perms).unwrap();
    let _ = std::fs::remove_dir_all(&d);
}

/// Every count past the image's first four clusters zeroed on the file at `p`, its header left
/// clean: what a host crash leaves when the tables reached the disk and the counts did not.
fn lose_counts(p: &Path, block: u64) -> Vec<u8> {
    let mut b = std::fs::read(p).unwrap();
    for i in 4..(4096 / 2) {
        b[block as usize + i * 2..block as usize + i * 2 + 2].fill(0);
    }
    assert_eq!(b[72 + 7] & 1, 0, "the header says the image is whole");
    std::fs::write(p, &b).unwrap();
    b
}

/// An image whose header is clean but whose counts are short of its tables, as a host crash
/// leaves it (the tables on the disk, the counts not, the dirty bit never there): it is read,
/// but a writable open is refused, saying why and writing nothing, where it once went through
/// and gave the guest's clusters out again.  A repair raises the counts; the data is kept, and
/// a write after it lands on a cluster of its own.
#[test]
fn a_clean_image_counted_short_is_refused_to_write_until_it_is_repaired() {
    let d = temp_dir("crashshort");
    let p = d.join("q.qcow2");
    let mut q = Qcow2::create(&p, 4 << 20, 12, None).unwrap();
    q.write(0, &[0x5A; 300_000], &mut zeros).unwrap();
    q.sync().unwrap();
    let block = q.rt[0];
    drop(q);
    let b = lose_counts(&p, block);
    let mut q = Qcow2::open(&p, false).unwrap();
    assert!(!q.is_dirty());
    let s = q.counted_short().unwrap().expect("counted short");
    assert!(s.short > 0 && s.shared == 0, "{s:?}");
    assert_eq!(read(&mut q, 0, 300_000), vec![0x5A; 300_000], "read as it is");
    drop(q);
    for _ in 0..2 {
        let e = Qcow2::open(&p, true).unwrap_err().to_string();
        assert!(e.contains("not marked dirty") && e.contains("counted short") && e.contains("qemu-img check -r all"), "{e}");
        let e = crate::dasd::Store::open(&p, true).unwrap_err().to_string();
        assert!(e.contains("not marked dirty") && e.contains(&format!("solstice dasd repair {}", p.display())), "{e}");
        assert!(std::fs::read(&p).unwrap() == b, "a refused open changed the file");
    }
    assert!(crate::dasd::Store::open_read_only(&p).is_ok());
    let r = Qcow2::repair(&p, true).unwrap();
    assert!(!r.was_dirty && r.short > 0, "{r:?}");
    assert!(std::fs::read(&p).unwrap() == b, "a dry run changed the file");
    Qcow2::repair(&p, false).unwrap();
    let mut q = Qcow2::open(&p, true).unwrap();
    assert_eq!(q.counted_short().unwrap(), None);
    consistent(&mut q);
    q.write(1 << 20, &[0xA5; 100_000], &mut zeros).unwrap();
    assert_eq!(read(&mut q, 0, 300_000), vec![0x5A; 300_000], "the new clusters are not the old data's");
    consistent(&mut q);
    drop(q);
    let _ = std::fs::remove_dir_all(&d);
}

/// A clean image whose active table flags as its own a cluster a snapshot shares (the snapshot
/// reached the disk, the cleared flag did not): refused to write, where a write would go in
/// place into the snapshot; repaired, the write copies the cluster and the snapshot reads as
/// it was taken.
#[test]
fn a_clean_image_flagging_a_shared_cluster_as_its_own_is_refused_to_write() {
    let d = temp_dir("crashcopied");
    let p = d.join("q.qcow2");
    let mut q = Qcow2::create(&p, 4 << 20, 12, None).unwrap();
    q.write(0, &[0x11; 8192], &mut zeros).unwrap();
    q.snapshot_create("a").unwrap();
    let l2 = q.l1[0] & OFFSET_MASK;
    drop(q);
    let mut b = std::fs::read(&p).unwrap();
    assert_eq!(b[l2 as usize] & 0x80, 0, "the snapshot cleared the flag");
    b[l2 as usize] |= 0x80;
    std::fs::write(&p, &b).unwrap();
    let s = Qcow2::open(&p, false).unwrap().counted_short().unwrap().expect("flagged");
    assert_eq!((s.short, s.shared), (0, 1));
    let e = Qcow2::open(&p, true).unwrap_err().to_string();
    assert!(e.contains("1 shared cluster(s) flagged as the image's own"), "{e}");
    assert!(std::fs::read(&p).unwrap() == b, "a refused open changed the file");
    let r = Qcow2::repair(&p, false).unwrap();
    assert!(r.copied > 0, "{r:?}");
    let mut q = Qcow2::open(&p, true).unwrap();
    q.write(0, &[0x22; 4096], &mut zeros).unwrap();
    assert_eq!(snap_bytes(&mut q, "a")[..8192], [0x11; 8192]);
    consistent(&mut q);
    drop(q);
    let _ = std::fs::remove_dir_all(&d);
}

/// Clusters counted more than they are used (what a process that dies leaves) are not held
/// against a clean image: it opens to write.
#[test]
fn a_clean_image_with_leaks_still_opens_to_write() {
    let d = temp_dir("crashleak");
    let p = d.join("q.qcow2");
    let mut q = Qcow2::create(&p, 4 << 20, 12, None).unwrap();
    q.write(0, &[1; 20_000], &mut zeros).unwrap();
    let block = q.rt[0];
    let free = next_free(&q);
    drop(q);
    let mut b = std::fs::read(&p).unwrap();
    b[(block + free * 2) as usize + 1] = 1;
    b.resize(((free + 1) * 4096) as usize, 0);
    std::fs::write(&p, &b).unwrap();
    let mut q = Qcow2::open(&p, true).unwrap();
    assert_eq!(q.counted_short().unwrap(), None);
    at_worst_leaks(&mut q);
    drop(q);
    let _ = std::fs::remove_dir_all(&d);
}

/// A sync that finds the dirty bit set puts the counts on the disk before it clears the bit,
/// and the cleared bit after: no crash during it leaves the header vouching for counts that
/// did not arrive.  A sync of a clean image is one sync, and one of an unclean image leaves
/// the bit set.
#[test]
fn a_sync_puts_the_counts_on_disk_before_it_clears_the_dirty_bit() {
    let d = temp_dir("syncorder");
    let p = d.join("q.qcow2");
    let mut q = Qcow2::create(&p, 4 << 20, 12, None).unwrap();
    q.write(0, &[1; 20_000], &mut zeros).unwrap();
    let order = || ORDER.with(|o| std::mem::take(&mut *o.borrow_mut()));
    order();
    q.sync().unwrap();
    assert_eq!(order(), ["sync"], "a clean image");
    q.mark_dirty().unwrap();
    q.dirty.insert(0);
    q.sync().unwrap();
    assert_eq!(order(), ["set", "write", "sync", "clear", "sync"]);
    assert!(!q.is_dirty() && !Qcow2::open(&p, false).unwrap().is_dirty());
    q.mark_dirty().unwrap();
    q.unclean = true;
    q.sync().unwrap();
    assert_eq!(order(), ["set", "sync"], "an unclean image keeps its bit");
    assert!(Qcow2::open(&p, false).unwrap().is_dirty());
    q.unclean = false;
    q.sync().unwrap();
    assert_eq!(order(), ["sync", "clear", "sync"]);
    drop(q);
    consistent(&mut Qcow2::open(&p, true).unwrap());
    let _ = std::fs::remove_dir_all(&d);
}

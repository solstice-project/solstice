//! The tap(4) interface's port: a reader thread takes what the host sends into a queue the port
//! takes from; the port writes what it sends.  As Linux's TAP port, but for what FreeBSD's
//! driver says otherwise: the link is the interface's flags (SIOCGIFFLAGS), not sysfs; a write
//! to an interface that is down is taken and dropped (it writes nothing, with no error), which
//! is the link down; and the interface cannot be destroyed under an open descriptor
//! (`ifconfig destroy` waits for the last close), so the reader ends only on an error.
//!
//! Reference: tap(4).

use super::ioctl::interface_flags;
use crate::net::{padded, EthernetPort, Waker, TAP_QUEUE_MAX};
use crate::os::abi::{EHOSTDOWN, EIO, ENETDOWN, ENXIO, IFF_UP};
use std::fs::File;
use std::io::{Read, Write};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, TryRecvError, TrySendError};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

/// How often the reader reads the interface's link state.
pub const LINK_POLL: Duration = Duration::from_millis(100);
/// The reader's shortest park when the interface has no frame.
pub const READ_IDLE_MIN: Duration = Duration::from_micros(50);
/// Its longest, which it doubles up to while nothing comes.
pub const READ_IDLE_MAX: Duration = Duration::from_millis(1);

/// What says whether the link is up: `None` when it is, else why not.
type LinkProbe = Box<dyn Fn() -> Option<String> + Send>;

/// Why the tap interface `name` is down, with what to do: bring it up -- and, since tap(4) takes
/// it down and drops its addresses at each last close of its device (the end of a run), how to
/// keep it from going down so.
pub fn down(name: &str) -> String {
    format!(
        "the interface is down -- bring it up (ifconfig {name} up); tap(4) takes it down at each last close of its device, \
         which net.link.tap.up_on_open=1 undoes at the next open (an address kept on a bridge {name} is a member of \
         outlives the close)"
    )
}

/// The link state of the host interface `name`: down when it is gone or administratively
/// down.  A tap interface has carrier while its device is open, so an interface that is up
/// and attached is a link up.  An error other than "no such interface" is no word on the link.
pub fn link_state(name: &str) -> Option<String> {
    match interface_flags(name) {
        Ok(flags) if flags & IFF_UP == 0 => Some(down(name)),
        Ok(_) => None,
        Err(e) if e.raw_os_error() == Some(ENXIO) => Some("the interface is gone".into()),
        Err(_) => None,
    }
}

/// Whether a write's outcome is a downed interface's: tap(4) takes a frame for an interface
/// that is not up and writes none of it (`write_all` then says WriteZero); EIO, ENETDOWN and
/// EHOSTDOWN are a link down too.
fn is_link_error(e: &std::io::Error) -> bool {
    e.kind() == std::io::ErrorKind::WriteZero || matches!(e.raw_os_error(), Some(EIO) | Some(ENETDOWN) | Some(EHOSTDOWN))
}

/// A host tap(4) interface: its control device, opened, non-blocking, handed over.  See the
/// Linux port for the reader's parks and the waker; they are the same here.
pub struct TapPort {
    name: String,
    writer: File,
    frames: Receiver<Vec<u8>>,
    overflowed: Arc<AtomicU64>,
    stop: Arc<AtomicBool>,
    sent: Arc<AtomicBool>,
    reader: Option<JoinHandle<()>>,
    wakes: bool,
    ended: Arc<Mutex<Option<String>>>,
    link: Arc<Mutex<Option<String>>>,
}

impl TapPort {
    /// The port of the interface `name`'s device `file`, calling `waker` after every frame it
    /// queues and when the link changes.
    pub fn with_waker(name: &str, file: File, waker: Waker) -> std::io::Result<TapPort> {
        let n = name.to_string();
        TapPort::spawn(name, file, TAP_QUEUE_MAX, Some(waker), Box::new(move || link_state(&n)))
    }

    #[cfg(test)]
    pub fn with_probe(name: &str, file: File, capacity: usize, waker: Option<Waker>, probe: LinkProbe) -> std::io::Result<TapPort> {
        TapPort::spawn(name, file, capacity, waker, probe)
    }

    fn spawn(name: &str, file: File, capacity: usize, waker: Option<Waker>, probe: LinkProbe) -> std::io::Result<TapPort> {
        let wakes = waker.is_some();
        let mut reader = file.try_clone()?;
        let (tx, rx) = mpsc::sync_channel(capacity);
        let overflowed = Arc::new(AtomicU64::new(0));
        let stop = Arc::new(AtomicBool::new(false));
        let sent = Arc::new(AtomicBool::new(false));
        let ended = Arc::new(Mutex::new(None));
        let link = Arc::new(Mutex::new(probe()));
        let (lost, stopped, kicked, end, link_seen) = (overflowed.clone(), stop.clone(), sent.clone(), ended.clone(), link.clone());
        let handle = std::thread::Builder::new().name(format!("tap {name}")).spawn(move || {
            let mut buf = vec![0u8; 65536];
            let mut idle = READ_IDLE_MIN;
            let mut link_read = std::time::Instant::now();
            let wake = || {
                if let Some(w) = &waker {
                    w();
                }
            };
            while !stopped.load(Ordering::Acquire) {
                if kicked.swap(false, Ordering::AcqRel) {
                    idle = READ_IDLE_MIN;
                }
                if link_read.elapsed() >= LINK_POLL {
                    link_read = std::time::Instant::now();
                    let now = probe();
                    if link_seen.lock().is_ok_and(|mut l| std::mem::replace(&mut *l, now.clone()) != now) {
                        wake();
                    }
                }
                match reader.read(&mut buf) {
                    Ok(0) => {
                        if let Ok(mut e) = end.lock() {
                            *e = Some("end of file".into());
                        }
                        break;
                    }
                    Ok(n) => {
                        idle = READ_IDLE_MIN;
                        match tx.try_send(buf[..n].to_vec()) {
                            Ok(()) => wake(),
                            Err(TrySendError::Full(_)) => {
                                lost.fetch_add(1, Ordering::Relaxed);
                            }
                            Err(TrySendError::Disconnected(_)) => break,
                        }
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                    // EHOSTDOWN: the interface is not ready; the link state says so, and a
                    // read later takes frames again.
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock || e.raw_os_error() == Some(EHOSTDOWN) => {
                        std::thread::park_timeout(idle);
                        idle = (idle * 2).min(READ_IDLE_MAX);
                    }
                    Err(e) => {
                        if let Ok(mut x) = end.lock() {
                            *x = Some(format!("read error: {e}"));
                        }
                        break;
                    }
                }
            }
        })?;
        Ok(TapPort { name: name.into(), writer: file, frames: rx, overflowed, stop, sent, reader: Some(handle), wakes, ended, link })
    }
}

impl Drop for TapPort {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(h) = self.reader.take() {
            h.thread().unpark();
            let _ = h.join();
        }
    }
}

impl EthernetPort for TapPort {
    fn send(&mut self, frame: &[u8]) -> Result<(), String> {
        let f = padded(frame)?;
        if let Err(e) = self.writer.write_all(&f) {
            let e = if e.kind() == std::io::ErrorKind::WriteZero {
                std::io::Error::new(e.kind(), "the interface dropped the frame (it is down)")
            } else {
                e
            };
            if is_link_error(&e) {
                if let Ok(mut l) = self.link.lock() {
                    l.get_or_insert_with(|| format!("a write failed: {e}"));
                }
            }
            return Err(format!("tap {}: {e}", self.name));
        }
        self.sent.store(true, Ordering::Release);
        if let Some(h) = &self.reader {
            h.thread().unpark();
        }
        Ok(())
    }

    fn recv(&mut self) -> Option<Vec<u8>> {
        match self.frames.try_recv() {
            Ok(f) => Some(f),
            Err(TryRecvError::Empty) | Err(TryRecvError::Disconnected) => None,
        }
    }

    fn overflowed(&self) -> u64 {
        self.overflowed.load(Ordering::Relaxed)
    }

    fn describe(&self) -> String {
        format!("tap {}", self.name)
    }

    fn wakes(&self) -> bool {
        self.wakes
    }

    fn ended(&self) -> Option<String> {
        self.ended.lock().ok().and_then(|e| e.clone())
    }

    fn link_down(&self) -> Option<String> {
        self.link.lock().ok().and_then(|l| l.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::net::MIN_FRAME;
    use std::os::unix::net::UnixDatagram;

    fn pair() -> (File, UnixDatagram) {
        let (ours, host) = UnixDatagram::pair().unwrap();
        ours.set_nonblocking(true).unwrap();
        host.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        (File::from(std::os::fd::OwnedFd::from(ours)), host)
    }

    fn wait_for<T>(mut f: impl FnMut() -> Option<T>) -> Option<T> {
        let t0 = std::time::Instant::now();
        while t0.elapsed().as_secs() < 5 {
            if let Some(v) = f() {
                return Some(v);
            }
            std::thread::yield_now();
        }
        None
    }

    #[test]
    fn frames_go_both_ways_and_the_drop_closes_the_descriptor() {
        let (file, host) = pair();
        let mut tap = TapPort::with_probe("test0", file, TAP_QUEUE_MAX, None, Box::new(|| None)).unwrap();
        host.send(&[0x11; 64]).unwrap();
        assert_eq!(wait_for(|| tap.recv()), Some(vec![0x11; 64]));
        tap.send(&[0x22; 20]).unwrap();
        let mut buf = [0u8; 100];
        assert_eq!(host.recv(&mut buf).unwrap(), MIN_FRAME);
        drop(tap);
        assert!(host.send(&[0; 60]).is_err());
    }

    #[test]
    fn a_full_queue_drops_and_counts() {
        let (file, host) = pair();
        let mut tap = TapPort::with_probe("test1", file, 2, None, Box::new(|| None)).unwrap();
        for i in 0..5u8 {
            host.send(&[i; 60]).unwrap();
        }
        assert!(wait_for(|| (tap.overflowed() >= 3).then_some(())).is_some());
        assert_eq!(tap.recv(), Some(vec![0; 60]));
        assert_eq!(tap.recv(), Some(vec![1; 60]));
        assert_eq!(tap.recv(), None);
    }

    #[test]
    fn the_link_follows_the_probe_and_a_change_wakes_the_machine() {
        use std::sync::atomic::AtomicUsize;
        let (file, _host) = pair();
        let down = Arc::new(AtomicBool::new(false));
        let d = down.clone();
        let calls = Arc::new(AtomicUsize::new(0));
        let c = calls.clone();
        let waker: Waker = Arc::new(move || {
            c.fetch_add(1, Ordering::SeqCst);
        });
        let probe: LinkProbe = Box::new(move || d.load(Ordering::SeqCst).then(|| "the interface is down".to_string()));
        let tap = TapPort::with_probe("test2", file, TAP_QUEUE_MAX, Some(waker), probe).unwrap();
        assert!(tap.wakes() && tap.link_down().is_none());
        down.store(true, Ordering::SeqCst);
        assert!(wait_for(|| (calls.load(Ordering::SeqCst) >= 1).then_some(())).is_some());
        assert_eq!(tap.link_down().as_deref(), Some("the interface is down"));
        down.store(false, Ordering::SeqCst);
        assert!(wait_for(|| (calls.load(Ordering::SeqCst) >= 2).then_some(())).is_some());
        assert_eq!(tap.link_down(), None);
    }

    #[test]
    fn a_write_the_interface_drops_is_the_link_down() {
        let zero = std::io::Error::new(std::io::ErrorKind::WriteZero, "x");
        assert!(is_link_error(&zero));
        assert!(is_link_error(&std::io::Error::from_raw_os_error(EHOSTDOWN)));
        assert!(!is_link_error(&std::io::Error::from_raw_os_error(crate::os::abi::EINVAL)));
    }

    #[test]
    fn an_interface_the_host_does_not_have_is_gone() {
        assert_eq!(link_state("nosuchif0").as_deref(), Some("the interface is gone"));
        assert_eq!(link_state("lo0"), None, "lo0 is up");
    }
}

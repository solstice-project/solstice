//! The network: the wire the LAN port's frames go to and come from, and the host's ways of
//! carrying it.  A host has the wires its family has -- Linux and FreeBSD a TAP interface ([`tap`]), macOS
//! vmnet ([`vmnet`]) -- or none, and [`wires`] says which.  On a host without one, a request
//! for it is refused in words that say so; a host with no wire at all says what would give it
//! one ([`no_network`]).
//!
//! Reference: IEEE Std 802.3 for the frame.

use crate::os::imp;
use std::sync::Arc;

pub mod pseudowire;
pub mod tap;
pub mod vmnet;

/// The largest frame the wire carries without its frame check sequence: 14
/// header bytes and 1500 of data.
pub const MAX_FRAME: usize = 1514;
/// The smallest: a shorter one is padded to this before it is sent.
pub const MIN_FRAME: usize = 60;

/// A 48-bit MAC address.
pub type Mac = [u8; 6];

/// The segment, as the port sees it.
pub trait EthernetPort {
    /// Put one frame on the wire.  A frame shorter than [`MIN_FRAME`] is padded;
    /// a longer one than [`MAX_FRAME`] is refused.
    fn send(&mut self, frame: &[u8]) -> Result<(), String>;
    /// The next frame the wire delivered, if any.  Never blocks.
    fn recv(&mut self) -> Option<Vec<u8>>;
    /// Frames the wire delivered and lost before the port could take them (a
    /// backing's queue was full).
    fn overflowed(&self) -> u64 {
        0
    }
    /// For traces.
    fn describe(&self) -> String;
    /// Whether the wire says when a frame arrives (a [`Waker`]), so the port need not look
    /// at a quiet wire on a timer.
    fn wakes(&self) -> bool {
        false
    }
    /// Why the wire has stopped delivering frames, once it has (its reader hit the end of its
    /// descriptor, or an error): no frame arrives from it after.  `None` while it can deliver.
    fn ended(&self) -> Option<String> {
        None
    }
    /// Why the wire carries no frames now -- the link is down: the host interface is down, has
    /// no carrier, its bridge port is disabled, or a write failed as a downed interface's
    /// does.  `None` while the link is up.  Unlike [`EthernetPort::ended`] it comes back: the
    /// port watches it and reports each change to the system.
    fn link_down(&self) -> Option<String> {
        None
    }
}

/// What a wire calls, from its own thread, when a frame has arrived for the port: the
/// machine's cue to tick the bus now rather than at its next look.
pub type Waker = Arc<dyn Fn() + Send + Sync>;

/// The cable between the port and its wire, which the operator can pull out and plug back in
/// ([`Plug`]).  While it is out the link is down ([`EthernetPort::link_down`]), a send is
/// refused as a downed interface refuses a write, and what the wire delivers is lost.  Plugged
/// back in, the wire is as it was, and its own word on the link holds again.
pub struct Cable {
    wire: Box<dyn EthernetPort>,
    out: Arc<std::sync::Mutex<Option<String>>>,
}

/// The operator's hold on a [`Cable`].
#[derive(Clone, Default)]
pub struct Plug(Arc<std::sync::Mutex<Option<String>>>);

impl Cable {
    /// `wire` behind a cable that is plugged in, and the hold on it.
    pub fn new(wire: Box<dyn EthernetPort>) -> (Cable, Plug) {
        let plug = Plug::default();
        (Cable { wire, out: plug.0.clone() }, plug)
    }

    fn pulled(&self) -> Option<String> {
        self.out.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
}

impl Plug {
    /// Pull the cable out (`why`: what the link's state says); false when it was out already.
    pub fn pull(&self, why: &str) -> bool {
        let mut o = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if o.is_some() {
            return false;
        }
        *o = Some(why.to_string());
        true
    }

    /// Plug it back in; false when it was in already.
    pub fn plug_in(&self) -> bool {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).take().is_some()
    }

    /// Why the cable is out, while it is.
    pub fn pulled(&self) -> Option<String> {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
}

impl EthernetPort for Cable {
    fn send(&mut self, frame: &[u8]) -> Result<(), String> {
        match self.pulled() {
            Some(why) => Err(format!("the link is down: {why}")),
            None => self.wire.send(frame),
        }
    }
    fn recv(&mut self) -> Option<Vec<u8>> {
        if self.pulled().is_some() {
            // what arrives while the cable is out never reaches the port
            while self.wire.recv().is_some() {}
            return None;
        }
        self.wire.recv()
    }
    fn overflowed(&self) -> u64 {
        self.wire.overflowed()
    }
    fn describe(&self) -> String {
        self.wire.describe()
    }
    fn wakes(&self) -> bool {
        self.wire.wakes()
    }
    fn ended(&self) -> Option<String> {
        self.wire.ended()
    }
    fn link_down(&self) -> Option<String> {
        self.pulled().or_else(|| self.wire.link_down())
    }
}

/// The most frames a TAP interface's reader holds for the port; a frame arriving at a full
/// queue is dropped and counted ([`EthernetPort::overflowed`]).  The port takes
/// frames every look at the wire and throws away what arrives while no SAP is
/// open, so the queue only fills when the host floods the interface.
pub const TAP_QUEUE_MAX: usize = 1024;

/// `frame` as the wire carries it: padded to [`MIN_FRAME`]; refused when it is longer than
/// [`MAX_FRAME`] or shorter than an Ethernet header.
pub fn padded(frame: &[u8]) -> Result<std::borrow::Cow<'_, [u8]>, String> {
    if frame.len() > MAX_FRAME {
        return Err(format!("a {}-byte frame is longer than the wire's {MAX_FRAME}", frame.len()));
    }
    if frame.len() < 14 {
        return Err(format!("a {}-byte frame has no whole Ethernet header", frame.len()));
    }
    if frame.len() >= MIN_FRAME {
        return Ok(frame.into());
    }
    let mut v = frame.to_vec();
    v.resize(MIN_FRAME, 0);
    Ok(v.into())
}

/// A way the host carries the wire.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Wire {
    /// A TAP interface of the host's kernel: Linux's TUN/TAP driver, FreeBSD's tap(4).
    Tap,
    /// Apple's vmnet: shared NAT, host-only or bridged.
    Vmnet,
}

/// The wires this host can carry: none on a host whose family has no network yet.
pub fn wires() -> &'static [Wire] {
    imp::net::WIRES
}

/// Whether every 127/8 address is this host's loopback to bind, not 127.0.0.1 alone.
pub fn loopback_net() -> bool {
    imp::net::LOOPBACK_NET
}

/// Why this host carries no wire at all and what would give it one, when it carries none.
pub fn no_network() -> Option<String> {
    imp::net::no_network()
}

/// An IPv4 address as the declaration spells it, and what it reads as: the address and the
/// prefix length a '/' after it gives (`None`: no '/'), or `None` when it is no IPv4 address.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Address<'a> {
    pub text: &'a str,
    pub read: Option<(std::net::Ipv4Addr, Option<u32>)>,
}

impl Address<'_> {
    /// The address alone, when the spelling is one: an IPv4 address with no prefix.
    pub fn address(&self) -> Option<std::net::Ipv4Addr> {
        self.read.filter(|(_, prefix)| prefix.is_none()).map(|(ip, _)| ip)
    }

    /// The address and its prefix length: a lone address is a /32.
    pub fn interface(&self) -> Option<(std::net::Ipv4Addr, u32)> {
        self.read.map(|(ip, prefix)| (ip, prefix.unwrap_or(32)))
    }
}

/// An address as the declaration spells it: "a.b.c.d" or "a.b.c.d/prefix".
#[cfg(test)]
pub(crate) fn address(text: &str) -> Address<'_> {
    let (ip, prefix) = text.split_once('/').map_or((text, None), |(ip, p)| (ip, p.parse().ok()));
    Address { text, read: ip.parse().ok().map(|ip| (ip, prefix)) }
}

/// The last words of every refusal of a wire: the machine runs without a network too.
pub const NO_WIRE: &str = "; or run the machine with no network: declare [lan] tap = \"\", and the port varies on with no wire";

/// End the connection `stream` both ways, and wake a thread of this process blocked reading or
/// writing it: its call returns (an end of stream, or an error).  On a Unix host `shutdown`
/// wakes it; Windows promises only that later calls fail, so there the pending ones are
/// cancelled too.
pub fn end_connection(stream: &std::net::TcpStream) {
    let _ = stream.shutdown(std::net::Shutdown::Both);
    imp::sockets::wake(stream);
}

/// Stop reading the connection `stream`, and wake a thread of this process blocked reading it;
/// what is still to be written goes (a farewell to the client, say).
pub fn end_reading(stream: &std::net::TcpStream) {
    let _ = stream.shutdown(std::net::Shutdown::Read);
    imp::sockets::wake(stream);
}

/// End what this side writes on the connection `stream` (the peer reads an end of stream); its
/// reading goes on.
pub fn end_writing(stream: &std::net::TcpStream) -> std::io::Result<()> {
    stream.shutdown(std::net::Shutdown::Write)
}

/// Why the host refused to listen on a port, and what to do, when the error is a refusal this
/// host explains (Windows: the ranges of ports it reserves); `None` when the error says it.
pub fn bind_refusal(error: &std::io::Error) -> Option<String> {
    imp::sockets::bind_refusal(error)
}

/// A connection to `addr`, given `wait` -- and the time this host takes to say a port is closed:
/// Windows retries the SYN a reset answered, and a closed loopback port is refused only after
/// about two seconds; a Unix host says so at once.  A refused port is refused, not timed out.
pub fn connect(addr: &std::net::SocketAddr, wait: std::time::Duration) -> std::io::Result<std::net::TcpStream> {
    std::net::TcpStream::connect_timeout(addr, wait + imp::net::REFUSAL)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_address_reads_as_its_spelling_says() {
        let ip = std::net::Ipv4Addr::new(10, 99, 0, 1);
        assert_eq!((address("10.99.0.1").address(), address("10.99.0.1").interface()), (Some(ip), Some((ip, 32))));
        assert_eq!((address("10.99.0.1/24").address(), address("10.99.0.1/24").interface()), (None, Some((ip, 24))));
        assert_eq!(address("10.99.0.x").interface(), None);
    }

    #[test]
    fn a_frame_is_padded_to_the_least_and_refused_past_the_most_or_short_of_a_header() {
        assert_eq!(padded(&[1; 14]).unwrap().len(), MIN_FRAME);
        assert_eq!(padded(&[1; MAX_FRAME]).unwrap().len(), MAX_FRAME);
        assert_eq!(padded(&[1; MAX_FRAME + 1]).unwrap_err(), "a 1515-byte frame is longer than the wire's 1514");
        assert_eq!(padded(&[1; 13]).unwrap_err(), "a 13-byte frame has no whole Ethernet header");
    }

    /// A wire of queued frames that takes every send.
    struct Queue(std::collections::VecDeque<Vec<u8>>, u32);

    impl EthernetPort for Queue {
        fn send(&mut self, _frame: &[u8]) -> Result<(), String> {
            self.1 += 1;
            Ok(())
        }
        fn recv(&mut self) -> Option<Vec<u8>> {
            self.0.pop_front()
        }
        fn describe(&self) -> String {
            "queue".into()
        }
    }

    #[test]
    fn a_pulled_cable_takes_the_link_down_until_it_is_plugged_back_in() {
        let (mut c, plug) = Cable::new(Box::new(Queue(vec![vec![1; 60], vec![2; 60]].into(), 0)));
        assert_eq!(c.link_down(), None);
        assert!(plug.pull("the cable is pulled"));
        assert!(!plug.pull("again"), "out already");
        assert_eq!(c.link_down().as_deref(), Some("the cable is pulled"));
        assert_eq!(c.send(&[0; 60]).unwrap_err(), "the link is down: the cable is pulled");
        assert_eq!(c.recv(), None, "what arrives while it is out is lost");
        assert!(plug.plug_in());
        assert!(!plug.plug_in(), "in already");
        assert_eq!(c.link_down(), None);
        c.send(&[0; 60]).unwrap();
        assert_eq!(c.recv(), None, "the frames that came while it was out are gone");
    }
}

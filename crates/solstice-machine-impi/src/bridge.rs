//! The CISC bus bridge: `solstice_cpu_impi::system::Bus` onto the machine's own units -- the service
//! processor (bus unit 0, [`SpUnit`] over `solstice-sp`) and the MFIOP (bus unit 1, [`Mfiop`]
//! over `solstice-iop`'s controllers and `solstice-devices`' tape unit and disk).
//!
//! **The envelope translation** (the completion rules are VLIC's):
//!
//! | operation block | the bridge | completion (`+0xF`) |
//! |---|---|---|
//! | cmd 84 (BCU register write) | nothing to model | 01 |
//! | cmd 86, data byte `x1`/`x2`/`x4` (OR/AND/write) | nothing to model | 01 |
//! | cmd 86, data byte low nibble A (`8A`, BCU read) | the response's `+0x3F` bit 01 ("bus operational"); for OS/400 V1 also `+0x3A` bit 40 with card ID 0 (the unit is passed over) | 03 |
//! | cmd 03, `+0xD` bit 80 | DMA main store `+0x20` -> SP storage `+0x28`, `+0x26` bytes | 01 |
//! | cmd 03 | DMA SP storage -> main store | 01 |
//! | cmd 02/42 port B1 (direct select) | card 1: immediate status `01 40` at `+0x38`; an empty position: 04 | 03 / 04 |
//! | cmd 02/42 port FF/F0/B0/F2 (direct select) | acknowledged | 03 |
//! | cmd 02/42 unit 0 port CE, function 0x40-0x5F | the SP's function (`SpUnit::message`); its reply CE `fn \| 0x80` 100 steps later | 03 |
//! | cmd 02/42 unit 0 port CF function 0x71 (OLC) | the SP's start message CE 0x70, 200 steps later | 03 |
//! | cmd 02/42 unit 1 port CF (IPL message) | answer CF `fn \| 0x80`, status 0, 300 steps later | 03 |
//! | cmd 02/42 unit 1 port C0 0x0E (BUIP) | echoed, 300 steps later | 03 |
//! | `0D r,7` cmd 01 port 01 unit 1 | IPCF: the RRCB to the connection's controller; the op-end (`Inbound::RequestEnd`) 300 steps later | as cmd 01 (01) |
//! | `0D r,8` cmd 01 on a disk IPL | the same request, completed in its block as the instruction ends (`BusIo::complete`: no enqueue) | 02 |
//!
//! What arrives later is posted on the processor (`BusIo::post`): `Inbound::Message` (an SRM from
//! the CAT+0xB8 pool, EQM + SENDC) and `Inbound::RequestEnd` (the RISC op-end), after the steps
//! [`crate::latency`] names for the unit.

use std::sync::{Arc, Mutex};

use solstice_bus::wire::{DirectSelect, Form, IPL_CLASS, MAINT_CLASS, OLC_REQUEST, STORAGE_REQUEST};
use solstice_cpu_impi::address::{RealAddress, Step, VirtualAddress};
use solstice_cpu_impi::system::{Bus, BusFault, BusIo, BusOp, Completion, Inbound, Issue, Suspended};
use solstice_sp::ServiceProcessor;

use crate::block::{be16, be32, hex, BusCommand, OpBlock, TRANSPORT_CLASS};
pub use crate::block::MessageCommands;
use crate::latency::{IOP_REPLY_STEPS, LAN_END_FIRST_STEPS, SYNC_REQUEST_STEPS};
use crate::mfiop::{src_code, ConsoleInbound, Function, Mfiop, MfiopDeclaration, Part, Router, MFIOP_CARD, WSC_CARD};
use crate::service_side::ServiceSide;
use crate::sp::{BusEvent, SpUnit};

/// `+0x3F` of a command-86 read's response: bit 01 "bus operational" (the meaning inferred from
/// the licensed internal code's use, which needs it set); the other 15 bytes zero (chosen here,
/// not documented).
pub const BCU_READ_OK: u8 = 0x01;

/// The CISC machine's bus 0.
pub struct CiscBus {
    /// `[log] sp_trace`: every SP-storage transfer is a line of the trace.
    sp_trace: bool,
    /// The command bytes that are a message to a unit (block.rs): as the system declares them
    /// at the IPL, else V2's and V3's.
    pub messages: MessageCommands,
    /// A read of BCU register A answers "no card" for the unit (byte 0x0A bit 0x40, card ID 0),
    /// which OS/400 V1's bus manager wants ([`CiscBus::bcu`]): as the system declares it at the
    /// IPL, else the answer is left as the system sent it.
    pub register_a_answers_no_card: bool,
    /// Bus units 0 and 1: the service processor and the MFIOP ([`ServiceSide`]).
    pub service: ServiceSide,
    /// Bus unit 2, the same card's workstation function (the console's controller), when the
    /// machine declares a console ([`WSC_CARD`]).
    pub wsc: Option<Mfiop>,
    /// The bus-unit address VLIC wrote to the workstation function's card position (direct
    /// select F0 `WriteAddress`, the block's +0xE: 3 for position 2); its messages and
    /// requests then carry it.
    pub wsc_unit: Option<u8>,
    /// Bus unit 3, the 2617 LAN IOP ([`crate::mfiop::LAN_CARD`]), when the machine declares a
    /// LAN port.
    pub lan: Option<Mfiop>,
    /// The bus-unit address VLIC wrote to the LAN IOP's card position (as [`CiscBus::wsc_unit`]).
    pub lan_unit: Option<u8>,
    /// The 2617 as a card that runs its own code ([`crate::lan_card`]), where the declaration
    /// gives it its ROM: it takes the card's messages and requests in place of
    /// [`CiscBus::lan`], which still answers the direct selects and holds the wire.
    pub lan_card: Option<crate::lan_card::LanCard>,
    /// A twinax workstation controller that runs its own code ([`crate::twinax_card`]), in a
    /// card position of its own, and the bus-unit address VLIC wrote to it.
    pub twinax: Option<crate::twinax_card::TwinaxCard>,
    twinax_unit: Option<u8>,
    /// Operations performed, by command byte.
    pub ops: std::collections::BTreeMap<u8, u64>,
    /// What the units and the bus said, in the order they said it (drained by
    /// [`CiscBus::take_events`]).
    events: Vec<BusEvent>,
}

/// The tag before every line of the LAN IOP: `LAN` and its card's type (`LAN2617 `,
/// `LAN2625 `), so a 2625's log reads as the 2625's.
pub fn lan_tag(card: crate::mfiop::LanCard) -> String {
    format!("LAN{} ", card.name())
}

/// A line's text after the LAN IOP's tag, when it is one of the LAN IOP's lines.
pub fn lan_line(l: &str) -> Option<&str> {
    crate::mfiop::LanCard::ALL.into_iter().find_map(|c| l.strip_prefix(lan_tag(c).as_str()))
}

/// The tag of the LAN IOP `l`'s lines.
fn tag_of(l: &Mfiop) -> String {
    lan_tag(l.acme.as_ref().map_or(crate::mfiop::LanCard::C2617, |p| p.card))
}

impl CiscBus {
    /// The bus's state for a snapshot: the SP unit, the MFIOP, its workstation function, the
    /// workstation's bus-unit address, the operations counted.  Taken with the bus's events
    /// drained (the host's run takes them at every look).
    pub fn save_state(&self, w: &mut solstice_formats::state::Writer) -> Result<(), solstice_formats::state::StateError> {
        if !self.events.is_empty() || self.service.holds_events() {
            return Err(solstice_formats::state::StateError::new("the bus holds events the run has not taken"));
        }
        self.service.save_state(w)?;
        w.bool(self.wsc.is_some());
        if let Some(ws) = &self.wsc {
            ws.save_state(w)?;
        }
        w.put(&self.wsc_unit);
        // the LAN IOP only where the declaration has one (the state of a machine without one is
        // as it was): its port whole, a line varied on or not
        if let Some(l) = &self.lan {
            if !l.lines.is_empty() || l.acme.as_ref().is_some_and(|p| !p.link.trace.is_empty()) {
                return Err(solstice_formats::state::StateError::new("the LAN IOP holds trace lines the run has not taken"));
            }
            l.save_state(w)?;
            w.put(&self.lan_unit);
        }
        w.put(&self.ops);
        // last, the 2617 itself where it runs its own code: a state without it ends here
        if let Some(c) = &self.lan_card {
            c.save_state(w)?;
        }
        Ok(())
    }

    /// The state [`CiscBus::save_state`] wrote, over a bus built from the same declaration.
    pub fn load_state(&mut self, r: &mut solstice_formats::state::Reader) -> Result<(), solstice_formats::state::StateError> {
        self.service.load_state(r)?;
        let has = r.bool()?;
        match (&mut self.wsc, has) {
            (Some(ws), true) => ws.load_state(r)?,
            (None, false) => {}
            _ => return Err(r.error("the console's workstation function is declared here and not in the state, or the reverse")),
        }
        self.wsc_unit = r.get()?;
        if let Some(l) = &mut self.lan {
            l.load_state(r)?;
            self.lan_unit = r.get()?;
        }
        self.ops = r.get()?;
        match (&mut self.lan_card, r.remaining() > 0) {
            (Some(c), true) => c.load_state(r)?,
            (Some(_), false) => return Err(r.error("the state holds no 2617 LAN IOP running its own code: it was taken with [lan] code = \"stand-in\", and this machine declares \"own\"")),
            (None, true) => return Err(r.error("the state holds a 2617 LAN IOP running its own code, and this machine declares [lan] code = \"stand-in\" (or no LAN card)")),
            (None, false) => {}
        }
        Ok(())
    }
}

impl CiscBus {
    /// The bus of an F02: the SP over `sp` with its storage map holding `sp_storage` (the
    /// hand-over contract's fields), the MFIOP with what `mfiop` declares.
    pub fn new(sp: Arc<Mutex<ServiceProcessor>>, sp_storage: &[crate::handover::Poke], mfiop: &MfiopDeclaration, sp_trace: bool) -> std::io::Result<CiscBus> {
        let wsc = match &mfiop.console {
            Some(c) => Some(Mfiop::new(&MfiopDeclaration {
                function: Function::Workstation,
                iop: mfiop.workstation.clone(),
                workstation: mfiop.workstation.clone(),
                tape: None,
                disks: Vec::new(),
                console: Some(c.clone()),
                printers: mfiop.printers.clone(),
                load_source: mfiop.load_source,
                // the function's own serials are the built-in ones (WSC_PART's, CONSOLE_SERIAL): the
                // card's and the console's serials the chassis derives do not reach it
                card_serial: None,
                console_serial: None,
                lan: None,
            })?),
            None => None,
        };
        // the 2617 LAN IOP, a card of its own: no storage, no console, its port
        let lan = match &mfiop.lan {
            Some(port) => Some(Mfiop::new(&MfiopDeclaration {
                function: Function::Lan,
                iop: Part::new(port.card.part().0, port.card.part().1),
                // no workstation function on this card: its own type
                workstation: Part::new(port.card.part().0, port.card.part().1),
                tape: None,
                disks: Vec::new(),
                console: None,
                printers: Vec::new(),
                load_source: mfiop.load_source,
                card_serial: None,
                console_serial: None,
                lan: Some(port.clone()),
            })?),
            None => None,
        };
        let unit1 = MfiopDeclaration { console: None, printers: Vec::new(), lan: None, ..mfiop.clone() };
        let sp = SpUnit::new(sp, sp_storage, sp_trace).map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidInput, e.to_string()))?;
        let lan_card = match mfiop.lan.as_ref().and_then(|p| p.rom.as_ref()) {
            Some(rom) => {
                let invalid = |e: String| std::io::Error::new(std::io::ErrorKind::InvalidInput, e);
                // the card's station address is the machine's declared one for its port
                let station = lan.as_ref().and_then(|l| l.acme.as_ref()).map(|p| p.adapter_mac);
                Some(crate::lan_card::LanCard::new(rom, station).map_err(invalid)?)
            }
            None => None,
        };
        let service = ServiceSide::StandIn { sp, mfiop: Box::new(Mfiop::new(&unit1)?) };
        Ok(CiscBus { sp_trace, messages: Default::default(), register_a_answers_no_card: false, service, wsc, wsc_unit: None, lan, lan_unit: None, lan_card, twinax: None, twinax_unit: None, ops: Default::default(), events: Vec::new() })
    }

    /// The bus with a twinax workstation controller that runs its own code, in the card position
    /// `card` declares (2, the workstation function's, only on a bus declared without one).
    pub fn with_twinax_card(mut self, card: &crate::twinax_card::TwinaxCardDeclaration) -> CiscBus {
        self.twinax = Some(crate::twinax_card::TwinaxCard::new(card));
        self
    }

    /// The bus with `service` answering for bus units 0 and 1 in place of the stand-ins it was
    /// built with (a 9404 B10's 2507 on its own code, [`ServiceSide::Own`]).
    pub fn with_service(mut self, service: ServiceSide) -> CiscBus {
        self.service = service;
        self
    }

    /// What the units and the bus said since the last call, in order: panel events and lines.
    pub fn take_events(&mut self) -> Vec<BusEvent> {
        self.gather();
        std::mem::take(&mut self.events)
    }

    /// The units' events and lines into the bus's one ordered list.
    /// Run the 2617's own code up to now, once the system has given the card its bus unit.
    fn run_lan_card(&mut self, io: &mut dyn BusIo) -> Result<(), BusFault> {
        match (self.lan_card.as_mut(), self.lan_unit) {
            (Some(c), Some(unit)) => {
                match self.lan.as_mut().and_then(|l| l.wire.as_mut()) {
                    Some(w) => c.wire(w.as_mut(), io),
                    None => c.no_wire(),
                }
                c.advance(unit, io)
            }
            _ => Ok(()),
        }
    }

    fn gather(&mut self) {
        self.service.drain_events(&mut self.events);
        if let Some(w) = self.wsc.as_mut() {
            self.events.extend(std::mem::take(&mut w.lines).into_iter().map(BusEvent::Line));
        }
        if let Some(c) = self.lan_card.as_mut() {
            self.events.extend(std::mem::take(&mut c.lines).into_iter().map(BusEvent::Line));
        }
        if let Some(l) = self.lan.as_mut() {
            // the LAN IOP's lines name its card: its connection numbers are its own
            let tag = tag_of(l);
            self.events.extend(std::mem::take(&mut l.lines).into_iter().map(|t| BusEvent::Line(format!("{tag}{t}"))));
        }
        if let Some(y) = self.twinax.as_mut() {
            self.events.extend(std::mem::take(&mut y.lines).into_iter().map(BusEvent::Line));
        }
    }

    /// Run the twinax controller's code up to now.
    /// What the twinax card's printers were sent since the last call.
    pub fn take_printed(&mut self) -> Vec<crate::twinax_card::Printed> {
        self.twinax.as_mut().map(|y| std::mem::take(&mut y.printed)).unwrap_or_default()
    }

    /// The writes the system gave the twinax card for its printers since the last call: (port,
    /// address, begins a chain, ends one, bytes of print data).
    pub fn take_written(&mut self) -> Vec<(u8, u8, crate::twinax_card::PrinterWrite)> {
        self.twinax.as_mut().map(|y| std::mem::take(&mut y.written)).unwrap_or_default()
    }

    fn run_twinax(&mut self, io: &mut dyn BusIo) -> Result<(), BusFault> {
        let (Some(y), Some(unit)) = (self.twinax.as_mut(), self.twinax_unit) else { return Ok(()) };
        y.advance(unit, io)
    }

    fn line(&mut self, l: String) {
        self.gather();
        self.events.push(BusEvent::Line(l));
    }

    /// The operator selects panel function `f` and presses Enter: the SP's message to post on
    /// the processor now (`None` when the card's own panel takes the keys), or why the panel
    /// does nothing.
    pub fn press(&mut self, f: u8) -> Result<Option<Inbound>, crate::service_side::PressRefused> {
        self.service.press(f)
    }

    /// The operator presses one key of the card's own panel once: what the panel showed, or
    /// why the machine's panel has no key to press.
    pub fn press_key(&mut self, key: crate::mfiop_2507::Key) -> Result<String, crate::service_side::PressRefused> {
        self.service.press_key(key)
    }
}

/// The commands, one function each.
impl CiscBus {
    /// Command 86: a register write completes 01; a read (the data byte's low nibble A) completes
    /// 03 and its 16-byte response gets `+0xF` bit [`BCU_READ_OK`] (the data area at `+0x22`,
    /// where the bus manager's IPL reads it).  A data area that does not read is taken as a write.
    fn bcu(&mut self, blk: OpBlock<'_>, io: &mut dyn BusIo) -> Result<u8, BusFault> {
        let dva = blk.data_area();
        let data = io.read(dva, 0x10).unwrap_or_default();
        if !data.first().is_some_and(|b| b & 0x0F == 0x0A) {
            return Ok(0x01);
        }
        let v = io.read(dva + 0xF, 1)?[0];
        io.write(dva + 0xF, &[v | BCU_READ_OK])?;
        if self.register_a_answers_no_card {
            // OS/400 V1's bus manager identifies the unit from register A: byte 0x0A bit 0x40
            // with byte 0x0B's low six bits a card ID makes the unit type 0x20nn, the bit with
            // ID 0 passes the unit over, and the bit clear takes a default type 0x6935, which
            // its bus configuration refuses at unit 0 (check stop 0104).  Answered: the bit,
            // ID 0 (the card IDs a B10's units report are not known).
            let a = io.read(dva + 0xA, 1)?[0];
            io.write(dva + 0xA, &[a | 0x40])?;
        }
        Ok(0x03)
    }

    /// Command 03: bus-unit (the SP's) storage to or from main store.
    fn unit_storage(&mut self, blk: OpBlock<'_>, io: &mut dyn BusIo) -> Result<(), BusFault> {
        let (mva, ln, spa) = blk.unit_transfer();
        let d = if blk.to_unit() {
            let d = io.read(mva, ln)?;
            self.service.write_storage(spa, &d).map_err(BusFault::Stop)?;
            d
        } else {
            let d = self.service.read_storage(spa, ln).map_err(BusFault::Stop)?.to_vec();
            io.write(mva, &d)?;
            d
        };
        if self.sp_trace {
            // `[log] sp_trace`: every SP-storage transfer, its direction and its bytes
            let dir = if blk.to_unit() { "main store -> SP" } else { "SP -> main store" };
            let real = io.translate(mva).map_or("?".to_string(), |r| format!("{r:#x}"));
            self.line(format!("SP| step {} storage {dir} SP {spa:#06x} len {ln:#x} main {mva:#x} (real {real}): {}", io.steps(), hex(&d)));
        }
        Ok(())
    }

    /// Commands 02/42: a direct select, or a message to the SP, the workstation function or the
    /// MFIOP (`st` the completion already stored).
    fn message(&mut self, blk: OpBlock<'_>, va: VirtualAddress, st: u8, io: &mut dyn BusIo) -> Result<(), BusFault> {
        let (port, unit, data) = (blk.port(), blk.unit(), blk.data());
        let func = data[3];
        let step = io.steps();
        if DirectSelect::of(port).is_some() {
            return self.direct_select(blk, va, io);
        }
        if unit == 0 && port == MAINT_CLASS && (0x40..=0x5F).contains(&func) {
            self.service.service_message(&data, st, step, io);
            return Ok(());
        }
        if unit == 0 && port == IPL_CLASS && func == OLC_REQUEST {
            // VLIC's OLC to the SP: the service side's start ("continue") message
            if let Some(l) = self.service.olc(&data, step, io) {
                self.line(l);
            }
            return Ok(());
        }
        if self.twinax.is_some() && self.twinax_unit == Some(unit) {
            self.twinax_message(port, unit, &data, step, io);
            return Ok(());
        }
        if self.wsc.is_some() && self.wsc_unit == Some(unit) {
            self.workstation_message(port, unit, &data, step, io);
            return Ok(());
        }
        if let (Some(c), true) = (self.lan_card.as_mut(), self.lan_unit == Some(unit)) {
            // the card's own code answers: nothing is answered for it here
            c.message(port, &data, io);
            return Ok(());
        }
        if self.lan.is_some() && self.lan_unit == Some(unit) && port == TRANSPORT_CLASS && self.lan_transport(&data, step, io) {
            return Ok(());
        }
        if let (Some(l), true) = (self.lan.as_mut(), self.lan_unit == Some(unit)) {
            if let Some((src, f, d)) = l.message(port, &data, step.get()) {
                io.post(step + IOP_REPLY_STEPS, Inbound::Message { unit: 0, function: f, src, ua: unit & 0x1F, data: Some(d) });
                for (delay, f2, d2) in std::mem::take(&mut l.later) {
                    io.post(step + delay, Inbound::Message { unit: 0, function: f2, src, ua: unit & 0x1F, data: Some(d2) });
                }
            }
            return Ok(());
        }
        if unit == MFIOP_CARD {
            self.service.iop_message(port, unit, &data, step, io);
            return Ok(());
        }
        self.line(format!("BUS| step {step} message to unit {unit} port {port:02x}: {} -- no unit answers (block {})", hex(&data), hex(&blk.0[..0x30])));
        Ok(())
    }

    /// A direct select: the bus hardware answers for the card position (the workstation
    /// function's, or the MFIOP's for every other).
    fn direct_select(&mut self, blk: OpBlock<'_>, va: VirtualAddress, io: &mut dyn BusIo) -> Result<(), BusFault> {
        let (port, unit, step) = (blk.port(), blk.unit(), io.steps());
        let mask = blk.select_mask();
        if let Some(c) = self.twinax.as_ref().map(|t| t.position()).filter(|&c| mask & 0x7FFF == 0x4000 >> (c - 1)) {
            // the twinax controller in its own position answers as a loaded IOP, as the
            // workstation function does; the address VLIC writes it is its bus unit
            match DirectSelect::of(port) {
                Some(DirectSelect::WriteAddress) => {
                    self.twinax_unit = Some(unit);
                    self.line(format!("BUS| step {step} direct select WriteAddress to card {c}: the twinax controller answers at bus unit {unit} from now on"));
                }
                Some(DirectSelect::ReadImmStatus) => {
                    // the card's own answer: a 6140 says not loaded until its code runs
                    let imm = self.twinax.as_ref().map_or(crate::mfiop::IMMEDIATE_STATUS, |t| t.immediate_status());
                    self.line(format!("BUS| step {step} direct select ReadImmStatus to card {c}: the twinax controller, immediate status {:02x}{:02x}", imm[0], imm[1]));
                    io.write(va + 0x38, &imm)?;
                }
                d => self.line(format!("BUS| step {step} direct select {} ({port:#04x}) to card {c}: the twinax controller acknowledges", d.map_or("?", |d| d.name()))),
            }
            return Ok(());
        }
        let to_wsc = self.wsc.as_ref().is_some_and(|w| w.function.selected_by(mask));
        let to_lan = self.lan.as_ref().is_some_and(|l| l.function.selected_by(mask));
        if to_wsc && port == DirectSelect::WriteAddress.class() {
            self.wsc_unit = Some(unit);
            self.line(format!("BUS| step {step} direct select WriteAddress to card {WSC_CARD}: the workstation function answers at bus unit {unit} from now on"));
        }
        if let (true, Some(c)) = (to_lan && port == DirectSelect::Enable.class(), self.lan_card.as_mut()) {
            c.enable();
        }
        if to_lan && port == DirectSelect::WriteAddress.class() {
            self.lan_unit = Some(unit);
            self.line(format!("BUS| step {step} direct select WriteAddress to card {}: the 2617 LAN IOP answers at bus unit {unit} from now on", crate::mfiop::LAN_CARD));
        }
        let (status, writes) = match (self.wsc.as_mut(), self.lan.as_mut()) {
            (Some(w), _) if to_wsc => w.direct_select(port, mask, step.get()),
            (_, Some(l)) if to_lan => l.direct_select(port, mask, step.get()),
            _ => self.service.direct_select(port, mask, step.get()),
        };
        if let Some(s) = status {
            let r = io.translate(va)?;
            io.dma(r + 0xF, &[s]);
        }
        for (off, b) in writes {
            io.write(va + off, &b)?;
        }
        Ok(())
    }

    /// A message to the workstation function: STORAGE AVAILABLE (C0 07) lends it pages for its
    /// inbound records, and the system's answer to an inbound request frees that request's; the
    /// rest it answers itself, each answer and the messages it sends after it posted.
    fn workstation_message(&mut self, port: u8, unit: u8, data: &[u8; 12], step: Step, io: &mut dyn BusIo) {
        let Some(w) = self.wsc.as_mut() else { return };
        if port == TRANSPORT_CLASS && Form::of(data[3]) == Form::StorageAvailable && w.inbound.router.serves() {
            // +2 status, +4 the SLCB's real address (+4 count, +6 page size, +8 one real page
            // address each)
            let real = io.real();
            let a = be32(&data[4..8]) as usize;
            let n = real.get(a + 4..a + 6).map_or(0, be16) as usize;
            // the pages lent join those lent before, as the LAN IOP's do
            let lent: Vec<u32> = (0..n.min(16)).filter_map(|i| real.get(a + 8 + 4 * i..a + 12 + 4 * i).map(be32)).collect();
            for p in &lent {
                if !w.inbound.pages.contains(p) {
                    w.inbound.pages.push(*p);
                }
            }
            w.inbound.storage_asked = false;
            let pages = lent.iter().map(|p| format!("{p:06x}")).collect::<Vec<_>>().join(" ");
            self.line(format!("WS| step {step} storage available (status {:02x}): SLCB {a:06x}, pages {pages}", data[2]));
            self.deliver_outbox(io);
            return;
        }
        if port == TRANSPORT_CLASS && w.inbound.answered(data[3], be32(&data[4..8])) {
            // the request's pages are free again: the records that waited for them go
            self.line(format!("WS| step {step} the system's answer to an inbound request: {}", hex(data)));
            self.deliver_outbox(io);
            return;
        }
        if let Some((src, f, d)) = w.message(port, data, step.get()) {
            io.post(step + IOP_REPLY_STEPS, Inbound::Message { unit: 0, function: f, src, ua: unit & 0x1F, data: Some(d) });
            for (delay, f2, d2) in std::mem::take(&mut w.later) {
                io.post(step + delay, Inbound::Message { unit: 0, function: f2, src, ua: unit & 0x1F, data: Some(d2) });
            }
        }
    }

    /// A message to the twinax controller: its board ROM's answer, and what it sends after.
    fn twinax_message(&mut self, port: u8, unit: u8, data: &[u8; 12], step: Step, io: &mut dyn BusIo) {
        let Some(y) = self.twinax.as_mut() else { return };
        if let Some((src, f, d)) = y.message(port, data, io) {
            io.post(step + IOP_REPLY_STEPS, Inbound::Message { unit: 0, function: f, src, ua: unit & 0x1F, data: Some(d) });
        }
        for (delay, f2, d2) in std::mem::take(&mut y.later) {
            io.post(step + delay, Inbound::Message { unit: 0, function: f2, src: src_code(IPL_CLASS), ua: unit & 0x1F, data: Some(d2) });
        }
    }

    /// Command 01: an IPCF request, to the workstation function when the block's unit (`+0xE`)
    /// is its address, else to the MFIOP.  The disk VLIC's storage I/O issues its IOP requests
    /// with the synchronous form (`0D r,8`): the async form's block (`+0xC` 01, `+0x24` the
    /// message's real address, `+0x12` the issuing TDE, not an SRQ) completed in place before
    /// the instruction ends (VLIC's storage I/O tests `+0xF` = 02 right after it; inferred from
    /// the licensed internal code's use).
    fn request(&mut self, op: &BusOp, blk: OpBlock<'_>, io: &mut dyn BusIo) -> Result<(), BusFault> {
        let va = op.va;
        let asynchronous = op.issue == Issue::Asynchronous;
        let sync = !asynchronous && self.service.synchronous_requests();
        // the command byte as main store holds it now
        if !(asynchronous || sync) || io.read(va + 0xC, 1)?[0] != 0x01 {
            return Ok(());
        }
        let to_wsc = self.wsc.is_some() && self.wsc_unit == Some(blk.unit());
        let to_lan = !to_wsc && self.lan.is_some() && self.lan_unit == Some(blk.unit());
        if let (true, Some(c)) = (to_lan, self.lan_card.as_mut()) {
            // the router's queue, for the requests the card's code sends up
            let q = blk.srq();
            if asynchronous && q.bits() != 0 && c.router.is_none() {
                c.router = Some(q);
            }
            // the request goes to the card as the transport carries it; its end is the code's
            let b = io.read(va, 0x30).map_err(|a| BusFault::Stop(format!("BUS: an IPCF request's block: {a}")))?;
            let real = u32::from_be_bytes([b[0x24], b[0x25], b[0x26], b[0x27]]);
            let m = io.real().get(real as usize..real as usize + 8).map(<[u8]>::to_vec).unwrap_or_default();
            let (len, conn) = if m.len() == 8 { (u16::from_be_bytes([m[0], m[1]]), u32::from_be_bytes([m[4], m[5], m[6], m[7]])) } else { (0, u32::from_be_bytes([b[0x20], b[0x21], b[0x22], b[0x23]])) };
            c.request(va, real, len, conn, io);
            return Ok(());
        }
        if to_lan && asynchronous {
            // the LAN IOP's requests to the system go to the router that owns its connections
            let q = blk.srq();
            if let (Some(l), true) = (self.lan.as_mut(), q.bits() != 0) {
                if l.inbound.router.serves() {
                    l.inbound.router = Router::Learnt(q);
                }
            }
        }
        if to_wsc && asynchronous {
            // the router that owns this unit's connections: the SRQ an asynchronous request
            // names at +0x12 (its op-end goes there: the queue VLIC's IPCF router receives on)
            let q = blk.srq();
            if let (Some(w), true) = (self.wsc.as_mut(), q.bits() != 0) {
                if w.inbound.router.serves() {
                    w.inbound.router = Router::Learnt(q);
                }
            }
        }
        let to_twinax = self.twinax.is_some() && self.twinax_unit == Some(blk.unit());
        if let (true, Some(y)) = (to_twinax, self.twinax.as_mut()) {
            // the router's queue, for the requests the code sends up (the SRQ the request names)
            let q = blk.srq();
            if asynchronous && q.bits() != 0 && y.router.is_none() {
                y.router = Some(q);
            }
            // the request goes to the controller's code as the transport carries it; the op-end
            // is the code's
            let b = io.read(va, 0x30).map_err(|a| BusFault::Stop(format!("BUS: an IPCF request's block: {a}")))?;
            // the transport's connection is the request message's +4 (FFFFFFFF on an OPEN), as
            // the run-time VLIC names it; the block's +0x20 is the system's local number
            let real = be32(&b[0x24..0x28]);
            let m = io.real().get(real as usize..real as usize + 8).map(<[u8]>::to_vec).unwrap_or_default();
            let (len, conn) = if m.len() == 8 { (be16(&m[0..2]), be32(&m[4..8])) } else { (0, be32(&b[0x20..0x24])) };
            y.request(va, real, len, conn, io);
            return Ok(());
        }
        if let (false, false, Some(card)) = (to_wsc, to_lan, self.service.card()) {
            // the 2507 on its own code: the request goes to the card as the transport carries it
            // (the request message's real address as the token, the connection its +4), its end
            // is the card's Response.  A synchronous request's task waits for that end; one that
            // cannot wait has no way to its end here
            if asynchronous && card.router.is_none() && blk.srq().bits() != 0 {
                card.learn_router(blk.srq(), io);
            }
            let b = io.read(va, 0x30).map_err(|a| BusFault::Stop(format!("BUS: an IPCF request's block: {a}")))?;
            // the block's queue set: the one whose request queue the card's own requests are for
            card.name_queue_set(b[0x0C], b[0x0D], &*io);
            let real = be32(&b[0x24..0x28]);
            let m = io.real().get(real as usize..real as usize + 8).map(<[u8]>::to_vec).unwrap_or_default();
            let (len, conn) = if m.len() == 8 { (be16(&m[0..2]), be32(&m[4..8])) } else { (0, be32(&b[0x20..0x24])) };
            if sync && io.suspend(va)? != Suspended::Waiting {
                return Err(BusFault::Stop(format!("BUS: {}", crate::mfiop_2507::NotYet(format!("a synchronous request (block {va}) whose task cannot wait for the card's end")))));
            }
            if let Err(why) = card.request(va, real, len, conn, sync, io) {
                return Err(BusFault::Stop(format!("BUS: {why}")));
            }
            if sync {
                self.service.note(crate::mfiop::Translation::SynchronousWait);
            }
            return Ok(());
        }
        let answer = match (self.wsc.as_mut(), self.lan.as_mut()) {
            (Some(w), _) if to_wsc => w.request(va, io),
            (_, Some(l)) if to_lan => l.request(va, io),
            _ => self.service.request(va, io),
        };
        if to_wsc {
            self.deliver_outbox(io);
        }
        if to_lan {
            let settle = self.lan_ends(io);
            self.deliver_up(io, settle);
            // a SAP opened (or anything after it): the wire is looked at
            if self.lan.as_ref().is_some_and(|l| l.wire_wanted()) {
                io.look_at_time(io.time() + WIRE_LOOK);
            }
        }
        match answer {
            // a command the LAN port holds: its op-end comes when the port completes it, as an
            // asynchronous one's does.  A synchronous request (0D r,8) has no such path -- the
            // issuing task neither waits for it nor finds it ended in the block -- so it stops
            // the run; VLIC drives the card asynchronously
            Ok(None) if sync => return Err(BusFault::Stop("BUS: the LAN IOP holds a synchronous IPCF request (0D r,8): its end has no way back to the issuing task".into())),
            Ok(None) => {}
            Ok(Some((end, _))) if sync => {
                let Inbound::RequestEnd { va, id, blob, status } = end else {
                    return Err(BusFault::Stop("BUS: a synchronous IPCF request answered with no op-end".into()));
                };
                // the issuing task waits in the instruction for the end, the other ready tasks
                // running meanwhile; when it cannot wait, the end is in the block as the
                // instruction ends
                if io.suspend(va)? == Suspended::Waiting {
                    io.post(io.steps() + SYNC_REQUEST_STEPS, Inbound::SynchronousEnd { va, id, blob, status });
                    self.service.note(crate::mfiop::Translation::SynchronousWait);
                } else {
                    if let Err(a) = io.complete(Inbound::RequestEnd { va, id, blob, status }) {
                        return Err(BusFault::Stop(format!("BUS: a synchronous IPCF request's completion: {a}")));
                    }
                    self.service.note(crate::mfiop::Translation::SynchronousRequest);
                }
            }
            Ok(Some((end, delay))) => io.post(io.steps() + delay, end),
            Err(why) => return Err(BusFault::Stop(format!("BUS: the MFIOP cannot answer an IPCF request: {why}"))),
        }
        Ok(())
    }
}

/// Where the workstation function's inbound requests go: the router's SRQ, the bus unit, the
/// system's id of the console connection.
#[derive(Clone, Copy)]
struct InboundTarget {
    queue: VirtualAddress,
    unit: u8,
    conn: u32,
}

/// The largest piece of a PIU one data descriptor carries: VLIC's buffer page.
const PIU_PIECE: usize = 0x200;

impl CiscBus {
    /// Deliver the workstation function's inbound records (RISC's controller composes them) as
    /// IOP-originated IPCF requests: storage first (C0 06, RISC's STORAGE_REQUEST), then each
    /// record written into the lent pages (record, reply area, data) and announced with an F0
    /// function-01 message on the router's SRQ (`Inbound::Request`).
    pub fn deliver_outbox(&mut self, io: &mut dyn BusIo) {
        let Some(unit) = self.wsc_unit else { return };
        let step = io.steps();
        let Some(w) = self.wsc.as_mut().map(|w| &mut w.inbound) else { return };
        // a record waits until the router and the console's connection are learnt
        let (Router::Learnt(queue), Some(conn)) = (w.router, w.console_local) else { return };
        if w.outbox.is_empty() {
            return;
        }
        let to = InboundTarget { queue, unit, conn };
        let mut lines = Vec::new();
        let mut records = std::mem::take(&mut w.outbox).into_iter();
        while let Some(r) = records.next() {
            // a record needs its own page, its reply's, and one a piece, none of them one the
            // system still reads (written for a request it has not completed): a record the free
            // pages cannot hold waits, with those after it, for a completion or for more storage
            let busy = w.held.values().flatten().copied().collect();
            let Some((pages, next)) = free_pages(&w.pages, w.next_page, &busy, 2 + piu_pieces(&r.buffer)) else {
                w.outbox = std::iter::once(r).chain(records).collect();
                if !w.storage_asked {
                    w.storage_asked = true;
                    let d = [0, 1, 0, STORAGE_REQUEST, 0, 0, 0x10, 0, 0, 0, 0x02, 0];
                    io.post(step + IOP_REPLY_STEPS, Inbound::Message { unit: 0, function: STORAGE_REQUEST, src: src_code(TRANSPORT_CLASS), ua: unit & 0x1F, data: Some(d) });
                    lines.push(format!(
                        "WS| step {step} storage request (C0 06) for {} inbound record(s), the system holds {} of the {} pages lent",
                        w.outbox.len(),
                        busy.len(),
                        w.pages.len()
                    ));
                }
                break;
            };
            w.next_page = next;
            deliver_record(w, &r.buffer, pages, to, step, io, &mut lines);
        }
        for l in lines {
            self.line(l);
        }
    }
}

impl CiscBus {
    /// The op-ends of the LAN commands the 2617 held and has now completed, posted.  Returns the
    /// steps the records sent up after them wait ([`LAN_END_FIRST_STEPS`], or 0 when none ended).
    fn lan_ends(&mut self, io: &mut dyn BusIo) -> u64 {
        let Some(l) = self.lan.as_mut() else { return 0 };
        let ends = l.held_ends(io);
        let tag = tag_of(l);
        let settle = if ends.is_empty() { 0 } else { LAN_END_FIRST_STEPS };
        for (end, line) in ends {
            self.line(format!("{tag}{line}"));
            io.post(io.steps() + IOP_REPLY_STEPS, end);
        }
        settle
    }

    /// A bus-transport message to the LAN IOP: STORAGE AVAILABLE (C0 07) lends it pages, a
    /// response (C0 0x42, +4 the request id) says the system answered one of its requests.
    /// `false`: not one of those.
    fn lan_transport(&mut self, data: &[u8; 12], step: Step, io: &mut dyn BusIo) -> bool {
        let Some(l) = self.lan.as_mut() else { return false };
        let tag = tag_of(l);
        match data[3] {
            f if Form::of(f) == Form::StorageAvailable => {
                let real = io.real();
                let a = be32(&data[4..8]) as usize;
                let n = real.get(a + 4..a + 6).map_or(0, be16) as usize;
                // the pages lent join those lent before: requests the system has not completed
                // still hold some of them
                let lent: Vec<u32> = (0..n.min(16)).filter_map(|i| real.get(a + 8 + 4 * i..a + 12 + 4 * i).map(be32)).collect();
                for p in &lent {
                    if !l.inbound.pages.contains(p) {
                        l.inbound.pages.push(*p);
                    }
                }
                l.inbound.storage_asked = false;
                let pages = lent.iter().map(|p| format!("{p:06x}")).collect::<Vec<_>>().join(" ");
                self.line(format!("{tag}LAN| step {step} storage available (status {:02x}): SLCB {a:06x}, pages {pages}", data[2]));
                self.deliver_up(io, 0);
                true
            }
            // a completed response (02, 42) or an error completion (C2): +4 the request id, +8
            // the status word; the reply page and the DATA-IN as the system left them
            0x02 | 0x42 | 0xc2 => {
                let rid = be32(&data[4..8]);
                let real = io.real();
                let read = |at: u32, n: usize| real.get(at as usize..at as usize + n).map(<[u8]>::to_vec).unwrap_or_default();
                let mut settle = 0;
                let line = match l.awaiting.get(&rid).cloned() {
                    Some(w) => {
                        let c = solstice_iop::acme::port::CiscCompletion { wire: *data, reply: read(w.reply_at, 0x40), data_in: read(w.data_in_at, w.data_in as usize) };
                        let conn = l.acme.as_ref().and_then(|p| p.llc_conn);
                        let line = format!("{tag}LAN| step {step} the system's completion of request {rid} ({:?}; LLC connection {conn:x?}): {c}", w.kind);
                        l.answered(rid, &c, step.get());
                        settle = self.lan_ends(io);
                        line
                    }
                    None => format!("{tag}LAN| step {step} a completion of request {rid}, which this IOP did not send (or already completed): {}", hex(data)),
                };
                self.line(line);
                self.deliver_up(io, settle);
                true
            }
            _ => false,
        }
    }

    /// Deliver the LAN IOP's requests ([`crate::mfiop::UpRequest`]) as IOP-originated IPCF
    /// requests, the way the workstation function's go ([`CiscBus::deliver_outbox`]): storage
    /// asked for first, then each record written into the lent pages (record, reply area, a
    /// DATA-IN page when it lends one) and announced with an F0 0x81 message on the router's SRQ,
    /// `settle` steps later than it would be (the op-ends just posted reach the system first).
    pub fn deliver_up(&mut self, io: &mut dyn BusIo, settle: u64) {
        let Some(unit) = self.lan_unit else { return };
        let step = io.steps();
        let Some(l) = self.lan.as_mut() else { return };
        let tag = tag_of(l);
        let Router::Learnt(queue) = l.inbound.router else { return };
        let mut ups = l.take_up();
        ups.splice(0..0, std::mem::take(&mut l.waiting_up));
        if ups.is_empty() {
            return;
        }
        let mut lines = Vec::new();
        if l.inbound.pages.len() < 3 {
            if !l.inbound.storage_asked {
                l.inbound.storage_asked = true;
                let d = [0, 1, 0, STORAGE_REQUEST, 0, 0, 0x10, 0, 0, 0, 0x02, 0];
                io.post(step + IOP_REPLY_STEPS, Inbound::Message { unit: 0, function: STORAGE_REQUEST, src: src_code(TRANSPORT_CLASS), ua: unit & 0x1F, data: Some(d) });
                lines.push(format!("{tag}LAN| step {step} storage request (C0 06) for {} request(s)", ups.len()));
            }
            l.waiting_up = ups;
        } else {
            // a page stays the system's to read until it completes the request written in it:
            // a request the free pages cannot hold waits, with those after it, for completions
            let mut busy: std::collections::BTreeSet<u32> = l.awaiting.values().flat_map(|a| a.pages.iter().copied()).collect();
            let mut ups = ups.into_iter();
            while let Some(r) = ups.next() {
                let w = &mut l.inbound;
                // the data a request carries up (a received frame's), a page and a 6800
                // descriptor per 512-byte piece, as the workstation function's inbound PIU
                let pieces: Vec<&[u8]> = r.data.chunks(PIU_PIECE).collect();
                // the record, the reply page, the data pieces, and the DATA-IN's own page after
                // them (a request with data and an answer area: an XID the system answers)
                let data_pages = if r.data_in > 0 && !pieces.is_empty() { 1 } else { 0 };
                let Some((held, next)) = free_pages(&w.pages, w.next_page, &busy, 2 + pieces.len().max(1) + data_pages) else {
                    // the free pages are too few: the IOP asks for more storage
                    if !w.storage_asked {
                        w.storage_asked = true;
                        let d = [0, 1, 0, STORAGE_REQUEST, 0, 0, 0x10, 0, 0, 0, 0x02, 0];
                        io.post(step + IOP_REPLY_STEPS, Inbound::Message { unit: 0, function: STORAGE_REQUEST, src: src_code(TRANSPORT_CLASS), ua: unit & 0x1F, data: Some(d) });
                        lines.push(format!(
                            "{tag}LAN| step {step} storage request (C0 06): {} request(s) wait, the system holds {} of the {} pages lent",
                            ups.len() + 1,
                            busy.len(),
                            w.pages.len()
                        ));
                    }
                    l.waiting_up = std::iter::once(r).chain(ups).collect();
                    break;
                };
                busy.extend(held.iter().copied());
                w.next_page = next;
                let (rec_at, reply_at) = (held[0], held[1]);
                let data_at = held[2 + if data_pages > 0 { pieces.len() } else { 0 }];
                let piece_at: Vec<u32> = (0..pieces.len()).map(|i| held[2 + i]).collect();
                let rid = w.next_rid;
                w.next_rid += 1;
                let lent: Vec<(usize, u32)> = pieces.iter().zip(piece_at.iter()).map(|(p, &at)| (p.len(), at)).collect();
                for (piece, &at) in pieces.iter().zip(piece_at.iter()) {
                    io.dma(RealAddress::new(at), piece);
                }
                if r.data_in > 0 {
                    io.dma(RealAddress::new(data_at), &vec![0u8; r.data_in as usize]);
                }
                let rec = up_record(r.conn, rid, reply_at, &r.block, &lent, (r.data_in > 0).then_some((r.data_in, data_at)));
                io.dma(RealAddress::new(reply_at), &[0u8; 0x40]);
                io.dma(RealAddress::new(rec_at), &rec);
                let mut m = [0u8; 12];
                m[3] = 0x81;
                m[4..8].copy_from_slice(&rec_at.to_be_bytes());
                m[8..12].copy_from_slice(&r.conn.to_be_bytes());
                io.post(step + IOP_REPLY_STEPS + settle + r.after, Inbound::Request { queue, bus: 0, ua: unit & 0x1F, src: src_code(TRANSPORT_CLASS), data: m });
                lines.push(format!("{tag}LAN| step {step} request {rid} ({:?}) at {rec_at:06x} on the system's connection {:08x}: {}", r.kind, r.conn, hex(&rec)));
                l.awaiting.insert(rid, crate::mfiop::Awaiting { kind: r.kind, reply_at, data_in_at: data_at, data_in: r.data_in, pages: held, block: r.block.clone() });
            }
        }
        for t in lines {
            self.line(t);
        }
    }
}

/// `need` of the lent pages `pool` for one IOP-originated request, in ring order from `next`,
/// none of them `busy` (written for a request the system has not completed): the pages and the
/// ring position after the last; `None` when the free pages are too few.
fn free_pages(pool: &[u32], next: usize, busy: &std::collections::BTreeSet<u32>, need: usize) -> Option<(Vec<u32>, usize)> {
    let n = pool.len();
    let mut held = Vec::new();
    for k in 0..n {
        let i = next + k;
        let p = pool[i % n];
        if !busy.contains(&p) && !held.contains(&p) {
            held.push(p);
            if held.len() == need {
                return Some((held, i + 1));
            }
        }
    }
    None
}

/// An IOP-originated request record: `LLLL 0001 <the system's connection id> 10000080 <id> 0
/// <reply real>`, `3000 LLLL` + the block, a `6800 LLLL <real>` descriptor per piece of the data
/// it carries up, a `4800 LLLL <real>` for the DATA-IN it lends; padded to doublewords
/// ([`pad_up_record`]), its length counting the padding.
fn up_record(conn: u32, rid: u32, reply_at: u32, block: &[u8], pieces: &[(usize, u32)], data_in: Option<(u16, u32)>) -> Vec<u8> {
    let mut rec = Vec::new();
    rec.extend_from_slice(&[0, 0, 0, 1]);
    rec.extend_from_slice(&conn.to_be_bytes());
    rec.extend_from_slice(&0x1000_0080u32.to_be_bytes());
    rec.extend_from_slice(&rid.to_be_bytes());
    rec.extend_from_slice(&[0; 4]);
    rec.extend_from_slice(&reply_at.to_be_bytes());
    rec.extend_from_slice(&[0x30, 0]);
    rec.extend_from_slice(&(block.len() as u16).to_be_bytes());
    rec.extend_from_slice(block);
    // the next element starts on a doubleword boundary (a 0x4720's 0x12-byte block is followed
    // by two zero bytes, a 0x4c20's 0x18-byte block by four); the element's length does not
    // count them.  With a word boundary the system reads a 0x4c20's next element from inside
    // the pad and refuses the record (bus transport function 0x82, 0x3111)
    rec.resize((rec.len() + 7) & !7, 0);
    for &(len, at) in pieces {
        rec.extend_from_slice(&[0x68, 0]);
        rec.extend_from_slice(&(len as u16).to_be_bytes());
        rec.extend_from_slice(&at.to_be_bytes());
    }
    if let Some((len, at)) = data_in {
        rec.extend_from_slice(&[0x48, 0]);
        rec.extend_from_slice(&len.to_be_bytes());
        rec.extend_from_slice(&at.to_be_bytes());
    }
    pad_up_record(&mut rec);
    let len = rec.len() as u16;
    rec[0..2].copy_from_slice(&len.to_be_bytes());
    rec
}

/// How often the bus looks at the 2617's wire, in the machine's time: 50 ms (the wire's reader
/// holds what arrives meanwhile).
pub const WIRE_LOOK: u64 = solstice_cpu_impi::system::TOD_HZ / 20;

/// An IOP-originated record is a whole number of doublewords: zeros after its last element
/// make it so, and its length (`+0`) counts them.  The system fetches such a record in
/// doublewords; one of 0x34 bytes (a 0x18-byte block, no descriptor) it takes in but never
/// routes on to the request's handler, nor completes.
fn pad_up_record(rec: &mut Vec<u8>) {
    rec.resize((rec.len() + 7) & !7, 0);
}

/// The 512-byte pieces an inbound record's PIU is delivered in (at least one).
fn piu_pieces(buffer: &[u8]) -> usize {
    let dl = buffer.get(0x2A..0x2C).map_or(0, be16) as usize;
    let len = dl.min(buffer.len().saturating_sub(0x2C));
    ((len + PIU_PIECE - 1) / PIU_PIECE).max(1)
}

/// One inbound record (`buffer`: RISC's, its 12-byte 4d10 block at `+0x1C`, the PIU's length at
/// `+0x2A`, the PIU from `+0x2C`) into `pages` (its own, its reply's, one a piece of the PIU),
/// held until the system answers it, and its F0 message posted.  The record: `LLLL 0001 <the system's connection id> 10000080 <id> 0 <reply real>`, `3000 000c` +
/// the 4d10 block, then a `6800 LLLL <data real>` descriptor per piece (the form and the routing
/// inferred from the licensed internal code's use).
fn deliver_record(w: &mut ConsoleInbound, buffer: &[u8], pages: Vec<u32>, to: InboundTarget, step: Step, io: &mut dyn BusIo, lines: &mut Vec<String>) {
    let b = buffer;
    if b.len() < 0x2C {
        return;
    }
    let block = b[0x1C..0x28].to_vec();
    let dl = be16(&b[0x2A..0x2C]) as usize;
    let piu = b[0x2C..(0x2C + dl).min(b.len())].to_vec();
    // the PIU in 512-byte pieces, one storage page and one 6800 descriptor each, as the
    // system's own outbound records carry data (the caller took them)
    let pieces: Vec<&[u8]> = if piu.len() <= PIU_PIECE { vec![&piu[..]] } else { piu.chunks(PIU_PIECE).collect() };
    let k = pieces.len();
    let (rec_at, reply_at, data_pages) = (pages[0], pages[1], &pages[2..]);
    let data_at = data_pages[0];
    let rid = w.next_rid;
    w.next_rid += 1;
    let rec = inbound_record(to.conn, rid, reply_at, &block, &pieces, data_pages);
    io.dma(RealAddress::new(rec_at), &rec);
    for (piece, &at) in pieces.iter().zip(data_pages.iter()) {
        io.dma(RealAddress::new(at), piece);
    }
    if k > 1 {
        lines.push(format!("WS| step {step} inbound PIU of {} bytes in {k} descriptors (pages {})", piu.len(), data_pages.iter().map(|p| format!("{p:06x}")).collect::<Vec<_>>().join(" ")));
    }
    // the inbound request's form byte (+3): 0x81, the one form every release takes as an
    // inbound request
    let mut m = [0u8; 12];
    m[3] = 0x81;
    m[4..8].copy_from_slice(&rec_at.to_be_bytes());
    m[8..12].copy_from_slice(&to.conn.to_be_bytes());
    io.post(step + IOP_REPLY_STEPS * (k as u64 + 1), Inbound::Request { queue: to.queue, bus: 0, ua: to.unit & 0x1F, src: src_code(TRANSPORT_CLASS), data: m });
    lines.push(format!("WS| step {step} inbound request {rid} at {rec_at:06x} (data {data_at:06x}): PIU {}", hex(&piu)));
    w.held.insert(rid, pages);
}

/// The inbound request record (see [`deliver_record`]).
fn inbound_record(conn: u32, rid: u32, reply_at: u32, block: &[u8], pieces: &[&[u8]], data_pages: &[u32]) -> Vec<u8> {
    let k = pieces.len();
    let mut rec = Vec::with_capacity(0x28 + 8 * k);
    rec.extend_from_slice(&((0x28 + 8 * k) as u16).to_be_bytes());
    rec.extend_from_slice(&[0, 1]);
    rec.extend_from_slice(&conn.to_be_bytes());
    // +8: 0x10000080 -- byte +B bit 0x80 asks for a response (inferred from the licensed internal
    // code's use: a release that answers only such requests would leak the connection's
    // outstanding count otherwise)
    rec.extend_from_slice(&0x1000_0080u32.to_be_bytes());
    rec.extend_from_slice(&rid.to_be_bytes());
    rec.extend_from_slice(&[0; 4]);
    rec.extend_from_slice(&reply_at.to_be_bytes());
    rec.extend_from_slice(&[0x30, 0, 0, 0x0c]);
    rec.extend_from_slice(block);
    for (piece, &at) in pieces.iter().zip(data_pages.iter()) {
        rec.extend_from_slice(&[0x68, 0]);
        rec.extend_from_slice(&(piece.len() as u16).to_be_bytes());
        rec.extend_from_slice(&at.to_be_bytes());
    }
    rec
}

impl CiscBus {
    /// OS/400 V1's bus, declared at the IPL with V1's processor forms: messages as command 82
    /// ([`CiscBus::messages`]), BCU register A answering "no card"
    /// ([`CiscBus::register_a_answers_no_card`]), request messages read whole on every unit
    /// ([`Mfiop::contiguous_requests`]: the form is the system's, not one IOP's), a display
    /// station's key and keyboard identification in its VPD record
    /// ([`Mfiop::station_keyboard_vpd`]), the workstation function at its card position's
    /// unit (V1 never writes the card an address, no direct select F0, and addresses it as
    /// unit 2, its C0 0E message to unit 2), each disk answering as its own type where V1R1
    /// knows it and as a 9335-B01 otherwise ([`Mfiop::declare_v1_disks`]), the tape as a 6346
    /// ([`Mfiop::answer_tape_as`]), and both naming their microcode loads.
    pub fn declare_v1(&mut self) {
        self.messages = MessageCommands::V1;
        self.register_a_answers_no_card = true;
        self.service.declare_v1();
        if let Some(w) = self.wsc.as_mut() {
            w.contiguous_requests = true;
            w.station_keyboard_vpd = true;
        }
        if let Some(l) = self.lan.as_mut() {
            l.contiguous_requests = true;
        }
        if self.wsc.is_some() && self.wsc_unit.is_none() {
            self.wsc_unit = Some(WSC_CARD);
        }
    }
}

impl Bus for CiscBus {
    fn operate(&mut self, op: &BusOp, io: &mut dyn BusIo) -> Result<Completion, BusFault> {
        let blk = OpBlock(&op.block);
        *self.ops.entry(blk.command_byte()).or_insert(0) += 1;
        let command = blk.command(self.messages);
        let st = match command {
            BusCommand::Bcu => self.bcu(blk, io)?,
            // 03 = sent, the addressed unit answers (as VLIC's SP I/O expects; command 02 never 01)
            BusCommand::Message => 0x03,
            _ => 0x01,
        };
        io.write(op.va + 0xF, &[st])?;
        match command {
            BusCommand::UnitStorage => self.unit_storage(blk, io)?,
            BusCommand::Message => self.message(blk, op.va, st, io)?,
            _ => {}
        }
        self.request(op, blk, io)?;
        self.service.advance(io);
        self.run_lan_card(io)?;
        self.run_twinax(io)?;
        self.gather();
        if let Some(why) = self.service.take_stop() {
            return Err(BusFault::Stop(format!("BUS: {why}")));
        }
        let status = io.real()[(op.real + 0xF).index()];
        Ok(Completion { status })
    }

    /// The scripted operator (`SpUnit::script`): at its step, the SP's 0x5D message.  And the
    /// 2617's wire, every [`WIRE_LOOK`] of the machine's time while it has one: the frames it
    /// delivered go up.
    fn look(&mut self, io: &mut dyn BusIo) -> Result<(), BusFault> {
        let now = io.steps().get();
        let mut next = None;
        if let Some(at) = self.service.look(now, io) {
            next = Some(at);
        }
        // with the card on its own code the wire is the card's: the port that stands in for it
        // must not take the frames
        let wanted = self.lan_card.is_none() && self.lan.as_mut().is_some_and(|l| l.poll_wire(now));
        // the commands the frames completed end before the records the frames sent up: as on the
        // wire, an XID's response before the SABME that followed it
        let settle = self.lan_ends(io);
        if wanted {
            self.deliver_up(io, settle);
            let wire = io.step_at(io.time() + WIRE_LOOK).get();
            next = Some(next.map_or(wire, |a: u64| a.min(wire)));
        }
        if let Some(at) = next {
            io.look_at(Step(at));
        }
        self.run_lan_card(io)?;
        self.run_twinax(io)?;
        self.gather();
        if let Some(why) = self.service.take_stop() {
            return Err(BusFault::Stop(format!("BUS: {why}")));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::{free_pages, pad_up_record, up_record};
    use std::collections::BTreeSet;

    /// OS/400 V1's declaration reaches every unit of the bus: its request messages are
    /// contiguous whichever IOP they go to, so the workstation function reads them whole too,
    /// and answers at its card position's unit with the station VPD record V1 wants.
    #[test]
    fn declaring_v1_declares_the_workstation_function_as_it_does_the_mfiop() {
        use crate::mfiop::{DiskUnit, Function, LoadSource, MfiopDeclaration, Part, DISK_POSITION, WSC_IOP_PART};
        use std::sync::{Arc, Mutex};
        let sp = Arc::new(Mutex::new(solstice_sp::ServiceProcessor::new(solstice_sp::SpDeclaration { clock: None })));
        let decl = MfiopDeclaration {
            function: Function::Mfiop,
            iop: Part::new(crate::MFIOP_PART.0, crate::MFIOP_PART.1),
            tape: None,
            disks: vec![DiskUnit { part: Part::new("6103", "030"), serial: "0000001".into(), image: None, sectors: 0x1000, position: DISK_POSITION, load_source: true }],
            console: Some(Part::new("3196", "0A1")),
            workstation: Part::new(WSC_IOP_PART.0, WSC_IOP_PART.1),
            printers: Vec::new(),
            load_source: LoadSource::Disk,
            card_serial: None,
            console_serial: None,
            lan: None,
        };
        let mut bus = super::CiscBus::new(sp, &[], &decl, false).unwrap();
        let w = bus.wsc.as_ref().expect("a console declares the workstation function");
        let super::ServiceSide::StandIn { mfiop, .. } = &bus.service else { unreachable!("the stand-ins") };
        assert!(!mfiop.contiguous_requests && !w.contiguous_requests && bus.wsc_unit.is_none());
        assert!(!bus.register_a_answers_no_card);
        bus.declare_v1();
        let w = bus.wsc.as_ref().unwrap();
        let super::ServiceSide::StandIn { mfiop, .. } = &bus.service else { unreachable!("the stand-ins") };
        assert_eq!(bus.messages, super::MessageCommands::V1);
        assert!(bus.register_a_answers_no_card);
        assert!(mfiop.contiguous_requests && w.contiguous_requests);
        assert!(mfiop.station_keyboard_vpd && w.station_keyboard_vpd);
        assert_eq!(bus.wsc_unit, Some(super::WSC_CARD));
    }

    /// Main store and what the bus posted, for the inbound path.
    struct Store {
        real: Vec<u8>,
        posted: Vec<super::Inbound>,
    }

    impl super::BusIo for Store {
        fn steps(&self) -> super::Step {
            super::Step(1)
        }
        fn time(&self) -> u64 {
            0
        }
        fn translate(&mut self, _: super::VirtualAddress) -> Result<super::RealAddress, solstice_cpu_impi::system::Access> {
            Ok(super::RealAddress::new(0))
        }
        fn read(&mut self, _: super::VirtualAddress, n: usize) -> Result<Vec<u8>, solstice_cpu_impi::system::Access> {
            Ok(vec![0; n])
        }
        fn write(&mut self, _: super::VirtualAddress, _: &[u8]) -> Result<(), solstice_cpu_impi::system::Access> {
            Ok(())
        }
        fn real(&self) -> &[u8] {
            &self.real
        }
        fn dma(&mut self, real: super::RealAddress, data: &[u8]) {
            self.real[real.index()..real.index() + data.len()].copy_from_slice(data);
        }
        fn post(&mut self, _: super::Step, what: super::Inbound) {
            self.posted.push(what);
        }
        fn complete(&mut self, _: super::Inbound) -> Result<(), solstice_cpu_impi::system::Access> {
            Ok(())
        }
        fn suspend(&mut self, _: super::VirtualAddress) -> Result<super::Suspended, solstice_cpu_impi::system::Access> {
            Ok(super::Suspended::Running)
        }
        fn tracing(&self) -> bool {
            false
        }
        fn event(&mut self, _: &str) {}
        fn look_at(&mut self, _: super::Step) {}
        fn step_at(&self, _: u64) -> super::Step {
            super::Step(1)
        }
        fn end_lap(&mut self) {}
    }

    /// The console and two printers activated by one request: three records go up at once, and
    /// the eight pages V2R3 lends hold two.  The third waits for one of them to be completed; it
    /// used to be written over the first, still unread, and V2R3 ended the IPL.
    #[test]
    fn an_inbound_record_waits_rather_than_overwrite_one_the_system_has_not_completed() {
        use crate::mfiop::{Function, LoadSource, MfiopDeclaration, Part, Router, WSC_IOP_PART};
        use std::sync::{Arc, Mutex};
        let sp = Arc::new(Mutex::new(solstice_sp::ServiceProcessor::new(solstice_sp::SpDeclaration { clock: None })));
        let decl = MfiopDeclaration {
            function: Function::Mfiop,
            iop: Part::new(crate::MFIOP_PART.0, crate::MFIOP_PART.1),
            tape: None,
            disks: Vec::new(),
            console: Some(Part::new("3477", "0FC")),
            workstation: Part::new(WSC_IOP_PART.0, WSC_IOP_PART.1),
            printers: Vec::new(),
            load_source: LoadSource::Tape,
            card_serial: None,
            console_serial: None,
            lan: None,
        };
        let mut bus = super::CiscBus::new(sp, &[], &decl, false).unwrap();
        bus.wsc_unit = Some(super::WSC_CARD);
        let mut io = Store { real: vec![0; 0x4000], posted: Vec::new() };
        // the SLCB: eight 512-byte pages
        let (slcb, pool) = (0x100usize, (0..8u32).map(|i| 0x1000 + 0x200 * i).collect::<Vec<_>>());
        io.real[slcb + 4..slcb + 8].copy_from_slice(&[0, 8, 2, 0]);
        for (i, p) in pool.iter().enumerate() {
            io.real[slcb + 8 + 4 * i..slcb + 12 + 4 * i].copy_from_slice(&p.to_be_bytes());
        }
        // +RSP(ACTLU) of LU 7, LU 21 and the console
        let piu = |lsid: u8| [0x3d, lsid, 0xeb, 0x80, 0, 0x0d, 1, 1, 0, 0x84, 0, 0, 0];
        let w = &mut bus.wsc.as_mut().unwrap().inbound;
        w.router = Router::Learnt(super::VirtualAddress::new(0x1234));
        w.console_local = Some(0x39788f);
        for lsid in [0x47, 0x55, 0x40] {
            let mut buffer = vec![0u8; 0x2C];
            buffer[0x2B] = 13;
            buffer.extend(piu(lsid));
            w.outbox.push(solstice_bus::ioa::InboundRecord { buffer, ..Default::default() });
        }
        // the records announced since the last look, each read back from main store as the system
        // reads it: its id, its address, its PIU
        let announced = |io: &mut Store| -> Vec<(u32, u32, Vec<u8>)> {
            let at: Vec<u32> = io.posted.drain(..).filter_map(|p| if let super::Inbound::Request { data, .. } = p { Some(super::be32(&data[4..8])) } else { None }).collect();
            let word = |a: u32| super::be32(&io.real[a as usize..a as usize + 4]);
            at.iter().map(|&a| (word(a + 0xC), a, io.real[word(a + 0x2C) as usize..][..13].to_vec())).collect()
        };
        let mut lend = [0u8; 12];
        lend[3] = 0x07;
        lend[4..8].copy_from_slice(&(slcb as u32).to_be_bytes());
        bus.deliver_outbox(&mut io);
        assert!(announced(&mut io).is_empty(), "storage is asked for first");
        bus.workstation_message(super::TRANSPORT_CLASS, super::WSC_CARD, &lend, super::Step(1), &mut io);
        let sent = announced(&mut io);
        assert_eq!(sent.iter().map(|s| s.2.clone()).collect::<Vec<_>>(), [piu(0x47).to_vec(), piu(0x55).to_vec()], "both as written");
        assert_eq!(bus.wsc.as_ref().unwrap().inbound.outbox.len(), 1, "the console's waits");
        // the system completes the first (C0 42, its id at +4): the third goes, the second as it was
        let mut done = [0u8; 12];
        done[3] = 0x42;
        done[4..8].copy_from_slice(&sent[0].0.to_be_bytes());
        bus.workstation_message(super::TRANSPORT_CLASS, super::WSC_CARD, &done, super::Step(1), &mut io);
        let third = announced(&mut io);
        assert_eq!(third.len(), 1);
        assert_eq!(third[0].2, piu(0x40));
        let w = &mut bus.wsc.as_mut().unwrap().inbound;
        assert!(w.outbox.is_empty());
        assert_eq!(w.held.keys().copied().collect::<Vec<_>>(), [sent[1].0, third[0].0]);
        assert!(w.held[&sent[1].0].iter().all(|p| !w.held[&third[0].0].contains(p)), "no page is in two requests");
        // a record the system refuses (C0 82) is named by its address; an id not held is nobody's
        assert!(!w.answered(0x42, 99));
        assert!(w.answered(0x82, sent[1].1));
        assert!(w.answered(0xC2, third[0].0));
        assert!(w.held.is_empty());
    }

    #[test]
    fn a_request_takes_only_pages_the_system_has_completed() {
        let pool = [0x100, 0x200, 0x300, 0x400, 0x500, 0x600, 0x700, 0x800];
        // nothing held: the ring from its position
        assert_eq!(free_pages(&pool, 6, &BTreeSet::new(), 3), Some((vec![0x700, 0x800, 0x100], 9)));
        // pages of an unanswered request are passed over
        let busy: BTreeSet<u32> = [0x100, 0x200, 0x300].into();
        assert_eq!(free_pages(&pool, 0, &busy, 3), Some((vec![0x400, 0x500, 0x600], 6)));
        // the free pages too few: the request waits
        let busy: BTreeSet<u32> = [0x100, 0x200, 0x300, 0x400, 0x500, 0x600].into();
        assert_eq!(free_pages(&pool, 0, &busy, 3), None);
        // 71 frames into 8 pages, none completed: two go, the rest wait (no page written twice)
        let mut busy = BTreeSet::new();
        let (mut next, mut sent) = (0, 0);
        while let Some((held, n)) = free_pages(&pool, next, &busy, 3) {
            busy.extend(held);
            next = n;
            sent += 1;
        }
        assert_eq!(sent, 2);
    }


    #[test]
    fn a_received_frame_goes_up_with_a_6800_descriptor_per_page_of_its_data() {
        // a 0x1c-byte 0x4d11 block and 0x2e0 bytes of data in two pieces
        let r = up_record(0x10b, 9, 0x2000, &[0u8; 0x1c], &[(0x200, 0x3000), (0xe0, 0x3200)], None);
        assert_eq!(r.len(), 0x1c + 0x1c + 16);
        assert_eq!(&r[0..2], &(r.len() as u16).to_be_bytes());
        assert_eq!(&r[4..8], &0x10bu32.to_be_bytes());
        assert_eq!(&r[0x18..0x1c], &[0x30, 0, 0, 0x1c]);
        assert_eq!(&r[0x38..0x40], &[0x68, 0, 0x02, 0x00, 0, 0, 0x30, 0x00]);
        assert_eq!(&r[0x40..0x48], &[0x68, 0, 0x00, 0xe0, 0, 0, 0x32, 0x00]);
        // a GetConfig's: its DATA-IN descriptor, as before
        let g = up_record(0x106, 1, 0x2000, &[0u8; 0x1c], &[], Some((0x100, 0x4000)));
        assert_eq!((g.len(), &g[0x38..0x40]), (0x40, &[0x48, 0, 0x01, 0x00, 0, 0, 0x40, 0x00][..]));
    }

    /// A 0x4c20 (an XID the remote sent, for the system to answer): its 0x18-byte block ends at
    /// +0x34, so four zero bytes come before the 6800 element at +0x38 -- at +0x34 the system
    /// reads the element from inside the pad and refuses the record (0x82, 0x3111).
    #[test]
    fn an_xid_records_elements_start_on_a_doubleword_boundary() {
        let r = up_record(0x10b, 0x5e, 0x3212, &[0x4cu8; 0x18], &[(0x46, 0x328400)], Some((0x124, 0x323600)));
        assert_eq!(&r[0x18..0x1c], &[0x30, 0, 0, 0x18], "the element's length is the block's");
        assert_eq!(&r[0x34..0x38], &[0, 0, 0, 0]);
        assert_eq!(&r[0x38..0x40], &[0x68, 0, 0, 0x46, 0, 0x32, 0x84, 0]);
        assert_eq!(&r[0x40..0x48], &[0x48, 0, 0x01, 0x24, 0, 0x32, 0x36, 0]);
    }

    #[test]
    fn a_datagrams_descriptor_starts_on_a_doubleword_boundary() {
        // a 0x12-byte 0x4720 block ends at +0x2e: two zero bytes, then the 6800 descriptor at the
        // next doubleword, +0x30
        let r = up_record(0x10b, 0x4e, 0x2000, &[0x47u8; 0x12], &[(0x54, 0xbdc000)], None);
        assert_eq!(&r[0x18..0x1c], &[0x30, 0, 0, 0x12], "the element's length is the block's");
        assert_eq!(&r[0x2e..0x30], &[0, 0]);
        assert_eq!(&r[0x30..0x38], &[0x68, 0, 0, 0x54, 0, 0xbd, 0xc0, 0]);
        assert_eq!(r.len(), 0x38);
    }

    #[test]
    fn an_up_record_is_padded_to_whole_doublewords() {
        // a 0x18-byte block and no descriptor: 0x34 bytes, sent as 0x38
        let mut r = vec![1u8; 0x34];
        pad_up_record(&mut r);
        assert_eq!(r.len(), 0x38);
        assert_eq!(&r[0x34..], &[0, 0, 0, 0]);
        // a record already whole is left as it is
        let mut r = vec![1u8; 0x40];
        pad_up_record(&mut r);
        assert_eq!(r.len(), 0x40);
    }
}

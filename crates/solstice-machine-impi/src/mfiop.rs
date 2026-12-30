//! The multi-function IOP (MFIOP), bus unit 1 of the 9402 F02: the card that holds the load
//! source (the tape unit and the disk) and the console's twinax port.
//!
//! **Concepts.**  An IOP is answered three ways on this bus: a *direct select* to its card
//! position, which the bus hardware answers itself
//! (read immediate status `B1`: acknowledge + loaded); *IPL messages* (port CF) and the *bus
//! transport* exchange (port C0, the BUIP), answered by the IOP with a message of the same port;
//! and *IPCF requests* -- `0D r,7` command 01, an RRCB whose command block is a CCIOA command --
//! answered by the controller behind the connection with an op-end.  The IPCF commands are the
//! RISC IOP's code for code (OPEN 0x0100, 0x0332 Resource Scan Table, 0x07FF, the tape's 0200/
//! 3200/0A00/1004/31xx, the disk's 1100/0200/1001/1081...), so the controllers are
//! `solstice-iop`'s, unchanged: [`IopControlIoa`] for the IOP's own connection and a
//! [`StorageIoa`] for each of its two storage attachments.  What this module writes is the
//! envelope: the CISC connection selectors, the request's addresses, the op-end; and the places
//! VLIC accepts another answer than the RISC IOP gives ([`Translation::ALL`]).

use std::collections::BTreeMap;
use std::path::Path;

use solstice_bus::cisc::CiscRequest;
use solstice_formats::state::{Reader, StateError, Writer};
use solstice_bus::ioa::{Command, Ioa, Outcome, Reply};
use solstice_bus::ipcf::{Connections, ServiceSelector};
use solstice_bus::mem::{GuestMemory, MemError, Real};
use solstice_bus::wire::{card_of, DirectSelect, IplMessage, IPL_CLASS};
use solstice_devices::dasd::{DasdImage, DasdUnit};
use solstice_devices::traits::DiskGeometry;
use solstice_cpu_impi::address::{RealAddress, Step, VirtualAddress};
use solstice_cpu_impi::system::{BusIo, Inbound, Transfer};
use solstice_iop::declarations::{Resource, Topology, VpdRecord, RST_ENTRY};
use solstice_devices::display5250::Display5250;
pub use solstice_iop::acme::LanCard;
use solstice_iop::acme::port::{AcmePort, CiscCompletion, UpCall, UpKind, UpOn};
use solstice_iop::lan::trace::RecordForm;
use solstice_iop::{IopControlIoa, StorageIoa, WorkstationIoa};

use crate::block::{be32, hex, TRANSPORT_CLASS};
use crate::latency::{IOP_REPLY_STEPS, IOP_REPLY_STEPS_RUNTIME};

/// The card position the MFIOP sits in (bus 0 card 1: direct-select mask `0x4000`).
pub const MFIOP_CARD: u8 = 1;
/// The immediate status of the loaded MFIOP at a `B1` direct select: block `+0x38..` =
/// `01 40` (acknowledge, loaded; inferred from the licensed internal code's use).
pub const IMMEDIATE_STATUS: [u8; 2] = [0x01, 0x40];
/// A direct select to a position with no card: completion 04, `+0x30` and `+0x3E` zero (taken as
/// "no card", inferred from the licensed internal code's use; consistent with RISC `ring.rs`
/// `DirectSelectStatus::Absent`).
pub const EMPTY_SLOT_STATUS: u8 = 0x04;
/// The block's `+0x3E` byte for an empty position: **0x04**.  With `+0x3E & 0x0C == 0` an empty
/// position is treated as an IOP to recover, with long delays; bit 04 or 08 lets the bus walk
/// pass it with no recovery.  Bit 08 also sets a bus-block flag; 04 is the smaller change.  Its
/// meaning ("no card") is inferred from the licensed internal code's use.
pub const EMPTY_SLOT_IMMEDIATE: u8 = 0x04;
/// The CISC IPCF connection selectors (open block `+0x08/+0x0A`, as V3R2 opens them) and
/// what they are for.  RISC's are `0005/0005` (the IOP), `0004/0000` (disk), `0008/0000`
/// (optical, and the tape on V4R4): not the same numbers ([`Translation::ALL`]).
pub const SELECTOR_IOP: ServiceSelector = ServiceSelector::new(0x0002, 0x0002);
pub const SELECTOR_TAPE: ServiceSelector = ServiceSelector::new(0x0005, 0x0002);
pub const SELECTOR_DISK: ServiceSelector = ServiceSelector::new(0x0001, 0x0001);
/// The run-time VLIC's (the disk IPL): `0010/0010` opens the IOP itself (the first open after
/// the bus IPL), and `0008/0000` -- RISC's STORAGE_OPTICAL -- opens the load-source disk (the
/// unit inferred from the licensed internal code's use).
pub const SELECTOR_IOP_RUNTIME: ServiceSelector = ServiceSelector::new(0x0010, 0x0010);
/// The RAS connection the system opens to an IOP it IPLed after the IPL (its focal point then
/// assigned with `07FF`): `0005/0000`; routed to the IOP's control controller.
pub const SELECTOR_IOP_RAS: ServiceSelector = ServiceSelector::new(0x0005, 0x0000);
pub const SELECTOR_DISK_RUNTIME: ServiceSelector = solstice_bus::ipcf::ServiceSelector::STORAGE_OPTICAL;
/// OS/400 V1's run-time open of the load-source disk (its storage management's, at the first
/// IPL from the disk): `0008/0008`, the open's unit address the disk's as with
/// [`SELECTOR_DISK_RUNTIME`].
pub const SELECTOR_DISK_RUNTIME_V1: ServiceSelector = ServiceSelector::new(0x0008, 0x0008);
/// `entry+0x1C` bit `0x08` of a disk unit's Resource Scan Table entry: an entry with it
/// whose key bytes 0-1 are `01 00` is taken as the load-source disk (the meaning "disk unit"
/// inferred from the licensed internal code's use); RISC sets no such bit.  Every disk unit's
/// entry carries it: the load-source search tests the bit AND the key, so the key, not the bit,
/// picks the load source (the bit on a second unit chosen here, by that meaning).
pub const RST_FLAG_CISC_DISK: u8 = 0x08;
/// The suppressed short read's completion on the CISC: status **`02808000`** with RISC's own
/// short-block code **0x05** in reply byte 0 and the residual at blob+4 -- the tape mark's shape.
/// The CISC system takes a short block only as category 02 *with status byte 1 = 80 and byte 2
/// bit 80* and code 05 (inferred from the licensed internal code's use); RISC's bare
/// `02000000` is not recognised, and `00008000` reads as a clean full-length block.
pub const TAPE_SHORT_STATUS: u32 = 0x0280_8000;
pub const TAPE_SHORT_CODE: u8 = 0x05;

/// The tape-mark answer on the CISC: status **`02808000`** (category 2; byte 1 = 0x80; byte 2 bit
/// 0x80 = the extended code valid) with RISC's own reply code **0x83**.  The CISC system takes
/// category 02 code 0x83 *with status byte 1 = 0x80 and byte 2 bit 0x80* as the tape mark (the
/// file count goes up), on a read and on a space (inferred from the licensed internal code's
/// use).  RISC's bare `02000000` + 0x83 is not recognised, and `02008000` + 03 is not counted
/// as a file, so a later space by files would land one file late.
pub const TAPE_MARK_STATUS: u32 = 0x0280_8000;
pub const TAPE_MARK_CODE: u8 = 0x83;
/// The disk's `0x0F00` Initialize: completed at once.  RISC's StorageIoa holds its op-end
/// 1,500,000 steps; VLIC does not poll 0x7700 in between, so the hold changes nothing but the
/// steps.
pub const DISK_INITIALIZE: u16 = 0x0F00;


/// A device's type: its card type (CCIN) and model.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Part {
    pub ccin: String,
    pub model: String,
}

impl Part {
    pub fn new(ccin: &str, model: &str) -> Part {
        Part { ccin: ccin.into(), model: model.into() }
    }
}

/// The tape unit the MFIOP holds.
#[derive(Clone, Debug)]
pub struct TapeUnit {
    pub part: Part,
    pub serial: String,
    /// The cartridge in it, a SIMH .tap (a read-only file is a write-protected cartridge).
    pub cartridge: Option<std::path::PathBuf>,
    /// Its position under the IOP: byte 0 of its controller's key (`nn FFFFFF`) and of its own.
    /// Controller numbers are positions, not kinds (a 9401-P03 arranges its tape after its
    /// disks, [`P03_TAPE_POSITION`]); the A02's and the F02's is [`TAPE_POSITION`].
    pub position: u8,
}

/// A disk unit the MFIOP holds: the load source, or another unit beside it (a 9402 D02 has two).
#[derive(Clone, Debug)]
pub struct DiskUnit {
    pub part: Part,
    pub serial: String,
    /// Its DASD image (created sparse when absent); `None`, a disk held in memory.
    pub image: Option<std::path::PathBuf>,
    pub sectors: u64,
    /// Its position under the IOP, as the tape's: byte 0 of its controller's key (`nn FFFFFF`),
    /// of its own (`nn 000000`) and of its bus address (`nn00`).  The chassis's `[disk_unit.N]`
    /// gives it; [`DISK_POSITION`] is the A02's and the F02's.
    pub position: u8,
    /// The load-source disk unit: the one an IPL of type A or B reads, whose Resource Scan
    /// Table entry carries the load-source flag on a disk IPL.  Exactly one unit of a
    /// declaration carries it.
    pub load_source: bool,
}

/// A twinax printer on the workstation function, at its port and switch setting.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Printer {
    pub port: u8,
    pub switch: u8,
    pub part: Part,
}

/// Which of the card's two functions an IOP is: each answers at its own bus unit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Function {
    /// The MFIOP proper, bus unit [`MFIOP_CARD`]: the disk and tape units.
    Mfiop,
    /// The twinax workstation function, bus unit [`WSC_CARD`]: the console and printers.
    Workstation,
    /// A 2617 LAN IOP, a card of its own at [`LAN_CARD`]: its Ethernet port.
    Lan,
}

impl Function {
    /// The card position (bus unit) the function answers at.
    pub const fn card(self) -> u8 {
        match self {
            Function::Mfiop => MFIOP_CARD,
            Function::Workstation => WSC_CARD,
            Function::Lan => LAN_CARD,
        }
    }

    /// Whether a direct select's card-position mask names this function's card alone (bus
    /// card c is bit `0x4000 >> (c - 1)`; bit 15 is not a position).
    pub const fn selected_by(self, mask: u16) -> bool {
        mask & 0x7FFF == 0x4000 >> (self.card() - 1)
    }
}

/// Where the IPL loads come from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LoadSource {
    /// The install tape (an IPL of type D).
    Tape,
    /// The load-source disk (an IPL of type A or B).
    Disk,
}

/// What an IOP of the card has attached, as the chassis declares it.  The resource scan table
/// carries a controller entry in front of each storage device ([`TAPE_CONTROLLER_KEY`],
/// [`DISK_CONTROLLER_KEY`]): the configuration manager hangs the devices under the IOP
/// through them.
#[derive(Clone, Debug)]
pub struct MfiopDeclaration {
    pub function: Function,
    /// The IOP's own card type and model, its resource scan table entry's (key FFFFFFFF):
    /// [`MFIOP_PART`], or [`WSC_IOP_PART`] for the workstation function.
    pub iop: Part,
    pub tape: Option<TapeUnit>,
    /// The disk units, each at its own position; one of them the load source.
    pub disks: Vec<DiskUnit>,
    /// The console on the workstation function's port 0 address 0: the display's type.  `None`
    /// declares no workstation function: no RST entry, no controller.
    pub console: Option<Part>,
    /// The workstation function's own card type (its BUIP answer, its IOP and controller RST
    /// entries), when the chassis declares a console: [`WSC_IOP_PART`], or the model's own (the
    /// system's configuration manager classes an IOP by this type from a table of the types it
    /// knows; an IOP of a type it does not know gets no Report Status Table request, so no
    /// console is found behind it).
    pub workstation: Part,
    /// The twinax printers on the workstation function, each named by its address
    /// ([`station_key`]) and activated on 7 x port + switch setting ([`station_lu`]).  Only with
    /// a console (the function is the console's).
    pub printers: Vec<Printer>,
    /// Where the IPL comes from: the resource scan table names that device as the load
    /// source (RISC's flag 0x10, on the disk's entry for a disk IPL; inferred from the
    /// licensed internal code's use: the flag says where the IPL came from).
    pub load_source: LoadSource,
    /// The MFIOP card's serial (and its workstation function's), [`unit_serial`] A0; `None`:
    /// none for the card, [`WSC_PART`]'s for the workstation function.
    pub card_serial: Option<String>,
    /// The console's serial, [`unit_serial`] C0; `None`: [`CONSOLE_SERIAL`].
    pub console_serial: Option<String>,
    /// The 2617 LAN IOP's port, for [`Function::Lan`] alone.
    pub lan: Option<LanPort>,
}

/// The Ethernet port of a 2617 LAN IOP, as the chassis declares it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LanPort {
    /// The adapter's station address, returned by the LAP initialization.
    pub mac: [u8; 6],
    /// The LAP initialization's media byte (result `+0x1d`): a declared personality value, not
    /// a proved one.
    pub media: u8,
    /// The machine's instructions a guest second: the IOP's clock in its trace records runs
    /// at the processor's time.
    pub steps_per_second: u64,
    /// The card: a 2617, or OS/400 V2's 2625.
    pub card: LanCard,
    /// The card's own ROM, when the machine has it (`init --lan-code-from TAP`): the card then
    /// runs its own code ([`crate::lan_card`]) in place of the port that stands in for it.
    pub rom: Option<Vec<u8>>,
}

/// The card position a 2617 LAN IOP sits in: bus 0 card 3 (direct-select mask `0x1000`), the
/// first position after the MFIOP's two functions that VLIC's bus walk reads.
pub const LAN_CARD: u8 = 3;
/// The LAP initialization's media byte a 2617 port reports (declared, not proved).
pub use solstice_iop::acme::MEDIA_BYTE as LAN_MEDIA_BYTE;
/// The 2617's card type and model (its RST entry, its BUIP answer).
pub const LAN_IOP_PART: (&str, &str) = LanCard::C2617.part();
/// The LID the 2617 names in its GLD answer: `A1000049`, the Ethernet MAC/LAP logical program
/// (the LLC `A1000040` runs above it); chosen here, since the IOP load is not modelled.
pub const LAN_LID: u32 = 0xA100_0049;
/// The 2617's port entry: `00000000` (chosen here).  The card reports no adapter entry: the
/// system takes a 2617 for a communications IOP that also attaches work stations, and builds
/// the adapter `00FFFFFF` itself when the IOP's own entry is narrow (+0x1C bits 0x60 clear).  An
/// adapter entry of the card's own would be a second adapter under the same key, and with it
/// the system varies on the tape before the console and loses the console (inferred from the
/// licensed internal code's use).
pub const LAN_PORT_KEY: u32 = 0x0000_0000;
/// The 2625's adapter entry, between the IOP and its port: OS/400 V2 builds no adapter for the
/// card itself, and without one its configuration manager faults on the port's entry
/// (MEASURED on V2R1); the key is the one the 2617's system builds.
pub const LAN_2625_ADAPTER_KEY: u32 = 0x00FF_FFFF;

/// The MFIOP's tape position on the A02 and the F02: 00 (chosen here, not documented for them).
pub const TAPE_POSITION: u8 = 0x00;
/// The MFIOP's disk position on the A02 and the F02: 01 (chosen here, not documented).
pub const DISK_POSITION: u8 = 0x01;
/// The 9401-P03's tape position: 07, after the disk positions, as a 9401-P03 arranges it.
pub const P03_TAPE_POSITION: u8 = 0x07;

/// A unit's serial made from the machine's (`PP-SSSSSSS`): its last five digits and a two-digit
/// role code (A0 the MFIOP card -- the workstation function is the same card, one serial --, C0
/// the console, Dn disk unit n, E0 the tape), so every unit of every machine is told apart and
/// traced to its machine (values chosen here, in the seven-hex-digit form).  `None` when the
/// machine serial is not that form.
pub fn unit_serial(system_serial: &str, code: &str) -> Option<String> {
    let seq = system_serial.split_once('-').map_or(system_serial, |(_, s)| s);
    (seq.len() == 7 && seq.chars().all(|c| c.is_ascii_hexdigit()) && code.len() == 2).then(|| format!("{}{}", &seq[2..], code).to_ascii_uppercase())
}

/// A storage resource's serial in the packed form a CISC RST carries: `PP-HHHHHHH`, the plant and
/// seven hex digits.  VLIC takes the entry's last four serial bytes (+0x18..+0x1B) as the serial
/// and, when the first byte's high nibble is 0, prints them as seven hex digits.  So
/// `00-0123456` (an example) is `00 12 34 56` there.  Seven hex digits with no plant (`0000001`,
/// the chassis default) are packed the same way: left as seven EBCDIC characters, the last four
/// bytes `F0 F0 F0 F1` have a high nibble set and DST would show three characters and a hex
/// byte, `00-000F1`.  `None` for any other form (seven EBCDIC characters that are not all hex,
/// kept as RISC's).  The plant is not in these bytes (which field carries it is not
/// documented).
pub fn packed_serial(serial: &str) -> Option<[u8; 4]> {
    let hex = |t: &str| t.chars().all(|c| c.is_ascii_hexdigit());
    let seq = match serial.split_once('-') {
        Some((plant, seq)) if plant.len() == 2 && hex(plant) => seq,
        Some(_) => return None,
        None => serial,
    };
    if seq.len() != 7 || !hex(seq) {
        return None;
    }
    Some(u32::from_str_radix(seq, 16).ok()?.to_be_bytes())
}

/// The MFIOP of the A02 and the F02: card type **2642**, model 001.  The system classes an IOP by its RST CCIN
/// (workstation, storage, communications or multifunction); the type must be one it takes as a
/// multifunction IOP that holds disks and a tape.  2642 is such a type; the pick, and the model
/// 001, chosen here.
pub const MFIOP_PART: (&str, &str) = ("2642", "001");

/// The workstation function: the SAME card answering at a SECOND bus-unit address, as a
/// 9401-P03 arranges it (one card, one serial, the console behind the second address at port 0
/// station 0).  So the console's controller is its own IOP to VLIC, bus unit 2 ([`WSC_CARD`]),
/// type 2661, a workstation-class type, with a controller entry, key `00FFFFFF`, of the same
/// type.  On the F02 the same arrangement is assumed (carried over from its low-end sibling):
/// the system accepts a console only behind a workstation-class IOP or a combined IOP whose
/// function is console-capable.  Unit-address format 2, as RISC's controller.
pub const WSC_CARD: u8 = 2;
pub const WSC_IOP_PART: (&str, &str) = ("2661", "001");
/// The LID the workstation function names in its GLD answer: chosen here (the MFIOP's own code).
pub const WSC_LID: u32 = 0xA000_0001;
pub const WSC_KEY: u32 = 0x00FF_FFFF;
/// The serial: chosen here (the card's serial, seven characters in the RST field).
pub const WSC_PART: (&str, &str, &str) = ("2661", "001", "0000001");
/// A twinax station's resource key at port `port`, switch setting `switch`: `pp ss 00 FF`, the
/// port and the switch setting in the first two bytes, device FF.  The console's is `000000FF`
/// (0.0).  OS/400 reads a station's address from these two bytes: V1R1 activates a device
/// description only on the station whose key starts with its PORT and SWTSET, and V3R2's
/// autoconfiguration gives the printer it finds there that port and switch setting.
pub const fn station_key(port: u8, switch: u8) -> u32 {
    (port as u32) << 24 | (switch as u32) << 16 | 0xFF
}
/// The console station's resource key: port 0, switch setting 0, device FF (the form a
/// 9401-P03's console has).
pub const CONSOLE_KEY: u32 = station_key(0, 0);
/// The LU OS/400 activates the device at port `port`, switch setting `switch` on: 7 x port +
/// switch setting (the console's 0).
pub fn station_lu(port: u8, switch: u8) -> u8 {
    7 * port + switch
}
/// The console's serial: chosen here (seven characters in the RST).
pub const CONSOLE_SERIAL: &str = "0000002";
/// The console's twinax port (port 0, address 0: the primary console's).
pub const CONSOLE_PORT: u16 = 0;

/// The key of the load-source disk's resource: bytes 0-1 `01 00` (what the load-source search
/// takes), the rest chosen here.
pub const DISK_KEY: u32 = 0x0100_0000;
/// The tape unit's key: 00000000 (chosen here).
pub const TAPE_KEY: u32 = 0x0000_0000;
/// The IOP's own key: FFFFFFFF (what VLIC looks for).
pub const IOP_KEY: u32 = 0xFFFF_FFFF;
/// The storage controllers (IOAs) under the IOP: key `nn FF FFFF`, `nn` = byte 0 of the keys of
/// the devices behind it.  The system takes an IOP's children from the RST entries with byte 0
/// not FF and byte 1 FF, and finds the load source's controller there by key byte 0, then the
/// unit under it by key byte 1 (inferred from the licensed internal code's use); with no
/// controller entry it finds no controller.  The workstation function's controller
/// ([`WSC_KEY`]) has the same form, and a disk controller carries the disk unit's own type and
/// model, as a 9401-P03 arranges them.
pub const TAPE_CONTROLLER_KEY: u32 = 0x00FF_FFFF;
pub const DISK_CONTROLLER_KEY: u32 = 0x01FF_FFFF;
/// The IPL message a bus test sends (the message wrap): the unit returns the system's own bytes.
const MESSAGE_WRAP: u8 = 0x00;
/// The DASD sector: 8 header bytes and 512 data (as RISC's).
pub const DISK_SECTOR: usize = 520;

/// Which controller an IPCF connection reaches.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Route {
    /// The transport's own connection 1 (VLIC sends its OPENs there).
    Transport,
    Control,
    Tape,
    Disk,
    /// The twinax workstation function (the console).
    Workstation,
    /// The 2617 LAN IOP's Ethernet port.
    Lan,
}

/// Main store as the bus sees it during an operation: the processor's real storage, read and
/// written by DMA (no translation, no watch) -- the CISC bus's [`GuestMemory`].
pub struct Dma<'a>(pub &'a mut dyn BusIo);

impl GuestMemory for Dma<'_> {
    fn read(&mut self, at: Real, into: &mut [u8]) -> Result<(), MemError> {
        let r = self.0.real();
        let a = at.get() as usize;
        match r.get(a..a + into.len()) {
            Some(s) => {
                into.copy_from_slice(s);
                Ok(())
            }
            None => Err(MemError { real: at.get(), len: into.len(), what: "beyond main store" }),
        }
    }
    fn write(&mut self, at: Real, from: &[u8]) -> Result<(), MemError> {
        let a = at.get() as usize;
        if a + from.len() > self.0.real().len() {
            return Err(MemError { real: at.get(), len: from.len(), what: "beyond main store" });
        }
        self.0.dma(RealAddress::new(at.get() as u32), from);
        Ok(())
    }
}

/// The MFIOP.
pub struct Mfiop {
    /// Which of the card's functions this IOP is (and so the bus unit it answers at).
    pub function: Function,
    /// The IOP's own card type (its RST entry's, and the workstation function's BUIP answer's).
    iop: Part,
    /// Messages this IOP sends on its own after an answer: (delay, function, data).
    pub later: Vec<(u64, u8, [u8; 12])>,
    /// A request message is read for its whole length (its halfword at +0) from its real
    /// address on, across its page's end (OS/400 V1: its messages are contiguous in real storage
    /// and carry no continuation descriptor): as the system declares it at the IPL.
    pub contiguous_requests: bool,
    /// OS/400 V1's display VPD: a twinax display station's Read VPD record starts with the
    /// station's key and carries its keyboard identification at record `+0x20`
    /// ([`STATION_VPD_KEYBOARD_ID`]).
    pub station_keyboard_vpd: bool,
    /// VPD records the system wrote (`0x0331` Write VPD), by resource key: a later Read VPD of
    /// the resource answers with the record as written.  Run state, carried in the IOP's saved
    /// state, so a resumed run answers as the run it was saved from.  It does not outlast the
    /// IPL: the bus is built anew at each one and nothing keeps the record beside the disk, so
    /// the system writes it again when it next checks the controller's microcode.
    written_vpd: std::collections::BTreeMap<u32, Vec<u8>>,
    /// RST entry `+0x10` by resource key: the microcode load the resource runs
    /// ([`Mfiop::declare_v1_disks`]).
    load_ids: Vec<(u32, u32)>,
    /// Where the IPL came from: from the disk, the run-time VLIC talks to this IOP (requests
    /// name their connection in the message, the disk's are synchronous).
    pub load_source: LoadSource,
    /// The tape connection holds after an exception (a tape mark, the end of data): its
    /// later requests do not reach the unit until VLIC's `0x0300` Continue (inferred from the
    /// licensed internal code's use).
    tape_held: bool,
    conns: Connections,
    routes: BTreeMap<u32, Route>,
    /// The system's own token of each connection it opened (open block `+4`) -> the id the IOP
    /// gave it: the run-time VLIC addresses its requests by its own token, the D-IPL's by the id
    /// (they agree).
    locals: BTreeMap<u32, u32>,
    control: IopControlIoa,
    tape: StorageIoa,
    disk: StorageIoa,
    /// The twinax workstation function, when the chassis declares the console.
    workstation: Option<WorkstationIoa>,
    /// Each printer station's resource key.
    printers: Vec<u32>,
    topology: Topology,
    /// The storage entries whose serial is packed: (key, the four serial bytes).
    packed_serials: Vec<(u32, [u8; 4])>,
    /// The disk units' resource keys (their positions'), in declaration order.
    disk_keys: Vec<u32>,
    /// The tape's resource key, when the chassis declares a tape.
    tape_key: Option<u32>,
    /// Lines for the trace.
    pub lines: Vec<String>,
    /// Requests answered, by `(route, command)`.
    pub served: BTreeMap<(Option<Route>, u16), u64>,
    /// The CISC answers actually given ([`Translation::ALL`]), counted.
    pub translated: BTreeMap<Translation, u64>,
    /// The console's inbound path (the workstation function's).
    pub inbound: ConsoleInbound,
    /// The console's events (5250 writes, availability) the RISC controller reported, for the
    /// machine's TN5250 listener to take (`take_console_events`).
    pub console_events: Vec<solstice_bus::ioa::ConsoleEvent>,
    /// The 2617 LAN IOP's port ([`Function::Lan`] alone): its Acme stack.
    pub acme: Option<AcmePort>,
    /// The LAN IOP's requests delivered and not yet answered, by request id.
    pub awaiting: BTreeMap<u32, Awaiting>,
    /// The system's own id of the LAN IOP's control connection (its OPEN's local id).
    pub control_local: Option<u32>,
    /// The LAN IOP's requests taken from its port that wait for storage to be lent.
    pub waiting_up: Vec<UpRequest>,
    /// The LAN port's wire (the `[lan]` TAP interface), or none: what the system sends is
    /// dropped and nothing arrives.
    pub wire: Option<Box<dyn solstice_host::net::EthernetPort>>,
    /// Why the 2617's wire's reader ended, once it has (said once, as the RISC port says it).
    pub wire_ended: Option<String>,
    /// The operator's hold on the cable to the wire, when there is a wire.
    pub plug: Option<solstice_host::net::Plug>,
    /// Why the wire's link was down at the last look; `None` while up.
    pub link_down: Option<String>,
    /// The wire's link has been up since the wire was attached: a link down before it never
    /// was up is not a loss (not saved: the wire is attached again).
    pub link_seen: bool,
    /// The LAN commands the port holds, by ticket.
    pub held: BTreeMap<u64, HeldEnd>,
}

/// A request the LAN IOP sends the system (an IOP-originated IPCF request): on the connection
/// the system names `conn` (its own id), its block, the DATA-IN it lends room for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UpRequest {
    pub conn: u32,
    pub kind: UpKind,
    pub block: Vec<u8>,
    /// The data it carries to the system (a received frame's).
    pub data: Vec<u8>,
    pub data_in: u16,
    /// Steps after its delivery the request is announced (after an op-end it must follow).
    pub after: u64,
}

/// A delivered request's answer areas: the response record's page, the DATA-IN's page and length.
/// A LAN command the port holds (its outcome `Pending`): its op-end is posted when the port
/// completes it ([`Mfiop::held_ends`]), its DATA-IN written into the buffers the request named.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HeldEnd {
    /// The operation block's address and the request's id, as its op-end names them.
    pub va: u64,
    pub rid: u32,
    pub code: u16,
    /// The request's DATA-IN buffers (`CiscRequest::fills`).
    pub fills: Vec<(u64, usize)>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Awaiting {
    pub kind: UpKind,
    pub reply_at: u32,
    pub data_in_at: u32,
    pub data_in: u16,
    /// The lent pages the request was written in (record, reply, data), the system's to read
    /// until it completes the request.
    pub pages: Vec<u32>,
    /// The request's block, for an answer the port takes by it (a link station's).
    pub block: Vec<u8>,
}

solstice_formats::state_struct!(UpRequest { conn, kind, block, data, data_in, after });
solstice_formats::state_struct!(Awaiting { kind, reply_at, data_in_at, data_in, pages, block });
solstice_formats::state_struct!(HeldEnd { va, rid, code, fills });

impl Mfiop {
    /// The LAN IOP's requests up, each on the connection the system knows it by.  One that
    /// names a connection not open yet waits.
    pub fn take_up(&mut self) -> Vec<UpRequest> {
        let locals = &self.locals;
        let Some(p) = self.acme.as_mut() else { return Vec::new() };
        let (ready, waiting): (Vec<UpCall>, Vec<UpCall>) = std::mem::take(&mut p.up).into_iter().partition(|u| !(u.on == UpOn::Control && self.control_local.is_none()));
        p.up = waiting;
        ready
            .into_iter()
            .map(|u| UpRequest {
                conn: match u.on {
                    UpOn::Control => self.control_local.unwrap_or(0),
                    UpOn::Llc(local) | UpOn::Mac(local) => local,
                    // the system's id of the IOP's connection `id`: its open's local id
                    UpOn::Conn(id) => locals.iter().find(|(_, v)| **v == id).map_or(id, |(l, _)| *l),
                },
                kind: u.kind,
                block: u.block,
                data: u.data,
                data_in: u.data_in,
                after: u.after,
            })
            .collect()
    }

    /// The system answered request `rid` of the LAN IOP's: what it wrote back goes to the port.
    pub fn answered(&mut self, rid: u32, c: &CiscCompletion, step: u64) -> Option<UpKind> {
        let w = self.awaiting.remove(&rid)?;
        if let Some(p) = self.acme.as_mut() {
            match w.kind {
                UpKind::Station(conn) => p.station_answered(conn, &w.block, c, step),
                kind => p.config_answered(kind, c, step),
            }
        }
        self.drain_acme(step);
        Some(w.kind)
    }

    /// The frames the wire delivered, to the port (which sends up what its SAPs take); whether
    /// the wire is to be looked at again ([`Mfiop::wire_wanted`]).
    pub fn poll_wire(&mut self, step: u64) -> bool {
        let Some(p) = self.acme.as_mut() else { return false };
        if let Some(w) = self.wire.as_mut() {
            p.counts.looks += 1;
            let mut any = false;
            // never more requests up waiting for the system's pages than the RISC port's backlog
            // bound: past it the frames wait in the host's bounded queue
            while p.up.len() + self.waiting_up.len() < solstice_iop::lan::WIRE_BACKLOG_MAX.value() {
                let Some(f) = w.recv() else { break };
                any = true;
                p.receive(&f, step);
            }
            p.counts.looks_active += u64::from(any);
            if self.wire_ended.is_none() {
                if let Some(why) = w.ended() {
                    self.lines.push(format!("LAN| ! step {step} the wire's reader ended: {why}: no frame arrives from it now ({})", w.describe()));
                    self.wire_ended = Some(why);
                }
            }
        }
        p.tick(step);
        self.watch_link(step);
        self.drain_acme(step);
        self.wire_wanted()
    }

    /// The wire, behind a cable the operator can pull ([`solstice_host::net::Cable`]).
    pub fn attach_wire(&mut self, wire: Box<dyn solstice_host::net::EthernetPort>) {
        // the link is taken as up: a TAP interface has no carrier until its descriptor is
        // attached, and the first look says whether it is down
        let (cable, plug) = solstice_host::net::Cable::new(wire);
        self.link_down = None;
        self.link_seen = false;
        // a new reader: an earlier one's end (kept by a snapshot) is not this one's
        self.wire_ended = None;
        self.wire = Some(Box::new(cable));
        self.plug = Some(plug);
    }

    /// Look at the wire's link, and tell the port of each change.
    pub fn watch_link(&mut self, step: u64) {
        let (Some(w), Some(p)) = (self.wire.as_ref(), self.acme.as_mut()) else { return };
        let now = w.link_down();
        if !self.link_seen {
            // a TAP interface or its bridge port not up yet at the attach: the adapter has had
            // no link to lose, so the line is not failed; the first look that finds it up arms
            // the watch
            match &now {
                Some(why) if self.link_down.as_ref() != Some(why) => {
                    self.lines.push(format!("LAN| step {step} the link is not up yet: {why}; the adapter waits for it"));
                }
                Some(_) => {}
                None => {
                    self.link_seen = true;
                    if self.link_down.is_some() {
                        self.lines.push(format!("LAN| step {step} the link is up"));
                    }
                    if p.link_down {
                        p.link_changed(false, step);
                    }
                }
            }
            self.link_down = now;
            return;
        }
        if now == self.link_down {
            return;
        }
        match &now {
            Some(why) => self.lines.push(format!("LAN| ! step {step} the link is down: {why}")),
            None => self.lines.push(format!("LAN| step {step} the link is up again")),
        }
        p.link_changed(now.is_some(), step);
        self.link_down = now;
    }

    /// The op-ends of the LAN commands the port completed since the last look: each one's
    /// DATA-IN written into the buffers its request named, with the trace's line on it.
    pub fn held_ends(&mut self, io: &mut dyn BusIo) -> Vec<(Inbound, String)> {
        let Some(p) = self.acme.as_mut() else { return Vec::new() };
        let mut out = Vec::new();
        for c in p.completions() {
            let Some(h) = self.held.remove(&c.ticket) else {
                self.lines.push(format!("LAN| ! the port completed ticket {:#x}, which no request holds: dropped", c.ticket));
                continue;
            };
            let mut mem = Dma(&mut *io);
            let mut di = CiscRequest::data_in_over(&h.fills, &mut mem);
            let room = di.capacity();
            if !c.data_in.is_empty() {
                di.put(&c.data_in);
            }
            let blob = match c.reply {
                Some(Reply::Blob(b)) => b,
                _ => [0; 16],
            };
            let line = format!(
                "IPCF| request {:08x} ({:04x}, ticket {:#x}) completed by the port: status {:08x} blob {}; DATA-IN {:#x} of {room:#x} bytes{}",
                h.rid,
                h.code,
                c.ticket,
                c.status,
                hex(&blob),
                c.data_in.len(),
                if c.data_in.is_empty() { String::new() } else { format!(": {}", hex(&c.data_in)) }
            );
            out.push((Inbound::RequestEnd { va: VirtualAddress::new(h.va), id: h.rid, blob, status: c.status }, line));
        }
        out
    }

    /// The 2617's counters for the end-of-run report, by the RISC port's names, and its wire;
    /// `None` without a port.
    pub fn lan_report(&self) -> Option<(Vec<(&'static str, u64)>, String)> {
        let p = self.acme.as_ref()?;
        let mut r = p.report();
        r.push(("commands", self.served.iter().filter(|((route, _), _)| route.is_some_and(|r| r == Route::Lan)).map(|(_, n)| *n).sum()));
        r.push(("wire_ended", u64::from(self.wire_ended.is_some())));
        r.push(("wire_overflowed", self.wire.as_ref().map_or(0, |w| w.overflowed())));
        let wire = self.wire.as_ref().map_or("no wire".to_string(), |w| w.describe());
        let wire = match &self.wire_ended {
            Some(why) => format!("{wire}; its reader ended: {why}"),
            None => wire,
        };
        Some((r, wire))
    }

    /// The 2617's `(frames in, frames out)` for the panel's LAN meters; `None` without a port.
    pub fn lan_frames(&self) -> Option<(u64, u64)> {
        self.acme.as_ref().map(|p| (p.counts.frames_in, p.counts.frames_out))
    }

    /// Whether the bus is to look at the wire: there is one, and a SAP is open (the vary-on's:
    /// a remote may call in on SAP 04 before any TCP/IP is started, and TEST and XID are the
    /// port's to answer) or a link station is up.  A wire with no line varied on is not looked
    /// at, so an idle machine with no line up still naps.  While a `0x0710` is held the port is
    /// looked at, wire or none: its requests' timer runs on the looks.
    pub fn wire_wanted(&self) -> bool {
        self.acme.as_ref().is_some_and(|p| (self.wire.is_some() && (!p.saps.is_empty() || !p.stations.list.is_empty())) || !p.ip.asked.is_empty())
    }

    /// The port's notes and its controller's trace, into the trace; the frames the system sent,
    /// onto the wire (or dropped, with none).
    pub fn drain_acme(&mut self, step: u64) {
        if let Some(p) = self.acme.as_mut() {
            self.lines.extend(p.drain());
            for f in std::mem::take(&mut p.tx) {
                match self.wire.as_mut() {
                    Some(w) => {
                        let sent = w.send(&f);
                        match &sent {
                            Ok(_) if f.len() >= 14 => p.mib.interface.sent(f.len(), &f[0..6]),
                            Ok(_) => {}
                            Err(_) => p.mib.interface.out_discard(),
                        }
                        if sent.is_ok() {
                            p.counts.frames_out += 1;
                            p.sent(&f, step);
                        } else {
                            p.counts.frames_dropped += 1;
                        }
                        if let Err(e) = sent {
                            self.lines.push(format!("ACME| ! the wire refused a frame of {} bytes: {e}", f.len()));
                        }
                    }
                    None => {
                        p.counts.frames_dropped += 1;
                        self.lines.push(format!("ACME| ! no wire: a frame of {} bytes dropped", f.len()))
                    }
                }
            }
        }
    }
}

/// Where OS/400 V1 reads a display station's keyboard identification in the station's VPD
/// record (record-relative).  V1R1's configuration manager (#CMCNFIG) copies the record into the
/// display's resource record at `+0x82`, and its console search (#S3RSR, `RCR+0xA2`) takes a
/// display only when this byte is neither `00` nor `40`, then copies it into the console's
/// description (#S3DPCTL derives a keyboard value from it).  A zero here leaves V1R1 with no
/// console (A6005004).  The same record starts with the station's resource key (the name the
/// Read VPD asked for): #CMACTIV answers the console's `020C` only when the record's first four
/// bytes (`RCR+0x82`) equal the resource record's key (`RCR+0x18`); otherwise it parks the
/// request on its own queue, #MSLDMSG never binds the session, and #S3DPCTL's console request
/// times out (A6005002).  A printer station's record starts with its key for the same reason:
/// without it the printer's device description stays vary-on pending after its `+RSP(ACTLU)`.
pub const STATION_VPD_KEYBOARD_ID: usize = 0x20;

/// `0x0331` Write VPD, Read VPD's (`0x0330`) counterpart: OS/400 V1 writes a disk controller's
/// record after it has checked the controller's microcode level.
pub const WRITE_VPD: u16 = 0x0331;

/// OS/400 V1's disk units with the microcode loads they name (controller, unit), by the class
/// V1's disk table (#ITLSCON) gives them: class 2, the 9335-B01, 82700281 and 82700201; class 3,
/// the 6100-015 and the 0671-015, 82700381 and 82700301.  The loads are V1R1's own (units
/// AJDHO026/AJDHR026 and AJDHO025/AJDHR025); that a class names the loads with its digit
/// (8270_02xx, 8270_03xx) is read from the ids, not from a table that pairs them.
pub const V1_DISK_LOADS: [(&str, &str, u32, u32); 3] = [
    ("9335", "B01", 0x8270_0281, 0x8270_0201),
    ("6100", "015", 0x8270_0381, 0x8270_0301),
    ("0671", "015", 0x8270_0381, 0x8270_0301),
];

/// The loads (controller, unit) [`V1_DISK_LOADS`] gives the resource `key`'s type, if V1 knows it.
fn v1_disk_loads(t: &Topology, key: u32) -> Option<(u32, u32)> {
    let r = t.resources.iter().find(|r| r.key == key)?;
    V1_DISK_LOADS.iter().find(|(c, m, _, _)| *c == r.ccin && *m == r.model).map(|&(_, _, c, u)| (c, u))
}

/// `0x2033` on a disk connection: OS/400 V1 downloads the disk's microcode load (82700281 for
/// the 9335-B01 here) in 32 KB pieces after Write VPD.  (Name and layout from its use only.)
pub const DISK_LOAD_MICROCODE: u16 = 0x2033;

/// `0x0400` on a disk connection, no data: what OS/400 V1 sends after the last microcode piece
/// (taken as "start the loaded microcode"; completed).
pub const DISK_START_MICROCODE: u16 = 0x0400;

/// The keyboard identification a twinax display station answers Read Device ID with (5250
/// Functions Reference 2.4.8.3, Figure 41), when the resource is one.
fn station_keyboard_id(unit: &solstice_iop::declarations::Resource) -> Option<u8> {
    solstice_devices::twinax_station::lookup(&unit.ccin, unit.model.trim_start_matches('0')).map(|t| t.keyboard_id)
}

/// OS/400 V1's form of a display station's VPD record: the station's resource key first, its
/// keyboard identification at [`STATION_VPD_KEYBOARD_ID`].
fn station_vpd_record(record: &mut [u8], key: u32, keyboard_id: u8) {
    record[..4].copy_from_slice(&key.to_be_bytes());
    record[STATION_VPD_KEYBOARD_ID] = keyboard_id;
}

/// An answer the MFIOP gives otherwise than the RISC IOP would, or a CISC form it takes in
/// before the RISC controller sees it ([`Translation::ALL`], each with its reason).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Translation {
    /// A request message continued through its 8800 descriptors.
    RequestContinued,
    /// An open routed to the workstation function (its selector inferred from the licensed
    /// internal code's use).
    WorkstationOpen,
    /// The CISC 0x0C0A's one-based port made the RISC controller's zero-based index.
    StationUpPort,
    /// The RST with the CISC disk flag 0x08.
    RstDiskFlag,
    /// Read VPD with its length halfword.
    ReadVpdLength,
    /// The disk's 0x0F00 Initialize completed at once.
    DiskInitialize,
    /// A tape request held after an exception.
    TapeHeld,
    /// The assigned station id at reply byte 6.
    StationId,
    /// The IOP connection's completed status as 0.
    IopStatusZero,
    /// A suppressed short tape read as 02808000 / 05.
    TapeShortRead,
    /// A tape mark as 02808000 / 83.
    TapeMark,
    /// A synchronous request (`0D r,8` command 01) completed in its block at once (its task
    /// could not wait: task dispatching disabled).
    SynchronousRequest,
    /// A synchronous request whose task waited in the instruction for its end.
    SynchronousWait,
    /// The CISC IPCF selectors routed to the RISC controllers (every open; not counted).
    IpcfSelectors,
    /// The op-end's request id taken from the operation block (every request; not counted).
    OpEndId,
}

impl Translation {
    /// Every answer of this IOP that differs from the RISC IOP's: the "not RISC" list.
    pub const ALL: [Translation; 15] = [
        Translation::IpcfSelectors,
        Translation::IopStatusZero,
        Translation::RstDiskFlag,
        Translation::TapeShortRead,
        Translation::OpEndId,
        Translation::TapeMark,
        Translation::DiskInitialize,
        Translation::RequestContinued,
        Translation::WorkstationOpen,
        Translation::StationUpPort,
        Translation::ReadVpdLength,
        Translation::TapeHeld,
        Translation::StationId,
        Translation::SynchronousRequest,
        Translation::SynchronousWait,
    ];

    /// What this IOP answers, or takes in, otherwise than the RISC IOP.
    pub const fn what(self) -> &'static str {
        match self {
            Translation::IpcfSelectors => "IPCF selectors 0002/0002 (IOP), 0005/0002 (tape), 0001/0001 (disk)",
            Translation::IopStatusZero => "the IOP connection's completed status 0",
            Translation::RstDiskFlag => "RST: each disk unit's entry carries +0x1C bit 0x08",
            Translation::TapeShortRead => "a tape read with the suppress modifier 0x04 that comes up short completes 02808000, reply byte 0 = 0x05, the residual at blob+4",
            Translation::OpEndId => "the request id of the op-end is the operation block's +0x24",
            Translation::TapeMark => "a tape read that meets a tape mark completes 02808000 (status bytes 1 and 2 = 80), reply byte 0 = 0x83, the residual at blob+4",
            Translation::DiskInitialize => "disk 0x0F00 Initialize completed at once",
            Translation::RequestContinued => "a request message continued through its 8800 descriptors, at real addresses",
            Translation::WorkstationOpen => "an open of the workstation function's selector routed to its controller",
            Translation::StationUpPort => "the CISC 0x0C0A's one-based port made the RISC controller's zero-based index",
            Translation::ReadVpdLength => "Read VPD answered with the record's length in its first halfword",
            Translation::TapeHeld => "a tape request after an exception held until 0x0300 Continue",
            Translation::StationId => "the assigned station id at extended-reply bytes 6..9",
            Translation::SynchronousRequest => "a synchronous request (0D r,8 command 01) completed in its block at once",
            Translation::SynchronousWait => "a synchronous request (0D r,8 command 01) ended after SYNC_REQUEST_STEPS, its task waiting in the instruction",
        }
    }

    /// Why: what the RISC IOP answers, and what the CISC system takes instead.
    pub const fn why(self) -> &'static str {
        match self {
            Translation::IpcfSelectors => "RISC opens 0005/0005, 0008/0000, 0004/0000; the bridge routes the CISC ones to the same controllers",
            Translation::IopStatusZero => "the RISC IOP control IOA completes with 0x01000000; the CISC console manager takes 0",
            Translation::RstDiskFlag => "the stand-alone utility's load-source search wants it; the RISC resource has no such flag",
            Translation::TapeShortRead => "RISC answers 02000000 / 0x05; the CISC tape read takes a short read only with status byte 1 = 80 and byte 2 bit 80",
            Translation::OpEndId => "the CISC system matches the op-end's id against its request slot; the RRCB's own +0x0C is passed to the controller as RISC's request id",
            Translation::TapeMark => "RISC answers 02000000 / 0x83; the CISC tape read takes a tape mark only with status bytes 1 and 2 = 80 (then result 40)",
            Translation::DiskInitialize => "RISC's storage IOA holds it 1,500,000 steps; the CISC system does not poll 0x7700 meanwhile, so at once changes nothing but the steps",
            Translation::RequestContinued => "a source of real addresses the RISC RRCB grammar has no form for; gathered before the RISC controller sees the request",
            Translation::WorkstationOpen => "the selector is not one the RISC IOP knows; the open reaches the workstation controller",
            Translation::StationUpPort => "the RISC controller reads the port as a zero-based index",
            Translation::ReadVpdLength => "the CISC system reads the record's length before its data; the RISC answer carries none",
            Translation::TapeHeld => "the reads queued behind a tape mark must not move the tape past the next file's label; the RISC tape answers each request",
            Translation::StationId => "the CISC system reads the station id there; RISC's word 0 would be read as 0",
            Translation::SynchronousRequest => "the disk IPL's licensed internal code issues its IOP requests synchronously and tests +0xF = 02 at once; the RISC bus has no synchronous form; with task dispatching disabled the task cannot wait",
            Translation::SynchronousWait => "the RISC bus has no synchronous form; the issuing task waits as it would for an IOP that takes milliseconds, so the equal-priority tasks behind it run",
        }
    }
}

impl Mfiop {
    pub(crate) fn note(&mut self, t: Translation) {
        *self.translated.entry(t).or_insert(0) += 1;
    }
}

/// Where the workstation function's inbound requests go: the SRQ of the system's IPCF router,
/// learnt from the unit's asynchronous requests (their op-ends go there).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Router {
    /// No console is served: nothing goes inbound.
    #[default]
    NoConsole,
    /// A console is served and no asynchronous request has named the router yet: records wait.
    Unlearnt,
    Learnt(VirtualAddress),
}

impl Router {
    /// Whether the function serves a console (its inbound path is in use).
    pub fn serves(self) -> bool {
        self != Router::NoConsole
    }
}

impl solstice_formats::state::State for Router {
    fn put(&self, w: &mut Writer) {
        match self {
            Router::NoConsole => w.u8(0),
            Router::Unlearnt => w.u8(1),
            Router::Learnt(q) => {
                w.u8(2);
                w.u64(q.bits());
            }
        }
    }
    fn get(r: &mut Reader) -> Result<Self, StateError> {
        Ok(match r.u8()? {
            0 => Router::NoConsole,
            1 => Router::Unlearnt,
            2 => Router::Learnt(VirtualAddress::new(r.u64()?)),
            _ => return Err(r.error("not a router")),
        })
    }
}

/// The version of the CISC machine's state from which an IOP's inbound path carries the pages of
/// the requests not yet completed ([`ConsoleInbound::held`]).
pub const HELD_PAGES_STATE_VERSION: u16 = 16;

/// The console's inbound path: the records the workstation function's RISC controller composes
/// go to the system as IOP-originated IPCF requests, written into pages the system lends the
/// unit (`CiscBus::deliver_outbox`).
#[derive(Debug, Default)]
pub struct ConsoleInbound {
    /// The router SRQ the requests go to.
    pub router: Router,
    /// Records the RISC controller produced, not yet delivered.
    pub outbox: Vec<solstice_bus::ioa::InboundRecord>,
    /// The pages the system lent this unit (C0 07's SLCB), real.
    pub pages: Vec<u32>,
    /// A storage request (C0 06) is outstanding.
    pub storage_asked: bool,
    /// The next page to use.
    pub next_page: usize,
    /// The next request id.
    pub next_rid: u32,
    /// The system's id of the console connection (the OPEN's local id).
    pub console_local: Option<u32>,
    /// The lent pages each request the system has not completed was written in (record, reply,
    /// data), by request id: the system's to read until then.  The workstation function's; the
    /// LAN IOP keeps its own ([`Awaiting::pages`]).
    pub held: BTreeMap<u32, Vec<u32>>,
}

impl ConsoleInbound {
    fn new(console: bool) -> ConsoleInbound {
        ConsoleInbound { router: if console { Router::Unlearnt } else { Router::NoConsole }, next_rid: 1, ..Default::default() }
    }

    /// Take the system's answer to an inbound request, whose pages are then free again: a
    /// completion (`02`, `42`, or `C2` in error) names the request's id at +4, a refusal of the
    /// record itself (`82`) the record's address.  `false`: not an answer to one of them.
    pub fn answered(&mut self, function: u8, word: u32) -> bool {
        let rid = match function {
            0x02 | 0x42 | 0xC2 => Some(word),
            0x82 => self.held.iter().find(|(_, pages)| pages.first() == Some(&word)).map(|(rid, _)| *rid),
            _ => None,
        };
        rid.is_some_and(|rid| self.held.remove(&rid).is_some())
    }

    fn save_state(&self, w: &mut Writer) {
        w.put(&self.router);
        w.put(&self.outbox);
        w.put(&self.pages);
        w.bool(self.storage_asked);
        w.u64(self.next_page as u64);
        w.u32(self.next_rid);
        w.put(&self.console_local);
        w.put(&self.held);
    }

    fn load_state(&mut self, r: &mut Reader) -> Result<(), StateError> {
        self.router = r.get()?;
        self.outbox = r.get()?;
        self.pages = r.get()?;
        self.storage_asked = r.bool()?;
        self.next_page = r.u64()? as usize;
        self.next_rid = r.u32()?;
        self.console_local = r.get()?;
        if r.layout().map_or(true, |v| v >= HELD_PAGES_STATE_VERSION) {
            self.held = r.get()?;
        }
        Ok(())
    }
}

solstice_formats::state_enum!(Route { Transport, Control, Tape, Disk, Workstation, Lan });

fn put_ioa(w: &mut Writer, ioa: &dyn Ioa) -> Result<(), StateError> {
    let mut sub = Writer::new();
    ioa.save_state(&mut sub)?;
    w.str(&ioa.name());
    w.bytes(&sub.into_bytes());
    Ok(())
}

fn get_ioa(r: &mut Reader, ioa: &mut dyn Ioa) -> Result<(), StateError> {
    let name = r.str()?;
    let payload = r.bytes()?;
    let kind = |n: &str| n.split(" (").next().unwrap_or("").to_string();
    if kind(&name) != kind(&ioa.name()) {
        return Err(r.error(&format!("controller '{name}' in the state, '{}' here", ioa.name())));
    }
    let mut sub = Reader::new(payload, &format!("controller '{name}'"));
    ioa.load_state(&mut sub)?;
    sub.finish()
}

impl Mfiop {
    /// The IOP's state for a snapshot: its connections and routes, the messages it owes, each
    /// controller's state (the disk's and the tape's units with them: the cartridge's position,
    /// the disk's write store), the workstation function's own (the console's session, the
    /// pages lent, the inbound records not yet delivered).  What the declaration builds (the
    /// topology, the keys, the serials) is not state.  Taken with the console's events drained.
    pub fn save_state(&self, w: &mut Writer) -> Result<(), StateError> {
        if !self.console_events.is_empty() {
            return Err(StateError::new(format!("the MFIOP (card {}) holds {} console event(s) not yet taken", self.function.card(), self.console_events.len())));
        }
        w.u8(self.function.card());
        w.put(&self.later);
        w.bool(self.tape_held);
        w.put(&self.conns);
        w.put(&self.routes);
        w.put(&self.locals);
        put_ioa(w, &self.control)?;
        put_ioa(w, &self.tape)?;
        put_ioa(w, &self.disk)?;
        w.bool(self.workstation.is_some());
        if let Some(ws) = &self.workstation {
            put_ioa(w, ws)?;
        }
        w.put(&self.served);
        self.inbound.save_state(w);
        // the 2617's port and the requests it sent up that the system has not completed (the
        // wire is the build's, attached again from the declaration)
        w.put(&self.acme);
        // the card the port ran as (not in `AcmePort`'s state, which the RISC port shares)
        if let Some(p) = &self.acme {
            w.put(&p.card);
        }
        w.put(&self.awaiting);
        w.put(&self.control_local);
        w.put(&self.waiting_up);
        w.put(&self.wire_ended);
        w.put(&self.held);
        w.put(&self.written_vpd);
        Ok(())
    }

    /// The state [`Mfiop::save_state`] wrote, over an IOP built from the same declaration.
    pub fn load_state(&mut self, r: &mut Reader) -> Result<(), StateError> {
        let card = r.u8()?;
        if card != self.function.card() {
            return Err(r.error(&format!("the MFIOP at card {card} in the state, card {} here", self.function.card())));
        }
        self.later = r.get()?;
        self.tape_held = r.bool()?;
        self.conns = r.get()?;
        self.routes = r.get()?;
        self.locals = r.get()?;
        get_ioa(r, &mut self.control)?;
        get_ioa(r, &mut self.tape)?;
        get_ioa(r, &mut self.disk)?;
        let ws = r.bool()?;
        match (&mut self.workstation, ws) {
            (Some(w), true) => get_ioa(r, w)?,
            (None, false) => {}
            (have, _) => return Err(r.error(&format!("the workstation function is {} here and {} in the state", if have.is_some() { "declared" } else { "absent" }, if ws { "present" } else { "absent" }))),
        }
        self.served = r.get()?;
        self.inbound.load_state(r)?;
        if self.function == Function::Workstation && r.layout().is_some_and(|v| v < HELD_PAGES_STATE_VERSION) {
            // an older state does not say which lent pages the system has still to read: none is
            // written again, and the next record asks for storage of its own
            self.inbound.held.clear();
            self.inbound.pages.clear();
            self.inbound.next_page = 0;
        }
        let acme: Option<AcmePort> = r.get()?;
        if acme.is_some() != self.acme.is_some() {
            return Err(r.error(&format!("the LAN IOP's port is {} here and {} in the state", if self.acme.is_some() { "declared" } else { "absent" }, if acme.is_some() { "present" } else { "absent" })));
        }
        // the port's records are its card's: a state saved as one card does not resume as the other
        let saved_card: Option<LanCard> = if acme.is_some() { Some(r.get()?) } else { None };
        if let (Some(here), Some(saved)) = (&self.acme, saved_card) {
            if here.card != saved {
                return Err(r.error(&format!(
                    "the LAN IOP is a {} in the state and a {} here ([lan] type): its port resumes only as the card it ran as",
                    saved.name(),
                    here.card.name()
                )));
            }
        }
        // the trace's record and its clock are the machine's, as this IOP was built for it
        let rate = self.acme.as_ref().map(|p| p.trace.rate());
        self.acme = acme.map(|mut port| {
            port.card = saved_card.unwrap_or(port.card);
            port.trace.set_form(RecordForm::Cisc);
            port.trace.set_rate(rate.unwrap_or(port.trace.rate()));
            port
        });
        self.awaiting = r.get()?;
        self.control_local = r.get()?;
        self.waiting_up = r.get()?;
        self.wire_ended = r.get()?;
        self.held = r.get()?;
        self.written_vpd = r.get()?;
        Ok(())
    }
}

impl Mfiop {
    /// The MFIOP with what `decl` attaches: the cartridge opened (a read-only file is a
    /// write-protected cartridge), the disk's image opened (created sparse when absent).
    pub fn new(decl: &MfiopDeclaration) -> std::io::Result<Mfiop> {
        let invalid = |msg: String| std::io::Error::new(std::io::ErrorKind::InvalidInput, msg);
        if let Some(t) = &decl.tape {
            if t.position == 0xFF {
                return Err(invalid("MFIOP tape position 0xFF collides with the IOP resource key".into()));
            }
        }
        let mut seen_disks = std::collections::BTreeSet::new();
        for d in &decl.disks {
            if d.position == 0 || d.position == 0xFF {
                return Err(invalid(format!("MFIOP disk position {:#04x} is reserved", d.position)));
            }
            if !seen_disks.insert(d.position) {
                return Err(invalid(format!("duplicate MFIOP disk position {:02X}", d.position)));
            }
            if decl.tape.as_ref().is_some_and(|t| t.position == d.position) {
                return Err(invalid(format!("MFIOP disk position {:02X} collides with the tape unit at {:02X}", d.position, d.position)));
            }
        }
        // the IOP's own entry: its card type
        let mut resources = vec![Resource {
            key: IOP_KEY,
            ccin: decl.iop.ccin.clone(),
            model: decl.iop.model.clone(),
            serial: decl.card_serial.clone().unwrap_or_default(),
            operational: true,
            load_source: false,
            unit_address_format: 0,
            wide: false,
            vpd: Default::default(),
        }];
        // a packed serial (`packed_serial`) leaves the entry's EBCDIC serial empty: `rst` writes it
        let mut packed = Vec::new();
        let mut storage = |resources: &mut Vec<Resource>, key: u32, part: &Part, serial: &str| -> usize {
            let p = packed_serial(serial);
            resources.push(Resource::storage(key, &part.ccin, &part.model, if p.is_some() { "" } else { serial }));
            if let Some(p) = p {
                packed.push((key, p));
            }
            resources.len() - 1
        };
        // the storage devices in position order, each behind its controller (`nn FFFFFF`, the
        // device's own type, model and serial, as a 9401-P03 arranges them)
        let tape_key = decl.tape.as_ref().map(|t| TAPE_KEY | (t.position as u32) << 24);
        let disk_keys: Vec<u32> = decl.disks.iter().map(|d| d.position as u32 * 0x0100_0000).collect();
        // (position, key, type, serial, the load-source flag, the unit's Read VPD record): the
        // flag on the tape for a D IPL, on the load-source disk alone for a disk IPL; a 6343's
        // VPD is the format-2 record with its density sets (INZTAP refuses the cartridge when the
        // unit's VPD names no write format), any other unit's the generic record
        let mut devices: Vec<(u8, u32, &Part, &str, bool, VpdRecord)> = Vec::new();
        if let (Some(t), Some(key)) = (&decl.tape, tape_key) {
            let vpd = solstice_iop::declarations::TapeDensity::vpd_record_of_type(&t.part.ccin);
            devices.push((t.position, key, &t.part, &t.serial, decl.load_source == LoadSource::Tape, vpd));
        }
        for (d, key) in decl.disks.iter().zip(&disk_keys) {
            devices.push((d.position, *key, &d.part, &d.serial, decl.load_source == LoadSource::Disk && d.load_source, VpdRecord::Generic));
        }
        devices.sort_by_key(|d| d.0);
        for (_, key, part, serial, flagged, vpd) in devices {
            storage(&mut resources, key | 0x00FF_FFFF, part, serial);
            let i = storage(&mut resources, key, part, serial);
            resources[i].load_source = flagged;
            resources[i].vpd = vpd;
        }
        let mut tape = StorageIoa::new();
        if let (Some(t), Some(key)) = (&decl.tape, tape_key) {
            tape = tape
                .with_tape_density(solstice_iop::declarations::TapeDensity::of_type(&t.part.ccin))
                .with_declared_tape(t.cartridge.as_deref(), true)?
                .with_unit_addresses(0, (key >> 16) as u16);
        }
        // every disk unit by its position's address; the load source the one a request that names
        // no unit reaches
        let mut disk = StorageIoa::new().with_sector_skip_mask().with_load_source_disk(decl.disks.iter().position(|d| d.load_source).unwrap_or(0));
        for (d, key) in decl.disks.iter().zip(&disk_keys) {
            let geometry = DiskGeometry { sectors: d.sectors, sector_size: DISK_SECTOR, header_bytes: 8 };
            let name = format!("{}-{}", d.part.ccin, d.part.model);
            let unit = match &d.image {
                Some(p) => DasdUnit::on_image(name, DasdImage::open(p, geometry, false)?),
                None => DasdUnit::with_geometry(name, geometry),
            }
            .with_rcp(false);
            disk = disk.with_disk_at((key >> 16) as u16, Box::new(unit));
        }
        let mut workstation = None;
        let mut printers = Vec::new();
        if let Some(console) = &decl.console {
            // the controller carries the function's own type, as a 9401-P03's does (CTL01 2661-001
            // under WC01 2661-001)
            let mut r = Resource::storage(WSC_KEY, &decl.iop.ccin, &decl.iop.model, decl.card_serial.as_deref().unwrap_or(WSC_PART.2));
            r.unit_address_format = 2;
            resources.push(r);
            // the console station itself: key 000000FF (port 0, station 0, device FF), its own
            // type and model (the form a 9401-P03's console has: the declared display's type,
            // the serial chosen here)
            let mut st = Resource::storage(CONSOLE_KEY, &console.ccin, &console.model, decl.console_serial.as_deref().unwrap_or(CONSOLE_SERIAL));
            st.unit_address_format = 2;
            resources.push(st);
            let d = Display5250::declared(&console.ccin, &console.model).map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidInput, format!("the console display: {e}")))?;
            let mut ws = WorkstationIoa::new().with_display(CONSOLE_PORT, Box::new(d));
            for p in &decl.printers {
                // the printer's serial: chosen here, as the console's, one past it per switch setting
                let serial = format!("{:07}", 2 + 7 * u32::from(p.port) + u32::from(p.switch));
                let key = station_key(p.port, p.switch);
                let mut pr = Resource::storage(key, &p.part.ccin, &p.part.model, &serial);
                pr.unit_address_format = 2;
                resources.push(pr);
                ws = ws.with_printer(CONSOLE_PORT, station_lu(p.port, p.switch));
                printers.push(key);
            }
            workstation = Some(ws);
        }
        if decl.lan.as_ref().is_some_and(|p| p.card == LanCard::C2625) {
            resources.push(Resource::storage(LAN_2625_ADAPTER_KEY, &decl.iop.ccin, &decl.iop.model, decl.card_serial.as_deref().unwrap_or("")));
        }
        if decl.lan.is_some() {
            // the port behind the IOP, the card's own type and model; the system builds the
            // adapter between them itself ([`LAN_PORT_KEY`])
            resources.push(Resource::storage(LAN_PORT_KEY, &decl.iop.ccin, &decl.iop.model, decl.card_serial.as_deref().unwrap_or("")));
        }
        let topology = Topology::new(resources);
        let mut conns = Connections::new();
        // connection 1: the bus transport's own, on which VLIC sends its OPENs (inferred from the
        // licensed internal code's use; = RISC's default connection FFFFFFFF)
        let one = conns.open(0, ServiceSelector::IOP_CONTROL, None, 0);
        let mut routes = BTreeMap::new();
        routes.insert(one, Route::Transport);
        Ok(Mfiop {
            function: decl.function,
            iop: decl.iop.clone(),
            later: Vec::new(),
            contiguous_requests: false,
            station_keyboard_vpd: false,
            written_vpd: Default::default(),
            load_ids: Vec::new(),
            load_source: decl.load_source,
            tape_held: false,
            conns,
            routes,
            locals: BTreeMap::new(),
            control: IopControlIoa::new(topology.clone()),
            tape,
            disk,
            workstation,
            printers,
            topology,
            packed_serials: packed,
            disk_keys,
            tape_key,
            lines: Vec::new(),
            served: BTreeMap::new(),
            // the display's answers go to the system as IOP-originated requests on the router's
            // SRQ (the route VLIC takes; the SRQ is learnt from the unit's asynchronous requests): on
            // whenever the function serves a console
            translated: BTreeMap::new(),
            inbound: ConsoleInbound::new(decl.console.is_some() || decl.lan.is_some()),
            console_events: Vec::new(),
            awaiting: BTreeMap::new(),
            control_local: None,
            waiting_up: Vec::new(),
            wire: None,
            wire_ended: None,
            plug: None,
            link_down: None,
            link_seen: false,
            held: BTreeMap::new(),
            acme: decl.lan.as_ref().map(|p| {
                let mut port = AcmePort::new(p.mac, p.media);
                port.card = p.card;
                port.trace.set_form(RecordForm::Cisc);
                port.trace.set_rate(p.steps_per_second);
                port
            }),
        })
    }

    /// Whether the IPL came from the disk.
    pub fn from_disk(&self) -> bool {
        self.load_source == LoadSource::Disk
    }

    /// The tape unit's state, for the trace and the operator.
    pub fn tape_state(&self) -> Option<String> {
        self.tape.tape_state()
    }

    /// The operator changed the cartridge (`None` unloads).
    pub fn mount_tape(&mut self, path: Option<&Path>) -> Result<(), String> {
        self.tape.mount_tape(path)
    }

    /// Release the host files (the DASD image and its lock, the cartridge).
    pub fn detach(&mut self) -> Vec<String> {
        let mut v = self.tape.detach_devices();
        v.extend(self.disk.detach_devices());
        v
    }

    /// OS/400 V1's disk units: each answers as its own type where V1 knows it (6100-015,
    /// 9335-B01), any other as a 9335-B01 (a stand-in, the image and its capacity unchanged),
    /// and each names the microcode loads of its class in V1's disk table ([`V1_DISK_LOADS`]).
    pub fn declare_v1_disks(&mut self) {
        let stand_in = Part::new("9335", "B01");
        let keys = self.disk_keys.clone();
        let unknown: Vec<u32> = keys.iter().copied().filter(|k| v1_disk_loads(&self.topology, *k).is_none()).collect();
        self.answer_units_as(&unknown, &stand_in);
        // The unit's microcode area, at Read DASD Parameters +0x0C: V1's stand-alone install
        // writes the unit's load (0x80 blocks) only where it fits.  The size a real unit
        // answered is not known; 0x100 blocks is a choice that holds the load.  V1's #SMWRIML
        // looks a controller's load up by its id (#RILDMGR) before an IPL or install and reads
        // its level at +0x1668; an id of 0 matches an empty slot of the load table and the
        // lookup dereferences a null load (an addressing exception, the IPL refused).
        self.disk.microcode_area_blocks = Some(0x100);
        for k in keys {
            if let Some((controller, unit)) = v1_disk_loads(&self.topology, k) {
                self.load_ids.push((k | 0x00FF_FFFF, controller));
                self.load_ids.push((k, unit));
            }
        }
    }

    /// Name the microcode loads the tape unit (`unit`) and its controller (`controller`) run, in
    /// their RST entries' `+0x10`, as [`Mfiop::declare_v1_disks`] does the disks'.  OS/400 V1
    /// builds a resource record (RCR) only for an entry whose load it can name: without one the
    /// tape is left out of the hardware resources, and the OS's TAP01 gets no resource name
    /// ("Device resource name not found" at vary on).
    pub fn name_tape_microcode(&mut self, controller: u32, unit: u32) {
        if let Some(k) = self.tape_key {
            self.load_ids.push((k | 0x00FF_FFFF, controller));
            self.load_ids.push((k, unit));
        }
    }

    /// Report the tape unit (and its controller entry) as `part`, the drive unchanged.  OS/400
    /// V1's install looks for its tape among five types only (#ITIAIPL: 9347, 9346, 9348, 6346,
    /// 2440) and answers "The tape unit is not powered on" when none is found.
    pub fn answer_tape_as(&mut self, part: &Part) {
        let keys: Vec<u32> = self.tape_key.into_iter().collect();
        self.answer_units_as(&keys, part);
    }

    /// The resources `keys` and every entry with the same type and model (their controller
    /// entries, which carry the unit's type) answer as `part`.
    fn answer_units_as(&mut self, keys: &[u32], part: &Part) {
        let types: Vec<(String, String)> = self
            .topology
            .resources
            .iter()
            .filter(|r| keys.contains(&r.key))
            .map(|r| (r.ccin.clone(), r.model.clone()))
            .collect();
        for r in self.topology.resources.iter_mut() {
            if r.key != 0xFFFF_FFFF && types.iter().any(|(c, m)| *c == r.ccin && *m == r.model) {
                r.ccin = part.ccin.clone();
                r.model = part.model.clone();
            }
        }
    }

    /// The Resource Scan Table this IOP reports: RISC's table (`Topology::rst_reply`) with the
    /// CISC disk flag on each disk unit's entry, and the microcode load each entry names.
    pub fn rst(&self) -> Result<Vec<u8>, String> {
        let mut t = self.topology.rst_reply().map_err(|e| e.to_string())?;
        for (i, r) in self.topology.resources.iter().enumerate() {
            let e = 4 + i * RST_ENTRY;
            if let Some((_, id)) = self.load_ids.iter().find(|(k, _)| *k == r.key) {
                t[e + 0x10..e + 0x14].copy_from_slice(&id.to_be_bytes());
            }
            if self.disk_keys.contains(&r.key) {
                t[e + 0x1C] |= RST_FLAG_CISC_DISK;
            }
            if let Some((_, p)) = self.packed_serials.iter().find(|(k, _)| *k == r.key) {
                // the packed serial: the format byte as RISC's, +0x15..+0x17 zero, the four bytes last
                t[e + 0x14] = solstice_iop::declarations::RST_SERIAL_FORMAT.value();
                t[e + 0x15..e + 0x18].fill(0);
                t[e + 0x18..e + 0x1C].copy_from_slice(p);
            }
        }
        Ok(t)
    }

    /// A direct select to card position(s) `mask` (`B1` read immediate status; others are
    /// acknowledged with nothing to say, chosen here): the completion status to store and the
    /// block bytes to write `(offset, bytes)`.
    pub fn direct_select(&mut self, class: u8, mask: u16, step: u64) -> (Option<u8>, Vec<(u64, Vec<u8>)>) {
        let ds = DirectSelect::of(class);
        let card = card_of(mask);
        if ds != Some(DirectSelect::ReadImmStatus) {
            self.lines.push(format!(
                "BUS| step {step} direct select {} ({class:#04x}) to card mask {mask:04x}: acknowledged, nothing answered",
                ds.map_or("?", |d| d.name())
            ));
            return (None, Vec::new());
        }
        if self.function.selected_by(mask) {
            self.lines.push(format!("BUS| step {step} direct select ReadImmStatus to card {}: IOP unit {}, immediate status 0140 (acknowledge, loaded)", self.function.card(), self.function.card()));
            return (None, vec![(0x38, IMMEDIATE_STATUS.to_vec())]);
        }
        self.lines.push(format!(
            "BUS| step {step} direct select ReadImmStatus to card mask {mask:04x} (card {}): no card, status {EMPTY_SLOT_STATUS:02x}",
            card.map_or("-".to_string(), |c| c.to_string())
        ));
        (Some(EMPTY_SLOT_STATUS), vec![(0x30, vec![0; 4]), (0x3E, vec![EMPTY_SLOT_IMMEDIATE])])
    }

    /// A message to the MFIOP on `port` (`data` = its 12 bytes, function at byte 3): the IOP's
    /// answering message `(src port code, function, data)`, if it answers.
    pub fn message(&mut self, port: u8, data: &[u8; 12], step: u64) -> Option<(u8, u8, [u8; 12])> {
        let func = data[3];
        if port == IPL_CLASS {
            // an IPL message: the IOP's ack of it ([`IplMessage::ack`]), else function | 0x80
            // (the message wrap's 0x80); byte 2 (status) 0
            let msg = IplMessage::of(func);
            let answer = msg.and_then(IplMessage::ack).map_or(func | 0x80, IplMessage::kind);
            let mut d = [0u8; 12];
            if func == MESSAGE_WRAP {
                // the message wrap (bus test): the IOP returns the system's own bytes, function
                // 0x80 (the system compares them: a zero answer ends in C6F0 4101)
                d = *data;
            }
            d[3] = answer;
            if msg == Some(IplMessage::Gld) && self.function != Function::Mfiop {
                // GLD: the LID this function needs at +4, status 0 (an 'already loaded' answer is
                // asked again for ever)
                let lid = if self.function == Function::Lan { LAN_LID } else { WSC_LID };
                d[4..8].copy_from_slice(&lid.to_be_bytes());
            }
            if msg == Some(IplMessage::Isl) && self.function != Function::Mfiop {
                // ISL accepted (0xA0, status 0); the function then reports itself loaded and
                // running with OLC (0x71), as the RISC IOP does after its load
                let mut olc = [0u8; 12];
                olc[3] = IplMessage::Olc.kind();
                self.later.push((IOP_REPLY_STEPS * 4, IplMessage::Olc.kind(), olc));
            }
            self.lines.push(format!(
                "IOP| step {step} IPL message (CF) {func:#04x}{} -> answer {:#04x}, status 0",
                IplMessage::of(func).map_or(String::new(), |m| format!(" {}", m.name())),
                answer
            ));
            return Some((src_code(port), answer, d));
        }
        if port == TRANSPORT_CLASS && func == solstice_bus::wire::BUIP {
            // the bus transport's BUIP: the system's own bytes echoed, as the RISC bus answers it
            let mut d = *data;
            // byte 6, the transport protocols the system offers: the workstation function answers
            // with 08 (remote storage) added, the route its inbound requests take; the system
            // lends storage only to an IOP that answered it
            if self.function != Function::Mfiop {
                d[6] |= 0x08;
                // the IOP's type at +8..+11 in EBCDIC, as the RISC IOP answers the BUIP: the
                // system classes the IOP by it (a workstation-class IOP; with 0 it is a storage one)
                d[8..12].copy_from_slice(&crate::handover::ebcdic(&self.iop.ccin, 4));
            }
            self.lines.push(format!("IOP| step {step} BUIP (C0 0x0E) {}: answered {}", hex(data), hex(&d)));
            return Some((src_code(port), 0x0E, d));
        }
        self.lines.push(format!("IOP| step {step} port {port:02x} function {func:#04x} {}: no answer", hex(data)));
        None
    }

    /// `0D r,7` command 01 (asynchronous): the IPCF request whose operation block is at `va`.
    /// Returns the op-end to post and the steps until it is due.  (`0D r,8` command 01, the
    /// disk VLIC's synchronous form, is the same request; the bridge completes it at once.)
    pub fn request(&mut self, va: VirtualAddress, io: &mut dyn BusIo) -> Result<Option<(Inbound, u64)>, String> {
        let step = io.steps().get();
        io.translate(va).map_err(|a| format!("the operation block {va:012x} does not translate: {a}"))?;
        let (msg, first) = self.request_message(va, io)?;
        let (code, block) = msg.request.command().map_err(|e| format!("request message at {:012x}: {e}", VirtualAddress::vr(RealAddress::new(msg.real as u32))))?;
        if self.function != Function::Mfiop {
            // the workstation function's whole request message (body and descriptors)
            // its length (+0), at least 0x60 bytes shown, within the first piece
            let n = (u16::from_be_bytes([first[0], first[1]]) as usize).max(0x60).min(first.len());
            self.lines.push(format!("WSMSG| step {} msg {:06x}: {}", io.steps(), msg.real, hex(&first[..n])));
        }
        let blk = io.read(va + 0x20, 8).map_err(|a| format!("{a}"))?;
        let (conn, rid) = (be32(&blk[0..4]), be32(&blk[4..8]));
        // the run-time (disk-IPL) VLIC names the connection in the request MESSAGE, +4: FFFFFFFF
        // on an OPEN, else the id this IOP's OPEN answer gave; the op block's +0x20 is 0 on its
        // synchronous requests
        let conn = if self.from_disk() && first.len() >= 8 { be32(&first[4..8]) } else { conn };
        let conn = if self.routes.contains_key(&conn) { conn } else { self.locals.get(&conn).copied().unwrap_or(conn) };
        let route = self.routes.get(&conn).copied();
        let delay = if self.from_disk() { IOP_REPLY_STEPS_RUNTIME } else { IOP_REPLY_STEPS };
        let a = if code == solstice_bus::ipcf::OPEN {
            self.open(&block, step, delay)?
        } else if matches!(code, solstice_bus::ipcf::CLOSE_CONTROLLED | solstice_bus::ipcf::CLOSE_IMMEDIATE | solstice_bus::ipcf::CLOSE_COMPLETE) && route.is_none() && block.len() >= 12 {
            self.close(code, &block, delay)
        } else {
            let req = Request { msg: &msg.request, code, block: &block, conn, rid, step };
            self.command(&req, route, delay, io)?
        };
        self.drain_acme(step);
        *self.served.entry((a.route, code)).or_insert(0) += 1;
        if let Some(ticket) = a.held {
            self.held.insert(ticket, HeldEnd { va: va.bits(), rid, code, fills: msg.request.fills() });
            self.lines.push(format!(
                "IPCF| step {step} request {rid:08x} (RRCB id {:08x}) body {}: {}",
                msg.request.request_id(),
                hex(&block[..block.len().min(0x20)]),
                a.what
            ));
            return Ok(None);
        }
        self.lines.push(format!(
            "IPCF| step {step} request {rid:08x} (RRCB id {:08x}) body {}: {}; op-end due at {}",
            msg.request.request_id(),
            hex(&block[..block.len().min(0x20)]),
            a.what,
            step + a.delay
        ));
        Ok(Some((Inbound::RequestEnd { va, id: rid, blob: a.blob, status: a.status }, a.delay)))
    }

    /// The request message of the block at `va`, and its first piece.  Its REAL address is the
    /// block's +0x24, and +0x28 its length (the D IPL's +0x24 -- its "request id" -- is the
    /// same address).  The first piece runs to the end of its 512-byte page (or its length); the
    /// rest, if any, follows through its continuation descriptors at real addresses.  A
    /// contiguous message ([`Mfiop::contiguous_requests`]) is its first piece whole.
    fn request_message(&mut self, va: VirtualAddress, io: &mut dyn BusIo) -> Result<(Message, Vec<u8>), String> {
        let blk0 = io.read(va + 0x20, 8).map_err(|a| format!("{a}"))?;
        let msg_real = be32(&blk0[4..8]) as u64;
        let msg_va = VirtualAddress::vr(RealAddress::new(msg_real as u32));
        let length = match self.contiguous_requests {
            true => {
                let head = io.read(msg_va, 2).map_err(|a| format!("the request message {msg_va:012x}: {a}"))?;
                Some(u16::from_be_bytes([head[0], head[1]]))
            }
            false => None,
        };
        let first_len = first_piece_len(msg_va.page_offset() as usize, length);
        let to_page_end = 0x200 - msg_va.page_offset() as usize;
        let first = match io.read(msg_va, first_len) {
            Ok(first) => first,
            // a message in main store's last page whose length runs past the page: its first
            // piece ends with the page, and its last 8 bytes are the continuation descriptor
            // (OS/400 V1's storage manager builds a 64-sector write so at real FFFE00 of 16 MB)
            Err(_) if first_len > to_page_end => io.read(msg_va, to_page_end).map_err(|a| format!("the request message {msg_va:012x}: {a}"))?,
            Err(a) => return Err(format!("the request message {msg_va:012x}: {a}")),
        };
        let (request, pieces) = {
            let mut mem = Dma(&mut *io);
            CiscRequest::of_pieces(msg_real, &first, &mut mem).map_err(|e| format!("request message at {msg_va:012x}: {e}; its first page: {}", hex(&first)))?
        };
        if !pieces.is_empty() {
            self.note(Translation::RequestContinued);
        }
        Ok((Message { request, real: msg_real }, first))
    }

    /// An IPCF OPEN: the connection routed by its selector (and, for the run-time disk
    /// selector, its unit address) to a controller.
    fn open(&mut self, block: &[u8], step: u64, delay: u64) -> Result<Answered, String> {
        let selector = ServiceSelector::of_block(block).ok_or("a short open block")?;
        let activation = solstice_bus::ipcf::activation_of_block(block).unwrap_or(0);
        let local = block.get(4..8).map(be32).unwrap_or(0);
        let unit = solstice_bus::ipcf::unit_of_block(block);
        let r = match selector {
            // the LAN IOP's own connection: RISC's IOP-control selector 0005/0005 (V3R2 opens it
            // after the bus IPL, then assigns its focal point with 07FF); every other open is
            // its port's (the vary-on's 0001/0001, to the LLC it activated)
            ServiceSelector::IOP_CONTROL if self.function == Function::Lan => Route::Control,
            _ if self.function == Function::Lan => Route::Lan,
            SELECTOR_IOP | SELECTOR_IOP_RUNTIME | SELECTOR_IOP_RAS => Route::Control,
            SELECTOR_TAPE => Route::Tape,
            // the run-time licensed internal code opens the tape with the disk's selector too
            // and tells the units apart by the open's unit address
            SELECTOR_DISK_RUNTIME | SELECTOR_DISK_RUNTIME_V1 if self.tape_key.is_some_and(|k| Some((k >> 16) as u16) == unit) => Route::Tape,
            SELECTOR_DISK | SELECTOR_DISK_RUNTIME | SELECTOR_DISK_RUNTIME_V1 => Route::Disk,
            // a workstation-class IOP: the system opens its IOP connection with the workstation's
            // selector too; the first such open is the IOP connection's, the next the display's
            _ if self.workstation.is_some() && !self.routes.values().any(|r| *r == Route::Control) => Route::Control,
            _ if self.workstation.is_some() => Route::Workstation,
            // no controller of this IOP serves it: the run stops here, naming the selector
            _ => return Err(format!("IPCF OPEN selector {:04x}/{:04x} (local {local:08x}, unit {unit:?}): no controller of this IOP serves it", selector.service, selector.qualifier)),
        };
        let id = self.conns.open_to(local, selector, activation, None, step);
        self.routes.insert(id, r);
        if local != id && !self.routes.contains_key(&local) {
            self.locals.insert(local, id);
        }
        let note = match r {
            Route::Tape => self.tape.connection_opened(id, selector, unit),
            Route::Disk => self.disk.connection_opened(id, selector, unit),
            Route::Control => {
                if self.function == Function::Lan {
                    self.control_local = Some(local);
                }
                self.control.connection_opened(id, selector, unit)
            }
            Route::Workstation => {
                self.inbound.console_local = Some(local);
                self.note(Translation::WorkstationOpen);
                self.workstation.as_mut().and_then(|w| w.connection_opened(id, selector, unit))
            }
            Route::Lan => {
                // the connection to the LLC's activation: the port comes up and says so after
                // the open's own op-end
                let p = self.acme.as_mut().ok_or("the LAN route on an IOP with no LAN port")?;
                p.connection_opened(id, local, activation, selector.service, step, delay)?;
                None
            }
            _ => None,
        };
        let mut blob = [0u8; 16];
        blob[..4].copy_from_slice(&id.to_be_bytes());
        let what = format!(
            "IPCF OPEN (local {local:08x}, selector {:04x}/{:04x}, activation {activation:08x}) -> connection {id}, {r:?}{}",
            selector.service,
            selector.qualifier,
            note.map_or(String::new(), |n| format!(" ({n})"))
        );
        Ok(Answered { route: Some(Route::Transport), what, blob, status: 0, delay, held: None })
    }

    /// An IPCF close: it names the connection in its block +4 (the message's +4 is FFFFFFFF).
    /// The controller forgets the connection's sessions too: a workstation close that left its
    /// bound LU-LU session behind would make the console's next connection bind a second.
    fn close(&mut self, code: u16, block: &[u8], delay: u64) -> Answered {
        let target = be32(&block[4..8]);
        // the LAN IOP's LLC connection lives through the close's phases (controlled 0x2000,
        // immediate 0x2100) and retires at the complete phase, 0x2200, as the IPCF model's
        // connections do: the port stays up until then
        if code != solstice_bus::ipcf::CLOSE_COMPLETE && self.routes.get(&target) == Some(&Route::Lan) {
            let what = format!("IPCF close {code:04x} of connection {target} (Some(Lan)): status 0; the connection stays until the close completes (2200)");
            return Answered { route: Some(Route::Lan), what, blob: [0; 16], status: 0, delay, held: None };
        }
        let gone = self.routes.remove(&target);
        match gone {
            Some(Route::Workstation) => {
                if let Some(w) = self.workstation.as_mut() {
                    w.connection_closed(target);
                }
            }
            Some(Route::Tape) => self.tape.connection_closed(target),
            Some(Route::Disk) => self.disk.connection_closed(target),
            Some(Route::Control) => self.control.connection_closed(target),
            Some(Route::Lan) => {
                // the commands the port held end with it: the system closed their connection, so
                // what the port completes of them as it goes is dropped too
                if let Some(p) = self.acme.as_mut() {
                    p.llc_closed(0);
                    p.completions();
                }
                self.held.clear();
            }
            _ => {}
        }
        let what = format!("IPCF close {code:04x} of connection {target} ({gone:?}): status 0");
        Answered { route: gone, what, blob: [0; 16], status: 0, delay, held: None }
    }

    /// Any other IPCF command: to the controller its connection is routed to, its outcome
    /// with the CISC's answers ([`Translation::ALL`]).
    fn command(&mut self, req: &Request<'_>, route: Option<Route>, delay: u64, io: &mut dyn BusIo) -> Result<Answered, String> {
        let (code, conn, step) = (req.code, req.conn, req.step);
        let routed = route;
        let route = route.ok_or_else(|| format!("IPCF command {code:04x} on connection {conn}, which is not open: body {}", hex(req.block)))?;
        let c = self.conns.get(conn).cloned();
        let (selector, activation) = c.map_or((ServiceSelector::new(0, 0), 0), |c| (c.selector, c.activation));
        let (data_out, skipped) = req.msg.data_out(&mut Dma(&mut *io));
        if !skipped.is_empty() {
            return Err(format!("IPCF command {code:04x}: DATA-OUT not gathered: {}", skipped.join("; ")));
        }
        // the CISC 0x0C0A names the console's port in its +0x0C word ONE-based (00000001 for the
        // display at port 0; inferred from the licensed internal code's use -- the RISC
        // controller reads the low halfword as the port index): handed to the RISC controller
        // as its zero-based index
        let mut block = req.block.to_vec();
        if route == Route::Workstation && code == solstice_iop::workstation::code::STATION_UP && block.len() >= 0x10 {
            let w = be32(&block[0x0C..0x10]);
            if w & 0xFFFF >= 1 {
                block[0x0C..0x10].copy_from_slice(&(w - 1).to_be_bytes());
                self.note(Translation::StationUpPort);
            }
        }
        let cmd = Command { code, block: &block, data_out: &data_out, conn, selector, activation, request_id: req.msg.request_id(), step };
        let (outcome, risc_piu) = self.dispatch(route, &cmd, req.msg, io)?;
        if let Some(p) = risc_piu {
            self.replay_piu(&cmd, &p, req.msg, io);
        }
        self.drain_notes(route);
        self.drain_acme(step);
        let mut a = self.settle(outcome, route, &cmd, delay)?;
        self.cisc_answers(route, code, &mut a);
        self.note_disk_io(route, &cmd, req, a.delay, io);
        let what = format!(
            "IPCF {code:04x} on connection {conn} {:04x}/{:04x} ({route:?}): status {:08x}{}{}{}",
            selector.service,
            selector.qualifier,
            a.status,
            if a.blob != [0; 16] { format!(" blob {}", hex(&a.blob)) } else { String::new() },
            a.text,
            match route {
                Route::Tape => self.tape.tape_state().map_or(String::new(), |t| format!("; tape {t}")),
                _ => String::new(),
            }
        );
        Ok(Answered { route: routed, what, blob: a.blob, status: a.status, delay: a.delay, held: a.held })
    }

    /// The command to its controller, with the CISC's own forms answered here; the DATA-OUT
    /// of a CISC 0x0D10 when the RISC controller is to see it as its write.
    fn dispatch(&mut self, route: Route, cmd: &Command<'_>, msg: &CiscRequest, io: &mut dyn BusIo) -> Result<(Outcome, Option<Vec<u8>>), String> {
        let (code, step, conn) = (cmd.code, cmd.step, cmd.conn);
        let mut risc_piu: Option<Vec<u8>> = None;
        let mut mem = Dma(io);
        let mut data_in = msg.data_in(&mut mem);
        let outcome = match route {
            Route::Control if code == solstice_iop::control::code::RST => {
                let t = self.rst()?;
                if data_in.capacity() < t.len() {
                    Outcome::Decline(format!("the RST needs {:#x} bytes, the buffers hold {:#x}", t.len(), data_in.capacity()))
                } else {
                    data_in.put(&t);
                    self.note(Translation::RstDiskFlag);
                    Outcome::Complete { status: 0 }
                }
            }
            Route::Control if code == solstice_iop::control::code::READ_VPD => {
                // RISC's record (`vpd_reply`: 4 bytes the RISC driver skips, then the 0x40-byte
                // record) with its first halfword set to the reply's length: the CISC system
                // takes it as the length and copies that less 4 into the resource's VPD (RISC's
                // 0 would make the copy far too long)
                let want = cmd.u32_at(0x10).unwrap_or(0) as usize;
                let name = cmd.u32_at(0x0c).unwrap_or(0);
                let unit = self.topology.unit_with_key(name);
                let kind = unit.map(|r| r.vpd).unwrap_or_default();
                let mut r = solstice_iop::declarations::vpd_reply(want, kind);
                let written = self.written_vpd.get(&name).cloned();
                let total = (solstice_iop::declarations::VPD_RECORD_AT + solstice_iop::declarations::VPD_RECORD_LEN) as u16;
                r[..2].copy_from_slice(&total.to_be_bytes());
                let keyboard = if self.station_keyboard_vpd { unit.and_then(station_keyboard_id) } else { None };
                if let Some(id) = keyboard {
                    station_vpd_record(&mut r[solstice_iop::declarations::VPD_RECORD_AT..], name, id);
                } else if self.station_keyboard_vpd && self.printers.contains(&name) {
                    // a printer station's record names its station as a display's does; it
                    // has no keyboard
                    station_vpd_record(&mut r[solstice_iop::declarations::VPD_RECORD_AT..], name, 0);
                }
                if let Some(w) = &written {
                    // the record as the system last wrote it (0x0331), its length halfword its own
                    let n = w.len().min(r.len());
                    r[..n].copy_from_slice(&w[..n]);
                }
                if want == 0 || data_in.capacity() < want {
                    Outcome::Decline(format!("Read VPD: the block asks {want:#x}, the buffers hold {:#x}", data_in.capacity()))
                } else {
                    data_in.put(&r);
                    self.lines.push(format!(
                        "IOP| step {step} Read VPD ({kind:?} record, length {total:#06x}{}) for {}",
                        keyboard.map_or(String::new(), |id| format!(", keyboard id {id:#04x}")),
                        unit.map_or(format!("name {name:#010x}, no such resource"), |u| format!("key {name:#010x} {}-{}", u.ccin, u.model))
                    ));
                    self.note(Translation::ReadVpdLength);
                    Outcome::Complete { status: 0 }
                }
            }
            Route::Control if code == WRITE_VPD => {
                // Write VPD: block +0x08 the resource's key, +0x0C the record's length; data out
                // the record (its first halfword the record's length), as Read VPD answers it.
                // OS/400 V1 writes the disk controller's record after checking its microcode
                // (the level it read from the load, at the record's end).
                let name = cmd.u32_at(0x08).unwrap_or(0);
                self.lines.push(format!("IOP| step {step} Write VPD for key {name:#010x}: {}", hex(&cmd.data_out[..cmd.data_out.len().min(0x48)])));
                self.written_vpd.insert(name, cmd.data_out.to_vec());
                Outcome::Complete { status: 0 }
            }
            // the LAN IOP's layers: the LLC's Activate and its Deactivate are the port's
            Route::Control if code == solstice_iop::control::code::ACTIVATE && self.acme.is_some() => self.acme.as_mut().map_or(Outcome::Halt("no LAN port".into()), |p| p.activate(cmd)),
            Route::Control if code == solstice_iop::control::code::DEACTIVATE && self.acme.is_some() => {
                if let Some(p) = self.acme.as_mut() {
                    p.deactivate(step);
                }
                Outcome::Complete { status: solstice_bus::declared::STATUS_COMPLETED.value() }
            }
            Route::Control => self.control.command(cmd, &mut data_in),
            Route::Disk if code == DISK_START_MICROCODE => {
                self.lines.push(format!("IOP| step {step} disk microcode start: block {}", hex(cmd.block)));
                Outcome::Complete { status: 0 }
            }
            Route::Disk if code == DISK_LOAD_MICROCODE => {
                // OS/400 V1's disk microcode download: block +0x04 the 512-byte blocks of this
                // piece, data out the piece.  The unit keeps no microcode: completed.
                self.lines.push(format!("IOP| step {step} disk microcode piece: block {} ({:#x} bytes)", hex(cmd.block), cmd.data_out.len()));
                Outcome::Complete { status: 0 }
            }
            Route::Disk if code == DISK_INITIALIZE => {
                self.note(Translation::DiskInitialize);
                Outcome::Complete { status: 0 }
            }
            // a held tape connection (a request after a tape mark or the end of data, VLIC's
            // read-ahead): the request does not reach the unit and the tape stays where the
            // exception left it, until 0x0300 Continue (inferred from the licensed internal
            // code's use: the reads queued behind a tape mark must not move the tape past the
            // next file's label).  The held reply is not documented: the tape-mark exception
            // with the request's count as the residual.
            Route::Tape if self.tape_held && code != solstice_iop::storage::code::CONTINUE => {
                let want = cmd.u32_at(0x04).unwrap_or(0);
                self.note(Translation::TapeHeld);
                let c = solstice_iop::declarations::TAPE_EXC_TAPE_MARK.value();
                self.lines.push(format!("IOP| step {step} tape {code:04x} held (the connection holds after an exception): not run, the tape-mark exception again"));
                Outcome::CompleteWith {
                    status: solstice_iop::declarations::STATUS_TAPE_EXCEPTION.value(),
                    reply: Reply::Blob(solstice_iop::declarations::tape_exception_reply(c, want)),
                }
            }
            Route::Tape => {
                if code == solstice_iop::storage::code::CONTINUE && self.tape_held {
                    self.tape_held = false;
                    self.lines.push(format!("IOP| step {step} tape 0300 Continue: the connection's hold released"));
                }
                let o = self.tape.command(cmd, &mut data_in);
                if let Outcome::CompleteWith { status: s, reply: Reply::Blob(b) } = &o {
                    // only the run-time (disk-IPL) VLIC's queue holds: the D IPL's Restore LIC
                    // reads on past tape marks with no Continue
                    if self.from_disk()
                        && *s == solstice_iop::declarations::STATUS_TAPE_EXCEPTION.value()
                        && (b[0] == solstice_iop::declarations::TAPE_EXC_TAPE_MARK.value() || b[0] == solstice_iop::declarations::TAPE_EXC_END_OF_DATA.value())
                    {
                        self.tape_held = true;
                    }
                }
                o
            }
            Route::Disk => self.disk.command(cmd, &mut data_in),
            Route::Workstation if code == solstice_iop::workstation::code::LD_WRITE => {
                // the CISC 0x0D10's DATA-OUT is the FID3 PIU itself (TH, RH, RU), gathered from
                // the request's 6800 descriptors (VLIC names each piece by its real address);
                // completed status 0 and handed to the RISC controller as its write
                self.lines.push(format!("WS| step {step} CISC 0x0D10 block {} DATA-OUT {}", hex(cmd.block), hex(cmd.data_out)));
                if self.inbound.router.serves() {
                    risc_piu = Some(cmd.data_out.to_vec());
                }
                Outcome::Complete { status: 0 }
            }
            Route::Workstation => {
                if !cmd.data_out.is_empty() {
                    self.lines.push(format!("WS| step {step} {code:04x} DATA-OUT {}", hex(cmd.data_out)));
                }
                match self.workstation.as_mut() {
                    Some(w) => w.command(cmd, &mut data_in),
                    None => Outcome::Halt("no workstation function".into()),
                }
            }
            Route::Lan => self.acme.as_mut().map_or(Outcome::Halt(format!("no LAN port serves connection {conn}")), |p| p.command(cmd, &mut data_in)),
            Route::Transport => Outcome::Halt(format!("no controller serves connection {conn} ({route:?})")),
        };
        Ok((outcome, risc_piu))
    }

    /// The CISC 0x0D10's PIU `p` to the workstation function's RISC controller as its write:
    /// the screen it renders (on a 5250 write to the display) and the inbound records it
    /// answers with, into the outbox.
    fn replay_piu(&mut self, cmd: &Command<'_>, p: &[u8], msg: &CiscRequest, io: &mut dyn BusIo) {
        let Some(w) = self.workstation.as_mut() else { return };
        let step = cmd.step;
        let c2 = Command { data_out: p, ..*cmd };
        let mut mem2 = Dma(&mut *io);
        let mut di = msg.data_in(&mut mem2);
        let out = w.command(&c2, &mut di);
        let recs = w.tick(u64::MAX);
        if p.len() > 6 && p[1] & 0xC0 == 0xC0 && p.windows(2).any(|x| x == [0x04, 0x11]) {
            if let Some(r) = w.display_render(CONSOLE_PORT, 0) {
                for (i, row) in r.rows.iter().enumerate() {
                    self.lines.push(format!("WS| step {step} SCREEN {:2} |{row}|", i + 1));
                }
            }
        }
        self.lines.push(format!("WS| step {step} RISC controller: {out:?}, {} inbound record(s)", recs.len()));
        for r in recs {
            self.lines.push(format!("WS| step {step} inbound record class {:02x} type {:02x} msg {} buffer {}", r.class, r.mtype, hex(&r.msgdata), hex(&r.buffer)));
            self.inbound.outbox.push(r);
        }
    }

    /// The route's controller's notes: its lines to the trace, the console's writes and
    /// availability to [`Mfiop::console_events`] (for a TN5250 listener).
    fn drain_notes(&mut self, route: Route) {
        let notes: Vec<String> = match route {
            Route::Control => self.control.drain_notes(),
            Route::Tape => self.tape.drain_notes(),
            Route::Disk => self.disk.drain_notes(),
            Route::Workstation => self.workstation.as_mut().map(|w| w.drain_notes()).unwrap_or_default(),
            _ => Vec::new(),
        }
        .into_iter()
        .filter_map(|n| match n {
            solstice_bus::ioa::Note::Line(s) => Some(s),
            solstice_bus::ioa::Note::Console(e) => {
                self.console_events.push(e);
                None
            }
        })
        .collect();
        self.lines.extend(notes);
    }

    /// The controller's outcome as the op-end carries it; one the CISC bus cannot carry is the
    /// run's stop.
    fn settle(&mut self, outcome: Outcome, route: Route, cmd: &Command<'_>, delay: u64) -> Result<Settled, String> {
        let code = cmd.code;
        let mut a = Settled { status: 0, blob: [0; 16], delay, text: String::new(), held: None };
        match outcome {
            Outcome::Complete { status } => a.status = status,
            Outcome::CompleteWith { status, reply: Reply::Blob(b) } => {
                a.status = status;
                a.blob = b;
            }
            Outcome::CompleteWith { status, reply: Reply::StationId(id) } => {
                a.status = status;
                // the CISC reads the assigned station id at extended-reply bytes 6..9
                // (the op-end SRM's reply starts at +0x30; RISC's word 0 would be read as 0
                // there)
                a.blob[6..10].copy_from_slice(&id.to_be_bytes());
                self.note(Translation::StationId);
            }
            Outcome::Defer { steps, status } => {
                a.status = status;
                a.delay += steps;
                a.text = format!(" (held {steps} steps, the RISC unit's long command)");
            }
            // the LAN port's link stations hold a command until the remote answers, its IP assist
            // a 0x0710 until the address answers: its op-end goes when the port completes it
            // ([`Mfiop::held_ends`])
            Outcome::Pending { ticket } if route == Route::Lan => {
                a.held = Some(ticket);
                a.text = format!(" (held: ticket {ticket:#x}, its op-end when the port completes it)");
            }
            Outcome::Pending { ticket } => return Err(format!("IPCF command {code:04x}: the controller holds it (ticket {ticket}); not modelled on the CISC bus")),
            Outcome::Decline(why) => return Err(format!("IPCF command {code:04x} declined by the {route:?} controller: {why}: {}", cmd.dump())),
            Outcome::Halt(why) => return Err(format!("IPCF command {code:04x} halted by the {route:?} controller: {why}")),
        }
        Ok(a)
    }

    /// The CISC's own answers ([`Translation::ALL`]): the IOP connection's completed status 0, the
    /// suppressed short read and the tape mark in the CISC's form.
    fn cisc_answers(&mut self, route: Route, code: u16, a: &mut Settled) {
        use solstice_iop::declarations::{STATUS_TAPE_EXCEPTION, TAPE_EXC_SHORT_BLOCK, TAPE_EXC_TAPE_MARK};
        // the workstation function's Activate (0x0AA3) keeps the RISC controller's status
        // 01000000 (byte 0 = 1, a completed activation: with 0 the system drops the LU)
        let keep_activate = code == solstice_iop::control::code::ACTIVATE && self.function != Function::Mfiop;
        if route == Route::Control && a.status == solstice_bus::declared::STATUS_COMPLETED.value() && !keep_activate {
            a.status = 0;
            self.note(Translation::IopStatusZero);
        }
        let tape_read = route == Route::Tape && code >> 8 == 0x10 && a.status == STATUS_TAPE_EXCEPTION.value();
        if tape_read && code & 0x04 != 0 && a.blob[0] == TAPE_EXC_SHORT_BLOCK.value() {
            let resid = [a.blob[4], a.blob[5], a.blob[6], a.blob[7]];
            a.blob = [0; 16];
            a.blob[0] = TAPE_SHORT_CODE;
            a.blob[4..8].copy_from_slice(&resid);
            a.status = TAPE_SHORT_STATUS;
            a.text = format!(" short, suppressed: residual {}", u32::from_be_bytes(resid));
            self.note(Translation::TapeShortRead);
        }
        if route == Route::Tape && code >> 8 == 0x10 && a.status == STATUS_TAPE_EXCEPTION.value() && a.blob[0] == TAPE_EXC_TAPE_MARK.value() {
            a.status = TAPE_MARK_STATUS;
            a.blob[0] = TAPE_MARK_CODE; // RISC's own code, unchanged
            a.text = " TAPE MARK (CISC: 02808000, code 83)".to_string();
            self.note(Translation::TapeMark);
        }
    }

    /// A disk read or write, its sectors and buffers, to the processor's observers (`due` the
    /// op-end's step).
    fn note_disk_io(&self, route: Route, cmd: &Command<'_>, req: &Request<'_>, due_after: u64, io: &mut dyn BusIo) {
        use solstice_iop::storage::code as dc;
        let code = cmd.code;
        let write = matches!(code, dc::WRITE_SECTORS | dc::WRITE_VERIFY | dc::WRITE_VERIFY_MOD | dc::SKIP_WRITE | dc::SKIP_WRITE_MOD);
        let read = matches!(code, dc::READ_SECTORS_MOD | dc::READ | dc::SKIP_READ | dc::SKIP_READ_MOD);
        if route != Route::Disk || !(write || read) {
            return;
        }
        let word = |o: usize| cmd.block.get(o..o + 4).map(be32).unwrap_or(0) as u64;
        let buffers: Vec<(RealAddress, u64)> = req
            .msg
            .descriptors()
            .into_iter()
            .filter(|&(kind, _, _)| if write { solstice_bus::rrcb::is_data_out(kind) } else { !solstice_bus::rrcb::is_data_out(kind) })
            .map(|(_, len, real)| (RealAddress::new(real), len as u64))
            .collect();
        io.disk_io(&solstice_cpu_impi::system::DiskIo {
            transfer: if write { Transfer::Write } else { Transfer::Read },
            code,
            start: word(solstice_iop::storage::block::START),
            count: word(solstice_iop::storage::block::COUNT),
            buffers: &buffers,
            request: req.rid,
            due: Step(req.step + due_after),
        });
    }
}

/// A request message as the IOP read it, and its real address.
struct Message {
    request: CiscRequest,
    real: u64,
}

/// One IPCF command as the IOP reads it: the message, its command code and block, the
/// connection it names, the op block's request id (`+0x24`), the step.
struct Request<'a> {
    msg: &'a CiscRequest,
    code: u16,
    block: &'a [u8],
    conn: u32,
    rid: u32,
    step: u64,
}

/// The IOP's answer to a request: the route the ledger counts it under (`None`: a connection
/// not open), the trace's words, the op-end's blob and status, and the steps until it is due.
struct Answered {
    route: Option<Route>,
    what: String,
    blob: [u8; 16],
    status: u32,
    delay: u64,
    /// The ticket of a command the controller holds: no op-end now.
    held: Option<u64>,
}

/// A controller's outcome as the op-end carries it (and the trace's note on it).
struct Settled {
    status: u32,
    blob: [u8; 16],
    delay: u64,
    text: String,
    held: Option<u64>,
}

impl Mfiop {
    /// What the MFIOP's storage attachments have moved, for the front panel and the stop
    /// summary: the disk's bytes, operations, sectors written and operations per unit, the
    /// tape's bytes and operations (the counters `StorageIoa::command` keeps, as on RISC).
    pub fn storage_activity(&self) -> (solstice_machine::machine::StorageActivity, (u64, u64), &[u64]) {
        let (d, t) = (&self.disk, &self.tape);
        (
            solstice_machine::machine::StorageActivity {
                optical_bytes: 0,
                optical_ops: 0,
                dasd_bytes: d.disk_bytes,
                dasd_ops: d.disk_ops,
                sectors_written: d.written_sectors,
            },
            (t.tape_bytes, t.tape_ops),
            &d.disk_unit_ops,
        )
    }

    /// Each disk unit on the MFIOP's disk attachment.
    pub fn for_each_disk(&mut self, f: &mut dyn FnMut(&mut dyn solstice_devices::DiskUnit)) {
        self.disk.for_each_disk(f);
    }

    /// The console's events since the last call.
    pub fn take_console_events(&mut self) -> Vec<solstice_bus::ioa::ConsoleEvent> {
        std::mem::take(&mut self.console_events)
    }

    /// An operator record (row, column, AID, fields: a TN5250 client's) to the console's
    /// station; the RISC controller's answer records go to the outbox.  What it did, in words.
    pub fn console_input(&mut self, rec: &[u8]) -> String {
        if rec.len() < 3 {
            return "malformed".into();
        }
        let Some(w) = self.workstation.as_mut() else { return "no workstation function".into() };
        let rec = solstice_devices::display::Inbound { row: rec[0], col: rec[1], aid: rec[2], fields: rec[3..].to_vec() };
        let o = w.push_input(CONSOLE_PORT, rec);
        let recs = w.tick(u64::MAX);
        let n = recs.len();
        self.inbound.outbox.extend(recs);
        format!("{o:?}, {n} inbound record(s)")
    }

    /// A key with no aid record from the console's transport, `"sysreq"` or `"attn"` (a TN5250
    /// client sends each as a header-only record), to the console's station: the system
    /// request state, or the Attn key's Signal to the host.  What the controller did, by its
    /// first word: `signal`, `sysreq` or `refused`.
    pub fn console_key(&mut self, key: &str) -> String {
        let key = match key {
            "sysreq" => solstice_iop::workstation::HostKey::SysReq,
            "attn" => solstice_iop::workstation::HostKey::Attn,
            other => return format!("refused -- {other:?} is not a key this controller knows (sysreq, attn)"),
        };
        let Some(w) = self.workstation.as_mut() else { return "refused -- no workstation function".into() };
        let o = w.push_key(CONSOLE_PORT, key);
        let recs = w.tick(u64::MAX);
        self.inbound.outbox.extend(recs);
        // the key changes the display with no write of the host's: its repaint is taken now
        self.drain_notes(Route::Workstation);
        o.describe()
    }

    /// The display `port`/`lu` as the workstation function renders it (screen, fields,
    /// the commands of the last write), for the operator log's panel names.
    pub fn display_render(&self, port: u16, lu: u8) -> Option<solstice_devices::Rendered> {
        self.workstation.as_ref().and_then(|w| w.display_render(port, lu))
    }

    /// The datastream that repaints the display `port`/`lu`'s screen (the console link's screen
    /// image: what a deferred status write is replaced by at the window's end, and what a client
    /// attaching mid-run is sent).
    pub fn display_datastream(&self, port: u16, lu: u8) -> Option<Vec<u8>> {
        self.workstation.as_ref().and_then(|w| w.display_datastream(port, lu))
    }

    /// The console's screen as the workstation function's display renders it (port 0, LU 0).
    pub fn console_screen(&self) -> Option<Vec<String>> {
        self.workstation.as_ref().and_then(|w| w.display_render(CONSOLE_PORT, 0)).map(|r| r.rows)
    }
}

/// The port code an incoming message carries at SRM `+0x12`: `(port & 0x7F) << 1` (VLIC reads
/// `(+0x12 >> 1) | 0x80` as the port: 0x9C CE, 0x9E CF, 0x80 C0).
pub fn src_code(port: u8) -> u8 {
    (port & 0x7F) << 1
}

/// The length of a request message's first piece, read from byte `page_offset` of its
/// 512-byte page: to the page's end, or, for a contiguous message of `length` bytes (its
/// halfword at +0), the whole message where that is longer -- at most 0x1000 bytes.
fn first_piece_len(page_offset: usize, length: Option<u16>) -> usize {
    let to_page_end = 0x200 - page_offset;
    length.map_or(to_page_end, |n| to_page_end.max(usize::from(n).min(0x1000)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decl() -> MfiopDeclaration {
        MfiopDeclaration {
            function: Function::Mfiop,
            iop: Part::new(MFIOP_PART.0, MFIOP_PART.1),
            tape: Some(TapeUnit { part: Part::new("6335", "001"), serial: "0000000".into(), cartridge: None, position: TAPE_POSITION }),
            disks: vec![DiskUnit { part: Part::new("6602", "030"), serial: "0000001".into(), image: None, sectors: 0x1E_C000, position: DISK_POSITION, load_source: true }],
            console: None,
            workstation: Part::new(WSC_IOP_PART.0, WSC_IOP_PART.1),
            printers: Vec::new(),
            load_source: LoadSource::Tape,
            card_serial: None,
            console_serial: None,
            lan: None,
        }
    }

    /// Main store as a request's read reaches it: `real`, V=R; a read past its end is refused.
    struct Store {
        real: Vec<u8>,
    }

    impl BusIo for Store {
        fn steps(&self) -> Step {
            Step(0)
        }
        fn time(&self) -> u64 {
            0
        }
        fn translate(&mut self, va: VirtualAddress) -> Result<RealAddress, solstice_cpu_impi::system::Access> {
            va.as_vr().ok_or_else(|| solstice_cpu_impi::system::Access { code: 0x12, why: "not V=R".into(), nullify: true, va: Some(va) })
        }
        fn read(&mut self, va: VirtualAddress, n: usize) -> Result<Vec<u8>, solstice_cpu_impi::system::Access> {
            let at = self.translate(va)?.index();
            self.real.get(at..at + n).map(<[u8]>::to_vec).ok_or_else(|| solstice_cpu_impi::system::Access { code: 0x12, why: "beyond main store".into(), nullify: true, va: Some(va) })
        }
        fn write(&mut self, _: VirtualAddress, _: &[u8]) -> Result<(), solstice_cpu_impi::system::Access> {
            Ok(())
        }
        fn real(&self) -> &[u8] {
            &self.real
        }
        fn dma(&mut self, _: RealAddress, _: &[u8]) {}
        fn post(&mut self, _: Step, _: Inbound) {}
        fn complete(&mut self, _: Inbound) -> Result<(), solstice_cpu_impi::system::Access> {
            Ok(())
        }
        fn suspend(&mut self, _: VirtualAddress) -> Result<solstice_cpu_impi::system::Suspended, solstice_cpu_impi::system::Access> {
            Ok(solstice_cpu_impi::system::Suspended::Running)
        }
        fn tracing(&self) -> bool {
            false
        }
        fn event(&mut self, _: &str) {}
        fn look_at(&mut self, _: Step) {}
        fn step_at(&self, _: u64) -> Step {
            Step(0)
        }
        fn end_lap(&mut self) {}
    }

    /// A contiguous request message (OS/400 V1) in main store's last page whose length runs past
    /// it: its first piece ends with the page, and the continuation descriptor in its last 8
    /// bytes brings the rest (here a 64-buffer tape read continued at real 0x6080).
    #[test]
    fn a_request_message_in_main_store_s_last_page_is_read_to_the_page_end() {
        let hex = |s: &str| -> Vec<u8> {
            let s: String = s.split_whitespace().collect();
            (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect()
        };
        let mut msg = hex("02300001 00000003 001e0000 00006200 00000000 00006018 3000000c 000c1004 00008000 00000000");
        for k in 0..58u32 {
            msg.extend(hex("48000200"));
            msg.extend((0x2ea00 + 0x200 * k).to_be_bytes());
        }
        msg.extend(hex("88000030 00006080"));
        assert_eq!(msg.len(), 0x200);
        let mut store = Store { real: vec![0; 0x1_0000] };
        let last_page = 0xFE00usize;
        store.real[last_page..].copy_from_slice(&msg);
        for k in 58..64u32 {
            let at = 0x6080 + 8 * (k as usize - 58);
            store.real[at..at + 4].copy_from_slice(&hex("48000200"));
            store.real[at + 4..at + 8].copy_from_slice(&(0x2ea00 + 0x200 * k).to_be_bytes());
        }
        // the block at real 0x1000 names the message at +0x24
        store.real[0x1024..0x1028].copy_from_slice(&(last_page as u32).to_be_bytes());
        let mut m = Mfiop::new(&decl()).unwrap();
        m.contiguous_requests = true;
        let (message, first) = m.request_message(VirtualAddress::vr(RealAddress::new(0x1000)), &mut store).unwrap();
        assert_eq!(first.len(), 0x200, "the first piece ends with the page");
        assert_eq!(message.real, last_page as u64);
        let d = message.request.descriptors();
        assert_eq!(d.len(), 64, "the continuation's six buffers joined");
        assert_eq!(d[63], (0x4800, 0x200, 0x2ea00 + 0x200 * 63));
    }

    /// A VPD record the system wrote is run state: a snapshot carries it, so the resumed run's
    /// Read VPD answers as the saved run's would.
    #[test]
    fn a_written_vpd_record_is_carried_in_the_saved_state() {
        let mut m = Mfiop::new(&decl()).unwrap();
        m.written_vpd.insert(0x0001_0002, vec![0x00, 0x44, 0xC9, 0xC2, 0xD4]);
        m.lines.clear();
        let mut w = Writer::new();
        m.save_state(&mut w).unwrap();
        let bytes = w.into_bytes();
        let mut back = Mfiop::new(&decl()).unwrap();
        assert!(back.written_vpd.is_empty());
        let mut r = Reader::new(&bytes, "test");
        back.load_state(&mut r).unwrap();
        r.finish().unwrap();
        assert_eq!(back.written_vpd, m.written_vpd);
    }

    /// The workstation function with the console `console` and the printers `printers`.
    fn workstation(console: Part, printers: Vec<Printer>) -> MfiopDeclaration {
        MfiopDeclaration {
            function: Function::Workstation,
            iop: Part::new(WSC_IOP_PART.0, WSC_IOP_PART.1),
            tape: None,
            disks: Vec::new(),
            console: Some(console),
            printers,
            ..decl()
        }
    }

    /// A state of version 15 (v0.6.1's) holds no pages of requests in flight: it is read, and its
    /// lent pages are let go, since one of them may be a request's the system has yet to read.
    /// The records waiting, the request ids and the router go on.
    #[test]
    fn a_state_from_before_the_held_pages_is_read_and_its_lent_pages_let_go() {
        let d = workstation(Part::new("3477", "0FC"), Vec::new());
        let mut m = Mfiop::new(&d).unwrap();
        m.lines.clear();
        m.inbound.router = Router::Learnt(VirtualAddress::new(0x1234));
        m.inbound.pages = vec![0x1000, 0x1200, 0x1400];
        m.inbound.next_page = 3;
        m.inbound.next_rid = 7;
        m.inbound.outbox = vec![solstice_bus::ioa::InboundRecord { buffer: vec![1, 2, 3], ..Default::default() }];
        let state = |m: &Mfiop| {
            let mut w = Writer::new();
            m.save_state(&mut w).unwrap();
            w.into_bytes()
        };
        // the older state is today's without the map: the count of an empty one, cut out where
        // the inbound path ends
        let (empty, mut inbound) = (state(&m), Writer::new());
        m.inbound.save_state(&mut inbound);
        let inbound = inbound.into_bytes();
        let mut none = Writer::new();
        none.put(&BTreeMap::<u32, Vec<u32>>::new());
        let none = none.into_bytes().len();
        let end = empty.windows(inbound.len()).position(|w| w == inbound).unwrap() + inbound.len();
        let old = [&empty[..end - none], &empty[end..]].concat();
        let mut back = Mfiop::new(&d).unwrap();
        let mut r = Reader::with_layout(&old, "test", HELD_PAGES_STATE_VERSION - 1);
        back.load_state(&mut r).unwrap();
        r.finish().unwrap();
        assert!(back.inbound.pages.is_empty() && back.inbound.held.is_empty());
        assert_eq!((back.inbound.router, back.inbound.next_rid, back.inbound.outbox.len()), (m.inbound.router, 7, 1));
        // today's state keeps both
        m.inbound.held.insert(6, vec![0x1000, 0x1200, 0x1400]);
        let now = state(&m);
        let mut r = Reader::with_layout(&now, "test", HELD_PAGES_STATE_VERSION);
        back.load_state(&mut r).unwrap();
        r.finish().unwrap();
        assert_eq!((&back.inbound.pages, &back.inbound.held), (&m.inbound.pages, &m.inbound.held));
    }

    /// Sys Req and Attn go to the console's controller, which refuses them of a station that
    /// is not up yet; another key is none of its, and the MFIOP proper has no controller.
    #[test]
    fn the_console_s_keys_without_an_aid_go_to_its_controller() {
        let mut w = Mfiop::new(&workstation(Part::new("3477", "FC"), Vec::new())).unwrap();
        for key in ["sysreq", "attn"] {
            let how = w.console_key(key);
            assert!(!how.starts_with("sysreq") && !how.starts_with("signal"), "{key} before the station is up: {how}");
        }
        assert!(w.console_key("help").starts_with("refused"), "{}", w.console_key("help"));
        let mut m = Mfiop::new(&decl()).unwrap();
        assert_eq!(m.console_key("sysreq"), "refused -- no workstation function");
    }

    /// The packed serial (the value chosen here, in the packed form):
    /// the entry's last four serial bytes, on the device and on its controller alike.
    #[test]
    fn a_packed_serial_is_four_binary_bytes_on_the_device_and_its_controller() {
        assert_eq!(packed_serial("00-0123456"), Some([0x00, 0x12, 0x34, 0x56]));
        assert_eq!(packed_serial("00-0ABCDEF"), Some([0x00, 0xAB, 0xCD, 0xEF]));
        assert_eq!(packed_serial("0000001"), Some([0x00, 0x00, 0x00, 0x01]), "seven hex digits, no plant");
        assert_eq!(packed_serial("ZZZZZ00"), None, "the EBCDIC form stays");
        assert_eq!(packed_serial("10-ZZZZZ00"), None);
        let mut d = decl();
        d.disks[0].serial = "00-0123456".into();
        let t = Mfiop::new(&d).unwrap().rst().unwrap();
        let e = |i: usize| &t[4 + 32 * i..4 + 32 * (i + 1)];
        for i in [3, 4] {
            assert_eq!(&e(i)[0x15..0x1C], &[0, 0, 0, 0x00, 0x12, 0x34, 0x56], "entry {i}");
            assert_eq!(e(i)[0x14], solstice_iop::declarations::RST_SERIAL_FORMAT.value());
        }
        assert_eq!(&e(2)[0x15..0x1C], &[0; 7], "the tape's 0000000 is packed too");
    }

    /// A 6343's Read VPD is the format-2 record with its density sets, write 0400 (*QIC1000) and
    /// read 2C00 (*QIC120|*QIC525|*QIC1000) (with the generic format-0 record INZTAP refuses the
    /// cartridge as the wrong type); its controller's, and a 6335's, stay generic.
    #[test]
    fn a_6343s_vpd_names_its_write_and_read_formats_and_a_6335s_stays_generic() {
        use solstice_iop::declarations::{vpd_reply, TapeDensity};
        let unit = TAPE_KEY | (TAPE_POSITION as u32) << 24;
        let mut d = decl();
        d.tape.as_mut().unwrap().part = Part::new("6343", "001");
        let m = Mfiop::new(&d).unwrap();
        assert_eq!(m.topology.unit_with_key(unit).map(|r| r.vpd), Some(VpdRecord::TapeUnit(TapeDensity::Qic1000)));
        assert_eq!(m.topology.unit_with_key(unit | 0x00FF_FFFF).map(|r| r.vpd), Some(VpdRecord::Generic), "the controller");
        let v = vpd_reply(0x44, VpdRecord::TapeUnit(TapeDensity::Qic1000));
        assert_eq!(v[4 + 0x18], 2, "format 2");
        assert_eq!(&v[4 + 0x3c..4 + 0x3e], &[0x04, 0x00], "+0x3c write formats: *QIC1000");
        assert_eq!(&v[4 + 0x3e..4 + 0x40], &[0x2c, 0x00], "+0x3e read formats: *QIC120|*QIC525|*QIC1000");
        let m = Mfiop::new(&decl()).unwrap();
        assert_eq!(m.topology.unit_with_key(unit).map(|r| r.vpd), Some(VpdRecord::Generic), "the 6335 keeps its record");

        let mut d6378 = decl();
        d6378.tape.as_mut().unwrap().part = Part::new("6378", "001");
        let m6378 = Mfiop::new(&d6378).unwrap();
        assert_eq!(m6378.topology.unit_with_key(unit).map(|r| r.vpd), Some(VpdRecord::TapeUnit(TapeDensity::Qic525)));
        assert_eq!(m6378.topology.unit_with_key(unit | 0x00FF_FFFF).map(|r| r.vpd), Some(VpdRecord::Generic), "the 6378's controller");
        let v6378 = vpd_reply(0x44, VpdRecord::TapeUnit(TapeDensity::Qic525));
        assert_eq!(v6378[4 + 0x18], 2, "format 2");
        assert_eq!(&v6378[4 + 0x3c..4 + 0x3e], &[0x28, 0x00], "+0x3c write formats: *QIC120|*QIC525");
        assert_eq!(&v6378[4 + 0x3e..4 + 0x40], &[0x68, 0x00], "+0x3e read formats: *QIC24|*QIC120|*QIC525");
    }

    /// A 917B MFIOP topology with four disk units at positions 01–04 and a 6378-001 tape unit at
    /// position 07 ([`P03_TAPE_POSITION`]): the Resource Scan Table places the disks at
    /// `01FFFFFF`/`01000000` through `04FFFFFF`/`04000000` and the 6378 tape controller and unit
    /// at `07FFFFFF`/`07000000` without collisions, and storage connection routing binds disk
    /// opens (`0100`..`0400`) to `Route::Disk` and tape opens (`0700`, or `SELECTOR_TAPE`) to
    /// `Route::Tape`.
    #[test]
    fn a_917b_mfiop_places_four_disks_at_01_to_04_and_a_6378_tape_at_07() {
        let d = MfiopDeclaration {
            function: Function::Mfiop,
            iop: Part::new("917B", "001"),
            tape: Some(TapeUnit { part: Part::new("6378", "001"), serial: "0000000".into(), cartridge: None, position: P03_TAPE_POSITION }),
            disks: (1..=4u8)
                .map(|pos| DiskUnit {
                    part: Part::new("6607", "030"),
                    serial: format!("{pos:07}"),
                    image: None,
                    sectors: 0x1E_C000,
                    position: pos,
                    load_source: pos == 1,
                })
                .collect(),
            console: None,
            workstation: Part::new(WSC_IOP_PART.0, WSC_IOP_PART.1),
            printers: Vec::new(),
            load_source: LoadSource::Disk,
            card_serial: None,
            console_serial: None,
            lan: None,
        };
        let mut m = Mfiop::new(&d).unwrap();
        let t = m.rst().unwrap();
        assert_eq!(t[0], 1 + 2 * 4 + 2, "IOP + 4 disk pairs + 1 tape pair");
        let e = |i: usize| &t[4 + 32 * i..4 + 32 * (i + 1)];
        let key = |i: usize| u32::from_be_bytes([e(i)[0], e(i)[1], e(i)[2], e(i)[3]]);
        assert_eq!(key(0), IOP_KEY);
        assert_eq!(&e(0)[8..12], &[0xF9, 0xF1, 0xF7, 0xC2], "'917B'");
        assert_eq!(
            (1..=10).map(key).collect::<Vec<_>>(),
            vec![
                0x01FF_FFFF,
                0x0100_0000,
                0x02FF_FFFF,
                0x0200_0000,
                0x03FF_FFFF,
                0x0300_0000,
                0x04FF_FFFF,
                0x0400_0000,
                0x07FF_FFFF,
                0x0700_0000,
            ]
        );
        assert_eq!(&e(9)[8..12], &[0xF6, 0xF3, 0xF7, 0xF8], "tape controller '6378'");
        assert_eq!(&e(10)[8..12], &[0xF6, 0xF3, 0xF7, 0xF8], "tape unit '6378'");
        assert_eq!(e(2)[0x1C], 0x98, "disk 1: operational | load_source | CISC disk");
        for i in [4, 6, 8] {
            assert_eq!(e(i)[0x1C], 0x88, "disk entry {i}: operational | CISC disk, not load_source");
        }
        assert_eq!(e(10)[0x1C], 0x80, "tape unit on disk IPL: operational, not load_source");
        assert_eq!(
            m.topology.unit_with_key(0x0700_0000).map(|r| r.vpd),
            Some(VpdRecord::TapeUnit(solstice_iop::declarations::TapeDensity::Qic525))
        );

        for selector in [SELECTOR_DISK_RUNTIME, SELECTOR_DISK_RUNTIME_V1] {
            for pos in 1..=4u32 {
                let a = m.open(&open_block(0x300 + pos, selector, pos << 24), u64::from(pos), 100).unwrap();
                assert!(a.what.contains("Disk") && a.what.contains(&format!("unit address {:#06x}", pos << 8)), "{}", a.what);
            }
            let a = m.open(&open_block(0x307, selector, 0x0700_FFFF), 7, 100).unwrap();
            assert!(a.what.contains("Tape") && a.what.contains("unit address 0x0700"), "{}", a.what);
        }
        let a = m.open(&open_block(0x308, SELECTOR_TAPE, 0x0700_FFFF), 8, 100).unwrap();
        assert!(a.what.contains("Tape") && a.what.contains("unit address 0x0700"), "{}", a.what);
    }

    /// The tape's position is declared: at 07 ([`P03_TAPE_POSITION`]) its controller is 07FFFFFF and the unit
    /// 07000000, after the disk (01), each behind its controller.
    #[test]
    fn the_tape_sits_at_its_declared_position() {
        let mut d = decl();
        d.tape.as_mut().unwrap().position = P03_TAPE_POSITION;
        let t = Mfiop::new(&d).unwrap().rst().unwrap();
        let key = |i: usize| u32::from_be_bytes([t[4 + 32 * i], t[5 + 32 * i], t[6 + 32 * i], t[7 + 32 * i]]);
        assert_eq!((1..5).map(key).collect::<Vec<_>>(), vec![DISK_CONTROLLER_KEY, DISK_KEY, 0x07FF_FFFF, 0x0700_0000]);
        assert_eq!(t[4 + 32 * 4 + 0x1C], 0x90, "the tape is the D IPL's load source");
    }

    /// With the console declared the IOP is the card's workstation function (bus unit 2): its RST
    /// is the IOP (2661-001), the controller (00FFFFFF 2661-001) and the console station
    /// (000000FF, the display's type) -- as a 9401-P03 arranges it -- and an open of an unknown
    /// selector reaches the workstation controller.
    #[test]
    fn the_workstation_function_reports_its_controller_and_the_console_station() {
        let d = workstation(Part::new("3477", "0FC"), Vec::new());
        let m = Mfiop::new(&d).unwrap();
        let t = m.rst().unwrap();
        assert_eq!(t[0], 3);
        let e = |i: usize| &t[4 + 32 * i..4 + 32 * (i + 1)];
        assert_eq!(&e(0)[..4], &IOP_KEY.to_be_bytes());
        assert_eq!(&e(0)[8..12], &[0xF2, 0xF6, 0xF6, 0xF1], "'2661'");
        assert_eq!(&e(1)[..4], &WSC_KEY.to_be_bytes());
        assert_eq!(&e(2)[..4], &CONSOLE_KEY.to_be_bytes());
        assert_eq!(&e(2)[8..12], &[0xF3, 0xF4, 0xF7, 0xF7], "'3477'");
        assert_eq!(e(1)[0x1D] >> 5, 2);
        assert!(m.workstation.is_some());
    }

    /// OS/400 V1's console search wants the display's keyboard identification in its VPD
    /// record: a 3196 answers 0x82 (the Enhanced Keyboard); a non-twinax resource has none.
    #[test]
    fn a_twinax_displays_vpd_carries_its_keyboard_id() {
        let m = Mfiop::new(&workstation(Part::new("3196", "0A1"), Vec::new())).unwrap();
        let console = m.topology.unit_with_key(CONSOLE_KEY).expect("the console station");
        assert_eq!(station_keyboard_id(console), Some(0x82));
        let iop = m.topology.unit_with_key(IOP_KEY).expect("the IOP");
        assert_eq!(station_keyboard_id(iop), None);
    }

    /// V1's disk controller and unit name their microcode loads at RST entry +0x10.
    #[test]
    fn the_disk_controller_and_unit_name_their_microcode_loads() {
        let mut m = Mfiop::new(&decl()).unwrap();
        m.declare_v1_disks(); // a 6602-030: V1 does not know it, so a 9335-B01 and its loads
        let t = m.rst().unwrap();
        let e = |i: usize| t[4 + 32 * i..4 + 32 * (i + 1)].to_vec();
        assert_eq!(&e(3)[..4], &DISK_CONTROLLER_KEY.to_be_bytes());
        assert_eq!(&e(3)[0x10..0x14], &[0x82, 0x70, 0x02, 0x81]);
        assert_eq!(&e(4)[0x10..0x14], &[0x82, 0x70, 0x02, 0x01]);
        assert_eq!(&e(2)[0x10..0x14], &[0, 0, 0, 0], "the tape names none");
    }

    /// V1's tape names its loads too (OS/400 V1 builds no resource record, so no TAP01
    /// resource, for an entry without one): the controller entry and the unit, the disks' kept.
    #[test]
    fn the_tape_controller_and_unit_name_their_microcode_loads() {
        let mut m = Mfiop::new(&decl()).unwrap();
        m.declare_v1_disks(); // a 6602-030: V1 does not know it, so a 9335-B01 and its loads
        m.name_tape_microcode(0x8270_0381, 0x8270_0301);
        let t = m.rst().unwrap();
        let e = |i: usize| t[4 + 32 * i..4 + 32 * (i + 1)].to_vec();
        assert_eq!(&e(1)[..4], &[0x00, 0xFF, 0xFF, 0xFF], "the tape's controller entry");
        assert_eq!(&e(1)[0x10..0x14], &[0x82, 0x70, 0x03, 0x81]);
        assert_eq!(&e(2)[0x10..0x14], &[0x82, 0x70, 0x03, 0x01]);
        assert_eq!(&e(3)[0x10..0x14], &[0x82, 0x70, 0x02, 0x81], "the disk's controller kept");
    }

    /// V1's disks answer as a part V1R1 knows: a type it does not know (6602-030) as a
    /// 9335-B01, the unit and its controller entry both.
    #[test]
    fn a_disk_v1_does_not_know_answers_as_a_9335() {
        let mut m = Mfiop::new(&decl()).unwrap();
        m.declare_v1_disks();
        let t = m.rst().unwrap();
        let e = |i: usize| t[4 + 32 * i..4 + 32 * (i + 1)].to_vec();
        assert_eq!(&e(3)[8..12], &[0xF9, 0xF3, 0xF3, 0xF5], "the disk's controller: '9335'");
        assert_eq!(&e(4)[8..12], &[0xF9, 0xF3, 0xF3, 0xF5], "the disk: '9335'");
        assert_eq!(&e(2)[8..12], &[0xF6, 0xF3, 0xF3, 0xF5], "the tape is untouched");
    }

    /// The B10's dual-drive assembly occupies positions 1 and 5. The normal
    /// CISC RST must not renumber them or replace their type or packed serial.
    #[test]
    fn mixed_b10_disk_positions_keep_their_resource_identities() {
        let mut d = decl();
        d.iop = Part::new("2507", "001");
        d.load_source = LoadSource::Disk;
        d.disks = [
            (1, "6105", "020", 625_356),
            (2, "6100", "015", 616_392),
            (3, "6100", "015", 616_392),
            (5, "6105", "020", 625_356),
        ]
        .into_iter()
        .map(|(position, ccin, model, sectors)| DiskUnit {
            part: Part::new(ccin, model),
            serial: format!("000000{position}"),
            image: None,
            sectors,
            position,
            load_source: position == 1,
        })
        .collect();
        let m = Mfiop::new(&d).unwrap();
        let t = m.rst().unwrap();
        let entry = |key: u32| t[4..].chunks_exact(RST_ENTRY).find(|e| e[..4] == key.to_be_bytes());
        assert!(entry(0x0400_0000).is_none());
        assert!(entry(0x04FF_FFFF).is_none());
        for disk in &d.disks {
            let key = u32::from(disk.position) << 24;
            let unit = entry(key).unwrap();
            let controller = entry(key | 0x00FF_FFFF).unwrap();
            let (ty, model) = if matches!(disk.position, 1 | 5) {
                ([0xF6, 0xF1, 0xF0, 0xF5], [0xF0, 0xF2, 0xF0])
            } else {
                ([0xF6, 0xF1, 0xF0, 0xF0], [0xF0, 0xF1, 0xF5])
            };
            for e in [unit, controller] {
                assert_eq!(&e[8..12], &ty);
                assert_eq!(&e[0x0D..0x10], &model);
                assert_eq!(&e[0x18..0x1C], &[0, 0, 0, disk.position]);
            }
            assert_eq!(unit[0x1C] & 0x10 != 0, disk.load_source);
            assert_eq!(controller[0x1C] & 0x10, 0);
        }
    }

    /// Several disk units on V1: each answers as its own type where V1 knows it, a 6100-015 and
    /// a 9335-B01, with its class's loads; an unknown one (6103-030) as a 9335-B01.
    #[test]
    fn each_v1_disk_answers_as_its_own_type_with_its_class_loads() {
        let mut d = decl();
        let unit = |n: u8, c: &str, m: &str| DiskUnit { part: Part::new(c, m), serial: format!("000000{n}"), image: None, sectors: 0x9_67C8, position: n, load_source: n == 1 };
        d.disks = vec![unit(1, "6100", "015"), unit(2, "9335", "B01"), unit(3, "6103", "030")];
        let mut m = Mfiop::new(&d).unwrap();
        m.declare_v1_disks();
        let t = m.rst().unwrap();
        let entry = |key: u32| (0..t[0] as usize).map(|i| t[4 + 32 * i..4 + 32 * (i + 1)].to_vec()).find(|e| e[..4] == key.to_be_bytes()).expect("the entry");
        for (n, ty, loads) in [(1u32, b"6100", [0x81u8, 0x01]), (2, b"9335", [0x81, 0x01]), (3, b"9335", [0x81, 0x01])] {
            let (ctl, u) = (entry(n << 24 | 0x00FF_FFFF), entry(n << 24));
            let ebcdic: Vec<u8> = ty.iter().map(|c| c - b'0' + 0xF0).collect();
            assert_eq!((&u[8..12], &ctl[8..12]), (&ebcdic[..], &ebcdic[..]), "unit {n}'s type");
            let class = if &ty[..] == b"6100" { 0x03 } else { 0x02 };
            assert_eq!((&ctl[0x10..0x14], &u[0x10..0x14]), (&[0x82, 0x70, class, loads[0]][..], &[0x82, 0x70, class, loads[1]][..]), "unit {n}'s loads");
        }
    }

    /// OS/400 V1's station VPD record: the key the Read VPD named in its first four bytes
    /// (V1's configuration manager compares them with the resource record's key), the
    /// keyboard identification at +0x20, the rest of the record as it was.
    #[test]
    fn v1s_station_vpd_record_starts_with_the_key_and_names_the_keyboard() {
        let mut r = [0xEEu8; 0x40];
        station_vpd_record(&mut r, CONSOLE_KEY, 0x82);
        assert_eq!(&r[..4], &CONSOLE_KEY.to_be_bytes());
        assert_eq!(r[STATION_VPD_KEYBOARD_ID], 0x82);
        assert!(r[4..STATION_VPD_KEYBOARD_ID].iter().chain(&r[STATION_VPD_KEYBOARD_ID + 1..]).all(|b| *b == 0xEE));
    }

    /// V1's install wants one of five tape types: the drive answers as the part named, its
    /// controller entry with it, the disks untouched.
    #[test]
    fn the_tape_can_answer_as_another_part() {
        let mut m = Mfiop::new(&decl()).unwrap();
        m.answer_tape_as(&Part::new("6346", "001"));
        let t = m.rst().unwrap();
        let e = |i: usize| t[4 + 32 * i..4 + 32 * (i + 1)].to_vec();
        assert_eq!(&e(2)[8..12], &[0xF6, 0xF3, 0xF4, 0xF6], "the tape: '6346'");
        assert_ne!(&e(4)[8..12], &[0xF6, 0xF3, 0xF4, 0xF6], "the disk is untouched");
    }

    /// A printer declared beside the console is a third station of the function: key 000100FF
    /// at switch setting 1, its own type, and a printer LU on the controller.
    #[test]
    fn a_printer_beside_the_console_is_a_station_of_the_function() {
        let d = workstation(Part::new("3477", "0FC"), vec![Printer { port: 0, switch: 1, part: Part::new("3812", "001") }]);
        let t = Mfiop::new(&d).unwrap().rst().unwrap();
        assert_eq!(t[0], 4);
        let e = |i: usize| &t[4 + 32 * i..4 + 32 * (i + 1)];
        assert_eq!(&e(3)[..4], &[0, 1, 0, 0xFF]);
        assert_eq!(&e(3)[8..12], &[0xF3, 0xF8, 0xF1, 0xF2], "'3812'");
    }

    /// A printer station is named by its port and switch setting, on every release: the printer
    /// at 1.0 is 010000FF, activated on LU 7.
    #[test]
    fn a_printer_station_is_named_by_its_port_and_switch_setting() {
        let d = workstation(Part::new("3196", "0A1"), vec![Printer { port: 1, switch: 0, part: Part::new("3812", "001") }]);
        let m = Mfiop::new(&d).unwrap();
        let t = m.rst().unwrap();
        assert_eq!(&t[4 + 32 * 3..][..4], &[1, 0, 0, 0xFF]);
        assert_eq!(&t[4 + 32 * 3..][8..12], &[0xF3, 0xF8, 0xF1, 0xF2], "'3812'");
        assert_eq!(m.printers, vec![0x0100_00FF]);
        assert_eq!((station_key(0, 0), station_lu(1, 0), station_lu(2, 3)), (CONSOLE_KEY, 7, 17));
    }

    /// Each printer is attached on its address's LU whatever its place in the declaration: the
    /// controller answered V2R3's ACTLU of the printer at 3.0 (LU 21) "no device" when the
    /// printers were attached on 1, 2, ....
    #[test]
    fn printers_are_attached_on_their_addresses_lus_not_their_places() {
        let at = |port, switch| Printer { port, switch, part: Part::new("3812", "001") };
        let m = Mfiop::new(&workstation(Part::new("3477", "0FC"), vec![at(3, 0), at(1, 0), at(2, 3)])).unwrap();
        let ws = m.workstation.as_ref().unwrap();
        let mut lus: Vec<u8> = ws.stations().iter().filter(|s| s.printer).map(|s| s.lu).collect();
        lus.sort_unstable();
        assert_eq!(lus, [7, 17, 21]);
        assert_eq!(m.printers, [0x0300_00FF, 0x0100_00FF, 0x0203_00FF]);
    }

    /// The RST: the IOP (FFFFFFFF, flags 80), the tape's controller (00FFFFFF) and the tape
    /// (00000000 6335 001 0000000, flags 90), the disk's controller (01FFFFFF) and the disk
    /// (01000000 6100 001 0000001, 88).  The serials are packed (`packed_serial`: an EBCDIC
    /// 0000001 would show in DST as 00-000F1); the controllers sit in front of the devices.
    #[test]
    fn the_rst_lists_the_iop_its_controllers_and_devices() {
        let m = Mfiop::new(&decl()).unwrap();
        let t = m.rst().unwrap();
        assert_eq!(&t[..4], &[5, 0, 0, 0], "count little-endian, as RISC's");
        let e = |i: usize| &t[4 + 32 * i..4 + 32 * (i + 1)];
        assert_eq!(&e(0)[..8], &[0xFF; 8]);
        assert_eq!((e(0)[0x1C], e(2)[0x1C], e(4)[0x1C]), (0x80, 0x90, 0x88));
        assert_eq!(&e(2)[8..12], &[0xF6, 0xF3, 0xF3, 0xF5], "'6335'");
        assert_eq!(&e(4)[0..4], &[1, 0, 0, 0]);
        assert_eq!(&e(4)[0x15..0x1C], &[0, 0, 0, 0, 0, 0, 1], "0000001, packed");
        assert_eq!(&e(1)[..4], &TAPE_CONTROLLER_KEY.to_be_bytes());
        assert_eq!(&e(3)[..4], &DISK_CONTROLLER_KEY.to_be_bytes());
    }

    /// The rule VLIC applies (inferred from the licensed internal code's use): an IOP's children
    /// are the entries whose key byte 0 is not FF and byte 1 is FF; a device is found under the
    /// child whose byte 0 is its own.  So every device entry has a controller entry before it
    /// with its key byte 0, byte 1 FF, and (as a 9401-P03 arranges a disk controller) the
    /// device's own type and model.
    #[test]
    fn every_storage_device_has_its_controller_in_front_of_it() {
        let m = Mfiop::new(&decl()).unwrap();
        let t = m.rst().unwrap();
        let n = t[0] as usize;
        let e = |i: usize| t[4 + 32 * i..4 + 32 * (i + 1)].to_vec();
        let is_ctl = |x: &[u8]| x[0] != 0xFF && x[1] == 0xFF;
        let mut devices = 0;
        for i in 1..n {
            let d = e(i);
            if is_ctl(&d) {
                continue;
            }
            devices += 1;
            let c = (1..i).map(e).rfind(|c| is_ctl(c) && c[0] == d[0]);
            let c = c.unwrap_or_else(|| panic!("entry {i} (key {:02x?}) has no controller in front of it", &d[..4]));
            assert_eq!(&c[8..0x14], &d[8..0x14], "the controller names the device's type and model");
        }
        assert_eq!(devices, 2);
    }

    #[test]
    fn direct_selects_find_the_mfiop_at_card_1_and_nothing_elsewhere() {
        let mut m = Mfiop::new(&decl()).unwrap();
        assert_eq!(m.direct_select(0xB1, 0x4000, 1), (None, vec![(0x38, vec![1, 0x40])]));
        assert_eq!(m.direct_select(0xB1, 0x0001, 2).0, Some(EMPTY_SLOT_STATUS));
        assert_eq!(m.direct_select(0xFF, 0x4000, 3), (None, vec![]));
    }

    /// A workstation function declared of another type (the D02's 2638-001) names that type in
    /// its BUIP answer (+8..+11, EBCDIC) and on its IOP and controller entries: V2R1's
    /// configuration manager classes the IOP by it, and with a type its table lacks (2661) it
    /// never asks the IOP for its resource table, so the console behind it is never found.
    #[test]
    fn a_workstation_function_names_its_declared_type_in_the_buip_and_the_rst() {
        let mut d = workstation(Part::new("3477", "0FC"), Vec::new());
        d.iop = Part::new("2638", "001");
        let mut m = Mfiop::new(&d).unwrap();
        let t = m.rst().unwrap();
        let e = |i: usize| &t[4 + 32 * i..4 + 32 * (i + 1)];
        assert_eq!(&e(0)[8..12], &[0xF2, 0xF6, 0xF3, 0xF8], "the IOP: '2638'");
        assert_eq!(&e(1)[..4], &WSC_KEY.to_be_bytes());
        assert_eq!(&e(1)[8..12], &[0xF2, 0xF6, 0xF3, 0xF8], "its controller: '2638'");
        let mut q = [0u8; 12];
        q[3] = solstice_bus::wire::BUIP;
        q[4..8].copy_from_slice(&[0x05, 0x00, 0xF4, 0x02]);
        let (_, f, a) = m.message(TRANSPORT_CLASS, &q, 1).unwrap();
        assert_eq!((f, a[6], &a[8..12]), (0x0E, 0xFC, &[0xF2, 0xF6, 0xF3, 0xF8][..]), "remote storage added, the type '2638'");
    }

    #[test]
    fn ipl_messages_and_the_buip_are_answered() {
        let mut m = Mfiop::new(&decl()).unwrap();
        let mut d = [0u8; 12];
        d[3] = 0x01;
        let (src, f, a) = m.message(0xCF, &d, 1).unwrap();
        assert_eq!((src, f, a[2], a[3]), (0x9E, 0x81, 0, 0x81), "CF 0x01 answered CF 0x81, status 0");
        d[3] = 0x0E;
        assert_eq!(m.message(0xC0, &d, 1), Some((0x80, 0x0E, d)));
        assert_eq!(m.message(0xCE, &d, 1), None);
    }

    const LAN_MAC: [u8; 6] = [0x02, 0x04, 0xac, 0x03, 0x32, 0x32];

    /// The 2617 LAN IOP: a card of its own, no storage, its port.
    /// The frames the port sends go onto the wire; with none they are dropped, and said so.
    #[test]
    fn the_frames_the_system_sends_go_onto_the_wire() {
        let mut m = Mfiop::new(&lan()).unwrap();
        m.acme.as_mut().unwrap().tx.push(vec![0xff; 60]);
        m.drain_acme(0);
        assert!(m.lines.iter().any(|l| l.contains("no wire: a frame of 60 bytes dropped")), "{:?}", m.lines);
        let fake = solstice_devices::ethernet::FakePort::new();
        let sent = fake.sent.clone();
        m.wire = Some(Box::new(fake));
        m.acme.as_mut().unwrap().tx.push(vec![0x11; 64]);
        m.drain_acme(0);
        assert_eq!(sent.borrow().as_slice(), &[vec![0x11; 64]]);
    }

    /// A frame the wire delivers goes up on the system's id of the connection that owns its SAP.
    #[test]
    fn a_frame_from_the_wire_goes_up_by_the_systems_connection_id() {
        use solstice_iop::acme::port::AcmeSap;
        let mut m = Mfiop::new(&lan()).unwrap();
        assert!(!m.poll_wire(1), "no wire, nothing to look at");
        assert!(!m.wire_wanted());
        let fake = solstice_devices::ethernet::FakePort::new();
        // the IOP's connection 5 is the system's 0x10b
        m.locals.insert(0x10b, 5);
        m.acme.as_mut().unwrap().saps = vec![AcmeSap { sap: 0, kind: 1, flags: 0x0300, correlator: 5, conn: 5, registered: 0x20, reg_conn: 5 }];
        fake.deliver([&LAN_MAC[..], &[0x02, 0, 0, 0, 0, 1][..], &[0x08, 0x06][..], &[0x22; 46][..]].concat());
        m.wire = Some(Box::new(fake));
        assert!(m.poll_wire(2), "a registered SAP: the wire is looked at again");
        let up = m.take_up();
        assert_eq!(up.len(), 1);
        assert_eq!((up[0].conn, up[0].kind, &up[0].block[2..4], up[0].data.len()), (0x10b, UpKind::UnitData, &[0x4d, 0x11][..], 48));
    }

    /// The line's group addresses (V3R2's `GRPADR`, in the MAC's configuration): unit data to a
    /// group the line joined goes up, to another group it is ignored.
    #[test]
    fn a_frame_to_a_group_goes_up_only_when_the_line_joined_it() {
        use solstice_iop::acme::port::AcmeSap;
        let mut m = Mfiop::new(&lan()).unwrap();
        let fake = solstice_devices::ethernet::FakePort::new();
        m.locals.insert(0x10b, 5);
        m.wire = Some(Box::new(fake.clone()));
        let p = m.acme.as_mut().unwrap();
        p.saps = vec![AcmeSap { sap: 0, kind: 1, flags: 0x0300, correlator: 5, conn: 5, registered: 0x20, reg_conn: 5 }];
        // GRPADR(030000000001), as V3R2 answers the MAC's GetConfig
        let mut cfg = vec![0u8; 0x76];
        cfg[6..0x10].copy_from_slice(&[1, 1, 1, 1, 0x03, 0, 0, 0, 0, 1]);
        p.mac_config = Some(cfg);
        for (k, dst, taken) in [(1, [0x03, 0, 0, 0, 0, 1], 1), (2, [0x03, 0, 0, 0, 0, 2], 0), (3, [0x09, 0, 0x2b, 0, 0, 4], 0)] {
            fake.deliver([&dst[..], &[0x02, 0, 0, 0, 0, 1][..], &[0x80, 0xd5][..], &[0x22; 46][..]].concat());
            m.poll_wire(k);
            assert_eq!(m.take_up().len(), taken, "{dst:02x?}");
        }
        assert_eq!(m.acme.as_ref().unwrap().counts.frames_ignored, 2);
    }

    /// The system lends too few pages for what goes up: the requests wait, and while the
    /// backlog's bound of them waits the wire's frames are left in the host's queue.
    #[test]
    fn requests_waiting_for_pages_hold_the_wire_at_the_backlogs_bound() {
        use solstice_iop::acme::port::AcmeSap;
        let mut m = Mfiop::new(&lan()).unwrap();
        let fake = solstice_devices::ethernet::FakePort::new();
        m.locals.insert(0x10b, 5);
        m.wire = Some(Box::new(fake.clone()));
        m.acme.as_mut().unwrap().saps = vec![AcmeSap { sap: 0, kind: 1, flags: 0x0300, correlator: 5, conn: 5, registered: 0x20, reg_conn: 5 }];
        let max = solstice_iop::lan::WIRE_BACKLOG_MAX.value();
        for _ in 0..3 * max {
            fake.deliver([&LAN_MAC[..], &[0x02, 0, 0, 0, 0, 1][..], &[0x86, 0xdd][..], &[0x60; 46][..]].concat());
        }
        m.poll_wire(1);
        // the bridge takes them up and, with no page lent, holds them waiting
        m.waiting_up = m.take_up();
        assert_eq!(m.waiting_up.len(), max);
        assert_eq!(fake.inbound.borrow().len(), 2 * max, "the rest wait on the wire");
        m.poll_wire(2);
        assert!(m.take_up().is_empty());
        assert_eq!(fake.inbound.borrow().len(), 2 * max, "nothing more is taken while they wait");
        m.waiting_up.clear();
        m.poll_wire(3);
        assert_eq!(m.take_up().len(), max);
    }

    /// The vary-on's SAPs open and none registered for unit data (no TCP/IP started): the wire
    /// is looked at all the same, and a remote calling in on SAP 04 is asked about.
    #[test]
    fn a_line_varied_on_without_tcp_ip_is_looked_at_and_a_remote_calling_in_is_seen() {
        use solstice_iop::acme::port::AcmeSap;
        let mut m = Mfiop::new(&lan()).unwrap();
        let fake = solstice_devices::ethernet::FakePort::new();
        m.locals.insert(0x10b, 5);
        m.wire = Some(Box::new(fake.clone()));
        assert!(!m.poll_wire(1), "no SAP open: the wire is not looked at");
        m.acme.as_mut().unwrap().saps = vec![AcmeSap { sap: 0x04, kind: 3, flags: 0x0140, correlator: 1, conn: 5, registered: 0, reg_conn: 0 }];
        assert!(m.wire_wanted());
        let peer = [0x02, 0x04, 0xac, 0x05, 0x43, 0x21];
        fake.deliver([&LAN_MAC[..], &peer[..], &[0x00, 0x03, 0x04, 0x04, 0xbf][..], &[0u8; 43][..]].concat());
        assert!(m.poll_wire(2));
        let up = m.take_up();
        assert_eq!(up.len(), 1, "the remote's XID asks the system");
        assert_eq!((up[0].conn, &up[0].block[2..4]), (0x10b, &[0x4c, 0x20][..]));
    }

    /// V3R2's STRTCP ARP timers (`0x0102` 0x14, five minutes; `0x0103` 1): an entry learned from
    /// the wire ages on the port's looks, used it is kept, idle past its timeout it is deleted
    /// and nothing is asked; without `0x0103` it is asked for again, each way, on the wire.
    #[test]
    fn an_arp_entry_learned_ages_on_the_ports_looks() {
        use solstice_iop::acme::port::AcmeSap;
        use solstice_iop::lan::IpFraming;
        let (us, gw, host) = ([10, 99, 3, 2], [10, 99, 3, 1], [0x02, 0, 0, 0, 0, 1]);
        let idle = 0x14 * 150 * solstice_iop::acme::ip::ARP_TICK_STEPS.value();
        for delete in [1u8, 0] {
            let mut m = Mfiop::new(&lan()).unwrap();
            let fake = solstice_devices::ethernet::FakePort::new();
            m.wire = Some(Box::new(fake.clone()));
            let p = m.acme.as_mut().unwrap();
            p.saps = [0x00, 0xaa].iter().map(|&sap| AcmeSap { sap, kind: 1, flags: 0x0300, correlator: 5, conn: 5, registered: 0x20, reg_conn: 5 }).collect();
            let d = [&[0, 2, 1, 2, 0, 0x14][..], &[0, 2, 1, 3, 0, delete][..], &[0, 2, 3, 1, 0, 1][..], &[0, 8, 3, 9, 10, 99, 3, 2, 255, 255, 255, 0][..]].concat();
            let set = Command { code: 0x0700, block: &[0, 8, 7, 0, 0, d.len() as u8, 0, 4], data_out: &d, conn: 5, selector: ServiceSelector::IOP_CONTROL, activation: 0, request_id: 1, step: 1 };
            assert!(matches!(p.ip_command(&set), Some(Outcome::CompleteWith { status: 0, .. })));
            fake.deliver(solstice_iop::acme::ip::arp_frame(IpFraming::EthernetII, 2, host, gw, LAN_MAC, us, LAN_MAC));
            assert!(m.poll_wire(10));
            let who_has = || fake.sent.borrow().iter().filter(|f| IpFraming::parse(f).is_some_and(|(_, k, a)| k == 0x0806 && a[6..8] == [0, 1] && a[24..28] == gw)).count();
            assert_eq!(m.acme.as_ref().unwrap().ip.arp.get(&gw).map(|e| (e.mac, e.learned)), Some((host, 10)));
            m.poll_wire(10 + idle - 1);
            assert!(m.acme.as_ref().unwrap().ip.arp.contains_key(&gw));
            m.poll_wire(10 + idle);
            let e = m.acme.as_ref().unwrap().ip.arp.get(&gw).copied();
            if delete == 1 {
                assert_eq!((e, who_has()), (None, 0), "deleted, nothing asked");
            } else {
                assert_eq!((e.and_then(|e| e.refresh).map(|r| r.0), who_has()), (Some(1), 2), "asked for again, kept meanwhile");
            }
        }
    }

    /// A `0x0710` the port holds keeps the port looked at, wire or none, so its requests' timer
    /// runs and gives it up; the LAN connection's close drops what the port completes of the
    /// commands it held, with them.
    #[test]
    fn a_held_arp_cache_command_is_looked_after_wire_or_none_and_ends_with_its_connection() {
        let mut m = Mfiop::new(&lan()).unwrap();
        let p = m.acme.as_mut().unwrap();
        let d = [&[0, 2, 3, 1, 0, 1][..], &[0, 8, 3, 9, 10, 99, 3, 2, 255, 255, 255, 0][..]].concat();
        let set = Command { code: 0x0700, block: &[0, 8, 7, 0, 0, d.len() as u8, 0, 2], data_out: &d, conn: 5, selector: ServiceSelector::IOP_CONTROL, activation: 0, request_id: 1, step: 1 };
        assert!(matches!(p.ip_command(&set), Some(Outcome::CompleteWith { status: 0, .. })));
        let arp = [0x00, 0x10, 0x07, 0x10, 0x01, 0x00, 0x00, 0x00, 10, 99, 3, 1, 10, 99, 3, 2];
        let Some(Outcome::Pending { ticket }) = p.ip_command(&Command { code: 0x0710, block: &arp, data_out: &[], ..set }) else { panic!() };
        assert!(m.wire_wanted(), "no wire, no SAP: looked at for the held command");
        let tick = solstice_iop::acme::ip::ARP_TICK_STEPS.value();
        let (interval, tries) = (solstice_iop::acme::ip::ARP_INTERVAL_DEFAULT as u64 * tick, solstice_iop::acme::ip::ARP_RETRIES_DEFAULT as u64 + 1);
        for k in 1..=tries {
            m.poll_wire(1 + k * interval);
        }
        let c = m.acme.as_mut().unwrap().completions();
        assert_eq!((c.len(), c[0].ticket, c[0].status), (1, ticket, solstice_iop::lan::ARP_CACHE_UNRESOLVED.value()));
        assert!(!m.wire_wanted());
        // held again, the LAN connection closes: nothing of it is left to complete
        let p = m.acme.as_mut().unwrap();
        p.ip_command(&set);
        assert!(matches!(p.ip_command(&Command { code: 0x0710, block: &arp, data_out: &[], ..set }), Some(Outcome::Pending { .. })));
        m.routes.insert(5, Route::Lan);
        let mut close = vec![0u8; 8];
        close[4..8].copy_from_slice(&5u32.to_be_bytes());
        m.close(solstice_bus::ipcf::CLOSE_COMPLETE, &close, 0);
        assert!(m.held.is_empty());
        assert!(m.acme.as_mut().unwrap().completions().is_empty());
    }

    /// The cable pulled: the port finds the link down at its next look and fails the adapter on
    /// the line varied on; plugged back in, the link is up again and nothing more is said.
    #[test]
    fn a_pulled_cable_fails_the_varied_on_port_once() {
        let mut m = Mfiop::new(&lan()).unwrap();
        m.attach_wire(Box::new(solstice_devices::ethernet::FakePort::new()));
        m.acme.as_mut().unwrap().llc_conn = Some((5, 0x10b));
        m.locals.insert(0x10b, 5);
        let plug = m.plug.clone().unwrap();
        m.watch_link(1);
        assert!(m.take_up().is_empty(), "the link is up");
        assert!(plug.pull("pulled"));
        m.watch_link(2);
        m.watch_link(3);
        let up = m.take_up();
        assert_eq!(up.len(), 1, "once");
        assert_eq!((up[0].conn, up[0].kind, &up[0].block[0x0c..0x10]), (0x10b, UpKind::PortStatus, &solstice_iop::acme::port::LINK_FAILED.value().to_be_bytes()[..]));
        assert!(m.lines.iter().any(|l| l == "LAN| ! step 2 the link is down: pulled"), "{:?}", m.lines);
        assert!(plug.plug_in());
        m.watch_link(4);
        assert!(m.take_up().is_empty());
        assert!(m.lines.iter().any(|l| l == "LAN| step 4 the link is up again"), "{:?}", m.lines);
    }

    /// A link down at the attach (the TAP interface, or its bridge port, not up yet) is no loss:
    /// the port waits for it and the line is not failed; once the link has been up, its loss
    /// fails the adapter as before.
    #[test]
    fn a_link_not_up_at_the_attach_is_waited_for_and_only_a_loss_after_fails_the_port() {
        let mut m = Mfiop::new(&lan()).unwrap();
        let fake = solstice_devices::ethernet::FakePort::new();
        fake.link(Some("its bridge port is disabled (the bridge is down)"));
        m.attach_wire(Box::new(fake.clone()));
        m.acme.as_mut().unwrap().llc_conn = Some((5, 0x10b));
        m.locals.insert(0x10b, 5);
        m.watch_link(1);
        m.watch_link(2);
        assert!(m.take_up().is_empty(), "no link yet: nothing to lose");
        assert!(!m.acme.as_ref().unwrap().link_down);
        assert_eq!(m.lines.iter().filter(|l| l.contains("the link is not up yet")).count(), 1, "{:?}", m.lines);
        fake.link(None);
        m.watch_link(3);
        assert!(m.take_up().is_empty());
        assert!(m.lines.iter().any(|l| l == "LAN| step 3 the link is up"), "{:?}", m.lines);
        fake.link(Some("the cable is out"));
        m.watch_link(4);
        let up = m.take_up();
        assert_eq!(up.len(), 1, "the link it had is lost");
        assert_eq!(&up[0].block[0x0c..0x10], &solstice_iop::acme::port::LINK_FAILED.value().to_be_bytes()[..]);
        // attached again (a resume), the watch waits for the link once more
        m.attach_wire(Box::new(fake.clone()));
        m.watch_link(5);
        assert!(m.take_up().is_empty());
    }

    /// A wire attached after a resume is a new reader: the end an earlier run's reader met, which
    /// the snapshot keeps, is not reported for it, and the next end is this reader's own.
    #[test]
    fn a_wire_attached_after_a_resume_does_not_carry_the_old_readers_end() {
        let mut m = Mfiop::new(&lan()).unwrap();
        m.wire_ended = Some("the TAP interface went away".into());
        m.attach_wire(Box::new(solstice_devices::ethernet::FakePort::new()));
        assert_eq!(m.wire_ended, None);
        let (counts, wire) = m.lan_report().unwrap();
        assert!(counts.contains(&("wire_ended", 0)), "{counts:?}");
        assert!(!wire.contains("its reader ended"), "{wire}");
    }

    /// A snapshot keeps the 2617's port whole, as the RISC port's: an IOP restored from a port
    /// varied on, with a SAP registered for unit data, an ARP entry and a request the system has
    /// not completed, holds what the saved one held and takes the next frame as it would.
    #[test]
    fn a_snapshot_keeps_a_port_varied_on_and_the_requests_it_sent_up() {
        use solstice_iop::acme::port::AcmeSap;
        let mut m = Mfiop::new(&lan()).unwrap();
        m.open(&open_block(0x106, ServiceSelector::IOP_CONTROL, 0xffff_ffff), 1, 100).unwrap();
        m.locals.insert(0x10b, 5);
        let p = m.acme.as_mut().unwrap();
        p.activation = Some((0x0001_0001, vec![0xc5; 20]));
        p.llc_conn = Some((5, 0x10b));
        p.saps = vec![AcmeSap { sap: 0, kind: 1, flags: 0x0300, correlator: 5, conn: 5, registered: 0x20, reg_conn: 5 }];
        p.ip.assist = true;
        p.ip.arp.insert([10, 99, 3, 1], solstice_iop::lan::ArpEntry::new([0x02, 0, 0, 0, 0, 1], solstice_iop::lan::IpFraming::EthernetII, 0));
        p.mib.interface.sent(64, &[0xff; 6]);
        m.awaiting.insert(9, Awaiting { kind: UpKind::UnitData, reply_at: 0x1000, data_in_at: 0x2000, data_in: 0x40, pages: vec![0x3000, 0x4000], block: Vec::new() });
        m.lines.clear();
        let mut w = Writer::new();
        m.save_state(&mut w).unwrap();
        let bytes = w.into_bytes();
        let mut back = Mfiop::new(&lan()).unwrap();
        let mut r = Reader::new(&bytes, "test");
        back.load_state(&mut r).unwrap();
        r.finish().unwrap();
        assert_eq!(format!("{:?}", back.acme), format!("{:?}", m.acme));
        // the communications trace's record is the CISC system's, its clock the processor's,
        // before and after the load
        for x in [&m, &back] {
            let t = &x.acme.as_ref().unwrap().trace;
            assert_eq!((t.form(), t.rate()), (RecordForm::Cisc, 1_000_000));
        }
        assert_eq!((&back.awaiting, back.control_local, &back.locals), (&m.awaiting, m.control_local, &m.locals));
        let frame = [&LAN_MAC[..], &[0x02, 0, 0, 0, 0, 1][..], &[0x08, 0x06][..], &[0x22; 46][..]].concat();
        let up = |x: &mut Mfiop| {
            let fake = solstice_devices::ethernet::FakePort::new();
            fake.deliver(frame.clone());
            x.wire = Some(Box::new(fake));
            assert!(x.poll_wire(50));
            x.take_up()
        };
        let (a, b) = (up(&mut m), up(&mut back));
        assert_eq!(a, b);
        assert_eq!((a.len(), a[0].conn, a[0].kind), (1, 0x10b, UpKind::UnitData));
    }

    fn lan() -> MfiopDeclaration {
        MfiopDeclaration { function: Function::Lan, iop: Part::new(LAN_IOP_PART.0, LAN_IOP_PART.1), tape: None, disks: Vec::new(), lan: Some(LanPort { mac: LAN_MAC, media: 0, steps_per_second: 1_000_000, card: LanCard::C2617, rom: None }), ..decl() }
    }

    /// An IPCF OPEN block: the system's id `local`, the selector, the activation at `+0x0e`.
    fn open_block(local: u32, selector: ServiceSelector, activation: u32) -> Vec<u8> {
        let mut b = vec![0u8; 0x28];
        b[0..2].copy_from_slice(&0x28u16.to_be_bytes());
        b[2..4].copy_from_slice(&solstice_bus::ipcf::OPEN.to_be_bytes());
        b[4..8].copy_from_slice(&local.to_be_bytes());
        b[8..10].copy_from_slice(&selector.service.to_be_bytes());
        b[10..12].copy_from_slice(&selector.qualifier.to_be_bytes());
        b[0x0c..0x0e].copy_from_slice(&4u16.to_be_bytes());
        b[0x0e..0x12].copy_from_slice(&activation.to_be_bytes());
        b
    }

    /// The 2617 is found at card 3 (the bus walk's direct select reads it loaded), names its
    /// LID in GLD, answers the BUIP as a 2617 with remote storage, and reports itself and its
    /// port in its RST, with no adapter entry and a narrow IOP entry (the system builds the
    /// adapter).
    #[test]
    fn the_2617_is_found_at_card_3_and_reports_itself_and_its_port() {
        let mut m = Mfiop::new(&lan()).unwrap();
        assert_eq!(m.direct_select(0xB1, 0x1000, 1), (None, vec![(0x38, IMMEDIATE_STATUS.to_vec())]));
        assert_eq!(m.direct_select(0xB1, 0x4000, 1).0, Some(EMPTY_SLOT_STATUS), "not the MFIOP's card");
        let mut d = [0u8; 12];
        d[3] = 0x02;
        let (_, f, a) = m.message(0xCF, &d, 1).unwrap();
        assert_eq!((f, &a[4..8]), (0x82, &LAN_LID.to_be_bytes()[..]), "GLD names the LAN IOP's LID");
        d[3] = 0x0E;
        let (_, _, a) = m.message(0xC0, &d, 1).unwrap();
        assert_eq!(a[6] & 0x08, 0x08, "remote storage: the system lends it pages for its requests");
        assert_eq!(&a[8..12], &[0xF2, 0xF6, 0xF1, 0xF7], "'2617'");
        let t = m.rst().unwrap();
        assert_eq!(t[0], 2, "the IOP and its port: no adapter entry");
        let e = |i: usize| &t[4 + 32 * i..4 + 32 * (i + 1)];
        assert_eq!(&e(0)[..4], &IOP_KEY.to_be_bytes());
        assert_eq!(e(0)[0x1C] & 0x60, 0, "a narrow IOP entry: the system builds the adapter");
        assert_eq!(&e(1)[..4], &LAN_PORT_KEY.to_be_bytes());
        for i in 0..2 {
            assert_eq!(&e(i)[8..12], &[0xF2, 0xF6, 0xF1, 0xF7], "entry {i}: '2617'");
        }
    }

    /// OS/400 V2's 2625 reports itself, an adapter and its port: V2 builds no adapter itself.
    #[test]
    fn the_2625_reports_itself_its_adapter_and_its_port() {
        let mut d = lan();
        d.iop = Part::new("2625", "001");
        if let Some(p) = d.lan.as_mut() {
            p.card = LanCard::C2625;
        }
        let m = Mfiop::new(&d).unwrap();
        assert_eq!(m.acme.as_ref().unwrap().card, LanCard::C2625);
        let t = m.rst().unwrap();
        assert_eq!(t[0], 3, "the IOP, its adapter and its port");
        let e = |i: usize| &t[4 + 32 * i..4 + 32 * (i + 1)];
        assert_eq!(&e(0)[..4], &IOP_KEY.to_be_bytes());
        assert_eq!(&e(1)[..4], &LAN_2625_ADAPTER_KEY.to_be_bytes());
        assert_eq!(&e(2)[..4], &LAN_PORT_KEY.to_be_bytes());
        for i in 0..3 {
            assert_eq!(&e(i)[8..12], &[0xF2, 0xF6, 0xF2, 0xF5], "entry {i}: '2625'");
        }
    }

    /// A snapshot carries the card its port ran as: a 2625's state resumes as a 2625 and is
    /// refused under a 2617 declaration, and the reverse.
    #[test]
    fn a_snapshot_resumes_only_as_the_card_it_was_saved_as() {
        let as_card = |card: LanCard| {
            let mut d = lan();
            d.iop = Part::new(card.part().0, card.part().1);
            if let Some(p) = d.lan.as_mut() {
                p.card = card;
            }
            d
        };
        for (saved, here) in [(LanCard::C2625, LanCard::C2617), (LanCard::C2617, LanCard::C2625)] {
            let mut m = Mfiop::new(&as_card(saved)).unwrap();
            m.lines.clear();
            let mut w = Writer::new();
            m.save_state(&mut w).unwrap();
            let bytes = w.into_bytes();
            let mut same = Mfiop::new(&as_card(saved)).unwrap();
            same.load_state(&mut Reader::new(&bytes, "test")).unwrap();
            assert_eq!(same.acme.as_ref().unwrap().card, saved);
            let mut other = Mfiop::new(&as_card(here)).unwrap();
            let e = other.load_state(&mut Reader::new(&bytes, "test")).unwrap_err().to_string();
            assert!(e.contains(&format!("a {} in the state and a {} here", saved.name(), here.name())), "{e}");
        }
    }

    /// A contiguous request message is read whole across its page's end; any other message's
    /// first piece ends with its page.
    #[test]
    fn a_contiguous_request_message_is_read_whole_across_its_pages_end() {
        assert_eq!(first_piece_len(0x1C0, None), 0x40, "to the page's end");
        assert_eq!(first_piece_len(0x1C0, Some(0x90)), 0x90, "contiguous: the whole message");
        assert_eq!(first_piece_len(0x1C0, Some(0x30)), 0x40, "a message that ends in its page: the page's end, as before");
        assert_eq!(first_piece_len(0, Some(0x40)), 0x200);
        assert_eq!(first_piece_len(0x1C0, Some(0xFFFF)), 0x1000, "never more than 0x1000 bytes");
    }

    /// OS/400 V1's run-time open of the load source, 0008/0008, reaches the disk, and the tape
    /// when the open's unit address is the tape's, as V2's and V3's 0008/0000 does.
    #[test]
    fn v1s_run_time_disk_selector_opens_the_disk_or_the_tape_by_its_unit() {
        for selector in [SELECTOR_DISK_RUNTIME_V1, SELECTOR_DISK_RUNTIME] {
            let mut m = Mfiop::new(&decl()).unwrap();
            let a = m.open(&open_block(0x201, selector, 0x0100_0000), 1, 100).unwrap();
            assert!(a.what.contains("Disk"), "{}", a.what);
            let tape = m.tape_key.unwrap() & 0xFFFF_0000;
            let a = m.open(&open_block(0x202, selector, tape), 2, 100).unwrap();
            assert!(a.what.contains("Tape"), "{}", a.what);
        }
    }

    /// The opens the vary-on sends: 0005/0005 is the IOP's own connection, anything else the
    /// LLC's -- 0001/0001 is not the MFIOP's disk here.  An open to an activation the port never
    /// gave is refused.
    #[test]
    fn the_2617_routes_its_control_connection_and_the_llc_connection() {
        let mut m = Mfiop::new(&lan()).unwrap();
        let a = m.open(&open_block(0x106, ServiceSelector::IOP_CONTROL, 0xffff_ffff), 1, 100).unwrap();
        assert!(a.what.contains("Control"), "{}", a.what);
        assert_eq!(m.control_local, Some(0x106));
        assert!(m.open(&open_block(0x109, SELECTOR_DISK, 0x0001_0001), 2, 100).is_err(), "no activation given yet");
    }

    /// The vary-on, through the envelope: the Activate answered with its id and the LLC's
    /// GetConfig up on the control connection; its answer brings the MAC's; the open to the
    /// activation brings the controller up and the port's status up on the LLC connection.
    #[test]
    fn a_vary_on_activates_configures_and_connects_the_llc() {
        let mut m = Mfiop::new(&lan()).unwrap();
        m.open(&open_block(0x106, ServiceSelector::IOP_CONTROL, 0xffff_ffff), 1, 100).unwrap();
        let mut b = vec![0u8; 0x2c];
        b[0..4].copy_from_slice(&[0x00, 0x2c, 0x0a, 0xa3]);
        b[6..8].copy_from_slice(&0x14u16.to_be_bytes());
        b[0x18..0x1c].copy_from_slice(&0xa100_0040u32.to_be_bytes());
        let name = [0xc5, 0xe3, 0xc8, 0xd3, 0xd3, 0xc3, 0xc1, 0xc5, 0x00, 0x4d, 0xa6, 0x00, 0, 0, 1, 1, 0, 0, 0, 0];
        let cmd = Command { code: 0x0aa3, block: &b, data_out: &name, conn: 1, selector: ServiceSelector::IOP_CONTROL, activation: 0, request_id: 1, step: 10 };
        let o = m.acme.as_mut().unwrap().activate(&cmd);
        assert!(matches!(o, Outcome::CompleteWith { status: 0x0100_0000, .. }), "{o:?}");
        let up = m.take_up();
        assert_eq!((up.len(), up[0].conn, up[0].kind), (1, 0x106, UpKind::LlcConfig));
        m.awaiting.insert(1, Awaiting { kind: UpKind::LlcConfig, reply_at: 0, data_in_at: 0, data_in: 0x100, pages: Vec::new(), block: Vec::new() });
        let mut llc = vec![0u8; 0x100];
        llc[0x1e..0x20].copy_from_slice(&16u16.to_be_bytes());
        llc[0x20..0x28].copy_from_slice(&[0xc5, 0xe3, 0xc8, 0xd4, 0xc1, 0xc3, 0xc1, 0xc5]);
        let ok = |data: Vec<u8>| CiscCompletion { wire: [0, 0, 0, 0x02, 0, 0, 0, 1, 0, 0, 0, 0], reply: vec![0; 0x40], data_in: data };
        assert_eq!(m.answered(1, &ok(llc.clone()), 20), Some(UpKind::LlcConfig));
        assert_eq!(m.take_up()[0].kind, UpKind::ActivateLower);
        assert_eq!(m.answered(7, &ok(llc), 21), None, "an answer to no request of this IOP's");
        assert!(m.awaiting.is_empty());
        let a = m.open(&open_block(0x109, SELECTOR_DISK, 0x0001_0001), 30, 100).unwrap();
        assert!(a.what.contains("Lan"), "{}", a.what);
        let up = m.take_up();
        assert_eq!((up[0].conn, up[0].kind, &up[0].block[2..4]), (0x109, UpKind::PortStatus, &[0x4d, 0x1a][..]));
        assert_eq!(m.acme.as_ref().unwrap().link.state, solstice_iop::acme::LinkState::Ready);
        assert!(m.lines.iter().any(|l| l.contains("ACME|")), "the controller's trace reaches the IOP's lines");
        // the close: its immediate phase keeps the connection and the port; the complete phase
        // retires both
        let close = |code: u16| {
            let mut b = vec![0u8; 0x0c];
            b[0..4].copy_from_slice(&[0x00, 0x0c, (code >> 8) as u8, code as u8]);
            b[4..8].copy_from_slice(&3u32.to_be_bytes());
            b
        };
        let state = |m: &Mfiop| m.acme.as_ref().unwrap().link.state;
        let a = m.close(solstice_bus::ipcf::CLOSE_IMMEDIATE, &close(0x2100), 100);
        assert_eq!(a.route, Some(Route::Lan));
        assert_eq!(m.routes.get(&3), Some(&Route::Lan));
        assert_eq!(state(&m), solstice_iop::acme::LinkState::Ready);
        let a = m.close(solstice_bus::ipcf::CLOSE_COMPLETE, &close(0x2200), 100);
        assert_eq!(a.route, Some(Route::Lan));
        assert_eq!(m.routes.get(&3), None);
        assert_eq!(state(&m), solstice_iop::acme::LinkState::Detached);
    }

    #[test]
    fn mfiop_new_rejects_storage_position_collisions_and_reserved_positions() {
        // Tape colliding with a disk at position 07.
        let mut collide = decl();
        collide.tape.as_mut().unwrap().position = 0x07;
        collide.disks[0].position = 0x07;
        assert_eq!(Mfiop::new(&collide).err().expect("collision must fail").kind(), std::io::ErrorKind::InvalidInput);

        // Duplicate disk positions.
        let mut dup = decl();
        let d2 = dup.disks[0].clone();
        dup.disks.push(d2);
        assert_eq!(Mfiop::new(&dup).err().expect("duplicate disk must fail").kind(), std::io::ErrorKind::InvalidInput);

        // Reserved disk position 0 and 0xFF.
        for bad in [0x00u8, 0xFF] {
            let mut d = decl();
            d.disks[0].position = bad;
            assert_eq!(Mfiop::new(&d).err().expect("reserved disk position must fail").kind(), std::io::ErrorKind::InvalidInput);
        }

        // Reserved tape position 0xFF.
        let mut bad_tape = decl();
        bad_tape.tape.as_mut().unwrap().position = 0xFF;
        assert_eq!(Mfiop::new(&bad_tape).err().expect("reserved tape position must fail").kind(), std::io::ErrorKind::InvalidInput);
    }
}

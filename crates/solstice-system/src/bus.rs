//! The bus's configuration half: the declared topology attached to the machine.
//!
//! The bus itself -- the IOPs, the storage and workstation controllers, their devices, the TCE
//! window, the op-end and inbound records -- is the bus crates', inside the machine.  This owner
//! holds what the machine declares to it: the bus number and the IOP, the Resource Scan Table
//! the IOP reports, the disk unit, the optical drive and the tape unit, the workstation
//! controller's policies; and it reads the bus's events back ([`BusEvents`], whose reading
//! needs the whole machine and runs in [`crate::system`]).
//!
//! A controller the machine declared that does not attach stops the run ([`AttachRefused`]):
//! the last-resort controller would answer every command with a completed status and no data,
//! which is an IPL of nothing, not a machine.

use std::collections::BTreeMap;
use std::fmt;
use std::path::{Path, PathBuf};

use solstice_devices::{Rendered, StationModel, UnitKind};
use solstice_machine::busbridge::{DeclaredResource as DiskAttachResource, DiskAttach};
use solstice_machine::error::MachineResult;
use solstice_machine_ppcas::machine::{BusSample, Machine};

use solstice_environment::placement::MachineEnvironment;
use solstice_host::net::Wire;

use crate::assets::DiskSet;
use crate::config::{LanMode, LanTrace};
use crate::panel::{Field, Screen};
use crate::topology::{Role, Topology};
use crate::twinax::{Lu, STATION_PORT};

/// The optical unit's report-status bytes, and its block size.
pub const OPTICAL_STATUS: [u8; 4] = [0x01, 0x00, 0x00, 0x00];
pub const OPTICAL_BLOCK_SIZE: u64 = 2048;
/// The bus's number, as the system is given it; the register window and the interrupt source
/// carry the same number, and the load source is declared on it.
///
/// Under the simulator environment the system numbers the one bus it builds itself: 0.  Under
/// the hardware environment the service processor's I/O VPD names it, and the hardware numbers
/// its system buses from 1.  V4R1, which has no hypervisor between it and the hardware, takes a
/// display as a console candidate only when its IOP's direct-select address names system bus 1,
/// board 0 -- on bus 0 the console is never built and no workstation connection is opened; V4R4
/// and V4R5's hypervisor already addresses this bus's
/// window as bus 1 (its time-of-day reads).  V4R3 to V5R1 take the console IOP's address from
/// the configuration rather than a fixed one, so the number is theirs to follow.
pub fn system_bus(environment: MachineEnvironment) -> u8 {
    match environment {
        MachineEnvironment::Simulator => 0,
        MachineEnvironment::Hardware => 1,
    }
}
/// The bus card position of a LAN IOP of its own (a 2617): beside the IOP, which is card 1;
/// the system's slot walk finds it there and gives it a unit number of its own.
pub const LAN_IOP_CARD: u8 = 3;
/// The keys of a LAN IOP's resources, the unit-address format of each and whether its address
/// is 32 bits wide: the IOP, its adapter and its port, as the CISC machine's 2617 reports them,
/// the adapter and the port in the 32-bit form, format 2, the RISC IOP's LAN adapter and port
/// take under an IOP keyed `FFFFFFFF` (`topology::LAN_FORM_32`).
pub const LAN_IOP_KEYS: [(u32, u8, bool); 3] = [(0xFFFF_FFFF, 2, false), (0x00FF_FFFF, 2, true), (0x0000_0000, 2, true)];
/// The IOP's bus unit number.  The system numbers the bus units it builds from 1, and the
/// machine's one IOP is the first.
pub const IOP_UNIT: solstice_bus::BusUnit = match solstice_bus::BusUnit::new(1) {
    Some(unit) => unit,
    None => panic!(),
};
/// The DASD image's sector: an 8-byte header and 512 bytes of data.
pub const SECTOR_SIZE: u64 = 520;
/// The read commands a write may carry: the display then waits for the operator.
pub const READS: [&str; 2] = ["Read MDT Fields", "Read Input Fields"];

/// A disk unit's declaration: `image` is the host file behind it, `model` its "CCIN-model",
/// `sectors` its sector count (the model's own); every model's sector is [`SECTOR_SIZE`] bytes.
/// `address` is the unit's address on the controller, the high halfword of its RST key (0x01NN
/// for unit NN; 0 = none, an open never names it).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiskUnit {
    pub image: String,
    pub model: String,
    pub sectors: u64,
    /// Recreated at power-on.
    pub fresh: bool,
    pub address: u16,
}

impl DiskUnit {
    /// A unit of `model`, with the model's sector count.
    pub fn of(image: &str, model: &str, fresh: bool, address: u16) -> Result<DiskUnit, crate::dasd::DasdError> {
        let sectors = crate::dasd::unit_geometry(model)?.sectors;
        Ok(DiskUnit { image: image.to_string(), model: model.to_string(), sectors, fresh, address })
    }

    pub fn megabytes(&self) -> u64 {
        (self.sectors * SECTOR_SIZE) >> 20
    }
}

impl DiskSet<DiskUnit> {
    /// The trace's lines for the units at power-on, one each: its model, its image and its
    /// size.  Of several, each names its address too, and the load source says so.
    pub fn power_on_lines(&self) -> Vec<String> {
        let several = self.units.len() > 1;
        self.units
            .iter()
            .enumerate()
            .map(|(n, d)| {
                let at = if several {
                    format!(" at {:#06x}{}", d.address, if n == self.load_source { " (the load source)" } else { "" })
                } else {
                    String::new()
                };
                format!(
                    "-- BUS: disk unit {}{at}, image {}, {:#x} sectors x {SECTOR_SIZE} B = {} MiB{}",
                    d.model,
                    d.image,
                    d.sectors,
                    d.megabytes(),
                    if d.fresh { "; recreated at power-on" } else { "" }
                )
            })
            .collect()
    }
}

/// The optical unit: what it reports, and what is in it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OpticalDrive {
    pub declared: bool,
    pub status: [u8; 4],
    pub blocks: u64,
    pub block_size: u64,
    pub medium: Option<String>,
}

/// The tape unit: whether it is declared, and the cartridge in it (a .tap image path).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TapeDrive {
    pub declared: bool,
    pub medium: Option<String>,
}

/// What the workstation controller sends after the +RSP to a retract; shown as the word the
/// controller takes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RetractAnswer {
    /// An RH-only request with CD and no RU: the direction handed back with nothing to send.
    #[default]
    Null,
    /// Nothing: the direction is never handed back.
    None,
    /// The no-input record, as a data request with CD.
    Record,
}

impl fmt::Display for RetractAnswer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            RetractAnswer::Null => "null",
            RetractAnswer::None => "none",
            RetractAnswer::Record => "record",
        })
    }
}

/// The workstation controller's declared behaviour.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ControllerPolicy {
    pub vpd_fill: bool,
    pub retract_answer: RetractAnswer,
    pub rh_only_arms: bool,
    pub keyboard_lock: bool,
    pub resalt_flags: Option<u8>,
    pub resalt_inline_entry: bool,
}

impl Default for ControllerPolicy {
    fn default() -> Self {
        ControllerPolicy {
            vpd_fill: true,
            retract_answer: RetractAnswer::Null,
            rh_only_arms: true,
            keyboard_lock: false,
            resalt_flags: None,
            resalt_inline_entry: false,
        }
    }
}

/// A controller the machine declared did not attach; the run must not go on without it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AttachRefused {
    pub what: String,
    pub cause: String,
}

impl fmt::Display for AttachRefused {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "the {} did NOT attach: {}", self.what, self.cause)
    }
}

impl std::error::Error for AttachRefused {}

/// One per machine: the declared topology and the units the machine attaches from it.
pub struct Bus {
    pub topology: Topology,
    pub number: u8,
    /// The disk units in declaration order, and the load source among them.
    pub disks: DiskSet<DiskUnit>,
    /// The machine's `assets::DiskImage` per unit, once placed.
    pub disk_images: DiskSet<crate::assets::DiskImage>,
    pub optical: OpticalDrive,
    pub tape: TapeDrive,
    pub policy: ControllerPolicy,
    /// The display station the workstation controller attached for the console.
    pub station: Option<&'static StationModel>,
    /// Every display on the controller's station by LU number, the console (0) among them.
    pub stations: BTreeMap<Lu, &'static StationModel>,
    /// Armed: the bus answers the guest.
    pub live: bool,
    /// The LAN port's wire, when the port has one.
    pub tap: Option<crate::ethernet::Tap>,
    /// The operator's hold on the cable between the port and its wire, when it has one.
    pub plug: Option<solstice_host::net::Plug>,
    /// The LAN port's chassis fact, when a port is declared.
    pub lan: Option<LanFact>,
    /// The port's frames, sampled every service tick.
    pub lan_io: Option<LanFrames>,
    /// The chassis's `[lan]` table, for the port's attach.
    pub ethernet: Option<EthernetConfig>,
    /// The system unique ID the service processor's store holds, for the adapter's address.
    pub unique_id: Option<[u8; 6]>,
    /// The declared clock rate, which the port's times scale to.
    pub clock_rate: Option<u64>,
    /// The front panel's one sample of the bus (main thread).
    pub io: Option<BusSample>,
}

impl Bus {
    pub fn new(topology: Topology) -> Bus {
        Bus {
            optical: OpticalDrive {
                declared: topology.optical().is_some(),
                status: OPTICAL_STATUS,
                blocks: 0,
                block_size: OPTICAL_BLOCK_SIZE,
                medium: None,
            },
            tape: TapeDrive { declared: topology.tape().is_some(), medium: None },
            topology,
            number: system_bus(MachineEnvironment::Simulator),
            disks: DiskSet::default(),
            disk_images: DiskSet::default(),
            policy: ControllerPolicy::default(),
            station: None,
            stations: BTreeMap::new(),
            live: false,
            tap: None,
            plug: None,
            lan: None,
            lan_io: None,
            ethernet: None,
            unique_id: None,
            clock_rate: None,
            io: None,
        }
    }

    /// The load-source disk unit: the one the declaration flags.
    pub fn disk(&self) -> Option<&DiskUnit> {
        self.disks.load_source_unit()
    }

    /// The load-source disk unit's index among `disks`.
    pub fn load_source_index(&self) -> usize {
        self.disks.load_source
    }

    /// The disk units as the storage controller attaches them, in order.
    pub fn disks_to_attach(&self) -> Vec<DiskAttach> {
        self.disks
            .units
            .iter()
            .map(|d| DiskAttach {
                address: d.address,
                image: Some(PathBuf::from(&d.image)),
                model: d.model.clone(),
                sectors: d.sectors,
                fresh: d.fresh,
            })
            .collect()
    }

    /// The drive holds `medium` (a path) of `size_bytes`; `None` = empty.
    pub fn size_optical(&mut self, medium: Option<&str>, size_bytes: u64) {
        self.optical.medium = medium.map(str::to_string);
        if medium.is_some() && self.optical.blocks == 0 {
            self.optical.blocks = size_bytes / self.optical.block_size.max(1);
        }
    }

    /// A cartridge into the tape unit; the bus, once live, reports the change.  Returns the
    /// bus's note.  The unit is named by its resource key (its type may be blank).
    pub fn mount_tape(&mut self, m: &mut Machine, cartridge: &Path) -> Option<MachineResult<String>> {
        self.tape.medium = Some(cartridge.display().to_string());
        let unit = self.topology.tape()?;
        self.live.then(|| m.load_tape(Some(cartridge), unit.key.0))
    }

    /// The cartridge unloaded.  Returns the bus's note.
    pub fn eject_tape(&mut self, m: &mut Machine) -> Option<MachineResult<String>> {
        self.tape.medium = None;
        let unit = self.topology.tape()?;
        self.live.then(|| m.load_tape(None, unit.key.0))
    }

    /// The bus unit and its IOP.
    pub fn attach_iop(&self, m: &mut Machine) -> Result<(), AttachRefused> {
        let Some(iop) = self.topology.iop() else {
            return Err(AttachRefused { what: "IOP".into(), cause: "the declared topology has no `iop` unit".into() });
        };
        m.attach_bus(self.number, IOP_UNIT, iop.ccin.as_str())
            .map_err(|e| AttachRefused { what: "IOP".into(), cause: e.message })
    }

    /// The storage controller: the optical drive holding `medium`, the disk units (the flagged
    /// one the load source), and the tape unit holding `cartridge` when one is declared; the IPL
    /// reads the unit of kind `load_source`.  Returns the controller's notes.
    pub fn attach_storage(&mut self, m: &mut Machine, medium: Option<&Path>, cartridge: Option<&Path>, load_source: UnitKind) -> Result<Vec<String>, AttachRefused> {
        self.tape.medium = cartridge.map(|c| c.display().to_string());
        let t = &self.topology;
        // the open block names a unit by the high halfword of its RST key
        let address = |unit: Option<&crate::topology::Unit>| unit.map_or(0, |u| u.key.address());
        m.attach_storage_controller(
            medium,
            self.disks_to_attach(),
            self.optical.declared,
            cartridge,
            self.tape.declared,
            load_source,
            self.load_source_index(),
            address(t.optical()),
            address(t.tape()),
        )
        .map_err(|e| AttachRefused { what: "storage controller".into(), cause: e.message })
    }

    /// The IOP's control connection and the workstation controller, with the declared Resource
    /// Scan Table and the display station the display unit declares.
    pub fn attach_workstation(&mut self, m: &mut Machine) -> Result<(), AttachRefused> {
        let (t, pol) = (&self.topology, &self.policy);
        let devices = t.twinax_devices();
        let printers: Vec<u8> = t.twinax_printers().into_iter().map(|(lu, _, _)| lu.into()).collect();
        // The LAN adapter and its port: each one's Read VPD is answered with the 2723's record.
        let lan_units: Vec<u32> = [Role::LanAdapter, Role::LanPort].into_iter().filter_map(|r| t.by_role(r)).map(|u| u.key.0).collect();
        let station = m
            .attach_workstation_controller(
                STATION_PORT.into(),
                t.resources(),
                pol.vpd_fill,
                &pol.retract_answer.to_string(),
                pol.rh_only_arms,
                pol.keyboard_lock,
                pol.resalt_flags,
                pol.resalt_inline_entry,
                t.display_station(),
                devices.iter().map(|(lu, ccin, model)| ((*lu).into(), ccin.clone(), model.clone())).collect(),
                printers,
                t.tape().map(|u| u.key.0),
                lan_units,
            )
            .map_err(|e| AttachRefused { what: "twinax controllers".into(), cause: e.message })?;
        self.station = Some(station);
        self.stations = BTreeMap::new();
        self.stations.insert(Lu::CONSOLE, station);
        for (lu, ccin, model) in devices {
            if let Some(st) = solstice_devices::stations::lookup(&ccin, &model) {
                self.stations.insert(lu, st);
            }
        }
        Ok(())
    }

    /// Attach the bus, the storage controller and the workstation controller, from the
    /// declaration.  Returns the storage controller's notes.
    pub fn arm(&mut self, m: &mut Machine, medium: Option<&Path>, cartridge: Option<&Path>, load_source: UnitKind, wire: &crate::panel_feed::PanelFeed) -> Result<Vec<String>, AttachRefused> {
        self.attach_iop(m)?;
        let mut notes = self.attach_storage(m, medium, cartridge, load_source)?;
        self.attach_workstation(m)?;
        self.live = true;
        // and the LAN port, when one is declared: its notes (its TAP interface, and whether
        // that is up) follow the storage controller's
        if self.topology.by_role(Role::LanPort).is_some() || self.lan_iop().is_some() {
            notes.extend(self.attach_lan(m, wire)?);
        }
        Ok(notes)
    }

    /// The LAN card when it is an IOP of its own: its type, model and serial.
    fn lan_iop(&self) -> Option<&(String, String, String)> {
        self.ethernet.as_ref().and_then(|e| e.lan_iop.as_ref())
    }

    /// The LAN IOP's Resource Scan Table: the IOP, its adapter and its port, each of the card's
    /// type and model ([`LAN_IOP_KEYS`]).
    pub fn lan_iop_resources(&self) -> Vec<DiskAttachResource> {
        let Some((ccin, model, serial)) = self.lan_iop() else { return Vec::new() };
        LAN_IOP_KEYS
            .iter()
            .map(|&(key, uafmt, wide)| DiskAttachResource {
                key,
                ccin: ccin.clone(),
                model: model.clone(),
                serial: serial.clone(),
                operational: true,
                load_source: false,
                unit_address_format: uafmt,
                wide,
            })
            .collect()
    }

    /// The port's wire, to the LAN card: the adapter under the IOP (its port's key
    /// `port_key`), or the LAN IOP of its own at [`LAN_IOP_CARD`].
    fn attach_wire(&self, m: &mut Machine, mac: &[u8], wire: Option<Box<dyn solstice_devices::EthernetPort>>, port_key: Option<u32>) -> MachineResult<()> {
        match port_key {
            Some(key) => m.attach_lan_wire(mac.to_vec(), wire, self.clock_rate, key),
            None => m.attach_lan_iop(LAN_IOP_CARD, self.lan_iop_resources(), mac.to_vec(), wire),
        }
    }

    /// The trace's line once the bus is armed: the controllers attached, what the drives and
    /// the disk units hold (`medium` the disc, `cartridge` the tape unit's), and the resources
    /// declared.
    pub fn attached_line(&self, medium: Option<&Path>, cartridge: Option<&Path>) -> String {
        let held = |p: Option<&Path>| p.map_or("empty".to_string(), |p| p.display().to_string());
        let disks: Vec<&str> = self.disks.units.iter().map(|d| d.image.as_str()).collect();
        let tape = if self.tape.declared { format!(", tape {}", held(cartridge)) } else { String::new() };
        format!(
            "-- BUS: attached: the IOP, the storage controller (optical {}, disk {}{tape}) and the workstation controller, {} resource(s) declared",
            held(medium),
            disks.join(", "),
            self.topology.resources().len()
        )
    }

    /// The trace's line for the console's display, once the workstation controller has
    /// attached it: its port, its type and its screen sizes.
    pub fn console_line(&self) -> Option<String> {
        let st = self.stations.get(&Lu::CONSOLE)?;
        let alternate = match st.alternate {
            Some((r, c)) => format!(" and {r} x {c}"),
            None => " only".to_string(),
        };
        Some(format!("-- BUS: the display on port {}: a 5250 {}-{} station, 24 x 80{alternate}", STATION_PORT, st.devtype, st.model))
    }

    /// `wire` behind a cable the operator can pull ([`solstice_host::net::Cable`]), its hold kept.
    fn cabled(&mut self, wire: Option<Box<dyn solstice_devices::EthernetPort>>) -> Option<Box<dyn solstice_devices::EthernetPort>> {
        let (cable, plug) = solstice_host::net::Cable::new(wire?);
        self.plug = Some(plug);
        Some(Box::new(cable))
    }

    /// The Ethernet port's controller: it serves the connections the system opens to the
    /// port's task layers once a line is varied on.  Its wire is the host's: the `[lan]` TAP
    /// interface, attached or made here, or vmnet in the declared mode; the machine is handed
    /// the wire's port, or none (no wire).  Its address
    /// is `[lan] mac`, else the system unique ID's, else the default.  Returns the port's
    /// note: the interface, made or attached, DOWN when it is, and the address and where it
    /// came from.
    pub fn attach_lan(&mut self, m: &mut Machine, wire: &crate::panel_feed::PanelFeed) -> Result<Vec<String>, AttachRefused> {
        use crate::ethernet;
        let refused = |cause: String| AttachRefused { what: "LAN port".into(), cause };
        let port_key = self.topology.by_role(Role::LanPort).map(|u| u.key.0);
        if port_key.is_none() && self.lan_iop().is_none() {
            return Err(refused("the chassis declares no lan-port unit".into()));
        }
        let e = self.ethernet.clone().unwrap_or_default();
        let (mac, how) = ethernet::adapter_mac(e.mac.as_ref(), self.unique_id).map_err(|x| refused(x.0))?;
        let address = format!("MAC {mac} ({how})");
        // The wire wakes the machine when a frame arrives, so a quiet line needs no timer
        // looking at it (see `LanIoa`'s WIRE_POLL).
        let mut host = e.open_wire(&address, m.wire_waker()).map_err(refused)?;
        self.tap = host.tap.take();
        let port = self.cabled(host.port.take());
        if let Err(x) = self.attach_wire(m, &mac.0, port, port_key) {
            self.tap = None;
            return Err(refused(x.message));
        }
        self.lan = Some(LanFact {
            tap: host.label(&e, self.tap.as_ref()),
            mac,
            link: if host.up(&e, self.tap.as_ref()) { Link::Up } else { Link::Down },
            adapter: Adapter::Working,
            wire: WireReader::Reading,
        });
        let notes = host.notes;
        self.publish_lan(wire, |_| {});
        Ok(notes)
    }

    /// The LAN port's chassis fact, after `change` to what it holds.  Nothing without a port.
    pub fn publish_lan(&mut self, wire: &crate::panel_feed::PanelFeed, change: impl FnOnce(&mut LanFact)) -> bool {
        let Some(f) = self.lan.as_mut() else { return false };
        change(f);
        f.publish(wire)
    }

    /// A disc into the optical drive: the unit reports media present and the medium's size;
    /// the bus, once live, reports the change to the guest.  Returns the bus's note.
    pub fn mount(&mut self, m: &mut Machine, disc: &Path, size_bytes: u64) -> Option<MachineResult<String>> {
        let o = &mut self.optical;
        o.medium = Some(disc.display().to_string());
        o.blocks = size_bytes / o.block_size.max(1);
        o.status[0] |= 0x01;
        self.live.then(|| m.load_optical(Some(disc)))
    }

    /// The drive emptied: no media, no blocks.
    pub fn eject(&mut self, m: &mut Machine) -> Option<MachineResult<String>> {
        self.ejected();
        self.live.then(|| m.load_optical(None))
    }

    /// The guest loaded `disc` of `size_bytes`: what is recorded of the drive follows, and
    /// nothing is mounted (the drive took the disc in itself).
    pub fn loaded(&mut self, disc: &Path, size_bytes: u64) {
        let o = &mut self.optical;
        o.medium = Some(disc.display().to_string());
        o.blocks = size_bytes / o.block_size.max(1);
        o.status[0] |= 0x01;
    }

    /// The drive is empty, the guest having ejected the disc: what is recorded of it follows,
    /// and nothing is mounted (the drive emptied itself).
    pub fn ejected(&mut self) {
        let o = &mut self.optical;
        o.medium = None;
        o.blocks = 0;
        o.status[0] &= !0x01;
    }

    /// Release every host file the devices hold (the DASD image and its lock, the medium).
    pub fn release(&mut self, m: &mut Machine) -> Vec<String> {
        let mut lines = m.release_devices();
        if let Some(mut tap) = self.tap.take() {
            tap.close();
            if tap.created {
                lines.push(format!("tap {}: removed", tap.name));
            }
        }
        lines
    }
}

/// The host's wire [`EthernetConfig::open_wire`] chose: the port (none: unwired), the TAP
/// interface it reads (kept open for the run), whether vmnet gave it, and the notes for the
/// trace (a `WARNING:` one when the wire asked for could not be had).
pub struct HostWire {
    pub port: Option<Box<dyn solstice_devices::EthernetPort>>,
    pub tap: Option<crate::ethernet::Tap>,
    pub vmnet: bool,
    /// The host has a network at all.
    pub wired_host: bool,
    pub notes: Vec<String>,
}

impl HostWire {
    /// A note says the wire asked for could not be had.
    pub fn warned(&self) -> bool {
        self.notes.iter().any(|n| n.starts_with("WARNING:"))
    }

    /// The link as the host reports it at the attach: a TAP interface's state, else up unless
    /// the wire asked for could not be had.  `tap`: the interface, where its holder keeps it.
    pub fn up(&self, e: &EthernetConfig, tap: Option<&crate::ethernet::Tap>) -> bool {
        let tap = tap.or(self.tap.as_ref());
        if e.mode == LanMode::Tap && self.wired_host && !self.warned() {
            tap.map_or(true, |t| crate::ethernet::is_up(&t.name))
        } else {
            !self.warned()
        }
    }

    /// The wire's name in the chassis fact: the TAP interface, a mode's interface and mode, or
    /// vmnet's mode; `None` without a wire.  `tap`: the interface, where its holder keeps it.
    pub fn label(&self, e: &EthernetConfig, tap: Option<&crate::ethernet::Tap>) -> Option<String> {
        let tap = tap.or(self.tap.as_ref());
        if e.mode == LanMode::Tap {
            tap.and(e.tap.clone())
        } else if let Some(tap) = tap {
            Some(format!("{} {}", tap.name, e.mode))
        } else {
            self.vmnet.then(|| format!("vmnet {}", e.mode))
        }
    }
}

/// The `[lan]` fields the port's attach reads.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct EthernetConfig {
    pub tap: Option<String>,
    pub create: bool,
    pub host_address: Option<crate::ethernet::LanAddress>,
    pub mac: Option<crate::ethernet::LanMac>,
    pub mode: LanMode,
    pub interface: Option<String>,
    pub network_id: Option<String>,
    pub guest_address: Option<crate::ethernet::LanAddress>,
    pub dhcp_end: Option<crate::ethernet::LanAddress>,
    pub gateway: Option<crate::ethernet::LanAddress>,
    pub dns: Option<crate::ethernet::LanAddress>,
    /// The machine directory, for naming the holder of a shared-NAT IP reservation.
    pub machine: PathBuf,
    /// The LAN card when it is an IOP of its own (a 2617), not an adapter under the IOP: its
    /// type, model and serial.
    pub lan_iop: Option<(String, String, String)>,
}

impl EthernetConfig {
    /// The `[lan]` section's fields the attach reads, `machine` the machine directory.
    pub fn of(lan: Option<&crate::config::LanSection>, machine: PathBuf) -> EthernetConfig {
        EthernetConfig {
            tap: lan.and_then(|l| l.tap.clone()),
            create: lan.is_some_and(|l| l.create),
            host_address: lan.and_then(|l| l.host_address.clone()),
            mac: lan.and_then(|l| l.mac.clone()),
            mode: lan.map_or(LanMode::Tap, |l| l.mode),
            interface: lan.and_then(|l| l.interface.clone()),
            network_id: lan.and_then(|l| l.network_id.clone()),
            guest_address: lan.and_then(|l| l.guest_address.clone()),
            dhcp_end: lan.and_then(|l| l.dhcp_end.clone()),
            gateway: lan.and_then(|l| l.gateway.clone()),
            dns: lan.and_then(|l| l.dns.clone()),
            machine,
            lan_iop: lan.filter(|l| l.is_lan_iop()).map(|l| (l.part.ccin.to_string(), l.part.model.clone(), l.part.serial.clone())),
        }
    }

    /// The host's wire for this declaration, whatever the host: none on a host with no
    /// network, a TAP interface where the host's wire is TAP (Linux; Windows, which makes each
    /// mode a TAP interface set up once for it), else vmnet in the declared mode (macOS).
    /// Every LAN adapter -- the RISC port, the CISC 2617 -- takes its wire here, so each host's
    /// rules are the same for all of them.  `address` ends each note; `waker` is called when a
    /// frame arrives on a TAP interface.  `Err`: the declaration cannot be wired on this host.
    pub fn open_wire(&self, address: &str, waker: solstice_host::net::Waker) -> Result<HostWire, String> {
        use crate::ethernet;
        let e = self;
        let mut w = HostWire { port: None, tap: None, vmnet: false, wired_host: true, notes: Vec::new() };
        let wires = solstice_host::net::wires();
        if wires.is_empty() {
            // A host with no network: the port is there, with no wire, and the run goes on.
            w.wired_host = false;
            let wanted = if e.mode.vmnet() { Some(format!("[lan] mode = {:?}", e.mode.name())) } else { e.tap.as_ref().map(|t| format!("[lan] tap = {t:?}")) };
            let why = solstice_host::net::no_network().unwrap_or_else(|| "this host has no network support".into());
            w.notes.push(match wanted {
                Some(wanted) => format!("WARNING: {wanted} asks for a wire, and {why}; the guest LAN port is unwired for this boot; {address}"),
                None => format!("the LAN port has no wire ({why}); {address}"),
            });
        } else if wires.contains(&Wire::Tap) {
            let modes = solstice_host::net::tap::carries_modes();
            if e.mode.vmnet() && !modes {
                return Err(format!("[lan] mode = {:?} needs macOS vmnet; this host's wire is a TAP interface ([lan] tap)", e.mode.name()));
            }
            // A mode is a TAP interface set up once for it, where the host makes the modes so
            // (Windows): the one the declaration names, else the default's.
            let named = e.tap.clone().or_else(|| e.mode.vmnet().then(|| solstice_host::net::tap::DEFAULT_INTERFACE.to_string()));
            let lacking = named.as_deref().and_then(solstice_host::net::tap::missing);
            if let Some(why) = &lacking {
                w.notes.push(format!("WARNING: {why}; the guest LAN port is unwired for this boot; {address}"));
            } else if let Some(name) = &named {
                let mut tap = ethernet::open_tap(name, e.create, e.host_address.as_ref()).map_err(|x| x.0)?;
                match tap.port(waker) {
                    Some(Ok(p)) => w.port = Some(p),
                    Some(Err(x)) => return Err(format!("tap {name}: {x}")),
                    None => {}
                }
                w.tap = Some(tap);
            }
            if lacking.is_none() {
                w.notes.push(match &w.tap {
                    None => format!("the LAN port has no wire ([lan] tap = \"\"): what the system sends is dropped and nothing arrives; {address}"),
                    Some(tap) if e.mode.vmnet() => format!("the LAN port's wire: {}, {}; {address}", tap.describe(), e.tap_mode_settings()),
                    Some(tap) => format!("the LAN port's wire: {}, {address}", tap.describe()),
                });
            }
        } else if e.mode.vmnet() {
            match solstice_host::net::vmnet::open(&e.vmnet_request()) {
                Ok((port, settings)) => {
                    w.notes.push(format!("the LAN port's wire: {settings}; {address}"));
                    w.port = Some(port);
                    w.vmnet = true;
                }
                Err(err) if err.permission => {
                    w.notes.push(format!("WARNING: requested vmnet {} could not start: {}. Run with sudo, or code sign with Apple's restricted com.apple.vm.networking entitlement (Apple approval required); the guest LAN port is unwired for this boot", e.mode, err.message));
                }
                Err(err) if err.collision => {
                    w.notes.push(format!("WARNING: {}; the guest LAN port is unwired for this boot; no alternate IP or networking mode was selected automatically", err.message));
                }
                Err(err) => return Err(format!("requested vmnet {} could not start: {}; no other network mode was selected", e.mode, err.message)),
            }
        } else if e.mode == LanMode::Tap && e.tap.is_some() {
            return Err("[lan] tap is a Linux interface; on macOS choose [lan] mode = \"shared\", \"host-only\", \"bridged\" or \"none\"".into());
        } else {
            w.notes.push(format!("the LAN port has no wire ([lan] mode = \"none\"); {address}"));
        }
        Ok(w)
    }

    /// What the guest is to be set to on a mode made around a TAP interface (Windows: set up
    /// once, docs/windows-networking.md), in words: the host's side, and the guest's address,
    /// its gateway and its name server.  No DHCP serves it there.
    pub fn tap_mode_settings(&self) -> String {
        let spelled = |a: &Option<crate::ethernet::LanAddress>| a.as_ref().map(|a| a.text().to_string());
        let host_ip = self.host_address.as_ref().and_then(|a| a.read().ok()).map(|i| i.ip.to_string());
        let guest = spelled(&self.guest_address).unwrap_or_else(|| "?".into());
        let dns = spelled(&self.dns).unwrap_or_else(|| "as needed".into());
        match self.mode {
            LanMode::Shared => format!(
                "shared NAT (Windows' NAT for {}); set OS/400 IP {guest}, gateway {}, DNS {dns}; no DHCP",
                spelled(&self.host_address).unwrap_or_else(|| "the adapter's network".into()),
                host_ip.unwrap_or_else(|| "the adapter's address".into())
            ),
            LanMode::HostOnly => format!(
                "host-only (the host at {}); set OS/400 IP {guest}, no gateway, DNS {}; no DHCP",
                spelled(&self.host_address).unwrap_or_else(|| "the adapter's address".into()),
                spelled(&self.dns).unwrap_or_else(|| "none".into())
            ),
            _ => format!(
                "bridged (the adapter bridged to {}); set OS/400 IP {guest}, gateway {}, DNS {dns} on that network",
                self.interface.as_deref().unwrap_or("a physical network"),
                spelled(&self.gateway).unwrap_or_else(|| "none (local only)".into())
            ),
        }
    }

    /// What this declaration asks of vmnet (its mode one of vmnet's).
    pub fn vmnet_request(&self) -> solstice_host::net::vmnet::Request<'_> {
        use solstice_host::net::vmnet::{Mode, Request};
        fn address(a: &Option<crate::ethernet::LanAddress>) -> Option<solstice_host::net::Address<'_>> {
            a.as_ref().map(crate::ethernet::host_address)
        }
        Request {
            mode: match self.mode {
                LanMode::HostOnly => Mode::HostOnly,
                LanMode::Bridged => Mode::Bridged,
                _ => Mode::Shared,
            },
            interface: self.interface.as_deref(),
            network_id: self.network_id.as_deref(),
            host_address: address(&self.host_address),
            guest_address: address(&self.guest_address),
            dhcp_end: address(&self.dhcp_end),
            gateway: address(&self.gateway),
            dns: address(&self.dns),
            machine: &self.machine,
        }
    }
}

/// The LAN port's chassis fact: its TAP interface (`None`: no wire), its address, and its link,
/// its adapter and its wire's reader as the port last told them.  Each of the three changes on
/// its own, and every combination of them can be told.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LanFact {
    pub tap: Option<String>,
    pub mac: crate::ethernet::Mac,
    pub link: Link,
    pub adapter: Adapter,
    pub wire: WireReader,
}

impl LanFact {
    /// The fact, to the panel's feed (the RISC bus's and the CISC 2617's alike).
    pub fn publish(&self, wire: &crate::panel_feed::PanelFeed) -> bool {
        wire.lan(self.tap.as_deref(), Some(&self.mac.to_string()), self.link == Link::Up, self.adapter == Adapter::Failed, self.wire == WireReader::Ended)
    }
}

/// The LAN port's link: whether the wire carries frames.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Link {
    Down,
    Up,
}

/// The LAN adapter: working, or failed (its transmits lost carrier) until the system restarts
/// the line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Adapter {
    Working,
    Failed,
}

/// The reader of the port's wire: reading, or ended (no frame arrives from the wire now).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WireReader {
    Reading,
    Ended,
}

/// The trace prefixes whose per-event lines the log volume governs: the LAN port's, one line
/// for every frame sent or received, every ARP and every host command -- the RISC port's and
/// the CISC 2617's (`LAN|` its requests up, `ACME|` its port and controller).
pub const BUDGETED_PREFIXES: [&str; 2] = ["LAN| ", "ACME| "];
/// What follows a budgeted prefix on a line that says the controller lost, dropped or refused
/// something: printed whatever the level.
pub const FAILURE_MARK: &str = "! ";

/// The rest of `text` after a leading `step <n> `, when it has one.
fn after_step(text: &str) -> Option<&str> {
    let rest = text.strip_prefix("step ")?;
    let digits = rest.len() - rest.trim_start_matches(|c: char| c.is_ascii_digit()).len();
    if digits == 0 {
        return None;
    }
    rest[digits..].strip_prefix(' ')
}

fn is_mac(s: &str) -> bool {
    let parts: Vec<&str> = s.split(':').collect();
    parts.len() == 6 && parts.iter().all(|p| p.len() == 2 && p.bytes().all(|b| b.is_ascii_hexdigit()))
}

fn is_ip(s: &str) -> bool {
    let (addr, prefix) = match s.split_once('/') {
        Some((a, p)) => (a, Some(p)),
        None => (s, None),
    };
    let parts: Vec<&str> = addr.split('.').collect();
    parts.len() == 4
        && parts.iter().all(|p| (1..=3).contains(&p.len()) && p.bytes().all(|b| b.is_ascii_digit()))
        && prefix.map_or(true, |p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
}

fn is_hex(s: &str) -> bool {
    if let Some(d) = s.strip_prefix("0x") {
        return !d.is_empty() && d.bytes().all(|b| b.is_ascii_hexdigit());
    }
    s.len() >= 2 && s.bytes().all(|b| b.is_ascii_hexdigit()) && s.bytes().any(|b| b.is_ascii_digit())
}

/// A trace line's kind: its prefix and the first `words` words after a leading `step <n>`,
/// with every number, hex value, MAC address and IPv4 address replaced by a placeholder -- so
/// a frame of 60 bytes to one address and one of 1514 bytes to another are one kind.
pub fn trace_kind(text: &str, words: usize) -> String {
    let (head, body, sep) = match text.split_once("| ") {
        Some((h, b)) => (h, b, true),
        None => ("", text, false),
    };
    let body = after_step(body).unwrap_or(body);
    let mut out: Vec<String> = Vec::new();
    for tok in body.split_whitespace().take(words) {
        let core = tok.trim_end_matches([':', ',', ';', '.', ')']);
        let tail = &tok[core.len()..];
        let (lead, core) = match core.strip_prefix('(') {
            Some(rest) => ("(", rest),
            None => ("", core),
        };
        let core = if is_mac(core) {
            "<mac>"
        } else if is_ip(core) {
            "<ip>"
        } else if !core.is_empty() && core.bytes().all(|b| b.is_ascii_digit()) {
            "<n>"
        } else if is_hex(core) {
            "<hex>"
        } else {
            core
        };
        out.push(format!("{lead}{core}{tail}"));
    }
    format!("{}{}", if sep { format!("{head}| ") } else { String::new() }, out.join(" "))
}

/// `[log] lan_trace` over the per-event trace lines of the budgeted prefixes: `silent`
/// prints none of them, `quiet` the first `sample` of each kind, `verbose` every one.  A line
/// it holds back is counted by kind, never dropped silently; a line the controller marks as a
/// failure and a line that names no step are printed whatever the level, and so is every
/// other prefix.
#[derive(Debug)]
pub struct LogVolume {
    pub level: LanTrace,
    pub sample: u64,
    /// Lines seen, by kind.
    pub seen: BTreeMap<String, u64>,
    /// Lines not printed, by kind.
    pub held: BTreeMap<String, u64>,
}

impl LogVolume {
    pub fn new(level: LanTrace) -> LogVolume {
        LogVolume { level, sample: 8, seen: BTreeMap::new(), held: BTreeMap::new() }
    }

    /// The line is a per-event line of a budgeted prefix (it names its step) and not one the
    /// controller marked as a failure.
    pub fn budgeted(&self, text: &str) -> bool {
        for p in BUDGETED_PREFIXES {
            if let Some(rest) = text.strip_prefix(p) {
                if rest.starts_with(FAILURE_MARK) {
                    return false;
                }
                return after_step(rest).is_some();
            }
        }
        false
    }

    /// True: print the line.  False: it is held back and counted.
    pub fn admit(&mut self, text: &str) -> bool {
        if self.level == LanTrace::Verbose || !self.budgeted(text) {
            return true;
        }
        let kind = trace_kind(text, 7);
        let seen = self.seen.entry(kind.clone()).or_insert(0);
        *seen += 1;
        if self.level == LanTrace::Quiet && *seen <= self.sample {
            return true;
        }
        *self.held.entry(kind).or_insert(0) += 1;
        false
    }

    /// The end-of-run account of what was held back, most frequent kind first.
    pub fn report_lines(&self, top: usize) -> Vec<String> {
        if self.held.is_empty() {
            return Vec::new();
        }
        let total: u64 = self.held.values().sum();
        let mut out = vec![format!(
            "-- [log] lan_trace = {}: {total} LAN port trace line(s) not printed, by kind ({}; lan_trace = \"verbose\" prints every one)",
            self.level,
            if self.level == LanTrace::Silent { "none of them printed".to_string() } else { format!("the first {} of each kind were printed in full", self.sample) }
        )];
        let mut ranked: Vec<(&String, &u64)> = self.held.iter().collect();
        ranked.sort_by(|a, b| b.1.cmp(a.1).then_with(|| a.0.cmp(b.0)));
        for (kind, n) in ranked.iter().take(top) {
            out.push(format!("   x{n:<8} {kind}"));
        }
        if ranked.len() > top {
            let rest: u64 = ranked[top..].iter().map(|(_, n)| **n).sum();
            out.push(format!("   ... and {} more kind(s), {rest} line(s)", ranked.len() - top));
        }
        out
    }
}

/// At most `burst` events in any `window` seconds of wall time: what the LAN events go
/// through, so a link that flaps cannot flood the operator's log.  An event over the limit is
/// held back and counted; the next one let through says how many were.
#[derive(Debug)]
pub struct RateLimit {
    pub burst: usize,
    pub window: f64,
    shown: std::collections::VecDeque<f64>,
    held: u64,
    pub held_total: u64,
    pub passed: u64,
}

impl Default for RateLimit {
    fn default() -> Self {
        RateLimit { burst: 6, window: 60.0, shown: std::collections::VecDeque::new(), held: 0, held_total: 0, passed: 0 }
    }
}

impl RateLimit {
    /// `None`: hold this event back.  Else the suffix its text takes ("" when nothing was
    /// held back before it).
    pub fn admit(&mut self) -> Option<String> {
        self.admit_at(crate::sys::now())
    }

    /// [`RateLimit::admit`] at the host's time `now` (seconds).
    pub fn admit_at(&mut self, now: f64) -> Option<String> {
        while self.shown.front().is_some_and(|t| now - t >= self.window) {
            self.shown.pop_front();
        }
        if self.shown.len() >= self.burst {
            self.held += 1;
            self.held_total += 1;
            return None;
        }
        self.shown.push_back(now);
        self.passed += 1;
        let suffix = if self.held != 0 { format!(" [{} LAN event(s) before this one held back by the rate limit]", self.held) } else { String::new() };
        self.held = 0;
        Some(suffix)
    }

    pub fn report_lines(&self) -> Vec<String> {
        if self.held_total == 0 {
            return Vec::new();
        }
        vec![format!(
            "   LAN events held back by the rate limit ({} in {} s): {} of {}; the LAN port's summary counts every link change",
            self.burst,
            solstice_formats::json::float_repr(self.window).trim_end_matches(".0"),
            self.held_total,
            self.held_total + self.passed
        )]
    }
}

/// The display's screen as the machine hands it, as a [`Screen`].
pub fn screen_of(got: Rendered) -> Screen {
    Screen {
        rows: got.rows,
        attrs: got.attrs,
        commands: got.commands,
        fields: got.fields.into_iter().map(|f| Field { row: f.row, col: f.col, text: f.text, data: f.data, hidden: f.hidden }).collect(),
        cursor: got.cursor,
    }
}

/// The reason the "System not available" prompt shows for a transition the workstation
/// controller named, when the transition leaves no LU-LU session bound; `None` for one that
/// names no reason of its own.
pub fn unavailable_reason(what: &str) -> Option<&'static str> {
    [("UNBIND", "varied off"), ("DACTLU", "deactivated"), ("station down", "station down")]
        .iter()
        .find(|(head, _)| what.starts_with(head))
        .map(|(_, reason)| *reason)
}

/// The IOP control connection's lines that are printed: a LAN port's task layers activated and
/// deactivated, and the guest's answers to the requests a controller sent up.
pub fn iop_line_shown(text: &str) -> bool {
    let Some(rest) = text.strip_prefix("IOP| step ") else { return false };
    let after = rest.trim_start_matches(|c: char| c.is_ascii_digit());
    let Some(after) = after.strip_prefix(' ') else { return false };
    rest.len() > after.len() + 1
        && [
            "activate -> activation id",
            "deactivate activation",
            "the guest answered exchange",
            "the guest took exchange",
            "a response names exchange",
            "control connection opened again",
        ]
        .iter()
        .any(|head| after.starts_with(head))
}

/// The LAN port's frames: the front panel's LAN meters.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LanFrames {
    /// Frames in.
    pub received: u64,
    /// Frames out.
    pub sent: u64,
}

solstice_formats::state_struct!(LanFrames { received, sent });

/// What of the service processor's panel the machine has already shown, under the hardware
/// environment, where the SRC display and its clear arrive as CE messages on the bus: the
/// displays the service processor counted, and whether the panel then stood cleared.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PanelSeen {
    displays: u64,
    cleared: bool,
}

/// A change of the service processor's panel, for the front panel.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PanelChange {
    /// The words the panel shows now.
    Show(Vec<u32>),
    /// The system cleared the panel's SRC.
    Clear,
}

impl Default for PanelSeen {
    fn default() -> PanelSeen {
        PanelSeen::BLANK
    }
}

impl PanelSeen {
    /// A panel that has shown nothing: blank.
    pub const BLANK: PanelSeen = PanelSeen { displays: 0, cleared: true };

    /// What was seen: the displays the service processor had counted, and whether the panel
    /// then stood cleared.
    pub fn new(displays: u64, cleared: bool) -> PanelSeen {
        PanelSeen { displays, cleared }
    }

    pub fn displays(&self) -> u64 {
        self.displays
    }

    pub fn cleared(&self) -> bool {
        self.cleared
    }

    /// The change since the panel was last seen, and the panel now seen.  A clear leaves no
    /// word lit (`count` 0); a display always lights one.
    pub fn change(&mut self, panel: &solstice_sp::Panel) -> Option<PanelChange> {
        let now = PanelSeen { displays: panel.displays, cleared: panel.count == 0 };
        if now == *self {
            return None;
        }
        *self = now;
        if now.cleared {
            return Some(PanelChange::Clear);
        }
        let n = panel.count.min(panel.words.len());
        Some(PanelChange::Show(panel.words[..n].to_vec()))
    }
}

/// The replies of one code the bus filled: the streams, and their bytes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Fills {
    pub streams: u64,
    pub bytes: u64,
}

solstice_formats::state_struct!(Fills { streams, bytes });

/// What the machine's reader of the bus's events keeps: a request the bus cannot identify (a
/// halt), what it declined, its traces, the operator's records handed over, the console's
/// "system available" state.
#[derive(Debug)]
pub struct BusEvents {
    /// The service processor's panel as already shown (the hardware environment).
    pub panel_seen: PanelSeen,
    /// Read and written for the state file's layout only.  A run stopped on a DMA that crossed
    /// onto a discontiguous TCE entry while the bus moved it as one span; it moves it page by
    /// page now, so nothing stops on one.
    pub stop_on_dma_crossing: bool,
    pub trace_commands: bool,
    pub raised_seen: u64,
    pub halted: Option<String>,
    pub halts: Vec<String>,
    pub declines: BTreeMap<String, u64>,
    pub decline_detail: Vec<String>,
    pub traces: u64,
    pub inputs: u64,
    pub inputs_refused: u64,
    pub inputs_held: u64,
    pub discards: u64,
    /// The replies filled, by their code.
    pub fills: BTreeMap<String, Fills>,
    pub panels_written: u64,
    /// The console's "system available" state as last reported (`None`: not yet).
    pub system_available: Option<bool>,
    /// Every other station's, by LU number.
    pub station_available: BTreeMap<Lu, bool>,
    /// `[log] lan_trace`: how many of the LAN port's per-frame lines are printed.
    pub log: LogVolume,
    /// The LAN port's events, at most six a minute.
    pub lan_limit: RateLimit,
    pub lan_operational_step: Option<u64>,
    /// The unmodelled kinds the operator has been told of this run.
    pub lan_unmodelled_told: Vec<String>,
    /// Writes the system made while no LU-LU session was bound on the station: findings.
    pub unbound_writes: u64,
}

impl BusEvents {
    pub fn new(trace_commands: bool, lan_trace: LanTrace) -> BusEvents {
        BusEvents {
            panel_seen: PanelSeen::BLANK,
            log: LogVolume::new(lan_trace),
            lan_limit: RateLimit::default(),
            lan_operational_step: None,
            lan_unmodelled_told: Vec::new(),
            stop_on_dma_crossing: true,
            trace_commands,
            raised_seen: 0,
            halted: None,
            halts: Vec::new(),
            declines: BTreeMap::new(),
            decline_detail: Vec::new(),
            traces: 0,
            inputs: 0,
            inputs_refused: 0,
            inputs_held: 0,
            discards: 0,
            fills: BTreeMap::new(),
            panels_written: 0,
            system_available: None,
            station_available: BTreeMap::new(),
            unbound_writes: 0,
        }
    }
}


/// What a LAN port line tells the operator: the `LAN` event's text (`None`: held back by the
/// rate limit, or already told this run) and the change it makes to the chassis's `lan` fact.
pub struct LanTold {
    pub event: Option<String>,
    pub change: Option<fn(&mut LanFact)>,
}

impl BusEvents {
    /// A LAN port line the operator is told as it happens: the wire's reader ended, the link
    /// went down or came back, the adapter failed, the line's duplex and speed, the line is
    /// operational, the system asked for something the port does not model (once a run per
    /// kind) -- a `LAN` event through the rate limit (`now`: the host's time, seconds).  The
    /// chassis's `lan` fact follows every link change, held back or not.  `None` when the line
    /// is not one.
    pub fn lan_line(&mut self, text: &str, now: f64) -> Option<LanTold> {
        const TOLD: [&str; 9] = [
            "the wire's reader ended",
            "the link is down",
            "the link is up again",
            "the adapter failed",
            "the line's duplex and speed are set",
            "the line's duplex and speed changed",
            "IP forwarding was turned on",
            "a proxy-ARP list was set",
            "other local addresses were named",
        ];
        const UNMODELLED: [&str; 3] = ["IP forwarding was turned on", "a proxy-ARP list was set", "other local addresses were named"];
        let rest = text.strip_prefix("LAN| ")?;
        let rest = rest.strip_prefix("! ").unwrap_or(rest);
        let told = rest.strip_prefix("step ").and_then(|r| {
            let digits = r.len() - r.trim_start_matches(|c: char| c.is_ascii_digit()).len();
            if digits == 0 {
                return None;
            }
            let step: u64 = r[..digits].parse().ok()?;
            let what = r[digits..].strip_prefix(' ')?;
            Some((step, what))
        });
        let (step, what) = told?;
        let (event_text, change): (String, Option<fn(&mut LanFact)>) = if let Some(kind) = TOLD.iter().find(|k| what.starts_with(*k)) {
            let mut c = what.chars();
            let shown = c.next().map_or(String::new(), |f| f.to_uppercase().collect::<String>() + c.as_str());
            if UNMODELLED.contains(kind) {
                if self.lan_unmodelled_told.iter().any(|k| k == kind) {
                    return Some(LanTold { event: None, change: None });
                }
                self.lan_unmodelled_told.push(kind.to_string());
                (shown, None)
            } else {
                let change: Option<fn(&mut LanFact)> = match *kind {
                    "the wire's reader ended" => Some(|f| f.wire = WireReader::Ended),
                    "the link is down" => Some(|f| f.link = Link::Down),
                    "the link is up again" => Some(|f| f.link = Link::Up),
                    "the adapter failed" => Some(|f| f.adapter = Adapter::Failed),
                    _ => None, // the line's duplex and speed
                };
                (shown, change)
            }
        } else {
            // the line operational: the port's status to the LLC layer's data connection
            let after = what.strip_prefix("status to the host on connection ")?;
            let (conn, tail) = after.split_once(": ")?;
            let (_, verdict) = tail.split_once(" -- ")?;
            let again = match verdict {
                "the port is operational" => false,
                "the port is operational again" => true,
                _ => return None,
            };
            if !conn.bytes().all(|b| b.is_ascii_digit()) || conn.is_empty() {
                return None;
            }
            if again && self.lan_operational_step == Some(step) {
                return Some(LanTold { event: None, change: None }); // the same restart, told to another connection
            }
            self.lan_operational_step = Some(step);
            let shown = if again {
                "The line is operational again: the port restarted".to_string()
            } else {
                format!("The line is operational: the port said so on connection {conn}")
            };
            (shown, Some(|f| f.adapter = Adapter::Working))
        };
        let event = self.lan_limit.admit_at(now).map(|suffix| format!("{event_text}{suffix}"));
        Some(LanTold { event, change })
    }
}

// -- the state file (`solstice_formats::state`)
solstice_formats::state_struct!(OpticalDrive { declared, status, blocks, block_size, medium });
solstice_formats::state_struct!(TapeDrive { declared, medium });
solstice_formats::state_struct!(LanFact { tap, mac, link, adapter, wire });

/// The state file holds each of the LAN fact's two-way states as a flag, set for the second.
macro_rules! state_flag {
    ($($t:ident { $off:ident, $on:ident }),+) => {$(
        impl solstice_formats::state::State for $t {
            fn put(&self, w: &mut solstice_formats::state::Writer) {
                w.bool(*self == $t::$on);
            }
            fn get(r: &mut solstice_formats::state::Reader) -> Result<Self, solstice_formats::state::StateError> {
                Ok(if r.bool()? { $t::$on } else { $t::$off })
            }
        }
    )+};
}

state_flag!(Link { Down, Up }, Adapter { Working, Failed }, WireReader { Reading, Ended });

/// The adapter's address in the state file: its text.
impl solstice_formats::state::State for crate::ethernet::Mac {
    fn put(&self, w: &mut solstice_formats::state::Writer) {
        w.str(&self.to_string());
    }
    fn get(r: &mut solstice_formats::state::Reader) -> Result<Self, solstice_formats::state::StateError> {
        let text = r.str()?;
        crate::ethernet::parse_mac(&text).map_err(|e| r.error(&e.0))
    }
}
solstice_formats::state_struct!(LogVolume { level, sample, seen, held });

/// `[log] twinax_trace` over the twinax card's poll lines, the line device's word on each poll
/// it runs (`2661| step <n> line: block <b> station <s> mode <m> status <t>: ring status poll
/// 30: 00 10`): `silent` prints none of them, `quiet` the first `sample` of each kind and after
/// them every line whose station gives that poll an answer other than its last (a printer that
/// goes not ready, and ready again), `verbose` every one.  A station that gives the same answer
/// to every poll is a line per poll, many a second, at any `[log] level`; held back, it is
/// counted by kind.  Every other line is printed whatever the level: the card's frames, reads
/// and writes, its messages, and every other card's lines.
#[derive(Debug)]
pub struct TwinaxVolume {
    pub level: LanTrace,
    pub sample: u64,
    /// Lines seen, by kind.
    pub seen: BTreeMap<String, u64>,
    /// Each station's last answer, by the block, station, mode and poll that drew it.
    pub last: BTreeMap<String, String>,
    /// Lines not printed, by kind.
    pub held: BTreeMap<String, u64>,
}

/// The twinax card's lines begin with this tag, whichever card it is.
pub const TWINAX_TAG: &str = "2661| ";

impl TwinaxVolume {
    pub fn new(level: LanTrace) -> TwinaxVolume {
        TwinaxVolume { level, sample: 8, seen: BTreeMap::new(), last: BTreeMap::new(), held: BTreeMap::new() }
    }

    /// A poll line's poll (the block, station, mode and poll) and its answer (the status and
    /// what the station said); `None` for any other line.
    fn poll(text: &str) -> Option<(String, String)> {
        let body = after_step(text.strip_prefix(TWINAX_TAG)?)?.strip_prefix("line: ")?;
        let (head, note) = body.split_once(": ")?;
        let polled = ["poll ", "ring poll ", "ring status poll ", "ring watch "].iter().any(|p| note.starts_with(p)) || note == "no station" || note == "no poll response";
        if !polled {
            return None;
        }
        let (at, status) = head.rsplit_once(" status ").unwrap_or((head, ""));
        let (what, answer) = note.rsplit_once(": ").unwrap_or((note, ""));
        Some((format!("{at}: {what}"), format!("{status}: {answer}")))
    }

    /// True: print the line.  False: it is held back and counted.
    pub fn admit(&mut self, text: &str) -> bool {
        if self.level == LanTrace::Verbose {
            return true;
        }
        let Some((poll, answer)) = Self::poll(text) else { return true };
        let kind = trace_kind(text, 12);
        let seen = self.seen.entry(kind.clone()).or_insert(0);
        *seen += 1;
        if self.level == LanTrace::Quiet {
            let first = *seen <= self.sample;
            let changed = self.last.get(&poll) != Some(&answer);
            if changed {
                self.last.insert(poll, answer);
            }
            if first || changed {
                return true;
            }
        }
        *self.held.entry(kind).or_insert(0) += 1;
        false
    }

    /// The end-of-run account of what was held back, most frequent kind first.
    pub fn report_lines(&self, top: usize) -> Vec<String> {
        if self.held.is_empty() {
            return Vec::new();
        }
        let total: u64 = self.held.values().sum();
        let mut out = vec![format!(
            "-- [log] twinax_trace = {}: {total} twinax poll line(s) not printed, by kind ({}; twinax_trace = \"verbose\" prints every one)",
            self.level,
            if self.level == LanTrace::Silent { "none of them printed".to_string() } else { format!("the first {} of each kind and every changed answer were printed", self.sample) }
        )];
        let mut ranked: Vec<(&String, &u64)> = self.held.iter().collect();
        ranked.sort_by(|a, b| b.1.cmp(a.1).then_with(|| a.0.cmp(b.0)));
        for (kind, n) in ranked.iter().take(top) {
            out.push(format!("   x{n:<8} {kind}"));
        }
        if ranked.len() > top {
            let rest: u64 = ranked[top..].iter().map(|(_, n)| **n).sum();
            out.push(format!("   ... and {} more kind(s), {rest} line(s)", ranked.len() - top));
        }
        out
    }
}


/// `[log] lan_trace` in the state file: its name.
impl solstice_formats::state::State for LanTrace {
    fn put(&self, w: &mut solstice_formats::state::Writer) {
        w.str(self.name());
    }
    fn get(r: &mut solstice_formats::state::Reader) -> Result<Self, solstice_formats::state::StateError> {
        let name = r.str()?;
        name.parse().map_err(|_| r.error("not a [log] lan_trace level"))
    }
}
solstice_formats::state_struct!(RateLimit { burst, window, shown, held, held_total, passed });
solstice_formats::state_struct!(BusEvents {
    stop_on_dma_crossing, trace_commands, raised_seen, halted, halts, declines, decline_detail, traces, inputs,
    inputs_refused, inputs_held, discards, fills, panels_written, system_available, station_available, log, lan_limit,
    lan_operational_step, lan_unmodelled_told, unbound_writes
} skip { panel_seen = PanelSeen::BLANK });

impl Bus {
    /// What the system's view of the bus learned in the run: the drives' media, the samples,
    /// the LAN's facts.  The topology and the units are the declaration's.
    pub fn save_state(&self, w: &mut solstice_formats::state::Writer) {
        w.put(&self.optical);
        w.put(&self.tape);
        w.bool(self.live);
        w.put(&self.lan);
        w.put(&self.lan_io);
        w.put(&self.io);
    }

    pub fn load_state(&mut self, r: &mut solstice_formats::state::Reader) -> Result<(), solstice_formats::state::StateError> {
        self.optical = r.get()?;
        self.tape = r.get()?;
        self.live = r.bool()?;
        self.lan = r.get()?;
        self.lan_io = r.get()?;
        self.io = r.get()?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `n` sent and `n` received IPv4 frames, of different sizes, to different addresses.
    fn frames(n: usize) -> Vec<String> {
        let mut out = Vec::new();
        for i in 0..n {
            out.push(format!("LAN| step {} sent {} bytes to 02:00:00:00:00:{:02x}: IPv4 {} bytes via 10.99.0.{}", 100 + i, 60 + i, i, 46 + i, 1 + i));
            out.push(format!("LAN| step {} received IPv4 {} bytes protocol 6 from 10.99.0.{} to 10.99.0.2", 200 + i, 84 + i, 1 + i));
        }
        out
    }

    #[test]
    fn kinds_collapse_frames_of_every_size_and_address() {
        let kinds: std::collections::BTreeSet<String> = frames(20).iter().map(|t| trace_kind(t, 7)).collect();
        assert_eq!(
            kinds.into_iter().collect::<Vec<_>>(),
            vec!["LAN| received IPv4 <n> bytes protocol <n> from".to_string(), "LAN| sent <n> bytes to <mac>: IPv4 <n>".to_string()]
        );
        assert_eq!(
            trace_kind("LAN| step 9 sent 42 bytes to ff:ff:ff:ff:ff:ff: ARP who-has 10.99.0.1", 7),
            trace_kind("LAN| step 12 sent 42 bytes to 02:00:00:00:00:01: ARP who-has 10.1.2.3", 7)
        );
        assert_eq!(trace_kind("LAN| step 3 sent 60 bytes to 02:00:00:00:00:01 via SAP aa type 0800", 7), "LAN| sent <n> bytes to <mac> via SAP");
        assert_eq!(trace_kind("LAN| step 4 ARP cache op 0x01 for 10.99.0.1", 7), "LAN| ARP cache op <hex> for <ip>");
        assert_eq!(trace_kind("LAN| step 4 parameters set: 0a0b=01", 7), "LAN| parameters set: 0a0b=01");
        assert_eq!(trace_kind("LAN| step 4 status 0a0b -- up", 7), "LAN| status <hex> -- up");
    }

    /// The CISC 2617's lines are budgeted as the RISC port's: its per-frame `ACME|` lines and
    /// its `LAN|` requests, a loss it marks printed whatever the level.
    #[test]
    fn the_log_volume_governs_the_2617s_acme_lines_too() {
        let mut silent = LogVolume::new(LanTrace::Silent);
        assert!(silent.budgeted("ACME| step 9 frame in, 60 bytes from 020000000001: 46 bytes up on connection 5"));
        assert!(!silent.admit("ACME| step 9 frame in, 60 bytes from 020000000001: 46 bytes up on connection 5"));
        for t in ["ACME| ! step 9 a datagram for the system and no connection to take it: dropped", "ACME| no wire: a frame of 60 bytes dropped"] {
            assert!(silent.admit(t), "{t}");
        }
        assert_eq!(silent.held.values().sum::<u64>(), 1);
    }

    /// A printer that answers every status poll alike: past the first 8 only a changed answer
    /// is printed, a return to an earlier one too; the card's other lines, and the 2507's line,
    /// are printed whatever the level.
    #[test]
    fn the_twinax_volume_prints_a_changed_answer_and_counts_the_same_one() {
        let poll = |step: u64, station: u8, k: u8| format!("2661| step {step} line: block 055a0 station {station:02x} mode 00 status 00: ring status poll 30: 00 {k:02x}");
        let mut quiet = TwinaxVolume::new(LanTrace::Quiet);
        let printed = (0..1000u64).filter(|&n| quiet.admit(&poll(n, 1, 0x10))).count();
        assert_eq!(printed, 8);
        assert!(quiet.admit(&poll(1000, 1, 0x00)), "not ready");
        assert!(!quiet.admit(&poll(1001, 1, 0x00)));
        assert!(quiet.admit(&poll(1002, 1, 0x10)), "ready again: an answer other than the last");
        assert!(!quiet.admit(&poll(1003, 1, 0x10)));
        assert!(quiet.admit(&poll(1004, 2, 0x10)), "another station's first answer");
        // many changing answers: every change is printed, no limit
        let changes = (0..200u64).filter(|&n| quiet.admit(&poll(2000 + n, 3, n as u8))).count();
        assert_eq!(changes, 200);
        assert_eq!(quiet.held.values().sum::<u64>(), 1000 - 8 + 2);
        for t in [
            "2661| step 5 request 00000001 ended, status 00000000, reply 00",
            "2661| step 5 line: block 055a0 station 01 mode 01 status 00: 3 frames 0000 1111 2222",
            "2661| step 5 line: block 055a0 station 01 mode 06 status 00: activate write: 12 bytes from 01000, block 00",
            "2507| line: slot 6 port 0 nobody is at the far end",
            "2507| step 9 line: slot 6 port 0 a frame comes in, 12 bytes",
            "LAN| step 5 sent",
        ] {
            let mut silent = TwinaxVolume::new(LanTrace::Silent);
            assert!(silent.admit(t), "{t}");
        }
        let mut silent = TwinaxVolume::new(LanTrace::Silent);
        assert!(!silent.admit(&poll(1, 1, 0x10)));
        let mut verbose = TwinaxVolume::new(LanTrace::Verbose);
        assert!((0..100u64).all(|n| verbose.admit(&poll(n, 1, 0x10))));
        let report = quiet.report_lines(4);
        assert_eq!(report[0], "-- [log] twinax_trace = quiet: 994 twinax poll line(s) not printed, by kind (the first 8 of each kind and every changed answer were printed; twinax_trace = \"verbose\" prints every one)");
        assert!(report[1].starts_with("   x994"), "{}", report[1]);
    }

    #[test]
    fn the_log_volume_prints_the_first_of_each_kind_and_counts_the_rest() {
        let mut silent = LogVolume::new(LanTrace::Silent);
        let admitted: Vec<bool> = frames(20).iter().map(|t| silent.admit(t)).collect();
        assert!(admitted.iter().all(|a| !a));
        assert_eq!(silent.held.values().sum::<u64>(), 40);
        assert_eq!(silent.held.len(), 2);
        let mut quiet = LogVolume::new(LanTrace::Quiet);
        let n = frames(20).iter().filter(|t| quiet.admit(t)).count();
        assert_eq!(n, 16, "the first 8 of each of the two kinds");
        assert_eq!(quiet.held.values().copied().collect::<Vec<_>>(), vec![12, 12]);
        let mut verbose = LogVolume::new(LanTrace::Verbose);
        assert!(frames(20).iter().all(|t| verbose.admit(t)));
        assert!(verbose.held.is_empty());
        // a failure, a line naming no step, and another prefix are printed whatever the level
        for t in ["LAN| ! step 5 a frame was dropped", "LAN| the port's policy", "WS| step 5 a write"] {
            assert!(!silent.budgeted(t), "{t}");
            assert!(silent.admit(t), "{t}");
        }
        let report = quiet.report_lines(24);
        assert_eq!(report[0], "-- [log] lan_trace = quiet: 24 LAN port trace line(s) not printed, by kind (the first 8 of each kind were printed in full; lan_trace = \"verbose\" prints every one)");
        assert_eq!(report[1], "   x12       LAN| received IPv4 <n> bytes protocol <n> from");
        let mut limit = RateLimit::default();
        for _ in 0..6 {
            assert_eq!(limit.admit(), Some(String::new()));
        }
        assert_eq!(limit.admit(), None);
        assert_eq!(limit.report_lines(), vec!["   LAN events held back by the rate limit (6 in 60 s): 1 of 7; the LAN port's summary counts every link change"]);
    }

    /// The hardware numbers its system buses from 1, and the console candidate V4R1 accepts is
    /// on bus 1: the hardware environment's I/O VPD names the bus 1, and the window and the
    /// interrupt source follow; the simulator environment's system numbers its own bus 0.
    #[test]
    fn the_hardware_environment_presents_system_bus_1_and_the_simulator_0() {
        use solstice_environment::placement::HardwareIoVpd;
        assert_eq!(system_bus(MachineEnvironment::Hardware), 1);
        assert_eq!(system_bus(MachineEnvironment::Simulator), 0);
        let vpd = HardwareIoVpd { bus: u16::from(system_bus(MachineEnvironment::Hardware)) }.to_bytes();
        assert_eq!(&vpd[0x74..0x76], &[0, 1], "the copper-bus entry names bus 1");
        assert_eq!(solstice_bus::SpdBus::new(1).xirr(), 0x10_0010, "the interrupt source carries the bus at bits 4..");
        assert_eq!(solstice_bus::wire::VioAddress::compose(1, 0x30_0000), 0x8010_0001_0030_0000, "the register window names it");
    }

    #[test]
    fn the_iop_lines_shown_and_the_reasons_the_prompt_gives() {
        assert!(iop_line_shown("IOP| step 1234 activate -> activation id 7"));
        assert!(iop_line_shown("IOP| step 9 the guest answered exchange 3"));
        assert!(!iop_line_shown("IOP| step 9 auto-send handed to the bus"));
        assert!(!iop_line_shown("IOP| activate -> activation id 7"));
        assert!(!iop_line_shown("WS| step 9 activate -> activation id"));
        assert_eq!(unavailable_reason("UNBIND on LU 0"), Some("varied off"));
        assert_eq!(unavailable_reason("DACTLU"), Some("deactivated"));
        assert_eq!(unavailable_reason("station down (ResAlt)"), Some("station down"));
        assert_eq!(unavailable_reason("ACTLU"), None);
        let d = DiskUnit { image: "dasd0.img".into(), model: "6607-050".into(), sectors: 0x7D0000, fresh: false, address: 0x0101 };
        assert_eq!(d.megabytes(), 4062);
    }

    #[test]
    fn the_retract_answer_is_the_word_the_controller_takes_null_by_default() {
        assert_eq!(ControllerPolicy::default().retract_answer.to_string(), "null");
        assert_eq!([RetractAnswer::None, RetractAnswer::Record].map(|a| a.to_string()), ["none", "record"]);
    }

    #[test]
    fn the_load_source_disk_is_the_flagged_unit_not_the_first() {
        let unit = |address: u16| DiskUnit { image: format!("d{address:x}"), model: "6607-050".into(), sectors: 0x7D0000, fresh: false, address };
        let mut bus = Bus::new(Topology::default());
        bus.disks = DiskSet { units: vec![unit(0x0101), unit(0x0102)], load_source: 1 };
        assert_eq!((bus.disk().map(|d| d.address), bus.load_source_index()), (Some(0x0102), 1));
        let lines = bus.disks.power_on_lines();
        assert!(lines[1].starts_with("-- BUS: disk unit 6607-050 at 0x0102 (the load source), image d102,"), "{lines:?}");
        assert!(lines[0].starts_with("-- BUS: disk unit 6607-050 at 0x0101, image d101,"), "{lines:?}");
        bus.disks.load_source = 0;
        assert_eq!((bus.disk().map(|d| d.address), bus.load_source_index()), (Some(0x0101), 0));
        bus.disks.units.truncate(1);
        assert_eq!(bus.disks.power_on_lines(), ["-- BUS: disk unit 6607-050, image d101, 0x7d0000 sectors x 520 B = 4062 MiB"]);
    }

    // -- the LAN port's events --------------------------------------------------------------

    const DOWN: &str = "LAN| ! step 100 the link is down: the interface sol0 is down; the adapter finds it at its next transmits (3 in a \
                        row fail it)";
    const UP: &str = "LAN| step 900 the link is up again (800 steps down)";
    const UP_FAILED: &str = "LAN| step 900 the link is up again (800 steps down); the adapter stays failed until the system restarts the \
                             line (reopens its connection to the LLC layer)";
    const FAILED: &str = "LAN| ! step 300 the adapter failed (3 transmits in a row lost carrier): 0x00000019 to the MAC layer's \
                          connections [4, 5]; the port sends and receives nothing until the system restarts the line";
    const ENDED: &str = "LAN| ! step 5 the wire's reader ended: end of file: no frame arrives from it now (tap sol0)";
    const OPERATIONAL: &str = "LAN| step 40 status to the host on connection 3: 0018 -- the port is operational";
    const FUNCTION: &str =
        "LAN| step 40 status to the host on connection 2: 0018 -- the port is operational (the LLC layer's function connection)";
    const FRAME: &str = "LAN| step 41 sent 60 bytes to ff:ff:ff:ff:ff:ff: ARP who-has 10.0.0.1";
    const FORWARDING: &str = "LAN| ! step 50 IP forwarding was turned on (parameter 0x0308 = 1): the LAN port does not model forwarding; \
                              datagrams for other hosts are dropped";
    const PROXY: &str = "LAN| ! step 51 a proxy-ARP list was set (parameter 0x030f: 10.1.0.0/255.255.0.0): the LAN port does not model \
                         proxy ARP; it answers ARP only for the system's interfaces on the line";
    const OTHER: &str = "LAN| ! step 52 other local addresses were named (parameters 0x030a/0x030b: 10.77.0.1/255.255.255.255): the LAN \
                         port does not model them; it answers ARP and takes datagrams only for the line's interfaces (parameter 0x0309)";
    const MODE_SET: &str = "LAN| step 60 the line's duplex and speed are set: DUPLEX *HALF, LINESPEED 10M -- reported to the system as \
                            half duplex at 10 Mbps (only reported: the port moves frames as fast as it can, whatever the line names)";
    const MODE_CHANGED: &str = "LAN| step 61 the line's duplex and speed changed: DUPLEX *FULL, LINESPEED 100M (was DUPLEX *HALF, \
                                LINESPEED 10M) -- reported to the system as full duplex at 100 Mbps (only reported: the port moves \
                                frames as fast as it can, whatever the line names)";

    fn again(conn: u32) -> String {
        format!("LAN| step 1200 status to the host on connection {conn}: 0018 -- the port is operational again")
    }

    /// The lines handed in at the host time `t`, as the system takes them: the events told and the
    /// `lan` fact after every change, held back or not.
    struct Port {
        ev: BusEvents,
        fact: LanFact,
        events: Vec<String>,
        changes: usize,
    }

    impl Port {
        fn new() -> Port {
            let mac = crate::ethernet::parse_mac("02:00:35:27:23:01").unwrap();
            let fact = LanFact { tap: Some("sol0".into()), mac, link: Link::Up, adapter: Adapter::Working, wire: WireReader::Reading };
            Port { ev: BusEvents::new(false, LanTrace::Quiet), fact, events: Vec::new(), changes: 0 }
        }

        fn line(&mut self, text: &str, t: f64) -> bool {
            let Some(told) = self.ev.lan_line(text, t) else { return false };
            if let Some(change) = told.change {
                change(&mut self.fact);
                self.changes += 1;
            }
            self.events.extend(told.event);
            true
        }
    }

    #[test]
    fn each_link_change_is_a_lan_event_and_the_fact_follows() {
        let mut p = Port::new();
        let told: Vec<bool> = [FRAME, DOWN, FAILED, UP_FAILED, &again(3), &again(4), ENDED].iter().map(|l| p.line(l, 1000.0)).collect();
        assert_eq!(told, [false, true, true, true, true, true, true], "a frame is not an event; the second restart line is one, untold");
        assert_eq!(p.events.len(), 5);
        assert!(p.events[0].starts_with("The link is down: the interface sol0 is down;"));
        assert!(p.events[1].starts_with("The adapter failed (3 transmits in a row lost carrier):"));
        assert!(p.events[2].starts_with("The link is up again (800 steps down); the adapter stays failed"));
        assert_eq!(p.events[3], "The line is operational again: the port restarted");
        assert!(p.events[4].starts_with("The wire's reader ended: end of file: no frame arrives"));
        assert_eq!((p.fact.link, p.fact.adapter, p.fact.wire), (Link::Up, Adapter::Working, WireReader::Ended), "link up wire ended");
    }

    #[test]
    fn a_vary_on_is_one_operational_event_not_one_per_connection() {
        let mut p = Port::new();
        for l in [FUNCTION, OPERATIONAL, UP] {
            p.line(l, 1000.0);
        }
        assert_eq!(p.events, ["The line is operational: the port said so on connection 3", "The link is up again (800 steps down)"]);
    }

    #[test]
    fn what_the_port_does_not_model_is_one_event_per_kind_and_changes_no_fact() {
        let mut p = Port::new();
        for l in [FORWARDING, PROXY, OTHER, &FORWARDING.replace("50", "90"), PROXY, OTHER] {
            assert!(p.line(l, 1000.0));
        }
        assert_eq!(
            p.events,
            [
                "IP forwarding was turned on (parameter 0x0308 = 1): the LAN port does not model forwarding; datagrams for other hosts are \
                 dropped"
                    .to_string(),
                format!("A{}", PROXY.split("step 51 a").nth(1).unwrap()),
                format!("O{}", OTHER.split("step 52 o").nth(1).unwrap()),
            ]
        );
        assert_eq!(p.changes, 0, "no change to the lan fact: nothing published");
    }

    #[test]
    fn the_lines_duplex_and_speed_are_an_event_when_set_and_when_changed() {
        let mut p = Port::new();
        p.line(MODE_SET, 1000.0);
        p.line(MODE_CHANGED, 1000.0);
        assert_eq!(p.events.len(), 2);
        assert!(p.events[0].starts_with("The line's duplex and speed are set: DUPLEX *HALF, LINESPEED 10M -- reported to the system as half duplex at 10 Mbps"));
        assert!(p.events[1].starts_with("The line's duplex and speed changed: DUPLEX *FULL"));
        assert_eq!(p.changes, 0, "no change to the lan fact");
    }

    #[test]
    fn the_frames_are_not_events() {
        let mut p = Port::new();
        for _ in 0..20 {
            assert!(!p.line(FRAME, 1000.0));
        }
        assert!(p.events.is_empty());
    }

    #[test]
    fn a_flapping_link_is_rate_limited_and_the_held_ones_are_counted() {
        let mut p = Port::new();
        p.ev.lan_limit = RateLimit { burst: 4, window: 60.0, ..RateLimit::default() };
        let mut t = 1000.0;
        for _ in 0..10 {
            // ten downs and ten ups within the minute
            p.line(DOWN, t);
            p.line(UP, t);
            t += 1.0;
        }
        assert_eq!(p.events.len(), 4);
        assert_eq!(p.ev.lan_limit.held_total, 16);
        assert!(p.fact.link == Link::Up && p.changes == 20, "the fact follows every change regardless");
        t += 60.0;
        p.line(DOWN, t);
        assert_eq!(p.events.len(), 5);
        assert!(p.events[4].ends_with("[16 LAN event(s) before this one held back by the rate limit]"), "{}", p.events[4]);
        assert_eq!(
            p.ev.lan_limit.report_lines(),
            ["   LAN events held back by the rate limit (4 in 60 s): 16 of 21; the LAN port's summary counts every link change"]
        );
    }

    #[test]
    fn nothing_held_says_nothing_at_the_end() {
        let mut p = Port::new();
        p.line(DOWN, 1000.0);
        assert!(p.ev.lan_limit.report_lines().is_empty());
    }

    /// The service processor's panel after `displays` displays, lit with `words` (none: cleared).
    fn sp_panel(displays: u64, words: &[u32]) -> solstice_sp::Panel {
        let mut p = solstice_sp::Panel { displays, count: words.len(), ..Default::default() };
        p.words[..words.len()].copy_from_slice(words);
        p
    }

    /// Under the hardware environment the front panel follows the service processor's: each
    /// display shows its words, and the system's clear (CE 0x4b) clears it.
    #[test]
    fn the_front_panel_follows_the_service_processors_displays_and_clears() {
        let mut seen = PanelSeen::BLANK;
        assert_eq!(seen.change(&sp_panel(0, &[])), None, "a blank panel at power-on is no change");
        assert_eq!(seen.change(&sp_panel(1, &[0xC6004031])), Some(PanelChange::Show(vec![0xC6004031])));
        assert_eq!(seen.change(&sp_panel(1, &[0xC6004031])), None, "seen once");
        assert_eq!(seen.change(&sp_panel(1, &[])), Some(PanelChange::Clear), "the clear");
        assert_eq!(seen.change(&sp_panel(1, &[])), None, "a cleared panel stays cleared");
        assert_eq!(
            seen.change(&sp_panel(2, &[0xD9002740, 0x60])),
            Some(PanelChange::Show(vec![0xD9002740, 0x60])),
            "every word the display lit"
        );
    }

    /// Between two looks the panel is seen as it stands: a display and then a clear is the
    /// clear; a clear and then a display is the display.
    #[test]
    fn the_last_change_between_two_looks_is_the_one_shown() {
        let mut seen = PanelSeen::BLANK;
        seen.change(&sp_panel(1, &[0xC6004031]));
        assert_eq!(seen.change(&sp_panel(2, &[])), Some(PanelChange::Clear));
        assert_eq!(seen.change(&sp_panel(3, &[0xC6004065])), Some(PanelChange::Show(vec![0xC6004065])));
    }
}

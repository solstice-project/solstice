//! The machine directory: what one machine keeps between its IPLs.
//!
//! `solstice init DIR` makes it; every `solstice boot DIR` IPLs it:
//!
//! ```text
//!     DIR/chassis.toml    the machine's declaration (the built-in reference 9401-150 or the file
//!                         `init --chassis` named, with what init's flags change), its first key
//!                         the machine format ([`config::MACHINE_FORMAT`]).  A boot reads it and
//!                         never rewrites it.
//!     DIR/storage/        what the hardware stores:
//!         dasd0.qcow2     the DASD image of disk unit 1: blank at `init`, then whatever the
//!                         guest writes to it.  Each [disk_unit.N] names its image; `init` names
//!                         unit N's storage/dasd<N-1>.qcow2.  The unit `load_source = true` flags
//!                         is the load source.
//!         sp-nvram.json   the service processor's non-volatile store: the records the system
//!                         writes to it (serial number, machine type, unique identifier, the
//!                         load-source disk, the system unit's VPD), kept as each is written,
//!                         the control panel's IPL type and keylock (`init`: D, manual), and the
//!                         battery clock's offset from the host's clock as the system last set it.  At
//!                         `init` it holds the serial number and unique identifier given, or
//!                         chosen at random, as a machine leaves the factory with them; with
//!                         --factory-blank, neither (the service tools then ask for both).
//!         mfiop-2507.nvram  a B10's 2507 on its own code: the card's nonvolatile storage,
//!                         as its code last stored it ([`mfiop_nvram`]).
//!         panel-2507.mem  that card's control panel: the two bytes its battery keeps (how
//!                         the system last came on, and the IPL type) ([`panel_memory`]).
//!         snapshots/      the snapshots taken of the machine; resume.state and resume.json,
//!                         what `init --from` unpacks for `boot --resume`.
//!     DIR/printers/P.S/   each job the printer at P.S printed (`init` declares a 3812-1 at 3.0).
//!     DIR/cache/media/    the media a boot fetched by URL, and the discs it decompressed, by content.
//! ```
//!
//! Each boot is a session of the machine's, written into a directory of its own from the start,
//! `DIR/sessions/<its start time>/` (operator.log, trace.log, events.jsonl, the configuration
//! banner `config`); DIR/sessions/current names the last ([`crate::session`]).

use std::net::IpAddr;
use std::path::{Path, PathBuf};

use solstice_formats::json;
use solstice_media::medium::absolute;

use solstice_formats::toml::{self, Table, Value};

use crate::chassis::{self, ChassisError};
use crate::config::{self, ChassisConfig, ConfigError, DiskUnit, LanMode, LanSection, Part, PROGRAM};
use crate::dasd::{self, DasdError};
use crate::ethernet;
use crate::session;
use crate::topology::UnitKey;
use crate::twinax::{self, Station};
use crate::twinax_controller::{self, Keymap};
use crate::work_station::{self, WorkStation};
use solstice_machine_impi::s38_wsc::StationKey;

pub const CHASSIS_FILE: &str = "chassis.toml";
/// What the hardware stores, in the machine directory: the DASD images, the service processor's
/// store, the snapshots and the state a resume begins from.
pub const STORAGE: &str = "storage";
/// A System/38's diskette magazine drive, in `storage/`: `diskettes/<position>-<VOL>.img`.
pub const S38_DISKETTES: &str = "diskettes";
/// What the printers printed, in the machine directory: `printers/P.S/` for the printer at P.S.
pub const PRINTERS: &str = "printers";

/// `DIR/storage`.
pub fn storage(machine: &Path) -> PathBuf {
    machine.join(STORAGE)
}

/// `DIR/storage/lan-2617.rom`: the 2617 LAN IOP's own ROM, from the user's install tape
/// (`init --lan-code-from TAP`).  With it the card runs its own code.
pub fn lan_rom(machine: &Path) -> PathBuf {
    storage(machine).join(LAN_ROM_FILE)
}

/// The 2617's ROM in the machine's storage.
pub const LAN_ROM_FILE: &str = "lan-2617.rom";

/// The 2617's ROM in the install tape's catalog of card code.
pub const LAN_ROM_LOAD: u32 = 0xA100_07ED;

/// `DIR/storage/mfiop-2507.rom`: a 9404 B10's 2507 MFIOP's ROM image, the user's own (`init
/// --mfiop-rom FILE`), for `[mfiop] rom = "image"`.  The card needs none: undeclared, the
/// emulator stands in for its ROM.
pub fn mfiop_rom(machine: &Path) -> PathBuf {
    storage(machine).join(MFIOP_ROM_FILE)
}

pub const MFIOP_ROM_FILE: &str = "mfiop-2507.rom";
/// The 2507's ROM image and the B10 control panel's firmware are this long.
pub const MFIOP_ROM_LEN: usize = 0x1_0000;
pub const PANEL_ROM_LEN: usize = 0x2000;

/// `DIR/storage/panel-b10.rom`: the B10 control panel's firmware, the user's own (`init
/// --panel-rom FILE`), for a panel on its firmware (`[mfiop] panel = "image"`).
pub fn panel_rom(machine: &Path) -> PathBuf {
    storage(machine).join(PANEL_ROM_FILE)
}

pub const PANEL_ROM_FILE: &str = "panel-b10.rom";

/// `DIR/storage/model-unique-lic.tap`: the stand-in for a 9404 B10's model-unique LIC tape that
/// `init` composes (`solstice_media::mulic_standin`), for the operator to load when Restore LIC
/// asks for the tape (A6xx 6051).  The tape that came with a B10 serves as well.
pub fn mulic_standin(machine: &Path) -> PathBuf {
    storage(machine).join(MULIC_STANDIN_FILE)
}

pub const MULIC_STANDIN_FILE: &str = "model-unique-lic.tap";

/// `DIR/storage/mfiop-2507.nvram`: the 2507's nonvolatile storage when the card runs its own
/// code, its 512 four-bit cells one to a byte (bank 1, the card's record, then bank 2, the
/// system's), written each time the card's code stores it.  Missing, the card is built with
/// its record and the system's from the machine's own (its serial, type and model).
pub fn mfiop_nvram(machine: &Path) -> PathBuf {
    storage(machine).join(MFIOP_NVRAM_FILE)
}

pub const MFIOP_NVRAM_FILE: &str = "mfiop-2507.nvram";

/// `DIR/storage/panel-2507.mem`: the two bytes of the 2507's control panel that its battery
/// keeps (how the system last came on, and the IPL type), written when they change.  Missing,
/// the panel starts as one whose storage holds nothing (IPL type A).
pub fn panel_memory(machine: &Path) -> PathBuf {
    storage(machine).join(PANEL_MEMORY_FILE)
}

pub const PANEL_MEMORY_FILE: &str = "panel-2507.mem";

/// `DIR/storage/sp-nvram.json`: the service processor's store.
pub fn nv_store(machine: &Path) -> PathBuf {
    storage(machine).join(chassis::NV_FILE)
}

/// The machine's type: the one its service processor's store holds, else (a store missing,
/// unreadable or factory blank) the one `init` gives a machine of `model`
/// ([`config::CiscModel::machine_type`], [`chassis::machine_type`]).
pub fn machine_type(machine: &Path, model: &str) -> String {
    chassis::read_nv(&nv_store(machine))
        .ok()
        .and_then(|records| chassis::describe_nv(&records).into_iter().find(|(k, v)| *k == "type" && !v.is_empty()).map(|(_, v)| v))
        .unwrap_or_else(|| config::CiscModel::of(model).map_or_else(|| chassis::machine_type(model), config::CiscModel::machine_type).to_string())
}

/// Like [`machine_type`], scoped by `image` so a factory-blank RISC machine whose custom model
/// string matches a CISC model name falls back to [`chassis::machine_type`] rather than
/// [`config::CiscModel::machine_type`].
pub fn machine_type_for(machine: &Path, image: solstice_environment::cisc::ImageKind, model: &str) -> String {
    chassis::read_nv(&nv_store(machine))
        .ok()
        .and_then(|records| chassis::describe_nv(&records).into_iter().find(|(k, v)| *k == "type" && !v.is_empty()).map(|(_, v)| v))
        .unwrap_or_else(|| {
            if image.is_cisc() {
                config::cisc_machine_type(model)
            } else {
                chassis::machine_type(model)
            }
            .to_string()
        })
}

/// `cache/media`, under the directory.
pub fn media_cache() -> PathBuf {
    Path::new(session::CACHE).join("media")
}

/// A machine directory that cannot be made or read; the message names it and why.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MachineDirError(pub String);

impl std::fmt::Display for MachineDirError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for MachineDirError {}

impl From<ConfigError> for MachineDirError {
    fn from(e: ConfigError) -> Self {
        MachineDirError(e.0)
    }
}

impl From<DasdError> for MachineDirError {
    fn from(e: DasdError) -> Self {
        MachineDirError(e.0)
    }
}

impl From<ChassisError> for MachineDirError {
    fn from(e: ChassisError) -> Self {
        MachineDirError(e.message().to_string())
    }
}

fn refuse<T>(message: String) -> Result<T, MachineDirError> {
    Err(MachineDirError(message))
}

fn shown(p: &Path) -> String {
    p.display().to_string()
}

/// One declared disk unit and the file it is: its index among the units (by unit number),
/// its resource key, its "CCIN-model", and its image (absolute).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiskImage {
    pub index: usize,
    pub key: UnitKey,
    pub unit: String,
    pub image: String,
}

/// A machine's disk units in declaration order, and which of them is the load source: the unit
/// the declaration flags, else the first.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiskSet<T> {
    pub units: Vec<T>,
    /// The load source's place in `units`.
    pub load_source: usize,
}

impl<T> Default for DiskSet<T> {
    fn default() -> Self {
        DiskSet { units: Vec::new(), load_source: 0 }
    }
}

impl<T> DiskSet<T> {
    /// The load-source unit; `None` only in a set of no units.
    pub fn load_source_unit(&self) -> Option<&T> {
        self.units.get(self.load_source)
    }

    /// Each unit made into another, in order, the load source the same; the first failure is
    /// the answer.
    pub fn try_map<U, E>(&self, f: impl FnMut(&T) -> Result<U, E>) -> Result<DiskSet<U>, E> {
        Ok(DiskSet { units: self.units.iter().map(f).collect::<Result<_, _>>()?, load_source: self.load_source })
    }
}

/// Every disk unit the chassis declares with its image, by unit number; a relative image is
/// relative to the chassis file (`base` when the declaration is not a file yet).
pub fn dasd_image_paths(chassis: &ChassisConfig, base: &Path) -> DiskSet<DiskImage> {
    let base = chassis.base(base);
    let units = chassis
        .disk_units
        .iter()
        .enumerate()
        .map(|(n, u)| DiskImage {
            index: n,
            key: u.key(),
            unit: u.unit(),
            image: shown(&config::resolve(&u.image, &base)),
        })
        .collect();
    DiskSet { units, load_source: chassis.disk_units.iter().position(|u| u.load_source).unwrap_or(0) }
}

/// Why an A, B or C IPL is refused when the load source's DASD image carries no licensed internal
/// code (no initialization record) and another disk unit's does: a D install writes the code to
/// the disk the system picks -- one that already carries it, else unit 1 (controller 1,
/// device 1), whichever unit is flagged -- and `load_source` must name that disk.  `None`
/// otherwise.
pub fn load_source_elsewhere(chassis: &ChassisConfig, images: &DiskSet<DiskImage>, ipl_type: &str) -> Option<String> {
    let flagged = images.load_source_unit()?;
    if dasd::initialized(&flagged.image) {
        return None;
    }
    let (_, other) = images.units.iter().enumerate().find(|(n, d)| *n != images.load_source && dasd::initialized(&d.image))?;
    let number = |d: &DiskImage| chassis.disk_units[d.index].number;
    Some(format!(
        "an IPL type {ipl_type} reads the licensed internal code from the load source, [disk_unit.{}] ({}), which carries none \
         (no initialization record at sector 0); [disk_unit.{}] ({}) carries it.  A type D install writes the licensed \
         internal code to the disk the system picks, not to the declared load source -- declare the disk it is on the load \
         source: load_source = true in [disk_unit.{}] (`{PROGRAM} init DIR --load-source {}` for a new machine)",
        number(flagged),
        flagged.image,
        number(other),
        other.image,
        number(other),
        number(other)
    ))
}

/// The refusal of `init` to remake the machine in `directory` while an instance of it holds its
/// lock, naming the instance's process; `None` when none does.
pub(crate) fn in_use(directory: &Path) -> Option<MachineDirError> {
    let who = crate::snapshot::running_pid(directory)?;
    let pid = who.strip_prefix("pid ").and_then(|rest| rest.split_whitespace().next()).unwrap_or("?");
    Some(MachineDirError(format!("{} is in use (pid {pid}): the machine cannot be changed while it runs", shown(directory))))
}

/// Why a running machine holds one of the directory's DASD images, or `None`.
fn held(directory: &Path) -> Option<String> {
    let storage = storage(directory);
    let mut names: Vec<String> = std::fs::read_dir(&storage)
        .map(|rd| rd.filter_map(|e| e.ok()).map(|e| e.file_name().to_string_lossy().to_string()).collect())
        .unwrap_or_default();
    names.sort();
    for name in names {
        if name.ends_with(".img") || name.ends_with(&format!(".{}", crate::config::DASD_IMAGE_EXTENSION)) {
            let image_lock = dasd::lock_path(&shown(&storage.join(&name)));
            if Path::new(&image_lock).exists() {
                return Some(format!("a running machine holds its DASD image ({image_lock} exists)"));
            }
        }
    }
    None
}

/// What `init` made.
#[derive(Clone, Debug, PartialEq)]
pub struct Made {
    pub directory: String,
    pub chassis: String,
    /// Every disk unit's image, by unit number.
    pub images: Vec<DiskImage>,
    pub store: Option<String>,
    pub store_info: Vec<(&'static str, String)>,
    /// What `init` chose at random ("serial number", "system unique ID").
    pub chosen: Vec<&'static str>,
    pub media: String,
    /// A CISC machine's load-source disk: blank, or the factory disk (`--factory-from`).
    pub load_source: Option<LoadSourceMade>,
    /// A B10's stand-in model-unique LIC tape, composed: its file, and the file's name on it.
    pub mulic_standin: Option<(String, String)>,
    /// A System/38 toy machine's image file, as the declaration names it.
    pub s38_image: Option<String>,
    /// A System/38's diskette magazine drive, `storage/diskettes/`, made empty.
    pub s38_diskettes: Option<String>,
}

/// What `init` made of a CISC machine's load-source disk.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LoadSourceMade {
    /// Blank: Restore LIC formats it, and on `model` asks for the model-unique LIC tape or not.
    Blank { model: String, asks_mulic: bool },
    /// The factory disk of `model` (`piece`, control-store load `cs_lid`), its segment
    /// directory from the install tape's `volume` and `file`: the records written.
    Factory { model: String, piece: String, cs_lid: u32, volume: String, file: String, records: Vec<FactoryRecord> },
}

/// One factory record `init` wrote: where, how many sectors, what it is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FactoryRecord {
    pub sector: u64,
    pub sectors: usize,
    pub what: String,
}

impl LoadSourceMade {
    /// The model it was made for, as the declaration names it.
    pub fn model(&self) -> &str {
        match self {
            LoadSourceMade::Blank { model, .. } | LoadSourceMade::Factory { model, .. } => model,
        }
    }

    /// What `init` says of it: the first line, then the records indented.
    pub fn lines(&self) -> Vec<String> {
        match self {
            // a B10's install from its SAVSYS cartridge asks for the B10's own model-unique tape
            LoadSourceMade::Blank { model, asks_mulic: false } if config::CiscModel::of(model) == Some(config::CiscModel::B10) => {
                vec![format!("load source blank: Restore LIC will format it and ask for the {model}'s model-unique LIC tape (A6xx 6051): the stand-in below, or the tape that came with the machine")]
            }
            LoadSourceMade::Blank { model, .. } if matches!(config::CiscModel::of(model), Some(config::CiscModel::P02 | config::CiscModel::P03)) => {
                vec![format!("load source blank: {model} is experimental; have the matching model-unique LIC tape available if Restore LIC requests it")]
            }
            LoadSourceMade::Blank { model, asks_mulic: false } => {
                vec![format!("load source blank: Restore LIC will format it; on the {model} it asks for no model-unique LIC tape")]
            }
            LoadSourceMade::Blank { model, asks_mulic: true } => vec![format!(
                "load source blank: Restore LIC will format it and ask for the model-unique LIC tape (A6xx 6004, then A6xx 6051) -- `{PROGRAM} init DIR --model {model} --factory-from os400_v3r2master.tap --force` writes the factory load-source disk instead, and an A02 (`--model A02`) asks for no such tape"
            )],
            LoadSourceMade::Factory { model, piece, cs_lid, volume, file, records } => {
                let mut out = vec![format!("load source the factory disk of a {model} (piece {piece}, control-store load {cs_lid:08X}), from the install tape volume {volume} file {file}:")];
                out.extend(records.iter().map(|r| format!("  sector {:#07x} x{:<3} {}", r.sector, r.sectors, r.what)));
                out.push(
                    "  assumed, not taken from a real machine: the label's other bytes (zero), the install table's values (VPD record, log header), the sector headers (by analogy); the offsets and the checks are the install's own"
                        .to_string(),
                );
                out
            }
        }
    }
}

/// What `init` was asked: the machine it makes, and the edits to the declaration it starts
/// from.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct InitRequest {
    /// `--chassis FILE`: the declaration to start from, in place of the built-in chassis.
    pub chassis_file: Option<String>,
    /// `--serial`: `None` = not given (chosen at random, unless `factory_blank`).
    pub serial: Option<Given<chassis::Serial>>,
    /// `--unique-id`: `None` = not given (chosen at random, unless `factory_blank`).
    pub unique_id: Option<Given<[u8; 6]>>,
    /// `--factory-blank`: no serial number and no unique ID: the service tools ask for both.
    pub factory_blank: bool,
    /// `--any-unique-id`: the `--unique-id` given is kept even where the licensed internal code
    /// does not keep it.
    pub any_unique_id: bool,
    pub force: bool,
    pub edits: Edits,
    /// `--factory-from TAP` (the F02): the V3R2 install tape whose QFILEMCD gives the factory
    /// load-source disk its segment directory and LIC level (`solstice_media::cisc_factory`).
    pub factory_from: Option<String>,
    /// `--lan-code-from TAP` (a CISC machine with a 2617): the V3R2 install tape whose QFILEMCD
    /// carries the card's ROM; the card then runs its own code.
    pub lan_code_from: Option<String>,
    /// `--panel-rom FILE` (a B10): the user's control panel firmware, copied into the machine's
    /// storage; the 2507 then runs its own code with its panel on that firmware and not on the
    /// emulator's stand-in (`[mfiop] panel = "image"`).
    pub panel_rom: Option<String>,
    /// `--mfiop-rom FILE` (a B10): the user's 2507 ROM image, copied into the machine's storage;
    /// the card then runs on it and not on the emulator's stand-in (`[mfiop] rom = "image"`).
    pub mfiop_rom: Option<String>,
    /// `--own-code` (a B10): the cards that can run IBM's own code do, with no file of the
    /// user's: the 2507 MFIOP (`[mfiop] code = "own"`, its ROM and control panel the emulator's
    /// stand-ins) and the 6140 workstation controller (a `[twinax_controller]` at card position
    /// 2, the console its display 2.0.0, the model's printer on its cable).
    pub own_code: bool,
}

/// The changes to a machine's declaration that `init` and `config` make, as their flags give
/// them ([`apply`]).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Edits {
    pub model: Option<String>,
    pub feature: Option<String>,
    /// `--hardware-model M`: the model whose system unit the hardware environment presents
    /// (`[machine] hardware_model`; "" = the model's own).
    pub hardware_model: Option<String>,
    /// `--environment simulator|hardware`: the firmware environment the licensed internal code
    /// runs under (`[machine] environment`).
    pub environment: Option<String>,
    /// `--disk-unit N=TYPE[-MODEL]`, each: the unit's number and its "CCIN-model", added, or in
    /// place of the unit of that number.
    pub disk_units: Vec<Given<(u32, String)>>,
    /// `--load-source N`: the load-source disk unit's number.
    pub load_source: Option<Given<u32>>,
    pub main_store: Option<i64>,
    /// `--station P.S=TYPE-MODEL:PORT`, each.
    pub stations: Vec<Given<Station>>,
    /// `--station OU-UU=TYPE-MODEL:PORT`, each: a System/38's display station on the work station
    /// controller at transmit OU OU, unit address UU.
    pub work_stations: Vec<Given<WorkStation>>,
    /// `--station C.P.A[=TYPE-MODEL]:PORT`, each: an A02's or F02's display on the cable of the
    /// 2661 at card position C, cable port P, station address A, served on a terminal at PORT;
    /// the controller is declared where none is.
    pub twinax_stations: Vec<Given<twinax_controller::Station>>,
    /// `--keymap C=mac|pc|FILE`, each: how the terminals of the 2661 at card position C read
    /// their keys.
    pub keymaps: Vec<Given<(u8, Keymap)>>,
    /// `--printer P.S[=TYPE-MODEL]`, each.
    pub printers: Vec<Given<Station>>,
    /// `--ethernet TAP`: the LAN card, wired to the host interface TAP (`Some(None)`: `--ethernet
    /// ""`, no wire).
    pub ethernet: Option<Option<String>>,
    /// `--listen A[,B...]`: the addresses every socket binds.
    pub listen: Option<Given<Vec<IpAddr>>>,
    /// `--control-port N`: the control socket's port (0: any free one).
    pub control_port: Option<Given<u16>>,
    /// `--remove-station P.S`, each: the display at P.S taken off the cable.
    pub remove_stations: Vec<Given<twinax::Address>>,
    /// `--remove-printer P.S`, each: the printer at P.S taken off the cable.
    pub remove_printers: Vec<Given<twinax::Address>>,
    /// `--remove-station OU-UU`, each: the System/38's display station at OU-UU taken off.
    pub remove_work_stations: Vec<Given<StationKey>>,
    /// `--remove-station C.P.A`, each: the display at C.P.A taken off the 2661's cable, the
    /// controller with its last display.
    pub remove_twinax_stations: Vec<Given<(u8, u8, u8)>>,
    /// `--work-station-controller OU=WSC|WSCE`, each: the System/38's work station controller at
    /// transmit OU OU declared, or made the other kind, its display stations kept.
    pub work_station_controllers: Vec<Given<work_station::Controller>>,
    /// `--remove-work-station-controller OU`, each: the System/38's work station controller at
    /// transmit OU OU taken out, its display stations with it.  On an A02 or F02 its value is the
    /// 2661's card position, and the 2661 is taken out with its displays.
    pub remove_work_station_controllers: Vec<Given<u8>>,
    /// `--remove-disk-unit N`, each: disk unit N taken off the disk controller (its image left).
    pub remove_disk_units: Vec<Given<u32>>,
    /// `--remove-tape`: the tape controller and unit taken out.
    pub remove_tape: bool,
    /// `--remove-ethernet`: the LAN card taken out.
    pub remove_ethernet: bool,
}

/// A flag's value as the command line gives it, and what it reads as.  It is read once, where
/// the command line is read; a value that does not read is refused where `init` reaches its flag,
/// and every refusal names the flag as given.
#[derive(Clone, Debug, PartialEq)]
pub struct Given<T> {
    pub text: String,
    pub read: Result<T, MachineDirError>,
}

impl<T> Given<T> {
    pub fn new(text: &str, read: impl FnOnce(&str) -> Result<T, MachineDirError>) -> Given<T> {
        Given { text: text.to_string(), read: read(text) }
    }
}

impl Given<chassis::Serial> {
    /// `--serial PP-SSSSS`.
    pub fn serial(text: &str) -> Given<chassis::Serial> {
        Given::new(text, |t| Ok(chassis::Serial::parse(t)?))
    }
}

impl Given<[u8; 6]> {
    /// `--unique-id XXXXXXXXXXXX`.
    pub fn unique_id(text: &str) -> Given<[u8; 6]> {
        Given::new(text, |t| Ok(chassis::parse_unique_id(t)?))
    }
}

impl Given<(u32, String)> {
    /// `--disk-unit N=TYPE[-MODEL]`.
    pub fn disk_unit(text: &str) -> Given<(u32, String)> {
        Given::new(text, disk_unit_flag)
    }
}

impl Given<u32> {
    /// `--load-source N`.
    pub fn load_source(text: &str) -> Given<u32> {
        Given::new(text, |t| unit_number(&format!("--load-source {t}"), t))
    }

    /// `--remove-disk-unit N`.
    pub fn removed_unit(text: &str) -> Given<u32> {
        Given::new(text, |t| unit_number(&format!("--remove-disk-unit {t}"), t))
    }
}

impl Given<twinax::Address> {
    /// `flag P.S` (`--remove-station`, `--remove-printer`).
    pub fn address(flag: &str, text: &str) -> Given<twinax::Address> {
        Given::new(text, |t| twinax::parse_address(t).map_err(flag_refusal(&format!("{flag} {t}"))))
    }
}

impl Given<Vec<IpAddr>> {
    /// `--listen A[,B...]`.
    pub fn listen(text: &str) -> Given<Vec<IpAddr>> {
        Given::new(text, |t| {
            t.split(',')
                .map(|a| {
                    a.trim().parse::<IpAddr>().map_err(|_| {
                        MachineDirError(format!("--listen {t}: '{}' is not an IP address (127.0.0.1, 0.0.0.0, ::1 ...)", a.trim()))
                    })
                })
                .collect()
        })
    }
}

impl Given<u16> {
    /// `--control-port N`.
    pub fn control_port(text: &str) -> Given<u16> {
        Given::new(text, |t| {
            t.trim().parse::<u16>().map_err(|_| MachineDirError(format!("--control-port {t}: a TCP port, 1..65535, or 0 for any free one")))
        })
    }
}

impl Given<WorkStation> {
    /// `--station OU-UU=TYPE-MODEL:PORT`.
    pub fn work_station(text: &str) -> Given<WorkStation> {
        Given::new(text, work_station_flag)
    }
}

impl Given<StationKey> {
    /// `--remove-station OU-UU`.
    pub fn work_station_key(text: &str) -> Given<StationKey> {
        Given::new(text, |t| work_station::parse_key(t).map_err(flag_refusal(&format!("--remove-station {t}"))))
    }
}

impl Given<u8> {
    /// `--remove-work-station-controller OU`.
    pub fn work_station_controller(text: &str) -> Given<u8> {
        Given::new(text, |t| work_station::parse_controller_key(t).map_err(flag_refusal(&format!("--remove-work-station-controller {t}"))))
    }
}

impl Given<work_station::Controller> {
    /// `--work-station-controller OU=WSC|WSCE`.
    pub fn work_station_controller_kind(text: &str) -> Given<work_station::Controller> {
        Given::new(text, |t| {
            let shown = format!("--work-station-controller {t}");
            let Some((ou, kind)) = t.split_once('=') else {
                return Err(MachineDirError(format!("{shown}: OU=WSC or OU=WSCE (the controller's transmit OU in hex, and its kind)")));
            };
            let ou = work_station::parse_controller_key(ou).map_err(flag_refusal(&shown))?;
            let kind = match kind.trim() {
                k if k.eq_ignore_ascii_case("WSC") => work_station::Kind::Wsc,
                k if k.eq_ignore_ascii_case("WSCE") => work_station::Kind::Wsce,
                k => return Err(MachineDirError(format!("{shown}: {k:?} is no work station controller: WSC (the basic one, 20 stations) or WSCE (32)"))),
            };
            Ok(work_station::Controller { ou, kind })
        })
    }
}

impl Given<twinax_controller::Station> {
    /// `--station C.P.A[=TYPE-MODEL]:PORT`.
    pub fn twinax_station(text: &str) -> Given<twinax_controller::Station> {
        Given::new(text, twinax_station_flag)
    }
}

impl Given<(u8, u8, u8)> {
    /// `--remove-station C.P.A`.
    pub fn twinax_station_key(text: &str) -> Given<(u8, u8, u8)> {
        Given::new(text, |t| twinax_controller::parse_key(t).map_err(flag_refusal(&format!("--remove-station {t}"))))
    }
}

impl Given<(u8, Keymap)> {
    /// `--keymap C=mac|pc|FILE`.
    pub fn keymap(text: &str) -> Given<(u8, Keymap)> {
        Given::new(text, keymap_flag)
    }
}

impl Given<Station> {
    /// `--station P.S=TYPE-MODEL:PORT`.
    pub fn station(text: &str) -> Given<Station> {
        Given::new(text, station_flag)
    }

    /// `--printer P.S[=TYPE-MODEL]`.
    pub fn printer(text: &str) -> Given<Station> {
        Given::new(text, printer_flag)
    }
}

impl Given<twinax_controller::Station> {
    /// `--printer C.P.A[=TYPE-MODEL]`: a printer on a twinax controller's cable.
    pub fn twinax_printer(text: &str) -> Given<twinax_controller::Station> {
        Given::new(text, twinax_printer_flag)
    }
}

/// The firmware environment `init` declares on the built-in chassis: the hardware's
/// (`--environment simulator` declares the simulator firmware's).  A chassis file that names
/// none is the simulator's, the key's default.
pub const DEFAULT_ENVIRONMENT: config::MachineEnvironment = config::MachineEnvironment::Hardware;
/// The device a `--printer` names when it names none, and the printer `init` declares.
pub const DEFAULT_PRINTER: &str = "3812-1";
/// Where `init` declares its printer on the built-in chassis, unless `--no-printer`.
pub const DEFAULT_PRINTER_ADDRESS: &str = "3.0";
/// The LAN card `--ethernet` declares.
pub const LAN_TYPE: (&str, &str) = ("2723", "001");

/// A refusal of one flag: the flag as given, then the rule.
fn flag_refusal<E: std::fmt::Display>(flag: &str) -> impl Fn(E) -> MachineDirError + '_ {
    move |e| MachineDirError(format!("{flag}: {e}"))
}

/// The station a `--station P.S=TYPE-MODEL:PORT` names: a display at port P, switch setting S,
/// read as its `[station."P.S"]` table would be (`device`, `port`).
pub fn station_flag(text: &str) -> Result<Station, MachineDirError> {
    let flag = format!("--station {text}");
    let want = "want P.S=TYPE-MODEL:PORT -- a display at port P, switch setting S, and the TCP port of its TN5250 listener \
                (e.g. 1.0=3477-FC:2324)";
    let Some((name, rest)) = text.split_once('=') else { return refuse(format!("{flag}: {want}")) };
    let Some((device, port)) = rest.rsplit_once(':') else { return refuse(format!("{flag}: {want}")) };
    let port = port.trim();
    let Some(port) = port.parse::<i128>().ok().filter(|_| !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit())) else {
        return refuse(format!("{flag}: {want}"));
    };
    let mut row = Table::new();
    row.insert("device", Value::String(device.to_string()));
    row.insert("port", Value::Integer(port));
    twinax::station_from_table(name, &Value::Table(row)).map_err(flag_refusal(&flag))
}

/// The display station a `--station OU-UU=TYPE-MODEL:PORT` names: a System/38's display on the
/// work station controller at transmit OU OU (hex), unit address UU (decimal), read as its
/// `[work_station."OU-UU"]` table would be (`device`, `port`).
pub fn work_station_flag(text: &str) -> Result<WorkStation, MachineDirError> {
    let flag = format!("--station {text}");
    let want = "want OU-UU=TYPE-MODEL:PORT -- a System/38's display at its work station controller's transmit OU (hex), \
                unit address UU, and the TCP port of its TN5250 listener (e.g. 30-05=5251-11:2325)";
    let Some((name, rest)) = text.split_once('=') else { return refuse(format!("{flag}: {want}")) };
    let Some((device, port)) = rest.rsplit_once(':') else { return refuse(format!("{flag}: {want}")) };
    let port = port.trim();
    let Some(port) = port.parse::<i128>().ok().filter(|_| !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit())) else {
        return refuse(format!("{flag}: {want}"));
    };
    let mut row = Table::new();
    row.insert("device", Value::String(device.to_string()));
    row.insert("port", Value::Integer(port));
    work_station::from_table(name.trim(), &Value::Table(row)).map_err(flag_refusal(&flag))
}

/// The display a `--station C.P.A[=TYPE-MODEL]:PORT` names: on the cable of the 2661 at card
/// position C, cable port P, station address A, read as its `[twinax_station."C.P.A"]` table would
/// be (`device`, 3179-2 unless named, and `port`).
pub fn twinax_station_flag(text: &str) -> Result<twinax_controller::Station, MachineDirError> {
    twinax_flag(&format!("--station {text}"), text, None)
}

/// A printer on a twinax controller's cable a `--printer C.P.A[=TYPE-MODEL]` names (the
/// [`DEFAULT_PRINTER`] when no type is named, as for `--printer P.S`): it has no port, its jobs
/// go to `printers/C.P.A`.
pub fn twinax_printer_flag(text: &str) -> Result<twinax_controller::Station, MachineDirError> {
    let flag = format!("--printer {text}");
    let station = twinax_flag(&flag, text, Some(DEFAULT_PRINTER))?;
    if station.printer().is_none() {
        return refuse(format!("{flag}: {} is a display; declare it with --station {}={}:PORT", station.device(), station.name(), station.device()));
    }
    Ok(station)
}

fn twinax_flag(flag: &str, text: &str, default_device: Option<&str>) -> Result<twinax_controller::Station, MachineDirError> {
    let want = "want C.P.A[=TYPE-MODEL]:PORT for a display on the cable of the twinax controller at card position C, cable \
                port P, station address A, with the TCP port of its terminal listener (3.0.0:5270, 3.0.1=3196-A1:5271), \
                or C.P.A=TYPE-MODEL for a printer, which has no port (2.0.1=5225-1)";
    let (head, port) = match text.rsplit_once(':') {
        Some((head, port)) => (head, Some(port.trim())),
        None => (text, None),
    };
    let (name, device) = match head.split_once('=') {
        Some((name, device)) => (name, Some(device.trim())),
        None => (head, default_device),
    };
    // only a printer is named without a port
    let printer = device.is_some_and(|d| {
        let (c, m) = d.split_once('-').unwrap_or((d, ""));
        solstice_devices::twinax_printer::lookup(c, m).is_some()
    });
    if port.is_none() && !printer {
        return refuse(format!("{flag}: {want}"));
    }
    let mut row = Table::new();
    if let Some(device) = device {
        row.insert("device", Value::String(device.to_string()));
    }
    if let Some(port) = port {
        let Some(port) = port.parse::<i128>().ok().filter(|_| !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit())) else {
            return refuse(format!("{flag}: {want}"));
        };
        row.insert("port", Value::Integer(port));
    }
    twinax_controller::station_from_table(name.trim(), &Value::Table(row)).map_err(flag_refusal(flag))
}

/// The card position and keymap a `--keymap C=mac|pc|FILE` names (a file relative to the chassis
/// file, as its `keymap` key reads).
pub fn keymap_flag(text: &str) -> Result<(u8, Keymap), MachineDirError> {
    let flag = format!("--keymap {text}");
    let want = "want C=mac, C=pc or C=FILE -- the 2661 at card position C, and how its terminals read their keys";
    let Some((position, keymap)) = text.split_once('=') else { return refuse(format!("{flag}: {want}")) };
    let p = twinax_controller::POSITIONS;
    let Some(position) = position.trim().parse::<u8>().ok().filter(|c| p.contains(c)) else {
        return refuse(format!("{flag}: card position {} is not {}..{}", position.trim(), p.start(), p.end()));
    };
    match keymap.trim() {
        "" => refuse(format!("{flag}: {want}")),
        k => Ok((position, Keymap::of(k))),
    }
}

/// Whether a `--station` or `--remove-station` names a display on a 2661's cable (`C.P.A`)
/// rather than one on the built-in workstation function's (`P.S`).
pub fn names_twinax_station(text: &str) -> bool {
    text.split(['=', ':']).next().is_some_and(|name| name.matches('.').count() == 2)
}

/// Whether a `--station` or `--remove-station` names a System/38's display station (`OU-UU`)
/// rather than a twinax device (`P.S`).
pub fn names_work_station(text: &str) -> bool {
    text.split('=').next().is_some_and(|name| name.contains('-'))
}

/// The printer a `--printer P.S[=TYPE-MODEL]` names: a printer at port P, switch setting S
/// ([`DEFAULT_PRINTER`] when no device is named), its jobs into printers/P.S.
pub fn printer_flag(text: &str) -> Result<Station, MachineDirError> {
    let flag = format!("--printer {text}");
    let (name, device) = text.split_once('=').unwrap_or((text, DEFAULT_PRINTER));
    let mut row = Table::new();
    row.insert("device", Value::String(device.to_string()));
    row.insert("output", Value::String(format!("{PRINTERS}/{}", name.trim())));
    twinax::printer_from_table(name, &Value::Table(row)).map_err(flag_refusal(&flag))
}

/// The disk unit a `--disk-unit N=TYPE[-MODEL]` names: its number on the disk controller and
/// the unit as named.  The number is named, never a position: `--disk-unit TYPE` is refused with
/// the spelling that names it.  The unit is read against the machine it goes into, which a type
/// alone needs for its model ([`dasd::unit_named`]), when it is declared.
pub fn disk_unit_flag(text: &str) -> Result<(u32, String), MachineDirError> {
    let flag = format!("--disk-unit {text}");
    let Some((number, unit)) = text.split_once('=') else {
        return refuse(format!(
            "{flag}: name the unit's number -- --disk-unit N=TYPE[-MODEL], N its number on the disk controller (1..{}), e.g. \
             --disk-unit 1={}; with more than one disk unit, --load-source N names the load source",
            dasd::MAX_UNITS,
            text.trim()
        ));
    };
    let number = unit_number(&flag, number)?;
    Ok((number, unit.trim().to_string()))
}

/// A disk unit's number as a flag gives it: 1..126, digits only.
fn unit_number(flag: &str, text: &str) -> Result<u32, MachineDirError> {
    let t = text.trim();
    match t.parse::<u32>() {
        Ok(n) if t.bytes().all(|b| b.is_ascii_digit()) && !t.starts_with('0') && (1..=dasd::MAX_UNITS as u32).contains(&n) => Ok(n),
        _ => refuse(format!("{flag}: N is the unit's number on the disk controller, 1..{}", dasd::MAX_UNITS)),
    }
}

/// The disk units `--disk-unit N=TYPE[-MODEL]` names, by number (the order of the flags means
/// nothing): each added, or in place of the unit of its number, which keeps its image, its
/// serial and its load-source flag.  A number given twice is refused.  The load source and the
/// disk controller are [`flag_load_source`]'s.
fn declare_disk_units(c: &mut ChassisConfig, texts: &[Given<(u32, String)>]) -> Result<(), MachineDirError> {
    let too_many = |n: usize| {
        refuse(format!(
            "{n} disk units: the disk controller takes at most {} -- each is keyed 0x01UU0000, UU its unit number 01 to 7E, the \
             device numbers the system reads as they are",
            dasd::MAX_UNITS
        ))
    };
    if texts.len() > dasd::MAX_UNITS {
        return too_many(texts.len());
    }
    let mut given: Vec<(u32, String, &String)> = Vec::new();
    for flag in texts {
        let (number, name) = flag.read.clone()?;
        let unit = dasd::unit_named(&name, c.machine.image.is_cisc()).map_err(flag_refusal(&format!("--disk-unit {}", flag.text)))?;
        if let Some((_, _, other)) = given.iter().find(|(n, _, _)| *n == number) {
            return refuse(format!("--disk-unit {}: unit {number} is --disk-unit {other} already -- one disk unit at each number", flag.text));
        }
        given.push((number, unit, &flag.text));
    }
    for (number, unit, _) in &given {
        let (ccin, model) = unit.split_once('-').unwrap_or((unit, ""));
        match c.disk_units.iter_mut().find(|u| u.number == *number) {
            Some(u) => u.part = Part::new(ccin, model, &u.part.serial),
            None => c.disk_units.push(DiskUnit {
                number: *number,
                part: Part::new(ccin, model, &config::disk_unit_serial(*number)),
                image: config::dasd_image_file(*number),
                load_source: false,
            }),
        }
    }
    c.disk_units.sort_by_key(|u| u.number);
    if c.disk_units.len() > dasd::MAX_UNITS {
        return too_many(c.disk_units.len());
    }
    Ok(())
}

/// The load source `--load-source N` names among the chassis's disk units: implied when there is
/// exactly one, the unit that carries the flag already when the set changed around it, and
/// required otherwise.  Then the disk controller follows from the set, the load source's type
/// first ([`dasd::controller_of_set`]).
fn flag_load_source(c: &mut ChassisConfig, load_source: Option<&Given<u32>>, units_given: bool) -> Result<(), MachineDirError> {
    let numbers: Vec<String> = c.disk_units.iter().map(|u| u.number.to_string()).collect();
    let number = match load_source {
        Some(given) => {
            let flag = format!("--load-source {}", given.text);
            let n = given.read.clone()?;
            if !c.disk_units.iter().any(|u| u.number == n) {
                return refuse(format!(
                    "{flag}: no disk unit {n} is declared (the disk units: {}) -- --disk-unit {n}=TYPE[-MODEL] declares it",
                    numbers.join(", ")
                ));
            }
            n
        }
        // no unit at all: the declaration's own refusal says so
        None if c.disk_units.is_empty() => return Ok(()),
        None if c.disk_units.len() == 1 => c.disk_units[0].number,
        None if c.disk_units.iter().filter(|u| u.load_source).count() == 1 => c.disk_units.iter().find(|u| u.load_source).map_or(0, |u| u.number),
        None if units_given => {
            return refuse(format!(
                "--load-source N: {} disk units are declared ({}) -- name the one the licensed internal code is installed on",
                c.disk_units.len(),
                numbers.join(", ")
            ))
        }
        // the chassis's own flag stands
        None => return Ok(()),
    };
    for u in &mut c.disk_units {
        u.load_source = u.number == number;
    }
    // a CISC machine's MFIOP holds its disk itself: no disk controller
    if units_given && !c.machine.image.is_cisc() {
        let mut units: Vec<String> = c.disk_units.iter().filter(|u| u.load_source).map(DiskUnit::unit).collect();
        units.extend(c.disk_units.iter().filter(|u| !u.load_source).map(DiskUnit::unit));
        let (ccin, model) = dasd::controller_of_set(&units);
        let serial = c.disk_controller.as_ref().map_or_else(|| "1000000".to_string(), |d| d.serial.clone());
        c.disk_controller = Some(Part::new(&ccin, &model, &serial));
    }
    Ok(())
}

/// The chassis `init` declares: the file `--chassis` names or the built-in default chassis --
/// the reference machine under [`DEFAULT_ENVIRONMENT`], with its console
/// ([`config::default_console`]) and a printer, [`DEFAULT_PRINTER`] at
/// [`DEFAULT_PRINTER_ADDRESS`]; a CISC model's chassis with its console -- with the request's
/// edits applied ([`apply`]).  Nothing is written.
pub fn init_chassis(req: &InitRequest) -> Result<ChassisConfig, MachineDirError> {
    let e = &req.edits;
    let cisc = e.model.as_deref().and_then(config::CiscModel::of);
    let mut c = match (&req.chassis_file, cisc) {
        (Some(path), _) => config::load(path)?,
        // the CISC machine: `--model A02` declares the A02, `--model F02` the F02 (each its own
        // disk, tape and console)
        (None, Some(k)) => config::cisc_chassis(k),
        // the System/38: `--model S38`
        (None, None) if e.model.as_deref().map(str::trim) == Some(config::S38_MODEL) => config::s38_chassis(),
        (None, None) => {
            let mut c = config::default_chassis();
            c.machine.environment = DEFAULT_ENVIRONMENT;
            c.stations.push(printer_flag(DEFAULT_PRINTER_ADDRESS)?);
            c
        }
    };
    if shared_lan_by_default(config::shared_nat_by_default(), req) {
        c.lan = Some(config::macos_shared_lan());
    }
    apply(&mut c, e)?;
    Ok(c)
}

/// Whether a new machine is given the host's own wire, a shared NAT: where the host's answer
/// `shared_nat` ([`config::shared_nat_by_default`]) is yes, for the built-in chassis whose LAN
/// the flags leave alone.  The CISC machine is left out, its MFIOP having no LAN card at all,
/// and so is the System/38, which has none either: [lan] is refused for both, and the
/// declaration would not load.
fn shared_lan_by_default(shared_nat: bool, req: &InitRequest) -> bool {
    let e = &req.edits;
    let cisc = e.model.as_deref().and_then(config::CiscModel::of).is_some();
    let s38 = e.model.as_deref().map(str::trim) == Some(config::S38_MODEL);
    shared_nat && req.chassis_file.is_none() && !cisc && !s38 && e.ethernet.is_none() && !e.remove_ethernet
}

/// The edits `e` made to the declaration `c`, in one order whatever the flags' -- the removals,
/// the machine's own values and the listen addresses, the disk units and the load source, the
/// LAN card, the twinax devices -- each refused by the chassis's own rules, naming its flag.  A
/// `--station` or `--printer` takes the place of the device at its address, and one elsewhere is
/// a further device.
pub fn apply(c: &mut ChassisConfig, e: &Edits) -> Result<(), MachineDirError> {
    let check = |c: &ChassisConfig, flag: &str| config::validate(c).map_err(flag_refusal(flag));
    // a 2661 whose last display a --remove-station took: a --station that declares a display
    // at its position again gets it back, its keymap with it
    let mut emptied: Vec<twinax_controller::Controller> = Vec::new();
    // the removals: the workstation function's displays and printers are checked once all of
    // them are out (a console goes with the printers beside it, neither before the other)
    let mut removed: Vec<String> = Vec::new();
    for (flags, printer, what) in [(&e.remove_stations, false, "--remove-station"), (&e.remove_printers, true, "--remove-printer")] {
        for flag in flags {
            let at = flag.read.clone()?;
            let Some(i) = c.stations.iter().position(|s| s.address == at && s.printer() == printer) else {
                return refuse(format!("{what} {}: no {} is declared at {at}", flag.text, if printer { "printer" } else { "display station" }));
            };
            c.stations.remove(i);
            removed.push(format!("{what} {}", flag.text));
        }
    }
    if !removed.is_empty() {
        check(c, &removed.join(" "))?;
    }
    for flag in &e.remove_work_stations {
        let key = flag.read.clone()?;
        let Some(i) = c.work_stations.iter().position(|w| w.key() == key) else {
            return refuse(format!("--remove-station {}: no display station is declared at {:02X}-{:02}", flag.text, key.0, key.1));
        };
        c.work_stations.remove(i);
        check(c, &format!("--remove-station {}", flag.text))?;
    }
    for flag in &e.remove_twinax_stations {
        let (position, port, address) = flag.read.clone()?;
        let shown = format!("--remove-station {}", flag.text);
        let Some(i) = c.twinax_stations.iter().position(|s| (s.position, s.port, s.address) == (position, port, address)) else {
            return refuse(format!("{shown}: no display is declared at {position}.{port}.{address}"));
        };
        c.twinax_stations.remove(i);
        if !c.twinax_stations.iter().any(|s| s.position == position) {
            if let Some(i) = c.twinax_controllers.iter().position(|k| k.position == position) {
                emptied.push(c.twinax_controllers.remove(i));
            }
        }
        check(c, &shown)?;
    }
    for flag in &e.remove_work_station_controllers {
        // an A02's or F02's work station controller is the 2661, named by its card position
        if !c.machine.image.is_s38() {
            let shown = format!("--remove-work-station-controller {}", flag.text);
            let position = flag.text.trim().parse::<u8>().ok();
            let Some(i) = position.and_then(|p| c.twinax_controllers.iter().position(|k| k.position == p)) else {
                return refuse(format!("{shown}: no 2661 is declared at card position {}", flag.text.trim()));
            };
            let position = c.twinax_controllers.remove(i).position;
            c.twinax_stations.retain(|s| s.position != position);
            check(c, &shown)?;
            continue;
        }
        let ou = flag.read.clone()?;
        let Some(i) = c.work_station_controllers.iter().position(|w| w.ou == ou) else {
            return refuse(format!("--remove-work-station-controller {}: no work station controller is declared at OU {ou:02X}", flag.text));
        };
        c.work_station_controllers.remove(i);
        c.work_stations.retain(|w| w.ou != ou);
        check(c, &format!("--remove-work-station-controller {}", flag.text))?;
    }
    for flag in &e.remove_disk_units {
        let n = flag.read.clone()?;
        let Some(i) = c.disk_units.iter().position(|u| u.number == n) else {
            let numbers: Vec<String> = c.disk_units.iter().map(|u| u.number.to_string()).collect();
            return refuse(format!("--remove-disk-unit {}: no disk unit {n} is declared (the disk units: {})", flag.text, numbers.join(", ")));
        };
        c.disk_units.remove(i);
    }
    if e.remove_tape {
        if c.tape.is_none() && c.tape_controller.is_none() {
            return refuse("--remove-tape: no tape unit is declared".to_string());
        }
        c.tape_controller = None;
        c.tape = None;
        check(c, "--remove-tape")?;
    }
    if e.remove_ethernet {
        if c.lan.take().is_none() {
            return refuse("--remove-ethernet: no LAN card is declared".to_string());
        }
        check(c, "--remove-ethernet")?;
    }
    // the machine's own values, and where its sockets bind
    if let Some(model) = &e.model {
        c.machine.model = model.trim().to_string();
        check(c, &format!("--model {model}"))?;
    }
    if let Some(feature) = &e.feature {
        c.machine.feature = feature.trim().to_string();
        check(c, &format!("--feature {feature}"))?;
    }
    if let Some(mb) = e.main_store {
        c.machine.main_store = mb;
        check(c, &format!("--main-store {mb}"))?;
    }
    // the environment and the hardware model it places, checked together: either may be what
    // makes the other valid
    let mut flags = Vec::new();
    if let Some(environment) = &e.environment {
        c.machine.environment = environment
            .trim()
            .parse()
            .map_err(|()| MachineDirError(format!("--environment {environment}: want one of {}", config::ENVIRONMENTS.join(", "))))?;
        flags.push(format!("--environment {environment}"));
    }
    if let Some(hardware) = &e.hardware_model {
        c.machine.hardware_model = Some(hardware.trim().to_string()).filter(|m| !m.is_empty());
        flags.push(format!("--hardware-model {hardware}"));
    }
    if !flags.is_empty() {
        check(c, &flags.join(" "))?;
    }
    if let Some(listen) = &e.listen {
        c.listen.addresses = listen.read.clone()?;
        check(c, &format!("--listen {}", listen.text))?;
    }
    if let Some(port) = &e.control_port {
        c.listen.control_port = port.read.clone()?;
        check(c, &format!("--control-port {}", port.text))?;
    }
    // the disk units, and the load source among them
    let units_changed = !e.disk_units.is_empty() || !e.remove_disk_units.is_empty();
    if !e.disk_units.is_empty() {
        declare_disk_units(c, &e.disk_units)?;
    }
    if units_changed || e.load_source.is_some() {
        flag_load_source(c, e.load_source.as_ref(), units_changed)?;
        let flag = match (&e.load_source, e.disk_units.first(), e.remove_disk_units.last()) {
            (Some(n), ..) => format!("--load-source {}", n.text),
            (None, Some(u), _) => format!("--disk-unit {}", u.text),
            (None, None, Some(r)) => format!("--remove-disk-unit {}", r.text),
            (None, None, None) => "--load-source".to_string(),
        };
        check(c, &flag)?;
    }
    if let Some(tap) = &e.ethernet {
        let flag = format!("--ethernet {}", tap.as_deref().unwrap_or("\"\""));
        match &mut c.lan {
            Some(lan) => lan.tap = tap.clone(),
            None => {
                // a CISC 9402's LAN card is its model's LAN IOP (a 2617, the D02's a 2625), a RISC
                // system's the 2723
                let (ccin, model) = config::CiscModel::of(&c.machine.model).map_or(LAN_TYPE, |m| m.lan_card().part());
                c.lan = Some(LanSection {
                    part: Part::new(ccin, model, ""),
                    tap: tap.clone(),
                    create: false,
                    host_address: None,
                    mac: None,
                    mode: LanMode::Tap,
                    interface: None,
                    network_id: None,
                    guest_address: None,
                    dhcp_end: None,
                    gateway: None,
                    dns: None,
                    code: config::LanCode::StandIn,
                })
            }
        }
        check(c, &flag)?;
    }
    // the twinax devices
    let mut given: Vec<(String, Station)> = Vec::new();
    for flag in &e.stations {
        given.push((format!("--station {}", flag.text), flag.read.clone()?));
    }
    for flag in &e.printers {
        given.push((format!("--printer {}", flag.text), flag.read.clone()?));
    }
    for (i, (flag, st)) in given.iter().enumerate() {
        if let Some((other, _)) = given[..i].iter().find(|(_, o)| o.name() == st.name()) {
            return refuse(format!("{flag}: station {} is {other} already -- one device at each address", st.name()));
        }
        c.stations.retain(|o| o.name() != st.name());
        c.stations.push(st.clone());
        c.stations.sort_by_key(|s| s.address);
        check(c, flag)?;
    }
    // a System/38's work station controllers: each declared, or made the kind named
    for flag in &e.work_station_controllers {
        let k = flag.read.clone()?;
        let shown = format!("--work-station-controller {}", flag.text);
        if !c.machine.image.is_s38() {
            return refuse(format!("{shown}: a work station controller OU=WSC|WSCE is a System/38's (--model S38)"));
        }
        c.work_station_controllers.retain(|o| o.ou != k.ou);
        c.work_station_controllers.push(k);
        c.work_station_controllers.sort_by_key(|o| o.ou);
        check(c, &shown)?;
    }
    // a System/38's display stations: each in place of the one at its address, on its
    // controller -- one declared at its OU where none is (a machine made before `init` declared
    // one): a WSCE, or the basic WSC for a 960-character display, which takes no other
    for (i, flag) in e.work_stations.iter().enumerate() {
        let w = flag.read.clone()?;
        let shown = format!("--station {}", flag.text);
        if !c.machine.image.is_s38() {
            return refuse(format!("{shown}: OU-UU is a System/38's display station (--model S38); this machine's displays are --station P.S=TYPE-MODEL:PORT"));
        }
        if let Some(other) = e.work_stations[..i].iter().find(|o| o.read.as_ref().is_ok_and(|o| o.key() == w.key())) {
            return refuse(format!("{shown}: display station {} is --station {} already -- one display at each address", w.name(), other.text));
        }
        if !c.work_station_controllers.iter().any(|k| k.ou == w.ou) {
            let kind = if w.is_960() { work_station::Kind::Wsc } else { work_station::Kind::Wsce };
            c.work_station_controllers.push(work_station::Controller { ou: w.ou, kind });
            c.work_station_controllers.sort_by_key(|k| k.ou);
        }
        c.work_stations.retain(|o| o.key() != w.key());
        c.work_stations.push(w);
        c.work_stations.sort_by_key(WorkStation::key);
        check(c, &shown)?;
    }
    // a 2661's displays: each in place of the one at its address, on its controller -- the
    // controller declared at its card position where none is
    for (i, flag) in e.twinax_stations.iter().enumerate() {
        let s = flag.read.clone()?;
        let shown = format!("--station {}", flag.text);
        if let Some(other) = e.twinax_stations[..i].iter().find(|o| o.read.as_ref().is_ok_and(|o| o.name() == s.name())) {
            return refuse(format!("{shown}: display {} is --station {} already -- one display at each address", s.name(), other.text));
        }
        if s.position == twinax_controller::BUILT_IN_POSITION && !c.stations.is_empty() {
            let flags: Vec<String> =
                c.sorted_stations().iter().map(|o| format!("{} {}", if o.printer() { "--remove-printer" } else { "--remove-station" }, o.name())).collect();
            return refuse(format!(
                "{shown}: a 2661 at card position 2 takes the built-in workstation function's place, its display 2.0.0 the console -- \
                 add {}, or put the 2661 in card position 3..15",
                flags.join(" ")
            ));
        }
        if !c.twinax_controllers.iter().any(|k| k.position == s.position) {
            let k = match emptied.iter().position(|k| k.position == s.position) {
                Some(i) => emptied.remove(i),
                None => twinax_controller::Controller { position: s.position, keymap: Keymap::Mac },
            };
            c.twinax_controllers.push(k);
            c.twinax_controllers.sort_by_key(|k| k.position);
        }
        c.twinax_stations.retain(|o| o.name() != s.name());
        c.twinax_stations.push(s);
        c.twinax_stations.sort_by_key(|s| (s.position, s.port, s.address));
        check(c, &shown)?;
    }
    for flag in &e.keymaps {
        let (position, keymap) = flag.read.clone()?;
        let shown = format!("--keymap {}", flag.text);
        let Some(k) = c.twinax_controllers.iter_mut().find(|k| k.position == position) else {
            return refuse(format!("{shown}: no 2661 is declared at card position {position} -- --station {position}.0.0:PORT declares one"));
        };
        k.keymap = keymap;
        check(c, &shown)?;
    }
    Ok(())
}

/// `init --own-code`: a 9404 B10's 2507 MFIOP on its own program (the emulator standing in for
/// its ROM and its control panel), and its 6140 workstation controller on its own code at card
/// position 2 -- the console its display 2.0.0 on the console's port, a plain terminal, and
/// each printer the chassis declares on its cable after it.  The console is the display type a
/// `--station` named for it (`console_type`), or the cable's own default.  A chassis that
/// already declares a twinax controller of its own keeps it.
fn own_code(c: &mut ChassisConfig, console_type: bool) -> Result<(), MachineDirError> {
    if config::CiscModel::of(&c.machine.model) != Some(config::CiscModel::B10) {
        return refuse("--own-code: the cards that run IBM's own code with no file of the user's are a 9404 B10's (`--model B10`)".to_string());
    }
    c.mfiop.get_or_insert_with(Default::default).code = config::MfiopCode::Own;
    if !c.twinax_controllers.is_empty() {
        return Ok(());
    }
    let position = twinax_controller::BUILT_IN_POSITION;
    let port = c.stations.iter().find_map(|s| s.listen_port).unwrap_or(config::DEFAULT_CONSOLE_PORT);
    let printers: Vec<String> = c.sorted_stations().iter().filter(|s| s.printer()).map(|s| s.device()).collect();
    let console = c.stations.iter().find(|s| !s.printer() && s.address == twinax::Address::CONSOLE).filter(|_| console_type).map(|s| s.device());
    c.stations.clear();
    c.twinax_controllers.push(twinax_controller::Controller { position, keymap: Keymap::Mac });
    let station = |name: String, device: Option<&str>, port: Option<u16>| {
        let mut row = Table::new();
        if let Some(d) = device {
            row.insert("device", Value::String(d.into()));
        }
        if let Some(p) = port {
            row.insert("port", Value::Integer(i128::from(p)));
        }
        twinax_controller::station_from_table(&name, &Value::Table(row)).map_err(|e| MachineDirError(format!("--own-code: {e}")))
    };
    c.twinax_stations.push(station(format!("{position}.0.0"), console.as_deref(), Some(port))?);
    for (i, device) in printers.iter().enumerate() {
        c.twinax_stations.push(station(format!("{position}.0.{}", i + 1), Some(device), None)?);
    }
    Ok(())
}

/// Make the machine directory: its declaration, a blank DASD image of each declared disk unit
/// whose image is in the directory (an image named elsewhere is the chassis's own and kept),
/// the service processor's store (as the factory leaves it: the serial number and unique
/// identifier given, or blank, and the system unit's model and processor feature) and the
/// media cache.  Everything is validated -- the declaration as it will read back from the file
/// -- before anything is written, so a refusal leaves no directory behind.  A directory that
/// exists and is not empty is refused unless `force` (which replaces the declaration, the
/// DASD images and the store, and keeps the sessions and the cache), and refused whatever the
/// flags while an instance of the machine holds its lock (`in_use`).
pub fn init(directory: &str, req: &InitRequest) -> Result<Made, MachineDirError> {
    let d = absolute(directory);
    let ds = shown(&d);
    if d.exists() && !d.is_dir() {
        return refuse(format!("{ds}: exists and is not a directory"));
    }
    if d.is_dir() && std::fs::read_dir(&d).ok().and_then(|mut rd| rd.next()).is_some() {
        if let Some(refused) = in_use(&d) {
            return Err(refused);
        }
        if let Some(why) = held(&d) {
            return refuse(format!("{ds}: {why}"));
        }
        if !req.force {
            return refuse(format!(
                "{ds}: not empty -- refused; --force replaces its declaration, DASD image and service-processor store"
            ));
        }
    }
    let mut c = init_chassis(req)?;
    // the factory load-source disk (the F02's route) takes what it needs from the install tape, read before
    // anything is written
    let tape_lic = match (&req.factory_from, c.machine.image.is_cisc()) {
        (None, _) => None,
        (Some(t), true) => Some(
            solstice_media::cisc_factory::TapeLic::from_tape(Path::new(t))
                .map_err(|e| MachineDirError(format!("--factory-from {t}: the factory load-source disk's segment directory: {e}")))?,
        ),
        (Some(t), false) => {
            return refuse(format!(
                "--factory-from {t}: the install tape makes a CISC machine's factory load-source disk (`--model F02 --factory-from TAP`; an A02, `--model A02`, needs none); this machine is not a CISC one"
            ))
        }
    };
    // the 2617's own ROM, read from the install tape before anything is written
    let lan_rom_image = match (&req.lan_code_from, c.machine.image.is_cisc() && c.lan.is_some()) {
        (None, _) => None,
        (Some(t), true) => Some(
            solstice_media::cisc_factory::card_load(Path::new(t), LAN_ROM_LOAD).map_err(|e| MachineDirError(format!("--lan-code-from {t}: the 2617's ROM: {e}")))?,
        ),
        (Some(t), false) => return refuse(format!("--lan-code-from {t}: the install tape carries the code of a CISC machine's 2617 LAN IOP; this machine declares none (`--model A02 --ethernet TAP`)")),
    };
    if let (Some(_), Some(lan)) = (&lan_rom_image, c.lan.as_mut()) {
        lan.code = config::LanCode::Own;
    }
    // a B10's panel firmware and ROM image, the user's files, read before anything is written
    let mut card_images = Vec::new();
    for (flag, given, len, to) in [("--panel-rom", &req.panel_rom, PANEL_ROM_LEN, PANEL_ROM_FILE), ("--mfiop-rom", &req.mfiop_rom, MFIOP_ROM_LEN, MFIOP_ROM_FILE)] {
        let Some(f) = given else { continue };
        if config::CiscModel::of(&c.machine.model) != Some(config::CiscModel::B10) {
            return refuse(format!("{flag} {f}: the 2507 MFIOP and its control panel are a 9404 B10's (`--model B10`)"));
        }
        let bytes = std::fs::read(f).map_err(|e| MachineDirError(format!("{flag} {f}: {e}")))?;
        if bytes.len() != len {
            return refuse(format!("{flag} {f}: {} bytes; the image is {len:#x} bytes", bytes.len()));
        }
        card_images.push((to, bytes));
    }
    // the panel's firmware given is the firmware asked for: the card on its own code, its
    // panel on that firmware
    if req.panel_rom.is_some() {
        let mfiop = c.mfiop.get_or_insert_with(Default::default);
        (mfiop.code, mfiop.panel) = (config::MfiopCode::Own, config::MfiopPanel::Image);
    }
    // a ROM image given is a ROM image asked for: the card on its own code, on that image
    if req.mfiop_rom.is_some() {
        let mfiop = c.mfiop.get_or_insert_with(Default::default);
        (mfiop.code, mfiop.rom) = (config::MfiopCode::Own, config::MfiopRom::Image);
    }
    // --own-code: the model's cards on IBM's own code, with nothing of the user's
    if req.own_code {
        let console_type = req.edits.stations.iter().any(|g| g.read.as_ref().is_ok_and(|s| s.address == twinax::Address::CONSOLE));
        own_code(&mut c, console_type)?;
    }
    // the System/38 has no service processor: no store, and so no identity to give it
    if c.machine.image.is_s38() {
        if let Some(flag) = [("--serial", req.serial.is_some()), ("--unique-id", req.unique_id.is_some()), ("--factory-blank", req.factory_blank), ("--any-unique-id", req.any_unique_id)].iter().find(|(_, v)| *v).map(|(f, _)| f) {
            return refuse(format!("{flag}: the System/38 has no service processor to keep a serial number or a system unique ID"));
        }
    }
    let (serial, unique_id, chosen) = if c.machine.image.is_s38() { Default::default() } else { identity(req, &mut chassis::random_bytes(), c.machine.image)? };
    if shared_lan_by_default(config::shared_nat_by_default(), req) {
        // A newly created machine gets its own persistent suggestion. Never recompute
        // this on boot: changing it would strand a statically configured OS/400 guest.
        let id = if unique_id.is_empty() {
            let mut random = chassis::random_bytes();
            std::array::from_fn(|_| random())
        } else {
            chassis::parse_unique_id(&unique_id)?
        };
        if let Some(lan) = c.lan.as_mut() {
            if lan.mode == LanMode::Shared {
                lan.guest_address = Some(config::macos_shared_guest_for_id(&id));
            }
        }
    }
    let machine_type = if c.machine.image.is_cisc() { config::cisc_machine_type(&c.machine.model) } else { chassis::machine_type(&c.machine.model) };
    let records = chassis::factory_nv_typed(&serial, &unique_id, machine_type, &c.machine.model, &c.machine.feature)?;
    let io = |what: &Path, e: std::io::Error| MachineDirError(format!("{}: {e}", shown(what)));
    let chassis_path = d.join(CHASSIS_FILE);
    // the declaration is the directory's now: its relative paths are relative to it
    c.path = None;
    let text = config::emit(&c, Some(config::MACHINE_HEADER));
    let written = toml::parse(&text)
        .map_err(|e| ConfigError(e.to_string()))
        .and_then(|doc| config::from_table(&doc, Some(&shown(&chassis_path)), None))
        .map_err(|e| MachineDirError(format!("the declaration does not read back as written -- refused: {e}")))?;
    let storage = storage(&d);
    std::fs::create_dir_all(&storage).map_err(|e| io(&storage, e))?;
    // the 2617's ROM, when the tape was given; one an earlier init put there stays (the
    // declaration's `[lan] code` says whether it is used)
    if let Some(rom) = &lan_rom_image {
        let rom_path = lan_rom(d.as_ref());
        std::fs::write(&rom_path, rom).map_err(|e| io(&rom_path, e))?;
    }
    for (name, bytes) in &card_images {
        let to = storage.join(name);
        std::fs::write(&to, bytes).map_err(|e| io(&to, e))?;
    }
    std::fs::write(&chassis_path, text).map_err(|e| io(&chassis_path, e))?;
    let images = dasd_image_paths(&written, &d).units;
    let mut load_source = None;
    for x in &images {
        // the directory's own; a file named elsewhere is kept
        if Path::new(&x.image).starts_with(&d) {
            blank_dasd(&written, x, true)?;
            if written.machine.image.is_cisc() && x.index == 0 {
                load_source = Some(factory_disk(&written, &x.image, tape_lic.as_ref())?);
            }
        }
    }
    let media = d.join(media_cache());
    std::fs::create_dir_all(&media).map_err(|e| io(&media, e))?;
    // a B10 with a blank load source: its Restore LIC asks for the model-unique tape, and the
    // stand-in for it is composed from what the system VPD will hold
    let mut mulic_standin_made = None;
    let to = mulic_standin(&d);
    // the one an earlier `init` left is another machine's
    match std::fs::remove_file(&to) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(io(&to, e)),
        _ => {}
    }
    if matches!(&load_source, Some(LoadSourceMade::Blank { model, .. }) if config::CiscModel::of(model) == Some(config::CiscModel::B10)) {
        let vpd = crate::cisc::system_vpd(&written);
        let reel = solstice_media::mulic_standin::image(&vpd.model, &vpd.piece, vpd.cs_lid, &crate::media::label_date_today())
            .map_err(|e| MachineDirError(format!("{}: the stand-in model-unique LIC tape: {e}", shown(&to))))?;
        std::fs::write(&to, reel).map_err(|e| io(&to, e))?;
        // a write-protected cartridge: the system it is loaded in cannot write over it
        let mut protect = std::fs::metadata(&to).map_err(|e| io(&to, e))?.permissions();
        protect.set_readonly(true);
        std::fs::set_permissions(&to, protect).map_err(|e| io(&to, e))?;
        mulic_standin_made = Some((shown(&to), solstice_media::mulic_standin::file_id(&vpd.piece, &vpd.model)));
    }
    let (mut store_made, mut store_info, mut s38_diskettes) = (None, Vec::new(), None);
    if written.machine.image == solstice_environment::cisc::ImageKind::S38 {
        // the System/38's diskette magazine drive, empty: the operator puts the diskettes in
        let dir = storage.join(S38_DISKETTES);
        std::fs::create_dir_all(&dir).map_err(|e| io(&dir, e))?;
        s38_diskettes = Some(shown(&dir));
        // its two 62PC drives, new: an empty file is a drive the next boot makes whole,
        // unformatted (Auxiliary Storage Initialization formats it)
        for name in ["62PC1.img", "62PC2.img"] {
            let p = storage.join(name);
            std::fs::File::create(&p).map_err(|e| io(&p, e))?;
        }
    } else if !written.machine.image.is_s38() {
        let store = nv_store(&d);
        store_info = chassis::write_nv(&store, &records, &[("source", json::Value::String(format!("declared by `{PROGRAM} init`")))])?;
        chassis::write_panel(&store, chassis::PanelSelection::FACTORY)?;
        store_made = Some(shown(&store));
    }
    Ok(Made {
        directory: ds.clone(),
        chassis: shown(&chassis_path),
        images,
        store: store_made,
        store_info,
        chosen,
        media: shown(&media),
        load_source,
        mulic_standin: mulic_standin_made,
        s38_image: written.machine.image_file.clone().filter(|_| written.machine.image.is_s38()),
        s38_diskettes,
    })
}

/// The F02's load-source disk at `image`, as the factory leaves it: with the install tape's segment directory, the three records that let Restore LIC run
/// with no model-unique LIC tape; without it, blank (Restore LIC then formats the disk and asks
/// for the MULIC tape: A6xx 6004, A6xx 6051).
fn factory_disk(c: &ChassisConfig, image: &str, tape: Option<&solstice_media::cisc_factory::TapeLic>) -> Result<LoadSourceMade, MachineDirError> {
    use solstice_media::cisc_factory::FactoryDisk;
    let Some(t) = tape else {
        let asks_mulic = config::CiscModel::of(&c.machine.model).is_some_and(config::CiscModel::asks_for_model_unique_tape);
        return Ok(LoadSourceMade::Blank { model: c.machine.model.trim().to_string(), asks_mulic });
    };
    let vpd = crate::cisc::system_vpd(c);
    // the label of a unit VLIC has initialized: a
    // load source of a type VLIC knows (6602-030) fails without it
    let sectors = c.disk_units.first().and_then(|u| crate::dasd::cisc_geometry(&format!("{}-{}", u.part.ccin, u.part.model)).ok()).map_or(0x1E_C000, |g| g.sectors as u32);
    let lookup_model = vpd.lookup_model();
    let f = FactoryDisk::f02(lookup_model, &vpd.piece, vpd.cs_lid, Some(t)).initialized(sectors);
    f.write(Path::new(image)).map_err(|e| MachineDirError(format!("{image}: the factory records: {e}")))?;
    let records = f.records().into_iter().map(|r| FactoryRecord { sector: r.sector, sectors: r.bytes.len() / solstice_media::cisc_factory::SECTOR, what: r.what }).collect();
    Ok(LoadSourceMade::Factory { model: lookup_model.to_string(), piece: vpd.piece.clone(), cs_lid: vpd.cs_lid, volume: t.volume.clone(), file: t.file.clone(), records })
}

/// What `config DIR` did: the declaration's lines it took out and put in, and the DASD images it
/// made or left.
#[derive(Clone, Debug, PartialEq)]
pub struct Configured {
    pub chassis: String,
    pub lines: Vec<String>,
}

/// `config DIR` with edits: the machine's declaration with `e` applied ([`apply`]), written over
/// chassis.toml by a rename, so a reader finds the old declaration or the new one.  Refused while
/// an instance of the machine holds its lock (`in_use`) -- the declaration is the machine's
/// while it runs -- or a DASD image is held.  A disk unit added gets a blank image, as `init`
/// makes one; a disk unit taken off leaves its image where it is; a unit whose image exists
/// keeps its type (the type is the image's size).  Everything is validated before anything is
/// written.
pub fn configure(directory: &str, e: &Edits) -> Result<Configured, MachineDirError> {
    let d = absolute(directory);
    let ds = shown(&d);
    if let Some(refused) = in_use(&d) {
        return Err(refused);
    }
    if let Some(why) = held(&d) {
        return refuse(format!("{ds}: {why}"));
    }
    let mut c = load_chassis(directory)?;
    c.path = None;
    let before = config::emit(&c, Some(config::MACHINE_HEADER));
    let old = c.clone();
    apply(&mut c, e)?;
    let image_of = |u: &DiskUnit| config::resolve(&u.image, &d);
    for u in &c.disk_units {
        if let Some(o) = old.disk_units.iter().find(|o| o.number == u.number && o.unit() != u.unit()) {
            if image_of(o).exists() {
                return refuse(format!(
                    "--disk-unit {}={}: disk unit {} is a {} whose image {} exists, and a unit's type is its image's size -- \
                     --remove-disk-unit {} takes it off (the image is left), and the unit is declared again",
                    u.number,
                    u.unit(),
                    u.number,
                    o.unit(),
                    shown(&image_of(o)),
                    u.number
                ));
            }
        }
    }
    let chassis_path = d.join(CHASSIS_FILE);
    let text = config::emit(&c, Some(config::MACHINE_HEADER));
    if text == before {
        return Ok(Configured { chassis: shown(&chassis_path), lines: vec!["no change: the declaration is as it was".to_string()] });
    }
    let written = toml::parse(&text)
        .map_err(|e| ConfigError(e.to_string()))
        .and_then(|doc| config::from_table(&doc, Some(&shown(&chassis_path)), None))
        .map_err(|e| MachineDirError(format!("the declaration does not read back as written -- refused: {e}")))?;
    let mut lines = changed_lines(&before, &text);
    for x in dasd_image_paths(&written, &d).units {
        if Path::new(&x.image).starts_with(&d) && !Path::new(&x.image).exists() {
            blank_dasd(&written, &x, true)?;
            lines.push(blank_line(&x));
        }
    }
    for o in old.disk_units.iter().filter(|o| !c.disk_units.iter().any(|u| u.number == o.number)) {
        if image_of(o).exists() {
            lines.push(format!("DASD image {} -- left as it is: disk unit {} is no longer declared", shown(&image_of(o)), o.number));
        }
    }
    solstice_host::fs::write_whole(&chassis_path, text.as_bytes()).map_err(|e| MachineDirError(format!("{}: {e}", shown(&chassis_path))))?;
    Ok(Configured { chassis: shown(&chassis_path), lines })
}

/// The lines `before` had that `after` has not (`- line`) and the lines `after` has that
/// `before` had not (`+ line`), in file order: a line diff by the longest common subsequence.
fn changed_lines(before: &str, after: &str) -> Vec<String> {
    let (a, b): (Vec<&str>, Vec<&str>) = (before.lines().collect(), after.lines().collect());
    let mut lcs = vec![vec![0usize; b.len() + 1]; a.len() + 1];
    for i in (0..a.len()).rev() {
        for j in (0..b.len()).rev() {
            lcs[i][j] = if a[i] == b[j] { lcs[i + 1][j + 1] + 1 } else { lcs[i + 1][j].max(lcs[i][j + 1]) };
        }
    }
    let (mut i, mut j, mut out) = (0, 0, Vec::new());
    while i < a.len() || j < b.len() {
        if i < a.len() && j < b.len() && a[i] == b[j] {
            (i, j) = (i + 1, j + 1);
        } else if j < b.len() && (i == a.len() || lcs[i][j + 1] >= lcs[i + 1][j]) {
            out.push(format!("+ {}", b[j]));
            j += 1;
        } else {
            out.push(format!("- {}", a[i]));
            i += 1;
        }
    }
    out
}

/// The serial number and system unique ID `init` gives the store, and which of them it chose
/// at random.  A machine leaves the factory with both set, so what is not given is chosen
/// (`random` gives the bytes).  `factory_blank` leaves both blank, for the service tools to ask
/// for at the first IPL; it takes neither, since a unique ID without a serial number is not kept
/// (the service tools ask for both).  A unique ID the licensed internal code would not keep is
/// refused unless `any_unique_id`.
pub fn identity(
    req: &InitRequest, random: &mut dyn FnMut() -> u8, image: solstice_environment::cisc::ImageKind,
) -> Result<(String, String, Vec<&'static str>), MachineDirError> {
    if req.factory_blank {
        if let Some(flag) = [("--serial", req.serial.is_some()), ("--unique-id", req.unique_id.is_some())].iter().find(|(_, v)| *v).map(|(f, _)| f) {
            return refuse(format!(
                "--factory-blank {flag}: a factory-blank store has no serial number and no unique ID, and the service \
                 tools ask for both (a unique ID without a serial number is not kept)"
            ));
        }
        if req.any_unique_id {
            return refuse("--any-unique-id: it keeps the --unique-id given, and none is".to_string());
        }
        return Ok((String::new(), String::new(), Vec::new()));
    }
    let mut chosen = Vec::new();
    let unique_id = if let Some(given) = &req.unique_id {
        let id = given.read.clone()?;
        if !req.any_unique_id && !chassis::unique_id_accepted(&id) {
            return refuse(format!(
                "--unique-id {}: the licensed internal code keeps a system unique ID only from {}; any other it clears \
                 at every IPL and asks for again at every attended IPL -- refused (--any-unique-id keeps it anyway)",
                given.text,
                chassis::UNIQUE_ID_RANGE
            ));
        }
        id
    } else if req.any_unique_id {
        return refuse("--any-unique-id: it keeps the --unique-id given, and none is".to_string());
    } else {
        chosen.push("system unique ID");
        chassis::factory_unique_id(random)
    };
    let unique_id = unique_id.iter().map(|b| format!("{b:02X}")).collect();
    let serial = if let Some(given) = &req.serial {
        let s = given.read.clone()?.to_string();
        // the CISC service processor keeps the serial packed: plant and sequence in hex digits
        if image.is_cisc() && solstice_machine_impi::sp::packed_system_serial(&s).is_none() {
            return refuse(format!("--serial {s}: a CISC machine's serial is the plant and the sequence in hex digits (PP-SSSSSSS)"));
        }
        s
    } else if image.is_cisc() {
        chosen.push("serial number");
        chassis::factory_serial_cisc(random)
    } else {
        chosen.push("serial number");
        chassis::factory_serial(random)
    };
    Ok((serial, unique_id, chosen))
}

/// A blank DASD image for disk unit `x` of `c`, of the unit's size on the machine's kind: a CISC
/// unit ([`dasd::create_cisc`]) or a RISC one ([`dasd::create`]).
fn blank_dasd(c: &ChassisConfig, x: &DiskImage, force: bool) -> Result<dasd::Geometry, DasdError> {
    if c.machine.image.is_cisc() {
        dasd::create_cisc(&x.image, &x.unit, force)
    } else {
        dasd::create(&x.image, &x.unit, force)
    }
}

/// `init DIR --blank-image N`: the DASD image the declaration in DIR names for disk unit N, which
/// is missing, made blank as `init` made it (sparse, formatted, not yet initialized).  Nothing
/// else in DIR is touched, and an image that exists is refused: a blank one replaces nothing.
/// Refused while an instance of the machine runs (`in_use`).
pub fn blank_image(directory: &str, number: u32) -> Result<DiskImage, MachineDirError> {
    let d = absolute(directory);
    if let Some(refused) = in_use(&d) {
        return Err(refused);
    }
    let c = load_chassis(directory)?;
    let images = dasd_image_paths(&c, &d).units;
    let Some(x) = images.iter().find(|x| c.disk_units[x.index].number == number) else {
        let units: Vec<String> = c.disk_units.iter().map(|u| u.number.to_string()).collect();
        return refuse(format!(
            "--blank-image {number}: {} declares no [disk_unit.{number}] (its units: {})",
            shown(&d.join(CHASSIS_FILE)),
            if units.is_empty() { "none".to_string() } else { units.join(", ") }
        ));
    };
    if Path::new(&x.image).exists() {
        return refuse(format!(
            "--blank-image {number}: {} exists -- refused: a blank image replaces nothing (`{PROGRAM} info {}` reads it)",
            x.image, x.image
        ));
    }
    let storage = storage(&d);
    if Path::new(&x.image).starts_with(&storage) {
        std::fs::create_dir_all(&storage).map_err(|e| MachineDirError(format!("{}: {e}", shown(&storage))))?;
    }
    blank_dasd(&c, x, false)?;
    Ok(x.clone())
}

/// The line `init` reports a blank DASD image it made with.
pub fn blank_line(x: &DiskImage) -> String {
    // the format the file is in, as its first bytes say
    let format = solstice_devices::dasd::Format::of(Path::new(&x.image)).unwrap_or(solstice_devices::dasd::DEFAULT_FORMAT).name();
    if let Ok(g) = dasd::cisc_geometry(&x.unit) {
        return format!(
            "DASD image {} -- a blank {} (the CISC machine's), {:#x} sectors x {} bytes = {} MiB ({}), all holes: VLIC's install formats it",
            x.image,
            x.unit,
            g.sectors,
            g.sector_size,
            g.megabytes(),
            format
        );
    }
    let g = dasd::unit_geometry(&x.unit).unwrap_or(dasd::Geometry::of(0));
    format!(
        "DASD image {} -- a blank {}, {:#x} sectors x {} bytes = {} MiB ({}), formatted",
        x.image,
        x.unit,
        g.sectors,
        g.sector_size,
        g.megabytes(),
        format
    )
}

/// What `init` reports.
pub fn made_lines(m: &Made) -> Vec<String> {
    let mut out = vec![format!("machine    {}", m.directory), format!("chassis    {}", m.chassis)];
    for x in &m.images {
        if !Path::new(&x.image).starts_with(&m.directory) {
            out.push(format!("DASD image {} -- the chassis's own {}, left as it is", x.image, x.unit));
        } else if x.index == 0 && matches!(m.load_source, Some(LoadSourceMade::Factory { .. })) {
            out.push(blank_line(x).replace("all holes: VLIC's install formats it", "holes but the factory records below: Restore LIC installs onto it"));
        } else {
            out.push(blank_line(x));
        }
    }
    if let Some(store) = m.store.as_deref() {
        let chosen = if m.chosen.is_empty() { String::new() } else { format!(" ({} chosen at random)", m.chosen.join(" and ")) };
        out.push(format!("identity   {store} -- {}{chosen}", store_text(&m.store_info, None)));
    }
    if let Some(dir) = &m.s38_diskettes {
        out.push(format!("diskettes  {dir} -- the diskette magazine drive, empty: <position>-<VOL>.img or .imd, 1-10 magazine 1, 11-20 magazine 2, 21-23 the I/O slots"));
        out.push(format!("62PC       {STORAGE}/62PC1.img (drive 1, OU 11, the load source) and {STORAGE}/62PC2.img (drive 2, OU 51): new, made whole and unformatted at the first boot"));
    }
    out.push(format!("media      {} (decompressed discs)", m.media));
    if let Some(l) = &m.load_source {
        for (i, line) in l.lines().into_iter().enumerate() {
            out.push(if i == 0 { format!("factory    {line}") } else { format!("         {line}") });
        }
    }
    if let Some((tape, file)) = &m.mulic_standin {
        out.push(format!(
            "stand-in   {tape} -- a stand-in for the model-unique LIC tape, composed: the file {file} as Restore LIC reads it, zeros where the processor's control store would be; `{PROGRAM} media {} --tape load {tape}` when the restore asks (A6xx 6051)",
            m.directory
        ));
    }
    if m.s38_diskettes.is_some() {
        out.push(format!("next       {PROGRAM} media {} --diskette load M1 MAGAZINE-DIR (and M2), then {PROGRAM} plugin {}   (the Service Library into the magazines; the machine in standby, its panel's switches set and Power On pressed with `{PROGRAM} panel`)", m.directory, m.directory));
    } else if let Some(image) = &m.s38_image {
        out.push(format!("next       {PROGRAM} boot {} --stop 1000000   (the System/38 toy: its flat image is {image} in the machine directory, an IMP program with its CAT at 0)", m.directory));
    } else if m.images.iter().any(|x| dasd::cisc_geometry(&x.unit).is_ok()) {
        let model = m.load_source.as_ref().and_then(|l| config::CiscModel::of(l.model())).unwrap_or(config::CiscModel::DEFAULT);
        let (tape, what) = model.install_tape();
        out.push(format!(
            "next       {PROGRAM} boot {} --ipl D --keyswitch M --tape {tape}   ({what}, a SIMH .tap of the tape's files; the store above is the service processor's: the serial number, the system VPD the system writes back, the battery clock and the panel's selections)",
            m.directory
        ));
    } else {
        out.push(format!("next       {PROGRAM} boot {} --ipl D --keyswitch M --cdrom I_BASE_01.iso", m.directory));
    }
    out
}

fn store_text(info: &[(&str, String)], saved_at: Option<&str>) -> String {
    let get = |key: &str| info.iter().find(|(k, _)| *k == key).map(|(_, v)| v.as_str()).filter(|v| !v.is_empty());
    let unit: Vec<String> = ["model", "feature"].iter().filter_map(|k| get(k).map(|v| format!("{k} {v}"))).collect();
    let unit = unit.join(", ");
    if get("serial").is_none() && get("system_id").is_none() {
        return format!(
            "factory blank: the service tools ask for the serial number and unique identifier at the first IPL, and the service \
             processor keeps what the system writes to it{}",
            if unit.is_empty() { String::new() } else { format!("; the system unit's {unit}") }
        );
    }
    let asked = |what: &str| format!("none (the service tools ask for the {what} at an attended IPL)");
    let mut text = format!(
        "serial {}, type {}, system unique ID {}",
        get("serial").map_or_else(|| asked("serial number"), str::to_string),
        get("type").unwrap_or("None"),
        get("system_id").map_or_else(|| asked("unique identifier"), str::to_string)
    );
    if !unit.is_empty() {
        text = format!("{text}, {unit}");
    }
    if let Some(ls) = get("load_source") {
        text = format!("{text}, load-source disk {ls}");
    }
    if let Some(at) = saved_at {
        text = format!("{text} (written by the system at {at})");
    }
    text
}

// ---- reading a machine directory ----------------------------------------------------------

/// The machine's declaration, or refused with the hint to make the machine.
pub fn load_chassis(directory: &str) -> Result<ChassisConfig, MachineDirError> {
    let d = absolute(directory);
    let path = d.join(CHASSIS_FILE);
    if !path.is_file() {
        return refuse(format!(
            "{}: no machine here (no {CHASSIS_FILE}) -- make one with `{PROGRAM} init {directory}`",
            shown(&d)
        ));
    }
    Ok(config::load(&shown(&path))?)
}

/// The last session's STOP line and exit line from its operator log, or none.
fn last_stop(session: &Path) -> Vec<String> {
    let Ok(text) = std::fs::read(session.join("operator.log")) else { return Vec::new() };
    let text = String::from_utf8_lossy(&text);
    let lines: Vec<&str> = text.lines().collect();
    let mut out = Vec::new();
    for (i, ln) in lines.iter().enumerate() {
        if ln.starts_with("== STOP") {
            out = vec![ln.trim().to_string()];
            out.extend(
                lines[i + 1..(i + 6).min(lines.len())]
                    .iter()
                    .map(|x| x.trim())
                    .filter(|x| x.starts_with("step") || x.starts_with("last SRC") || x.starts_with("exit"))
                    .map(str::to_string),
            );
        }
    }
    out
}

/// `solstice info DIR`: the machine's state from its assets, as lines -- the chassis, each disk
/// unit's image, the service processor's store, what the chassis attaches beside the disks
/// (the twinax stations and printers, the tape unit, the LAN port), the media cache and the
/// last session.
pub fn describe_lines(directory: &str) -> Result<Vec<String>, MachineDirError> {
    let d = absolute(directory);
    let c = load_chassis(&shown(&d))?;
    // a System/38 keeps its own media and no service processor's store
    let (mut out, unique_id) = if c.machine.image.is_s38() { (crate::s38::describe_lines(&c, &d), None) } else { as400_lines(&c, &d, directory)? };
    out.extend(attachment_lines(&c, &d, unique_id));
    let media = d.join(media_cache());
    let mut discs: Vec<String> = std::fs::read_dir(&media)
        .map(|rd| rd.filter_map(|e| e.ok()).map(|e| e.file_name().to_string_lossy().to_string()).collect())
        .unwrap_or_default();
    discs.sort();
    out.push(format!(
        "media      {}: {}",
        shown(&media),
        if discs.is_empty() { "empty".to_string() } else { format!("{} file(s)", discs.len()) }
    ));
    for n in &discs {
        let size = std::fs::metadata(media.join(n)).map_or(0, |m| m.len());
        out.push(format!("  {n}  {} MiB", size >> 20));
    }
    match session::current(&d) {
        None => out.push("session    none yet".to_string()),
        Some(last) => {
            let name = last.file_name().map_or_else(String::new, |n| n.to_string_lossy().to_string());
            let count = std::fs::read_dir(d.join(session::SESSIONS))
                .map(|rd| rd.filter_map(|e| e.ok()).filter(|e| e.file_name() != session::CURRENT && e.path().is_dir()).count())
                .unwrap_or(0);
            out.push(format!("session    {}/{name}, the last of {count}", session::SESSIONS));
            let stop = last_stop(&last);
            out.push(format!("last run   {}", stop.first().map_or("no STOP block: it is running, or it was killed", String::as_str)));
            out.extend(stop.iter().skip(1).map(|x| format!("  {x}")));
        }
    }
    Ok(out)
}

/// `solstice info DIR --json`: what a manager of machines reads of one without connecting to it,
/// one JSON object -- its directory and format; the run that holds it, when one does (its pid,
/// since when, its session and the control port's addresses, which `status` and the requests
/// go to); its declaration; the identity its service processor keeps; its sessions and the
/// last one's STOP line.
pub fn describe_json(directory: &str) -> Result<json::Object, MachineDirError> {
    use json::{Object, Value};
    let d = absolute(directory);
    let c = load_chassis(&shown(&d))?;
    let name = d.file_name().map_or_else(|| shown(&d), |n| n.to_string_lossy().to_string());
    let mut o = Object::new().with("dir", shown(&d)).with("machine", name).with("format", u64::from(config::MACHINE_FORMAT));
    // the run that holds the machine
    let last = session::current(&d);
    let stamp = |p: &Path| p.file_name().map_or_else(String::new, |n| n.to_string_lossy().to_string());
    o.set(
        "run",
        match crate::snapshot::running_pid(&d) {
            None => Value::Null,
            Some(who) => {
                let mut words = who.split_whitespace();
                let pid = (words.next() == Some("pid")).then(|| words.next().and_then(|p| p.parse::<i64>().ok())).flatten();
                let since = (words.next() == Some("since")).then(|| words.next().map(str::to_string)).flatten();
                let control: Vec<String> = last
                    .as_ref()
                    .and_then(|s| std::fs::read_to_string(s.join(crate::feed::PORT_FILE)).ok())
                    .map(|t| t.lines().map(str::to_string).collect())
                    .unwrap_or_default();
                Value::from(Object::new().with("pid", pid).with("since", since).with("session", last.as_deref().map(stamp)).with("control", control))
            }
        },
    );
    // the declaration
    let m = &c.machine;
    let text = |v: Option<String>| v.map_or(Value::Null, Value::from);
    let disks = dasd_image_paths(&c, &d);
    let folder = storage(&d).join(crate::snapshot::SNAPSHOTS);
    let units: Vec<Value> = disks
        .units
        .iter()
        .map(|x| {
            let u = &c.disk_units[x.index];
            let info = Path::new(&x.image).is_file().then(|| dasd::describe(&x.image).ok()).flatten();
            Value::from(
                Object::new()
                    .with("number", u64::from(u.number))
                    .with("type", u.unit())
                    .with("image", x.image.as_str())
                    .with("load_source", u.load_source)
                    .with("exists", info.is_some())
                    .with("format", info.as_ref().map(|i| i.format.name()))
                    .with("dirty", info.as_ref().map(|i| i.dirty))
                    .with("snapshots", info.as_ref().map(|i| {
                        Value::Array(i.snapshots.iter().map(|(id, name, when)| Value::from(Object::new().with("id", id.as_str()).with("name", name.as_str()).with("taken", i64::from(*when)))).collect())
                    }))
                    .with("pinned", info.as_ref().and_then(|i| i.pinned))
                    .with("without_package", info.as_ref().and_then(|_| crate::snapshot::unpackaged_on(Path::new(&x.image), &folder)).map(|(names, bytes)| {
                        Value::from(Object::new().with("snapshots", names.into_iter().map(Value::from).collect::<Vec<_>>()).with("pinned", bytes))
                    }))
                    .with("initialized", info.as_ref().map(|i| i.initialized)),
            )
        })
        .collect();
    let base = c.base(&d);
    let (mut stations, mut printers) = (Vec::new(), Vec::new());
    for st in c.sorted_stations() {
        match &st.output {
            Some(output) => printers.push(Value::from(
                Object::new().with("address", st.name()).with("device", st.device()).with("output", shown(&config::resolve(output, &base))),
            )),
            None => stations.push(Value::from(
                Object::new().with("address", st.name()).with("device", st.device()).with("port", st.listen_port.map(u64::from)).with("console", st.console()),
            )),
        }
    }
    let declaration = Object::new()
        .with("type", if m.image.is_s38() { crate::s38::SYSTEM_UNIT.to_string() } else { machine_type_for(&d, m.image, &m.model) })
        .with("model", m.model.as_str())
        .with("feature", m.feature.as_str())
        .with("main_store", m.main_store)
        .with("environment", m.environment.name())
        .with(
            "listen",
            Object::new()
                .with("addresses", c.listen.addresses.iter().map(|a| a.to_string()).collect::<Vec<_>>())
                .with("control_port", u64::from(c.listen.control_port)),
        )
        .with("disk_units", units)
        .with("stations", stations)
        .with("printers", printers)
        .with("optical", text(c.optical.as_ref().map(Part::type_text)))
        .with("tape", text(c.tape.as_ref().map(Part::type_text)))
        .with("lan", c.lan.as_ref().map_or(Value::Null, |lan| Value::from(Object::new().with("type", lan.part.type_text()).with("tap", text(lan.tap.clone())))));
    o.set("declaration", declaration);
    // the identity the service processor keeps
    let store = nv_store(&d);
    o.set(
        "identity",
        match chassis::read_nv(&store) {
            Ok(records) => {
                let mut i = Object::new();
                for (k, v) in chassis::describe_nv(&records) {
                    i.set(k, v);
                }
                i.set("unique_id", text(chassis::unique_id_of(&records).map(|id| id.iter().map(|b| format!("{b:02X}")).collect())));
                Value::from(i)
            }
            Err(_) => Value::Null,
        },
    );
    // the sessions
    let count = std::fs::read_dir(d.join(session::SESSIONS))
        .map(|rd| rd.filter_map(|e| e.ok()).filter(|e| e.file_name() != session::CURRENT && e.path().is_dir()).count())
        .unwrap_or(0);
    o.set("sessions", count as u64);
    o.set("last_session", text(last.as_deref().map(stamp)));
    o.set("last_stop", text(last.as_deref().and_then(|s| last_stop(s).into_iter().next())));
    Ok(o)
}

/// `info`'s head for an AS/400: the chassis, each disk unit's image and the service
/// processor's store, with the system unique ID the store keeps.
fn as400_lines(c: &ChassisConfig, d: &Path, directory: &str) -> Result<(Vec<String>, Option<[u8; 6]>), MachineDirError> {
    let mut unique_id = None;
    let m = &c.machine;
    let units = dasd::chassis_units(c);
    let cards = m.cards().map_or(String::new(), |cards| format!(" ({} x {} MB cards)", cards.len(), cards.first().copied().unwrap_or(0)));
    let mut out = vec![
        format!("machine    {}", shown(d)),
        format!(
            "chassis    {CHASSIS_FILE}: {}-{}, processor feature {}, main store {} MB{cards}; disk unit{} {}; clock {}",
            machine_type_for(d, m.image, &m.model),
            m.model,
            m.feature,
            m.main_store,
            if units.len() > 1 { "s" } else { "" },
            units.join(", "),
            c.clock.source,
        ),
        format!("format     {}", config::MACHINE_FORMAT),
    ];
    let disks = dasd_image_paths(c, d);
    for (n, disk) in disks.units.iter().enumerate() {
        let image = &disk.image;
        if disks.units.len() > 1 {
            out.push(format!(
                "disk unit  {} {}{}",
                c.disk_units[disk.index].number,
                disk.unit,
                if n == disks.load_source { " (the load source)" } else { "" }
            ));
        }
        if !Path::new(image).is_file() {
            out.push(format!("DASD image {image}: missing -- `{PROGRAM} init --force {directory}` makes a blank one"));
        } else {
            out.extend(dasd::info_lines(&dasd::describe(image)?));
            let folder = storage(d).join(crate::snapshot::SNAPSHOTS);
            if let Some((names, bytes)) = crate::snapshot::unpackaged_on(Path::new(image), &folder).filter(|(n, _)| !n.is_empty()) {
                let keep = format!("the snapshot table keeps {} ({})", names.len(), names.join(", "));
                out.push(format!("WARNING    {}", crate::snapshot::unpackaged_warning(d, &keep, bytes)));
            }
            if disks.units.len() > 1 {
                // with one unit the lines are the ones they always were
                let lock = dasd::lock_path(image);
                out.push(format!(
                    "lock       {}",
                    if Path::new(&lock).exists() { format!("held: a running machine has it attached ({lock})") } else { "free".to_string() }
                ));
            }
        }
    }
    let store = nv_store(d);
    if !store.exists() {
        out.push(format!("identity   {}: none -- factory blank", shown(&store)));
    } else {
        let read = chassis::read_nv(&store).map_err(|e| e.message().to_string()).and_then(|records| {
            unique_id = chassis::unique_id_of(&records);
            let text = std::fs::read_to_string(&store).map_err(|e| e.to_string())?;
            let saved = json::parse(&text).map_err(|e| e.to_string())?;
            Ok((chassis::describe_nv(&records), saved.get("saved_at").and_then(json::Value::as_str).map(str::to_string)))
        });
        match read {
            Ok((info, saved_at)) => out.push(format!("identity   {} -- {}", shown(&store), store_text(&info, saved_at.as_deref()))),
            Err(e) => out.push(format!("identity   {}: unreadable ({e})", shown(&store))),
        }
        match chassis::read_battery(&store) {
            Ok(Some(offset)) => out.push(format!(
                "battery    the service processor's clock stands {} against the host's clock, as the system last set it",
                crate::service_processor::offset_text(offset)
            )),
            Ok(None) => {}
            Err(e) => out.push(format!("battery    {}", e.message())),
        }
    }
    Ok((out, unique_id))
}

/// What the chassis attaches beside the disks, for `info`: the twinax stations (address,
/// device, listener), the printers and the folder their jobs go into, the tape unit, the LAN
/// port's wire and address.  `unique_id`: the store's, which the LAN port's address is derived
/// from when the chassis declares none.
fn attachment_lines(c: &ChassisConfig, d: &Path, unique_id: Option<[u8; 6]>) -> Vec<String> {
    let mut out = Vec::new();
    // a printer's folder is relative to the chassis file, as the run resolves it
    let base = c.base(d);
    if c.stations.iter().all(Station::printer) {
        out.push("station    none: no display is declared, so no console is on the cable".to_string());
    }
    for st in c.sorted_stations() {
        match &st.output {
            Some(output) => {
                let folder = config::resolve(output, &base);
                let jobs = std::fs::read_dir(&folder).map(|rd| rd.filter_map(|e| e.ok()).filter(|e| e.path().is_file()).count());
                out.push(format!(
                    "printer    {} {} (LU {})  jobs into {}: {}",
                    st.name(),
                    st.device(),
                    st.lu(),
                    shown(&folder),
                    match jobs {
                        Ok(0) | Err(_) => "none yet".to_string(),
                        Ok(n) => format!("{n} file(s)"),
                    }
                ));
            }
            None => out.push(format!("station    {}{}", st.describe(&c.listen.addresses), if st.console() { "  (the console)" } else { "" })),
        }
    }
    match &c.tape {
        Some(u) => out.push(format!(
            "tape unit  {}: empty at power-on (`{PROGRAM} boot --tape TAP` or `{PROGRAM} media --tape load` loads a cartridge)",
            u.type_text()
        )),
        None => out.push("tape unit  none: the chassis declares no tape unit".to_string()),
    }
    match &c.lan {
        Some(e) => {
            use ethernet::spelled;
            let wire = if e.mode == LanMode::Shared {
                format!("vmnet shared NAT (at power-on); gateway {}, static OS/400 IP {}, DHCP through {}, DNS {}",
                    spelled(&e.host_address), spelled(&e.guest_address), spelled(&e.dhcp_end), e.dns.as_ref().map_or("none", |d| d.text()))
            } else if e.mode == LanMode::HostOnly {
                format!("vmnet host-only (at power-on); host {}, static OS/400 IP {}, no DHCP", spelled(&e.host_address), spelled(&e.guest_address))
            } else if e.mode == LanMode::Bridged {
                format!("vmnet bridged to {} (at power-on); static OS/400 IP {}, gateway {}",
                    e.interface.as_deref().unwrap_or(""), spelled(&e.guest_address), e.gateway.as_ref().map_or("none", |g| g.text()))
            } else if e.mode == LanMode::Unwired {
                "no wire ([lan] mode = \"none\")".to_string()
            } else if let Some(tap) = &e.tap {
                if e.create {
                    let at = e.host_address.as_ref().map_or(String::new(), |a| format!(", host side {a}"));
                    format!("tap {tap} (made at power-on, removed at the stop{at})")
                } else {
                    format!("tap {tap} (attached at power-on{})", if ethernet::exists(tap) { "" } else { "; not on this host now" })
                }
            } else {
                "no wire ([lan] tap is empty)".to_string()
            };
            let mac = match ethernet::adapter_mac(e.mac.as_ref(), unique_id) {
                Ok((mac, how)) => format!("MAC {mac} ({how})"),
                Err(x) => format!("MAC unreadable: {}", x.0),
            };
            out.push(format!("LAN port   {}: {wire}; {mac}", e.part.type_text()));
        }
        // the System/38 has none to declare
        None if c.machine.image.is_s38() => {}
        None => out.push("LAN port   none: the chassis declares no LAN card".to_string()),
    }
    out
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    #[test]
    fn the_shared_lan_is_given_where_the_host_has_it_and_never_to_a_machine_without_a_lan_card() {
        let model = |m: &str| InitRequest { edits: Edits { model: Some(m.to_string()), ..Edits::default() }, ..InitRequest::default() };
        for shared_nat in [false, true] {
            assert_eq!(shared_lan_by_default(shared_nat, &InitRequest::default()), shared_nat);
            assert_eq!(shared_lan_by_default(shared_nat, &model("170")), shared_nat);
            for none in ["A02", "F02", "200", " 200", "P02", "P03", "S38", " S38 "] {
                assert!(!shared_lan_by_default(shared_nat, &model(none)), "{none}: no LAN card");
            }
        }
        // the operator's own chassis, or LAN, is left alone
        let given = [
            InitRequest { chassis_file: Some("c.toml".to_string()), ..InitRequest::default() },
            InitRequest { edits: Edits { ethernet: Some(None), ..Edits::default() }, ..InitRequest::default() },
            InitRequest { edits: Edits { remove_ethernet: true, ..Edits::default() }, ..InitRequest::default() },
        ];
        for req in given {
            assert!(!shared_lan_by_default(true, &req), "{req:?}");
        }
    }

    /// `--model S38` declares the System/38 on any host: where the host's default is a shared
    /// NAT (macOS), the System/38 is not given one, and its declaration loads.
    #[test]
    fn init_model_s38_declares_no_lan_whatever_the_host() {
        let req = InitRequest { edits: Edits { model: Some(config::S38_MODEL.to_string()), ..Edits::default() }, ..InitRequest::default() };
        let c = init_chassis(&req).unwrap();
        assert!(c.machine.image.is_s38());
        assert_eq!(c.lan, None);
    }

    #[test]
    fn default_init_declares_shared_nat_on_mac() {
        if !config::shared_nat_by_default() {
            return;
        }
        let c = init_chassis(&InitRequest::default()).unwrap();
        assert_eq!(c.lan, Some(config::macos_shared_lan()));
        let written = config::emit(&c, Some(config::MACHINE_HEADER));
        assert!(written.contains("mode = \"shared\""));
        assert!(!written.contains("tap = \"\""));
    }

    #[test]
    fn init_makes_the_machine_and_info_reads_it() {
        let dir = std::env::temp_dir().join(format!("solstice-init-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let req = InitRequest { serial: Some(Given::serial("10-12345")), unique_id: Some(Given::unique_id("0004AC112233")), edits: Edits { disk_units: vec![Given::disk_unit("1=6602")], ..Edits::default() }, ..InitRequest::default() };
        let made = init(&shown(&dir), &req).unwrap();
        assert!(made.chosen.is_empty());
        let lines = made_lines(&made);
        assert_eq!(lines[0], format!("machine    {}", shown(&dir)));
        assert!(lines[2].ends_with("-- a blank 6602-050, 0x1ec000 sectors x 520 bytes = 999 MiB (qcow2), formatted"), "{}", lines[2]);
        assert!(lines[3].contains("serial 10-12345, type 9401, system unique ID 0004ac112233, model 150, feature 2270"), "{}", lines[3]);
        assert!(!lines[3].contains("chosen at random"), "{}", lines[3]);
        assert!(init(&shown(&dir), &InitRequest::default()).unwrap_err().0.contains("not empty"));
        let c = load_chassis(&shown(&dir)).unwrap();
        assert_eq!(dasd::chassis_units(&c), vec!["6602-050".to_string()]);
        assert_eq!(c.disk_units[0].image, "storage/dasd0.qcow2");
        let info = describe_lines(&shown(&dir)).unwrap();
        assert!(info[1].contains("disk unit 6602-050; clock host"), "{}", info[1]);
        assert_eq!(info[2], "format     2");
        assert!(info.iter().any(|l| l.starts_with(&format!("DASD image {}", shown(&dir.join("storage").join("dasd0.qcow2"))))), "{info:?}");
        // the console and the printer init declares on the built-in chassis
        assert!(info.iter().any(|l| l.starts_with("station    0.0 3179-2") && l.ends_with("(the console)")), "{info:?}");
        assert!(info.contains(&format!("printer    3.0 3812-1 (LU 21)  jobs into {}: none yet", shown(&dir.join("printers").join("3.0")))), "{info:?}");
        assert!(info.contains(&"session    none yet".to_string()), "{info:?}");
        // a session: the last one's stop
        let mut s = session::open_session(&dir, session::TerminalMode::Trace, false, false, Box::new(std::io::sink())).unwrap();
        let running = describe_lines(&shown(&dir)).unwrap();
        assert!(running.contains(&"last run   no STOP block: it is running, or it was killed".to_string()), "{running:?}");
        s.finish(None);
        let info = describe_lines(&shown(&dir)).unwrap();
        let name = s.dir.file_name().unwrap().to_string_lossy().to_string();
        assert!(info.contains(&format!("session    sessions/{name}, the last of 1")), "{info:?}");
        assert!(info.iter().any(|l| l.starts_with("last run   == STOP   UNCLASSIFIED")), "{info:?}");
        drop(s);
        let bad = load_chassis(&shown(&dir.join("nowhere"))).unwrap_err().0;
        assert!(bad.contains("no machine here"), "{bad}");
        crate::remove_test_dir(&dir);
    }

    /// A random source that gives `bytes` (and no more).
    fn bytes(bytes: &[u8]) -> impl FnMut() -> u8 + '_ {
        let mut it = bytes.iter();
        move || *it.next().expect("the source ran dry")
    }

    #[test]
    fn init_chooses_what_is_not_given_as_the_factory_would_unless_factory_blank() {
        let random = [0u8, 0xab, 0xcd, 10, 11, 12, 13, 14];
        let id = |req: InitRequest| identity(&req, &mut bytes(&random), solstice_environment::cisc::ImageKind::RiscIBase);
        let s = |x: &str| x.to_string();
        // nothing given: both chosen (the unique ID first, then the serial)
        assert_eq!(id(InitRequest::default()).unwrap(), (s("10-ABCDE"), s("0004AC00ABCD"), vec!["system unique ID", "serial number"]));
        assert_eq!(id(InitRequest { serial: Some(Given::serial("10-12345")), ..InitRequest::default() }).unwrap(), (s("10-12345"), s("0004AC00ABCD"), vec!["system unique ID"]));
        assert_eq!(id(InitRequest { unique_id: Some(Given::unique_id("0004AC1F0001")), ..InitRequest::default() }).unwrap(), (s("10-0RPAB"), s("0004AC1F0001"), vec!["serial number"]));
        // --factory-blank: neither, and nothing chosen; it takes neither flag
        let blank = InitRequest { factory_blank: true, ..InitRequest::default() };
        assert_eq!(id(blank.clone()).unwrap(), (s(""), s(""), vec![]));
        assert_eq!(
            id(InitRequest { unique_id: Some(Given::unique_id("0004AC001234")), ..blank.clone() }).unwrap_err().0,
            "--factory-blank --unique-id: a factory-blank store has no serial number and no unique ID, and the service \
             tools ask for both (a unique ID without a serial number is not kept)"
        );
        assert!(id(InitRequest { serial: Some(Given::serial("10-5E7A5")), ..blank.clone() }).unwrap_err().0.starts_with("--factory-blank --serial: "));
        assert_eq!(id(InitRequest { any_unique_id: true, ..blank.clone() }).unwrap_err().0, "--any-unique-id: it keeps the --unique-id given, and none is");
        // a unique ID the licensed internal code would not keep: refused, unless --any-unique-id
        let wrong = InitRequest { unique_id: Some(Given::unique_id("0123456789AB")), ..InitRequest::default() };
        assert_eq!(
            id(wrong.clone()).unwrap_err().0,
            "--unique-id 0123456789AB: the licensed internal code keeps a system unique ID only from 0004ABFExxxx, or \
             0004AC00xxxx to 0004AC1Fxxxx; any other it clears at every IPL and asks for again at every attended IPL -- \
             refused (--any-unique-id keeps it anyway)"
        );
        assert_eq!(id(InitRequest { any_unique_id: true, ..wrong }).unwrap().1, "0123456789AB");
        assert_eq!(id(InitRequest { any_unique_id: true, ..InitRequest::default() }).unwrap_err().0, "--any-unique-id: it keeps the --unique-id given, and none is");
        assert_eq!(id(InitRequest { unique_id: Some(Given::unique_id("12345")), ..InitRequest::default() }).unwrap_err().0, "unique id '12345': want 12 hexadecimal digits");
    }

    /// A CISC machine's serial is the plant and seven hex digits, which its service processor
    /// keeps packed; one given that it cannot keep is refused at init, not asked for at the IPL.
    #[test]
    fn a_cisc_machines_serial_is_hex_digits_its_service_processor_keeps() {
        let random = [0u8, 0xab, 0xcd, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10];
        let id = |req: InitRequest| identity(&req, &mut bytes(&random), solstice_environment::cisc::ImageKind::CiscV3r2Tape);
        let (serial, _, chosen) = id(InitRequest::default()).unwrap();
        assert!(solstice_machine_impi::sp::packed_system_serial(&serial).is_some(), "{serial}");
        assert!(serial.starts_with("10-") && serial.len() == 10, "{serial}");
        assert_eq!(chosen, vec!["system unique ID", "serial number"]);
        assert_eq!(id(InitRequest { serial: Some(Given::serial("10-2000002")), ..InitRequest::default() }).unwrap().0, "10-2000002");
        assert!(id(InitRequest { serial: Some(Given::serial("10-N2GSL")), ..InitRequest::default() })
            .unwrap_err()
            .0
            .starts_with("--serial 10-N2GSL: a CISC machine's serial"));
    }

    /// A CISC machine's disk units, added by `init`, `config` or `--blank-image`: a type alone is
    /// the CISC model of it, and the image is the CISC unit's size.
    #[test]
    fn a_cisc_machines_disk_units_are_its_own_units_however_they_are_added() {
        let dir = std::env::temp_dir().join(format!("solstice-cisc-units-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let size = |dir: &Path, n: u32| dasd::describe(&shown(&dir.join("storage").join(format!("dasd{n}.qcow2")))).unwrap().size;
        let cisc = |unit: &str| dasd::cisc_geometry(unit).unwrap().size();
        let model = |m: &str, units: &[&str]| InitRequest {
            edits: Edits { model: Some(m.to_string()), disk_units: units.iter().map(|u| Given::disk_unit(u)).collect(), ..Edits::default() },
            ..InitRequest::default()
        };
        // init: a 6103 alone is a 6103-030
        let d02 = dir.join("d02");
        init(&shown(&d02), &model("D02", &["1=6103", "2=6103"])).unwrap();
        let c = load_chassis(&shown(&d02)).unwrap();
        assert_eq!(c.disk_units.iter().map(DiskUnit::unit).collect::<Vec<_>>(), ["6103-030", "6103-030"]);
        assert_eq!((size(&d02, 0), size(&d02, 1)), (cisc("6103-030"), cisc("6103-030")));
        // config: a unit added by type alone, and one by type and model, each made at its size
        let edit = |d: &Path, units: &[&str]| configure(&shown(d), &Edits { disk_units: units.iter().map(|u| Given::disk_unit(u)).collect(), ..Edits::default() });
        let done = edit(&d02, &["3=6103"]).unwrap();
        assert!(done.lines.contains(&"+ type = \"6103-030\"".to_string()), "{:?}", done.lines);
        assert!(done.lines.iter().any(|l| l.starts_with(&format!("DASD image {} -- a blank 6103-030", shown(&d02.join("storage").join("dasd2.qcow2"))))), "{:?}", done.lines);
        assert_eq!(size(&d02, 2), cisc("6103-030"));
        edit(&d02, &["4=6104-030"]).unwrap();
        assert_eq!(size(&d02, 3), cisc("6104-030"));
        let a02 = dir.join("a02");
        init(&shown(&a02), &model("A02", &[])).unwrap();
        edit(&a02, &["2=6607"]).unwrap();
        assert_eq!(load_chassis(&shown(&a02)).unwrap().disk_units[1].unit(), "6607-030");
        assert_eq!(size(&a02, 1), cisc("6607-030"));
        // a RISC unit is refused on a CISC machine, by its flag, and nothing is written
        let before = std::fs::read_to_string(a02.join(CHASSIS_FILE)).unwrap();
        let e = edit(&a02, &["3=6607-050"]).unwrap_err().0;
        assert!(e.starts_with("--disk-unit 3=6607-050: [disk_unit.3] type = \"6607-050\": the A02's MFIOP holds disk units of type"), "{e}");
        let e = edit(&a02, &["3=6999"]).unwrap_err().0;
        assert_eq!(e, "--disk-unit 3=6999: unit 6999-030: the CISC machine models 6602-030, 6103-030, 6104-030, 6606-030, 6607-030, 6100-015, 6105-020, 9335-B01");
        assert_eq!(std::fs::read_to_string(a02.join(CHASSIS_FILE)).unwrap(), before);
        assert!(!a02.join("storage").join("dasd2.qcow2").exists());
        // --blank-image: a missing CISC image is made again at its size
        std::fs::remove_file(d02.join("storage").join("dasd2.qcow2")).unwrap();
        let x = blank_image(&shown(&d02), 3).unwrap();
        assert_eq!((x.unit.as_str(), size(&d02, 2)), ("6103-030", cisc("6103-030")));
        crate::remove_test_dir(&dir);
    }

    #[test]
    fn init_without_identity_flags_writes_a_chosen_identity_and_factory_blank_writes_none() {
        let dir = std::env::temp_dir().join(format!("solstice-init-identity-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let made = init(&shown(&dir.join("a")), &InitRequest::default()).unwrap();
        assert_eq!(made.chosen, ["system unique ID", "serial number"]);
        let records = chassis::read_nv(&nv_store(&dir.join("a"))).unwrap();
        assert!(chassis::unique_id_accepted(&chassis::unique_id_of(&records).unwrap()));
        let (serial, machine_type, _) = chassis::decode_asset(&records[&solstice_environment::placement::NV_SYSTEM]);
        assert!(serial.len() == 8 && serial.starts_with("10-") && serial[3..].bytes().all(|c| chassis::SERIAL_CHARACTERS.contains(&c)), "{serial}");
        assert_eq!(machine_type, chassis::REFERENCE_MACHINE_TYPE);
        let lines = made_lines(&made);
        assert!(lines[3].ends_with("(system unique ID and serial number chosen at random)"), "{}", lines[3]);

        let made = init(&shown(&dir.join("b")), &InitRequest { factory_blank: true, ..InitRequest::default() }).unwrap();
        assert!(made.chosen.is_empty());
        assert!(made_lines(&made)[3].contains("-- factory blank: the service tools ask for the serial number and unique identifier"));
        assert!(!chassis::read_nv(&nv_store(&dir.join("b"))).unwrap().contains_key(&solstice_environment::placement::NV_SYSTEM));

        let info = describe_lines(&shown(&dir.join("b"))).unwrap();
        assert!(info.iter().any(|l| l.contains(&format!("{} -- factory blank: the service tools ask", shown(&nv_store(&dir.join("b")))))), "{info:?}");
        // a refused unique ID makes nothing
        let e = init(&shown(&dir.join("d")), &InitRequest { unique_id: Some(Given::unique_id("0A1B2C3D4E5F")), ..InitRequest::default() }).unwrap_err().0;
        assert!(e.starts_with("--unique-id 0A1B2C3D4E5F: the licensed internal code keeps"), "{e}");
        assert!(!dir.join("d").exists());
        crate::remove_test_dir(&dir);
    }

    #[test]
    fn init_writes_the_listen_address_and_both_alternatives_commented() {
        let dir = std::env::temp_dir().join(format!("solstice-init-address-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        init(&shown(&dir), &InitRequest { edits: Edits { stations: vec![Given::station("0.0=3477-FC:2419")], ..Edits::default() }, ..InitRequest::default() }).unwrap();
        let path = dir.join(CHASSIS_FILE);
        let text = std::fs::read_to_string(&path).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        let k = lines.iter().position(|l| *l == "[listen]").expect("init writes [listen] at its default");
        assert!(lines[k + 1].starts_with("addresses = [\"127.0.0.1\"]"), "{}", lines[k + 1]);
        assert!(lines[k + 2].starts_with("# addresses = [\"0.0.0.0\"]"), "{}", lines[k + 2]);
        assert!(lines[k + 3].starts_with("# addresses = [\"127.0.0.1\", \"192.168.1.20\"]"), "{}", lines[k + 3]);
        assert_eq!(lines[k + 4], "", "the table ends there");
        let ip = |a: &str| a.parse::<std::net::IpAddr>().unwrap();
        assert_eq!(load_chassis(&shown(&dir)).unwrap().listen.addresses, [ip("127.0.0.1")]);
        // uncommenting an alternative is all an operator does
        let edited = text
            .replace("\naddresses = [\"127.0.0.1\"]", "\n# addresses = [\"127.0.0.1\"]")
            .replace("\n# addresses = [\"0.0.0.0\"]", "\naddresses = [\"0.0.0.0\"]");
        std::fs::write(&path, edited).unwrap();
        assert_eq!(load_chassis(&shown(&dir)).unwrap().listen.addresses, [ip("0.0.0.0")]);
        crate::remove_test_dir(&dir);
    }

    #[test]
    fn init_takes_main_store_info_names_the_cards_and_a_size_not_presentable_makes_nothing() {
        let dir = std::env::temp_dir().join(format!("solstice-init-cards-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        init(&shown(&dir), &InitRequest { edits: Edits { main_store: Some(512), ..Edits::default() }, ..InitRequest::default() }).unwrap();
        let c = load_chassis(&shown(&dir)).unwrap();
        assert_eq!(config::main_store_cards(c.machine.main_store), Some(vec![64; 8]));
        let info = describe_lines(&shown(&dir)).unwrap();
        assert!(info[1].contains("main store 512 MB (8 x 64 MB cards)"), "{}", info[1]);
        crate::remove_test_dir(&dir);
        let e = init(&shown(&dir), &InitRequest { edits: Edits { main_store: Some(576), ..Edits::default() }, ..InitRequest::default() }).unwrap_err().0;
        assert!(e.contains("576 MB: refused") && e.contains("nearest sizes are 512 or 640 MB"), "{e}");
        assert!(!dir.exists() || std::fs::read_dir(&dir).unwrap().next().is_none(), "nothing is made");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn info_names_the_main_storage_cards_a_cisc_machine_presents() {
        let dir = std::env::temp_dir().join(format!("solstice-info-cisc-cards-{}", std::process::id()));
        for (model, mb, cards) in [
            ("A02", Some(16), "main store 16 MB (1 x 16 MB cards)"),
            ("A02", Some(300), "main store 300 MB (2 x 150 MB cards)"),
            ("D02", None, "main store 8 MB (1 x 8 MB cards)"),
            ("200", None, "main store 16 MB (1 x 16 MB cards)"),
        ] {
            let _ = std::fs::remove_dir_all(&dir);
            init(&shown(&dir), &InitRequest { edits: Edits { model: Some(model.into()), main_store: mb, ..Edits::default() }, ..InitRequest::default() }).unwrap();
            let info = describe_lines(&shown(&dir)).unwrap();
            assert!(info[1].contains(&format!("-{model}, ")) && info[1].contains(cards), "{}", info[1]);
            crate::remove_test_dir(&dir);
        }
        assert_eq!(config::s38_chassis().machine.cards(), None, "a System/38 presents no main-storage cards");
    }

    #[test]
    fn init_presents_one_model_and_declares_another_models_system_unit() {
        let edits = Edits {
            model: Some("820".into()),
            feature: Some("2395".into()),
            hardware_model: Some(" 150 ".into()),
            ..Edits::default()
        };
        let c = init_chassis(&InitRequest { edits, ..InitRequest::default() }).unwrap();
        assert_eq!((c.machine.model.as_str(), c.machine.feature.as_str(), c.machine.hardware_model.as_deref()), ("820", "2395", Some("150")));
        // a hardware model is four characters, as a model is
        let edits = Edits { hardware_model: Some("15000".into()), ..Edits::default() };
        let e = init_chassis(&InitRequest { edits, ..InitRequest::default() }).unwrap_err().0;
        assert!(e.starts_with("--hardware-model 15000: "), "{e}");
    }

    /// `init` writes the presented model's machine type into the new store; `info` shows the
    /// store's type, and an edit of the model leaves the store's type as it was.
    #[test]
    fn init_gives_a_new_machine_its_models_type_and_a_made_store_keeps_its_own() {
        let dir = std::env::temp_dir().join(format!("solstice-init-type-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let stored = |m: &Path| {
            let records = chassis::read_nv(&nv_store(m)).unwrap();
            [solstice_environment::placement::NV_SYSTEM, solstice_environment::placement::NV_PANEL].map(|r| chassis::decode_asset(&records[&r]).1)
        };
        for (model, feature, want) in [(None, None, "9401"), (Some("820"), Some("2395"), "9406"), (Some("810"), Some("2466"), "9406"), (Some("170"), Some("2289"), "9401")] {
            let m = dir.join(model.unwrap_or("150"));
            let edits = Edits {
                model: model.map(str::to_string),
                feature: feature.map(str::to_string),
                hardware_model: model.map(|_| "150".to_string()),
                ..Edits::default()
            };
            let made = init(&shown(&m), &InitRequest { edits, ..InitRequest::default() }).unwrap();
            assert_eq!(stored(&m), [want, want], "{model:?}");
            let shown_model = model.unwrap_or("150");
            assert!(made_lines(&made)[3].contains(&format!("type {want},")), "{}", made_lines(&made)[3]);
            let info = describe_lines(&shown(&m)).unwrap();
            assert!(info[1].contains(&format!(": {want}-{shown_model}, processor feature")), "{}", info[1]);
            let json = describe_json(&shown(&m)).unwrap();
            assert_eq!(json.get("declaration").and_then(|d| d.get("type")).and_then(json::Value::as_str), Some(want));
        }
        // the 150 made above, declared an 810 since: its store keeps 9401, and info says so
        let m = dir.join("150");
        let e = Edits { model: Some("810".into()), feature: Some("2466".into()), hardware_model: Some("150".into()), ..Edits::default() };
        configure(&shown(&m), &e).unwrap();
        assert_eq!(stored(&m), ["9401", "9401"]);
        assert!(describe_lines(&shown(&m)).unwrap()[1].contains(": 9401-810, processor feature 2466"));
        // a factory-blank store holds no type: info shows the one init gives the model
        let blank = dir.join("blank");
        let edits = Edits { model: Some("810".into()), feature: Some("2466".into()), hardware_model: Some("150".into()), ..Edits::default() };
        init(&shown(&blank), &InitRequest { factory_blank: true, edits, ..InitRequest::default() }).unwrap();
        assert!(describe_lines(&shown(&blank)).unwrap()[1].contains(": 9406-810, processor feature 2466"));
        crate::remove_test_dir(&dir);
    }

    #[test]
    fn the_environment_and_the_hardware_model_are_checked_together_whatever_the_flags_order() {
        let mut c = init_chassis(&InitRequest {
            edits: Edits { environment: Some("simulator".into()), ..Edits::default() },
            ..InitRequest::default()
        })
        .unwrap();
        // to the hardware environment and its key in one edit
        let both = Edits { environment: Some("hardware".into()), hardware_model: Some("150".into()), ..Edits::default() };
        apply(&mut c, &both).unwrap();
        assert_eq!((c.machine.environment, c.machine.hardware_model.as_deref()), (config::MachineEnvironment::Hardware, Some("150")));
        // and back, the key taken back with it
        let back = Edits { environment: Some("simulator".into()), hardware_model: Some("".into()), ..Edits::default() };
        apply(&mut c, &back).unwrap();
        assert_eq!((c.machine.environment, c.machine.hardware_model.as_deref()), (config::MachineEnvironment::Simulator, None));
        // the key under the simulator environment is refused, naming the flags that made it
        let e = apply(&mut c.clone(), &Edits { hardware_model: Some("150".into()), ..Edits::default() }).unwrap_err().0;
        assert!(e.starts_with("--hardware-model 150: ") && e.contains("the hardware environment's key"), "{e}");
        apply(&mut c, &both).unwrap();
        let away = Edits { environment: Some("simulator".into()), ..Edits::default() };
        let e = apply(&mut c, &away).unwrap_err().0;
        assert!(e.starts_with("--environment simulator: ") && e.contains("the hardware environment's key"), "{e}");
        let e = apply(&mut c, &Edits { hardware_model: Some("999".into()), ..away }).unwrap_err().0;
        assert!(e.starts_with("--environment simulator --hardware-model 999: "), "{e}");
    }

    #[test]
    fn the_controller_takes_at_most_126_disk_units_and_init_refuses_past_it_by_that_name() {
        // unit numbers 01 to 7E: the device numbers the system reads from a 16-bit address as
        // they are; a 127th unit would be 7F, no device, and 80 on another unit's number
        assert_eq!(dasd::MAX_UNITS, 126);
        assert_eq!(crate::topology::dasd_key(dasd::MAX_UNITS), UnitKey(0x017E_0000), "the last unit number, 7E");
        assert_eq!([0, 8, 9, dasd::MAX_UNITS - 1].map(dasd::unit_serial), ["1000001", "1000009", "1000010", "1000126"], "seven characters, as the wire field holds");
        let all: Vec<Given<(u32, String)>> = (1..=dasd::MAX_UNITS).map(|n| Given::disk_unit(&format!("{n}=6607-050"))).collect();
        let c = init_chassis(&InitRequest { edits: Edits { disk_units: all, load_source: Some(Given::load_source("1")), ..Edits::default() }, ..InitRequest::default() }).unwrap();
        config::validate(&c).unwrap();
        let disks: Vec<(u32, String)> = c.units().iter().filter(|u| u.role == crate::topology::Role::Dasd).map(|u| (u.key.0, u.serial.clone())).collect();
        assert_eq!(disks.len(), 126);
        assert_eq!(disks[0], (0x0101_0000, "1000001".to_string()));
        assert_eq!(disks[125], (0x017E_0000, "1000126".to_string()));
        assert!(disks.iter().all(|(k, _)| (k >> 16) & 0xFF <= crate::topology::DEVICE_MAX));
        let dir = std::env::temp_dir().join(format!("solstice-init-units-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let made = init(&shown(&dir), &InitRequest { edits: Edits { disk_units: (1..=10).map(|n| Given::disk_unit(&format!("{n}=6602"))).collect(), load_source: Some(Given::load_source("1")), ..Edits::default() }, ..InitRequest::default() }).unwrap();
        assert_eq!(made.images.len(), 10);
        assert!(dir.join("storage/dasd9.qcow2").is_file());
        let c = load_chassis(&shown(&dir)).unwrap();
        let tenth = &c.disk_units[9];
        assert_eq!((tenth.number, tenth.part.serial.as_str()), (10, "1000010"));
        crate::remove_test_dir(&dir);
        let e = init(&shown(&dir), &InitRequest { edits: Edits { disk_units: (1..=127).map(|n| Given::disk_unit(&format!("{n}=6602"))).collect(), load_source: Some(Given::load_source("1")), ..Edits::default() }, ..InitRequest::default() }).unwrap_err().0;
        assert!(e.contains("127 disk units: the disk controller takes at most 126 -- each is keyed 0x01UU0000, UU its unit number 01 to 7E"), "{e}");
        assert!(!dir.exists(), "refused before anything is made");
    }

    /// The operator's command line: four disk units, three displays (each with its port) and
    /// a printer, the LAN card wired to sol0.
    pub(crate) fn tour() -> InitRequest {
        InitRequest {
            serial: Some(Given::serial("10-12345")),
            unique_id: Some(Given::unique_id("0004AC001234")),
            edits: Edits {
                main_store: Some(256),
                disk_units: ["1=6717", "2=6717", "3=6607", "4=6607"].map(Given::disk_unit).to_vec(),
                load_source: Some(Given::load_source("1")),
                stations: ["0.0=3179-2:2323", "1.0=3179-2:2324", "2.0=3477-FC:2325"].map(Given::station).to_vec(),
                printers: vec![Given::printer("3.0")],
                ethernet: Some(Some("sol0".into())),
                ..Edits::default()
            },
            ..InitRequest::default()
        }
    }

    #[test]
    fn the_operators_init_line_writes_the_tour_file() {
        let dir = std::env::temp_dir().join(format!("solstice-init-tour-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let made = init(&shown(&dir), &tour()).unwrap();
        assert_eq!(std::fs::read_to_string(&made.chassis).unwrap(), crate::config::tests::TOUR);
        let names: Vec<String> = made.images.iter().map(|x| x.image.clone()).collect();
        assert_eq!(names, (0..4).map(|n| shown(&dir.join("storage").join(format!("dasd{n}.qcow2")))).collect::<Vec<_>>());
        crate::remove_test_dir(&dir);
    }

    #[test]
    fn init_names_each_disk_unit_by_number_and_the_load_source_by_flag() {
        let dir = std::env::temp_dir().join(format!("solstice-init-load-source-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let req = |units: &[&str], ls: Option<&str>| InitRequest {
            edits: Edits { disk_units: units.iter().map(|u| Given::disk_unit(u)).collect(), load_source: ls.map(Given::load_source), ..Edits::default() },
            ..InitRequest::default()
        };
        // the order of the flags means nothing: each unit is its number
        let a = init_chassis(&req(&["2=6607", "1=6717"], Some("2"))).unwrap();
        let b = init_chassis(&req(&["1=6717-050", "2=6607"], Some("2"))).unwrap();
        assert_eq!(config::emit(&a, Some(config::MACHINE_HEADER)), config::emit(&b, Some(config::MACHINE_HEADER)));
        let units: Vec<(u32, String, &str, bool)> = a.disk_units.iter().map(|u| (u.number, u.unit(), u.image.as_str(), u.load_source)).collect();
        assert_eq!(units, [(1, "6717-050".into(), "storage/dasd0.qcow2", false), (2, "6607-050".into(), "storage/dasd1.qcow2", true)]);
        assert_eq!(a.disk_controller.as_ref().map(Part::type_text).as_deref(), Some("6607-050"), "the load source's type first");
        // the file says it: load_source on unit 2 alone, and the images named by unit number
        let made = init(&shown(&dir), &req(&["2=6607", "1=6717"], Some("2"))).unwrap();
        let text = std::fs::read_to_string(&made.chassis).unwrap();
        assert!(text.contains("[disk_unit.2]\ntype = \"6607-050\"\nimage = \"storage/dasd1.qcow2\"\nload_source = true"), "{text}");
        assert_eq!(text.matches("load_source").count(), 1, "{text}");
        // ... and the engine takes that unit: its image is the one the A/B placement reads
        let c = load_chassis(&shown(&dir)).unwrap();
        let flagged = dasd_image_paths(&c, &dir).load_source_unit().map(|x| x.image.clone());
        assert_eq!(flagged, Some(shown(&dir.join("storage").join("dasd1.qcow2"))));
        assert_eq!(c.units().iter().filter(|u| u.load_source).map(|u| u.key).collect::<Vec<_>>(), [UnitKey(0x0102_0000)]);
        crate::remove_test_dir(&dir);
        // a unit is added beside the default's unit 1, the load source still; one disk unit is the
        // load source without the flag, whatever its number
        let two = init_chassis(&req(&["3=6607"], None)).unwrap();
        assert_eq!(two.disk_units.iter().map(|u| (u.number, u.load_source)).collect::<Vec<_>>(), [(1, true), (3, false)]);
        let mut only = req(&["3=6607"], None);
        only.edits.remove_disk_units = vec![Given::removed_unit("1")];
        assert_eq!(init_chassis(&only).unwrap().load_source_unit().map(|u| u.number), Some(3));
        // the default machine: unit 1, a 6607-050, the load source
        let d = init_chassis(&InitRequest::default()).unwrap();
        assert_eq!(d.disk_units.iter().map(|u| (u.number, u.unit(), u.load_source)).collect::<Vec<_>>(), [(1, "6607-050".to_string(), true)]);
        // --load-source alone moves the flag among the chassis's own units
        assert!(init_chassis(&req(&[], Some("1"))).unwrap().disk_units[0].load_source);
    }

    #[test]
    fn an_ab_ipl_of_a_blank_load_source_names_the_unit_that_carries_the_licensed_internal_code() {
        let dir = std::env::temp_dir().join(format!("solstice-ls-elsewhere-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let req = InitRequest { edits: Edits { disk_units: vec![Given::disk_unit("1=6602"), Given::disk_unit("2=6602")], load_source: Some(Given::load_source("2")), ..Edits::default() }, ..InitRequest::default() };
        init(&shown(&dir), &req).unwrap();
        let c = load_chassis(&shown(&dir)).unwrap();
        let images = dasd_image_paths(&c, &dir);
        assert_eq!(load_source_elsewhere(&c, &images, "A"), None, "both blank: the placement says why");
        // an install's initialization record on unit 1, the flag on unit 2
        let mut f = solstice_devices::dasd::Store::open(&dir.join("storage/dasd0.qcow2"), true).unwrap();
        f.write_at(8, &dasd::init_record()).unwrap();
        drop(f);
        assert!(dasd::initialized(&images.units[0].image) && !dasd::initialized(&images.units[1].image));
        let why = load_source_elsewhere(&c, &images, "B").unwrap();
        assert!(why.starts_with("an IPL type B reads the licensed internal code from the load source, [disk_unit.2] ("), "{why}");
        assert!(why.contains("[disk_unit.1] (") && why.ends_with("load_source = true in [disk_unit.1] (`solstice init DIR --load-source 1` for a new machine)"), "{why}");
        // the flag on the unit that carries it: nothing to say
        let mut c1 = c.clone();
        c1.disk_units[0].load_source = true;
        c1.disk_units[1].load_source = false;
        assert_eq!(load_source_elsewhere(&c1, &dasd_image_paths(&c1, &dir), "B"), None);
        crate::remove_test_dir(&dir);
    }

    #[test]
    fn a_disk_unit_or_load_source_flag_is_refused_by_name() {
        let refused = |units: &[&str], ls: Option<&str>| {
            init_chassis(&InitRequest {
                edits: Edits { disk_units: units.iter().map(|u| Given::disk_unit(u)).collect(), load_source: ls.map(Given::load_source), ..Edits::default() },
                ..InitRequest::default()
            })
            .unwrap_err()
            .0
        };
        assert_eq!(
            refused(&["6717"], None),
            "--disk-unit 6717: name the unit's number -- --disk-unit N=TYPE[-MODEL], N its number on the disk controller (1..126), \
             e.g. --disk-unit 1=6717; with more than one disk unit, --load-source N names the load source"
        );
        // the load source taken off with others left: one of them is named
        let mut req = InitRequest::default();
        req.edits.remove_disk_units = vec![Given::removed_unit("1")];
        req.edits.disk_units = ["2=6607", "3=6607"].map(Given::disk_unit).to_vec();
        assert_eq!(init_chassis(&req).unwrap_err().0, "--load-source N: 2 disk units are declared (2, 3) -- name the one the licensed internal code is installed on");
        req.edits.disk_units.clear();
        let none = init_chassis(&req).unwrap_err().0;
        assert!(none.contains("no [disk_unit.N]"), "every unit taken off: {none}");
        req.edits.remove_disk_units = vec![Given::removed_unit("4")];
        assert_eq!(init_chassis(&req).unwrap_err().0, "--remove-disk-unit 4: no disk unit 4 is declared (the disk units: 1)");
        assert_eq!(refused(&["1=6607", "1=6717"], Some("1")), "--disk-unit 1=6717: unit 1 is --disk-unit 1=6607 already -- one disk unit at each number");
        assert_eq!(refused(&["1=6607"], Some("2")), "--load-source 2: no disk unit 2 is declared (the disk units: 1) -- --disk-unit 2=TYPE[-MODEL] declares it");
        assert_eq!(refused(&[], Some("2")), "--load-source 2: no disk unit 2 is declared (the disk units: 1) -- --disk-unit 2=TYPE[-MODEL] declares it");
        for n in ["0", "127", "128", "255", "01", "x", ""] {
            assert_eq!(refused(&[&format!("{n}=6607")], None), format!("--disk-unit {n}=6607: N is the unit's number on the disk controller, 1..126"));
        }
        assert!(init_chassis(&InitRequest { edits: Edits { disk_units: vec![Given::disk_unit("126=6607")], ..Edits::default() }, ..InitRequest::default() }).is_ok(), "unit 126, key 0x017E0000");
        assert_eq!(refused(&["1=6607"], Some("one")), "--load-source one: N is the unit's number on the disk controller, 1..126");
        assert!(refused(&["1=6600"], None).starts_with("--disk-unit 1=6600: unit 6600-050:"), "{}", refused(&["1=6600"], None));
    }

    #[test]
    fn the_station_flags_parse_as_their_tables_do() {
        assert_eq!(station_flag("1.0=3477-FC:2384").unwrap(), Station::display(crate::twinax::Address::new(1, 0).unwrap(), "3477", "0FC", 2384));
        let p = printer_flag("3.0").unwrap();
        assert_eq!((p.device(), p.output.as_deref(), p.lu()), ("3812-1".to_string(), Some("printers/3.0"), crate::twinax::Address::new(3, 0).unwrap().lu()));
        assert_eq!(printer_flag("3.1=3812-1").unwrap().name(), "3.1");
        assert_eq!(printer_flag("1.0=5225-1").unwrap().device(), "5225-1");
        for (got, want) in [
            (station_flag("1.0"), "--station 1.0: want P.S=TYPE-MODEL:PORT"),
            (station_flag("1.0=3477-FC"), "--station 1.0=3477-FC: want P.S=TYPE-MODEL:PORT"),
            (station_flag("1.0=3477-FC:0.0.0.0:2384"), "--station 1.0=3477-FC:0.0.0.0:2384: [station.\"1.0\"]: device '3477-FC:0.0.0.0'"),
            (station_flag("1.0=3812-1:2384"), "--station 1.0=3812-1:2384: [station.\"1.0\"]: 3812 is a printer -- declare it as [printer.\"1.0\"]"),
            (station_flag("8.0=3477-FC:2384"), "--station 8.0=3477-FC:2384: twinax station 8.0: port 8 is not 0..7"),
            (station_flag("1.0=3477-FC:telnet"), "--station 1.0=3477-FC:telnet: want P.S=TYPE-MODEL:PORT"),
            (station_flag("1.0=3477-FC:70000"), "--station 1.0=3477-FC:70000: [station.\"1.0\"]: port 70000 is not a TCP port"),
            (printer_flag("0.0"), "--printer 0.0: [printer.\"0.0\"]: 0.0 is the system console, a display"),
            (printer_flag("3.0=3477-FC"), "--printer 3.0=3477-FC: [printer.\"3.0\"]: 3477-FC is a display (printers: 3812-1, 5225-1)"),
            (printer_flag("3.0=3812-2"), "--printer 3.0=3812-2: [printer.\"3.0\"]: printer 3812 model 002"),
        ] {
            let e = got.unwrap_err().0;
            assert!(e.starts_with(want), "{e}");
        }
    }

    /// A B10 comes with its printer, a 5225 model 1 at 1.0, unless `--remove-printer 1.0`; a
    /// `--printer 1.0=...` names another in its place.  The other CISC models come with none.
    /// `--own-code`: the 2507 on its own program, and the 6140 on its own code in the built-in
    /// workstation function's place, the console and the model's printer on its cable.
    #[test]
    fn own_code_puts_a_b10s_cards_on_their_own_code() {
        let b10 = InitRequest { edits: Edits { model: Some("B10".into()), ..Edits::default() }, ..InitRequest::default() };
        let mut c = init_chassis(&b10).unwrap();
        let port = c.stations.iter().find_map(|s| s.listen_port).unwrap();
        own_code(&mut c, false).unwrap();
        assert_eq!(c.mfiop.map(|m| (m.code, m.rom, m.panel)), Some((config::MfiopCode::Own, config::MfiopRom::StandIn, config::MfiopPanel::StandIn)), "no file of the user's");
        assert!(c.stations.is_empty(), "the built-in workstation function's stations are the 6140's now");
        assert_eq!(c.twinax_controllers.iter().map(|k| k.position).collect::<Vec<_>>(), [2]);
        let on_cable: Vec<(String, String, u16)> = c.twinax_stations.iter().map(|s| (s.name(), s.device(), s.listen_port)).collect();
        assert_eq!(on_cable, [("2.0.0".to_string(), "3179-2".to_string(), port), ("2.0.1".to_string(), "5225-1".to_string(), 0)]);
        assert!(c.twinax_stations[0].console());
        assert!(config::validate(&c).is_ok(), "{:?}", config::validate(&c));
        // the machine as IBM shipped it: two 6100-015 disk units, the first the load source, on the host's clock
        assert_eq!(c.disk_units.iter().map(|u| (u.number, u.part.ccin.as_str(), u.load_source)).collect::<Vec<_>>(), [(1, "6100", true), (2, "6100", false)]);
        assert_eq!(c.clock.source, config::ClockSource::Host);
        // as the file init writes carries it
        let written = config::emit(&c, None);
        assert!(written.contains("[twinax_station.\"2.0.1\"]") && written.contains("code = \"own\""), "{written}");
        // a controller the chassis already declares is kept
        let before = c.twinax_stations.clone();
        own_code(&mut c, false).unwrap();
        assert_eq!(c.twinax_stations.len(), before.len());
        // a display type named for the console is the console's on the cable
        let req = InitRequest { edits: Edits { model: Some("B10".into()), stations: vec![Given::station("0.0=3196-A1:2400")], ..Edits::default() }, ..InitRequest::default() };
        let mut named = init_chassis(&req).unwrap();
        own_code(&mut named, true).unwrap();
        assert_eq!((named.twinax_stations[0].device(), named.twinax_stations[0].listen_port), ("3196-A1".to_string(), 2400));
        // another model's cards need the user's files or a tape
        let a02 = InitRequest { edits: Edits { model: Some("A02".into()), ..Edits::default() }, ..InitRequest::default() };
        assert!(own_code(&mut init_chassis(&a02).unwrap(), false).unwrap_err().0.contains("9404 B10"));
    }

    /// A B10's `init` leaves the stand-in model-unique tape in the machine's storage, made for
    /// the feature, model and control-store load its system VPD will hold, and says how to load
    /// it; another model's leaves none.
    #[test]
    fn a_b10s_init_composes_the_stand_in_model_unique_tape() {
        let dir = std::env::temp_dir().join(format!("solstice-init-mulic-standin-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let model = |m: &str| InitRequest { edits: Edits { model: Some(m.into()), ..Edits::default() }, ..InitRequest::default() };
        let b10 = dir.join("b10");
        let made = init(&shown(&b10), &model("B10")).unwrap();
        let tape = mulic_standin(&b10);
        assert_eq!(made.mulic_standin, Some((shown(&tape), "QFILEMCD.2508.B10".to_string())));
        assert_eq!(solstice_media::medium::tape_volume_labels(&tape).unwrap().1, "QFILEMCD.2508.B10");
        let reel = std::fs::read(&tape).unwrap();
        let first = solstice_media::medium::tape_file_records(&tape, 0).unwrap()[0];
        assert_eq!(first.1 as usize, solstice_media::mulic_standin::HEADER);
        assert_eq!(reel[first.0 as usize..][..solstice_media::mulic_standin::HEADER], solstice_media::mulic_standin::header(0x8174_0110));
        let lines = made_lines(&made).join("\n");
        assert!(lines.contains("the stand-in below") && lines.contains(&format!("--tape load {}", shown(&tape))), "{lines}");
        let f02 = dir.join("f02");
        let made = init(&shown(&f02), &model("F02")).unwrap();
        assert_eq!(made.mulic_standin, None);
        assert!(!mulic_standin(&f02).exists() && !made_lines(&made).join("\n").contains("stand-in"));
        // write-protected; made again by another `init --force`, and gone when that makes another model
        assert!(std::fs::metadata(&tape).unwrap().permissions().readonly());
        assert!(init(&shown(&b10), &InitRequest { force: true, ..model("B10") }).unwrap().mulic_standin.is_some() && tape.exists());
        init(&shown(&b10), &InitRequest { force: true, ..model("F02") }).unwrap();
        assert!(!tape.exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_b10_comes_with_a_5225_at_1_0_unless_removed() {
        let printers = |edits: Edits| -> Vec<(String, String)> {
            let req = InitRequest { edits: Edits { model: Some("B10".into()), ..edits }, ..InitRequest::default() };
            init_chassis(&req).unwrap().sorted_stations().iter().filter(|s| s.printer()).map(|s| (s.name(), s.device())).collect()
        };
        let p = |name: &str, device: &str| (name.to_string(), device.to_string());
        assert_eq!(printers(Edits::default()), [p("1.0", "5225-1")]);
        assert_eq!(printers(Edits { remove_printers: vec![Given::address("--remove-printer", "1.0")], ..Edits::default() }), []);
        assert_eq!(printers(Edits { printers: vec![Given::printer("1.0=3812-1")], ..Edits::default() }), [p("1.0", "3812-1")]);
        assert_eq!(printers(Edits { printers: vec![Given::printer("2.0=3812-1")], ..Edits::default() }), [p("1.0", "5225-1"), p("2.0", "3812-1")]);
        let a02 = InitRequest { edits: Edits { model: Some("A02".into()), ..Edits::default() }, ..InitRequest::default() };
        assert!(init_chassis(&a02).unwrap().stations.iter().all(|s| !s.printer()), "the A02 comes with none");
    }

    #[test]
    fn init_declares_a_printer_at_3_0_unless_no_printer_and_a_printer_flag_names_it_or_adds_one() {
        let printers = |req: InitRequest| -> Vec<(String, String, Option<String>)> {
            init_chassis(&req).unwrap().sorted_stations().iter().filter(|s| s.printer()).map(|s| (s.name(), s.device(), s.output.clone())).collect()
        };
        let printer = |name: &str| (name.to_string(), DEFAULT_PRINTER.to_string(), Some(format!("printers/{name}")));
        assert_eq!(printers(InitRequest::default()), [printer("3.0")], "the built-in chassis's printer");
        assert_eq!(printers(InitRequest { edits: Edits { remove_printers: vec![Given::address("--remove-printer", "3.0")], ..Edits::default() }, ..InitRequest::default() }), [], "--no-printer");
        // --printer 3.0 names the default's model; another address is a printer beside it
        assert_eq!(printers(InitRequest { edits: Edits { printers: vec![Given::printer("3.0=3812-1")], ..Edits::default() }, ..InitRequest::default() }), [printer("3.0")]);
        assert_eq!(printers(InitRequest { edits: Edits { printers: vec![Given::printer("1.0")], ..Edits::default() }, ..InitRequest::default() }), [printer("1.0"), printer("3.0")]);
        assert_eq!(printers(InitRequest { edits: Edits { printers: vec![Given::printer("1.0")], remove_printers: vec![Given::address("--remove-printer", "3.0")], ..Edits::default() }, ..InitRequest::default() }), [printer("1.0")]);
        // a display at 3.0 takes the default's place
        let display = init_chassis(&InitRequest { edits: Edits { stations: vec![Given::station("3.0=3477-FC:2330")], ..Edits::default() }, ..InitRequest::default() }).unwrap();
        assert_eq!(display.stations.iter().map(|s| (s.name(), s.printer())).collect::<Vec<_>>(), [("0.0".to_string(), false), ("3.0".to_string(), false)]);
        // a removal names a device that is there, of its kind
        let remove = |stations: &[&str], printers: &[&str]| {
            let mut req = InitRequest::default();
            req.edits.remove_stations = stations.iter().map(|a| Given::address("--remove-station", a)).collect();
            req.edits.remove_printers = printers.iter().map(|a| Given::address("--remove-printer", a)).collect();
            init_chassis(&req).map_err(|e| e.0)
        };
        assert_eq!(remove(&[], &["1.0"]).unwrap_err(), "--remove-printer 1.0: no printer is declared at 1.0");
        assert_eq!(remove(&["3.0"], &[]).unwrap_err(), "--remove-station 3.0: no display station is declared at 3.0");
        assert!(remove(&["9.0"], &[]).unwrap_err().starts_with("--remove-station 9.0: twinax station 9.0: port 9 is not 0..7"));
        assert!(remove(&["0.0"], &["3.0"]).unwrap().stations.is_empty(), "the console and the printer taken off");
        // a B10's console and the printer beside it go together: checked once both are out
        let mut b10 = InitRequest { edits: Edits { model: Some("B10".into()), ..Edits::default() }, ..InitRequest::default() };
        b10.edits.remove_stations = vec![Given::address("--remove-station", "0.0")];
        b10.edits.remove_printers = vec![Given::address("--remove-printer", "1.0")];
        assert!(init_chassis(&b10).unwrap().stations.is_empty(), "a B10's console and its printer taken off");
        // the file says it, and info lists it
        let dir = std::env::temp_dir().join(format!("solstice-init-printer-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        init(&shown(&dir), &InitRequest::default()).unwrap();
        let text = std::fs::read_to_string(dir.join(CHASSIS_FILE)).unwrap();
        assert!(text.contains("[printer.\"3.0\"]\ndevice = \"3812-1\"\noutput = \"printers/3.0\""), "{text}");
        assert!(dir.join(STORAGE).is_dir() && nv_store(&dir).is_file() && dir.join("storage/dasd0.qcow2").is_file());
        crate::remove_test_dir(&dir);
    }

    #[test]
    fn init_s38_declares_a_wsce_and_four_3179_2s_and_station_flags_edit_them() {
        let s38 = |edits: Edits| init_chassis(&InitRequest { edits: Edits { model: Some(config::S38_MODEL.into()), ..edits }, ..InitRequest::default() }).map_err(|e| e.0);
        let decl = |c: &ChassisConfig| -> (Vec<String>, Vec<(String, String, u16)>) {
            (c.work_station_controllers.iter().map(|w| format!("{w}")).collect(), c.work_stations.iter().map(|w| (w.name(), w.device(), w.port)).collect())
        };
        let ws = |name: &str, device: &str, port: u16| (name.to_string(), device.to_string(), port);
        let wsce = |ou: &str| format!("WSCE at OU {ou}");
        // the default: a WSCE at OU 30, four 3179-2s at unit addresses 00..03 on the ports after
        // the console's
        let defaults = |from: usize| [ws("30-00", "3179-2", 2324), ws("30-01", "3179-2", 2325), ws("30-02", "3179-2", 2326), ws("30-03", "3179-2", 2327)][from..].to_vec();
        let c = s38(Edits::default()).unwrap();
        assert_eq!(decl(&c), (vec![wsce("30")], defaults(0)));
        assert_eq!(c.stations.iter().map(|s| (s.name(), s.listen_port)).collect::<Vec<_>>(), [("0.0".to_string(), Some(2323))], "the console is unchanged");
        // --station OU-UU replaces the display at that address or adds one; a new OU gets a WSCE
        let edits = |stations: &[&str], removed: &[&str], controllers: &[&str]| Edits {
            work_stations: stations.iter().map(|t| Given::work_station(t)).collect(),
            remove_work_stations: removed.iter().map(|t| Given::work_station_key(t)).collect(),
            remove_work_station_controllers: controllers.iter().map(|t| Given::work_station_controller(t)).collect(),
            ..Edits::default()
        };
        assert_eq!(decl(&s38(edits(&["30-00=3179-2:23"], &[], &[])).unwrap()).1, [vec![ws("30-00", "3179-2", 23)], defaults(1)].concat(), "a default's port");
        assert_eq!(decl(&s38(edits(&["30-05=5251-11:2335"], &[], &[])).unwrap()).1, [defaults(0), vec![ws("30-05", "5251-11", 2335)]].concat());
        assert_eq!(decl(&s38(edits(&["32-03=5292-2:2401"], &["30-00"], &[])).unwrap()), (vec![wsce("30"), wsce("32")], [defaults(1), vec![ws("32-03", "5292-2", 2401)]].concat()));
        // the removals: a display, a controller with its displays; then a display may come back
        assert_eq!(decl(&s38(edits(&[], &["30-00"], &[])).unwrap()), (vec![wsce("30")], defaults(1)));
        assert_eq!(decl(&s38(edits(&[], &[], &["30"])).unwrap()), (vec![], vec![]), "no work station controller");
        assert_eq!(decl(&s38(edits(&["30-05=5251-11:2325"], &[], &["30"])).unwrap()), (vec![wsce("30")], vec![ws("30-05", "5251-11", 2325)]), "the removals first");
        // the refusals name the flag
        assert_eq!(s38(edits(&[], &["30-07"], &[])).unwrap_err(), "--remove-station 30-07: no display station is declared at 30-07");
        assert_eq!(s38(edits(&[], &[], &["32"])).unwrap_err(), "--remove-work-station-controller 32: no work station controller is declared at OU 32");
        assert!(s38(edits(&["30-40=3179-2:2399"], &[], &[])).unwrap_err().starts_with("--station 30-40=3179-2:2399: [work_station.\"30-40\"]: unit address 40"));
        assert!(s38(edits(&["30-01=3179-2:2323"], &[], &[])).unwrap_err().ends_with("port 2323: [station.\"0.0\"] already listens on it"));
        assert!(s38(edits(&["30-05=3179-2:2324"], &[], &[])).unwrap_err().ends_with("port 2324: [work_station.\"30-00\"] already listens on it"));
        assert!(s38(edits(&["30-01=1234-5:2399"], &[], &[])).unwrap_err().contains("is not a display the machine presents"));
        assert!(s38(edits(&["30-01=3179-2"], &[], &[])).unwrap_err().starts_with("--station 30-01=3179-2: want OU-UU=TYPE-MODEL:PORT"));
        assert!(s38(edits(&["30-05=3179-2:2399", "30-05=5251-11:2400"], &[], &[])).unwrap_err().contains("one display at each address"));
        let as400 = init_chassis(&InitRequest { edits: edits(&["30-01=3179-2:2399"], &[], &[]), ..InitRequest::default() }).unwrap_err().0;
        assert!(as400.contains("OU-UU is a System/38's display station"), "{as400}");
        // the file says it, read back as written
        let dir = std::env::temp_dir().join(format!("solstice-init-s38-wsc-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        init(&shown(&dir), &InitRequest { edits: Edits { model: Some(config::S38_MODEL.into()), ..Edits::default() }, ..InitRequest::default() }).unwrap();
        let text = std::fs::read_to_string(dir.join(CHASSIS_FILE)).unwrap();
        assert!(text.contains("[work_station_controller.\"30\"]"), "{text}");
        assert!(text.contains("[work_station.\"30-00\"]") && text.contains("device = \"3179-2\"") && text.contains("port = 2324"), "{text}");
        assert!(text.contains("[work_station.\"30-03\"]") && text.contains("port = 2327"), "{text}");
        assert_eq!(decl(&config::load(&shown(&dir.join(CHASSIS_FILE))).unwrap()), decl(&c));
        // config adds a display to a machine whose declaration has no controller
        let mut bare = c.clone();
        bare.work_station_controllers.clear();
        bare.work_stations.clear();
        apply(&mut bare, &edits(&["30-05=5251-11:2325"], &[], &[])).unwrap();
        assert_eq!(decl(&bare), (vec![wsce("30")], vec![ws("30-05", "5251-11", 2325)]));
        crate::remove_test_dir(&dir);
    }

    #[test]
    fn the_basic_wsc_and_its_960_character_displays_by_flag() {
        let s38 = |edits: Edits| init_chassis(&InitRequest { edits: Edits { model: Some(config::S38_MODEL.into()), ..edits }, ..InitRequest::default() }).map_err(|e| e.0);
        let kinds = |c: &ChassisConfig| c.work_station_controllers.iter().map(|w| format!("{w}")).collect::<Vec<_>>();
        let edits = |controllers: &[&str], stations: &[&str]| Edits {
            work_station_controllers: controllers.iter().map(|t| Given::work_station_controller_kind(t)).collect(),
            work_stations: stations.iter().map(|t| Given::work_station(t)).collect(),
            ..Edits::default()
        };
        // the default WSCE made the basic WSC, its 3179-2s kept, and a 5252's two halves on it
        let c = s38(edits(&["30=WSC"], &["30-04=5252-1:2404", "30-05=5252-1:2405"])).unwrap();
        assert_eq!(kinds(&c), ["WSC at OU 30"]);
        assert_eq!(c.work_stations.iter().filter(|w| w.is_960()).count(), 2);
        assert_eq!(c.work_stations.len(), 6);
        // a 960-character display on a WSCE is refused, naming the way out
        let e = s38(edits(&[], &["30-04=5251-1:2404"])).unwrap_err();
        assert!(e.contains("a 5251-1 attaches to a basic WSC only") && e.contains("--work-station-controller 30=WSC"), "{e}");
        // a new OU gets the WSC a 960-character display needs
        assert_eq!(kinds(&s38(edits(&[], &["70-00=5251-1:2470"])).unwrap()), ["WSCE at OU 30", "WSC at OU 70"]);
        // a WSC only at WSC1..4's OUs; the kind named right
        assert!(s38(edits(&["32=WSC"], &[])).unwrap_err().contains("OU 32 takes a WSCE only"));
        assert_eq!(kinds(&s38(edits(&["32=wsce"], &[])).unwrap()), ["WSCE at OU 30", "WSCE at OU 32"]);
        assert!(s38(edits(&["30=5251"], &[])).unwrap_err().contains("\"5251\" is no work station controller"));
        assert!(s38(edits(&["30"], &[])).unwrap_err().contains("OU=WSC or OU=WSCE"));
        // a WSCE back from the WSC refuses the 960-character displays on it
        let mut back = c.clone();
        let e = apply(&mut back, &edits(&["30=WSCE"], &[])).unwrap_err().0;
        assert!(e.contains("attaches to a basic WSC only"), "{e}");
    }

    #[test]
    fn station_flags_declare_a_2661_beside_or_in_place_of_the_workstation_function() {
        let a02 = |e: Edits| init_chassis(&InitRequest { edits: Edits { model: Some("A02".into()), ..e }, ..InitRequest::default() }).map_err(|e| e.0);
        type Station = (String, String, u16);
        let decl = |c: &ChassisConfig| -> (Vec<(u8, String)>, Vec<Station>) {
            (
                c.twinax_controllers.iter().map(|k| (k.position, k.keymap.name().to_string())).collect(),
                c.twinax_stations.iter().map(|s| (s.name(), s.device(), s.listen_port)).collect(),
            )
        };
        let st = |name: &str, device: &str, port: u16| (name.to_string(), device.to_string(), port);
        let stations = |t: &[&str]| t.iter().map(|t| Given::twinax_station(t)).collect::<Vec<_>>();
        // beside the workstation function: the 2661 is declared with its first display, which
        // keeps the built-in console
        let c = a02(Edits { twinax_stations: stations(&["3.0.0:5270", "3.0.1=3196-A1:5271"]), ..Edits::default() }).unwrap();
        assert_eq!(decl(&c), (vec![(3, "mac".into())], vec![st("3.0.0", "3179-2", 5270), st("3.0.1", "3196-A1", 5271)]));
        assert!(c.stations.iter().any(|s| s.console()), "the built-in console stays");
        // a keymap; then the removals: a display, the last display takes the 2661 with it, and
        // the controller with its displays
        let keyed = a02(Edits { twinax_stations: stations(&["9.0.0:5270"]), keymaps: vec![Given::keymap("9=pc")], ..Edits::default() }).unwrap();
        assert_eq!(decl(&keyed).0, [(9, "pc".to_string())]);
        // its one display removed and declared again in one command: the 2661 keeps its keymap
        let mut moved = keyed.clone();
        let again = Edits { remove_twinax_stations: vec![Given::twinax_station_key("9.0.0")], twinax_stations: stations(&["9.0.0:5271"]), ..Edits::default() };
        apply(&mut moved, &again).unwrap();
        assert_eq!(decl(&moved), (vec![(9, "pc".into())], vec![st("9.0.0", "3179-2", 5271)]));
        let mut edited = c.clone();
        apply(&mut edited, &Edits { remove_twinax_stations: vec![Given::twinax_station_key("3.0.0")], ..Edits::default() }).unwrap();
        assert_eq!(decl(&edited), (vec![(3, "mac".into())], vec![st("3.0.1", "3196-A1", 5271)]));
        apply(&mut edited, &Edits { remove_twinax_stations: vec![Given::twinax_station_key("3.0.1")], ..Edits::default() }).unwrap();
        assert_eq!(decl(&edited), (vec![], vec![]), "the 2661 goes with its last display");
        let mut edited = c.clone();
        apply(&mut edited, &Edits { remove_work_station_controllers: vec![Given::work_station_controller("3")], ..Edits::default() }).unwrap();
        assert_eq!(decl(&edited), (vec![], vec![]), "--remove-work-station-controller 3 takes it out with its displays");
        // in the workstation function's place: its devices are removed first, by flag
        let refused = a02(Edits { twinax_stations: stations(&["2.0.0:5250"]), ..Edits::default() }).unwrap_err();
        assert!(refused.starts_with("--station 2.0.0:5250: a 2661 at card position 2 takes the built-in workstation function's place"), "{refused}");
        let builtin: Vec<String> = a02(Edits::default()).unwrap().sorted_stations().iter().map(|s| s.name()).collect();
        assert!(builtin.iter().all(|name| refused.contains(&format!(" {name}"))), "{refused} names {builtin:?}");
        let mut removals = Edits { twinax_stations: stations(&["2.0.0:5250", "2.0.1:5251"]), ..Edits::default() };
        for s in a02(Edits::default()).unwrap().sorted_stations() {
            match s.printer() {
                true => removals.remove_printers.push(Given::address("--remove-printer", &s.name())),
                false => removals.remove_stations.push(Given::address("--remove-station", &s.name())),
            }
        }
        let console = a02(removals.clone()).unwrap();
        assert!(console.stations.is_empty() && console.twinax_stations[0].console());
        assert_eq!(decl(&console).0, [(2, "mac".to_string())]);
        // written and read back, the default keymap too (a controller with no other key)
        let dir = std::env::temp_dir().join(format!("solstice-init-2661-console-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        init(&shown(&dir), &InitRequest { edits: Edits { model: Some("A02".into()), ..removals }, ..InitRequest::default() }).unwrap();
        assert_eq!(decl(&config::load(&shown(&dir.join(CHASSIS_FILE))).unwrap()), decl(&console));
        crate::remove_test_dir(&dir);
        // the refusals name the flag
        assert!(a02(Edits { twinax_stations: stations(&["3.0.0"]), ..Edits::default() }).unwrap_err().starts_with("--station 3.0.0: want C.P.A[=TYPE-MODEL]:PORT"));
        assert!(a02(Edits { twinax_stations: stations(&["3.0.0=3179-2"]), ..Edits::default() }).unwrap_err().starts_with("--station 3.0.0=3179-2: want C.P.A[=TYPE-MODEL]:PORT"), "a display has a port");
        assert!(a02(Edits { twinax_stations: stations(&["3.8.0:5270"]), ..Edits::default() }).unwrap_err().contains("port 8 is not 0..7"));
        assert!(a02(Edits { twinax_stations: stations(&["3.0.0=9999-1:5270"]), ..Edits::default() }).unwrap_err().contains("not a twinax display"));
        assert!(a02(Edits { twinax_stations: stations(&["3.0.0:5270", "3.0.0:5271"]), ..Edits::default() }).unwrap_err().contains("one display at each address"));
        assert!(a02(Edits { twinax_stations: stations(&["3.0.0:5270", "4.0.0:5271"]), ..Edits::default() }).unwrap_err().contains("the machine takes one"));
        assert!(a02(Edits { twinax_stations: stations(&["3.0.0:5270", "3.0.1:5270"]), ..Edits::default() }).unwrap_err().contains("already listens on it"));
        assert!(a02(Edits { twinax_stations: stations(&["3.0.0:2323"]), ..Edits::default() }).unwrap_err().contains("already listens on it"), "the console's port");
        assert!(a02(Edits { keymaps: vec![Given::keymap("3=pc")], ..Edits::default() }).unwrap_err().contains("no 2661 is declared at card position 3"));
        assert!(a02(Edits { remove_twinax_stations: vec![Given::twinax_station_key("3.0.0")], ..Edits::default() }).unwrap_err().contains("no display is declared at 3.0.0"));
        assert!(a02(Edits { remove_work_station_controllers: vec![Given::work_station_controller("3")], ..Edits::default() }).unwrap_err().contains("no 2661 is declared at card position 3"));
        let risc = init_chassis(&InitRequest { edits: Edits { twinax_stations: stations(&["3.0.0:5270"]), ..Edits::default() }, ..InitRequest::default() }).unwrap_err().0;
        assert!(risc.contains("an A02's, an F02's, a B10's, a P03's or a 200's"), "{risc}");
        for model in ["F04", "D02"] {
            // the same image as the A02's, but not a machine the 2661 is declared for
            let e = Edits { model: Some(model.into()), twinax_stations: stations(&["3.0.0:5270"]), ..Edits::default() };
            let refused = init_chassis(&InitRequest { edits: e, ..InitRequest::default() }).unwrap_err().0;
            assert!(refused.contains(&format!("machine model \"{model}\"")), "{refused}");
        }
        // the forms: C.P.A is the 2661's, P.S the workstation function's, OU-UU the System/38's
        assert!(names_twinax_station("3.0.0:5270") && names_twinax_station("3.0.1=3196-A1:5271") && names_twinax_station("3.0.0"));
        assert!(!names_twinax_station("1.0=3477-FC:2324") && !names_twinax_station("30-05=5251-11:2325"));
        // the file says it, read back as written
        let dir = std::env::temp_dir().join(format!("solstice-init-2661-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let req = InitRequest {
            edits: Edits { model: Some("A02".into()), twinax_stations: stations(&["3.0.0:5270"]), keymaps: vec![Given::keymap("3=pc")], ..Edits::default() },
            ..InitRequest::default()
        };
        init(&shown(&dir), &req).unwrap();
        let text = std::fs::read_to_string(dir.join(CHASSIS_FILE)).unwrap();
        assert!(text.contains("[twinax_controller.\"3\"]") && text.contains("keymap = \"pc\"") && text.contains("[twinax_station.\"3.0.0\"]"), "{text}");
        assert_eq!(decl(&config::load(&shown(&dir.join(CHASSIS_FILE))).unwrap()), (vec![(3, "pc".into())], vec![st("3.0.0", "3179-2", 5270)]));
        // the same file on another machine: an F04 or a D02 (the A02's image) is refused its
        // [twinax_controller], and so is a 2661 at the 2617's card position
        let edited = |text: &str| {
            let path = dir.join("edited.toml");
            std::fs::write(&path, text).unwrap();
            config::load(&shown(&path)).unwrap_err().to_string()
        };
        assert!(text.contains("model = \"A02\""), "{text}");
        for model in ["F04", "D02"] {
            let refused = edited(&text.replace("model = \"A02\"", &format!("model = \"{model}\"")));
            assert!(refused.contains("[twinax_controller.\"3\"]") && refused.contains(&format!("machine model \"{model}\"")), "{refused}");
        }
        let refused = edited(&format!("{text}\n[lan]\ntype = \"2617-001\"\ntap = \"\"\n"));
        assert!(refused.contains("card position 3 is the 2617 LAN IOP's") && refused.contains("put the 2661 in another"), "{refused}");
        // a B10 takes the card too: its 6140
        let b10 = std::env::temp_dir().join(format!("solstice-init-6140-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&b10);
        let req = InitRequest { edits: Edits { model: Some("B10".into()), twinax_stations: stations(&["3.0.0:5270"]), ..Edits::default() }, ..InitRequest::default() };
        init(&shown(&b10), &req).unwrap();
        let c = config::load(&shown(&b10.join(CHASSIS_FILE))).unwrap();
        assert_eq!(decl(&c), (vec![(3, "mac".into())], vec![st("3.0.0", "3179-2", 5270)]));
        crate::remove_test_dir(&b10);
        let comment = c.entries().into_iter().find(|e| e.table == "twinax_controller.\"3\"").and_then(|e| e.table_comment);
        assert_eq!(comment.as_deref(), Some("a 6140 that runs its own code, in this card position"));
        crate::remove_test_dir(&dir);
    }

    #[test]
    fn init_declares_a_3179_2_console_at_0_0_and_a_station_flag_names_it_or_adds_one() {
        let displays = |req: InitRequest| -> Vec<(String, String, Option<u16>, bool)> {
            init_chassis(&req).unwrap().sorted_stations().iter().filter(|s| !s.printer()).map(|s| (s.name(), s.device(), s.listen_port, s.console())).collect()
        };
        let display = |name: &str, device: &str, port: u16| (name.to_string(), device.to_string(), Some(port), name == "0.0");
        assert_eq!(displays(InitRequest::default()), [display("0.0", "3179-2", 2323)], "the built-in chassis's console");
        assert_eq!(displays(InitRequest { edits: Edits { remove_printers: vec![Given::address("--remove-printer", "3.0")], ..Edits::default() }, ..InitRequest::default() }), [display("0.0", "3179-2", 2323)], "--no-printer keeps it");
        // --station 0.0 takes its place; another address is a display beside it
        assert_eq!(displays(InitRequest { edits: Edits { stations: vec![Given::station("0.0=3477-FC:2419")], ..Edits::default() }, ..InitRequest::default() }), [display("0.0", "3477-FC", 2419)]);
        assert_eq!(
            displays(InitRequest { edits: Edits { stations: vec![Given::station("1.0=3477-FC:2324")], ..Edits::default() }, ..InitRequest::default() }),
            [display("0.0", "3179-2", 2323), display("1.0", "3477-FC", 2324)]
        );
        // --remove-station 0.0 makes a machine with no console, RISC and CISC alike; the F02's
        // console is the built-in one, and a --station 0.0 takes its place there too
        let no_console = Edits { remove_stations: vec![Given::address("--remove-station", "0.0")], ..Edits::default() };
        assert_eq!(displays(InitRequest { edits: no_console.clone(), ..InitRequest::default() }), []);
        let f02 = |e: Edits| InitRequest { edits: Edits { model: Some("F02".into()), ..e }, ..InitRequest::default() };
        assert_eq!(displays(f02(Edits::default())), [display("0.0", "3179-2", 2323)]);
        assert_eq!(displays(f02(no_console)), []);
        assert_eq!(displays(f02(Edits { stations: vec![Given::station("0.0=3477-FC:2419")], ..Edits::default() })), [display("0.0", "3477-FC", 2419)]);
        // a printer at 0.0 is refused: the console's address takes a display
        let e = init_chassis(&InitRequest { edits: Edits { printers: vec![Given::printer("0.0")], ..Edits::default() }, ..InitRequest::default() }).unwrap_err().0;
        assert!(e.starts_with("--printer 0.0: [printer.\"0.0\"]: 0.0 is the system console, a display"), "{e}");
    }

    /// A blank CISC load source: the F02's line names the model-unique LIC tape Restore LIC asks
    /// for; an A02's says it asks for none.  The next step names the model's install tape.
    #[test]
    fn a_blank_load_source_says_whether_restore_lic_asks_for_a_model_unique_tape() {
        let dir = std::env::temp_dir().join(format!("solstice-blank-load-source-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let made = |model: &str, name: &str| {
            let req = InitRequest { edits: Edits { model: Some(model.into()), ..Edits::default() }, ..InitRequest::default() };
            init(&shown(&dir.join(name)), &req).unwrap()
        };
        let factory = |model: &str| made(model, model).load_source.unwrap().lines().join("\n");
        let (f02, a02, d02) = (factory("F02"), factory("A02"), factory("D02"));
        assert!(f02.contains("ask for the model-unique LIC tape"), "{f02}");
        assert_eq!(a02, "load source blank: Restore LIC will format it; on the A02 it asks for no model-unique LIC tape");
        assert_eq!(d02, "load source blank: Restore LIC will format it; on the D02 it asks for no model-unique LIC tape");
        let next = |model: &str| made_lines(&made(model, &format!("{model}-next"))).into_iter().find(|l| l.starts_with("next")).unwrap();
        let a02 = next("A02");
        assert!(a02.contains("--tape os400_v3r2master.tap   (the V3R2 master tape,"), "{a02}");
        for model in ["D02", "F04"] {
            let line = next(model);
            assert!(line.contains("--tape v2dist.tap   (an OS/400 V2 distribution tape or SAVSYS cartridge,"), "{line}");
        }
        crate::remove_test_dir(&dir);
    }

    /// Every CISC model writes its declared 4-character machine type (`9402` or `9404`) into its
    /// persisted `sp-nvram.json` system and panel records, and leading-space models such as
    /// `" 200"` preserve their leading EBCDIC blank in the unit record.
    #[test]
    fn cisc_nvram_records_carry_each_models_machine_type_and_leading_space_model() {
        use solstice_environment::placement::{NV_PANEL, NV_SYSTEM, NV_UNIT, UNIT_FIELDS};
        let dir = std::env::temp_dir().join(format!("solstice-cisc-nvram-type-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        for (model, want_type, want_bytes) in [
            ("A02", "9402", [0xF9, 0xF4, 0xF0, 0xF2]),
            ("F02", "9402", [0xF9, 0xF4, 0xF0, 0xF2]),
            ("F04", "9402", [0xF9, 0xF4, 0xF0, 0xF2]),
            ("D02", "9402", [0xF9, 0xF4, 0xF0, 0xF2]),
            ("B10", "9402", [0xF9, 0xF4, 0xF0, 0xF2]),
            ("200", "9404", [0xF9, 0xF4, 0xF0, 0xF4]),
        ] {
            let mdir = dir.join(model);
            let req = InitRequest {
                serial: Some(Given::serial("10-1000001")),
                unique_id: Some(Given::unique_id("0004AC001234")),
                edits: Edits { model: Some(model.into()), ..Edits::default() },
                ..InitRequest::default()
            };
            init(&shown(&mdir), &req).unwrap();
            let store = nv_store(&mdir);
            let text = std::fs::read_to_string(&store).unwrap();
            assert!(text.contains(&format!("\"type\": \"{want_type}\"")), "{model}: {text}");
            let records = chassis::read_nv(&store).unwrap();
            for key in [NV_SYSTEM, NV_PANEL] {
                assert_eq!(&records[&key][0x24..0x28], &want_bytes, "{model} record {key:#x}");
                assert_eq!(chassis::decode_asset(&records[&key]).1, want_type, "{model}");
            }
            assert_eq!(machine_type(&mdir, model), want_type, "{model}");
        }
        // A factory-blank CISC directory still resolves its model's declared machine type, while
        // a factory-blank RISC machine uses `chassis::machine_type` even if its model matches a
        // CISC model name.
        let blank_b10 = dir.join("b10-blank");
        init(&shown(&blank_b10), &InitRequest { factory_blank: true, edits: Edits { model: Some("B10".into()), ..Edits::default() }, ..InitRequest::default() }).unwrap();
        assert_eq!(machine_type_for(&blank_b10, solstice_environment::cisc::ImageKind::CiscV3r2Tape, "B10"), "9402");
        let blank_200 = dir.join("200-blank");
        init(&shown(&blank_200), &InitRequest { factory_blank: true, edits: Edits { model: Some("200".into()), ..Edits::default() }, ..InitRequest::default() }).unwrap();
        assert_eq!(machine_type_for(&blank_200, solstice_environment::cisc::ImageKind::CiscV3r2Tape, "200"), "9404");
        assert_eq!(machine_type_for(&blank_200, solstice_environment::cisc::ImageKind::RiscIBase, "200"), "9401");

        // Persisted NVRAM records for a 9404 with leading-space model " 200".
        let m200_store = dir.join("sp-nvram-200.json");
        let records = chassis::factory_nv_typed("10-1000001", "0004AC001234", config::cisc_machine_type(" 200"), " 200", "2030").unwrap();
        chassis::write_nv(&m200_store, &records, &[]).unwrap();
        let persisted = chassis::read_nv(&m200_store).unwrap();
        for key in [NV_SYSTEM, NV_PANEL] {
            assert_eq!(&persisted[&key][0x24..0x28], &[0xF9, 0xF4, 0xF0, 0xF4]);
            assert_eq!(chassis::decode_asset(&persisted[&key]).1, "9404");
        }
        let model_off = UNIT_FIELDS[0].1;
        assert_eq!(&persisted[&NV_UNIT][model_off..model_off + 4], &[0x40, 0xF2, 0xF0, 0xF0]);
        crate::remove_test_dir(&dir);
    }

    /// `info DIR --json`: the machine at rest, then held by a run (its pid and session), then
    /// after it (the last stop).
    #[test]
    fn info_json_says_the_run_the_declaration_and_the_last_stop() {
        use json::Value;
        let dir = std::env::temp_dir().join(format!("solstice-info-json-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        init(&shown(&dir), &InitRequest { serial: Some(Given::serial("10-12345")), ..InitRequest::default() }).unwrap();
        let read = || Value::from(describe_json(&shown(&dir)).unwrap());
        let v = read();
        assert_eq!(v.get("format").and_then(Value::as_i64), Some(2));
        assert_eq!(v.get("run"), Some(&Value::Null));
        let decl = v.get("declaration").unwrap();
        assert_eq!(decl.get("stations").and_then(Value::as_array).map(<[Value]>::len), Some(1), "the console");
        assert_eq!(decl.get("disk_units").and_then(|u| u.as_array()).and_then(|u| u[0].get("load_source")).and_then(Value::as_bool), Some(true));
        assert_eq!(v.get("identity").and_then(|i| i.get("serial")).and_then(Value::as_str), Some("10-12345"));
        // each disk unit's image: its format, its snapshot table and what that pins
        let unit = |v: &Value| v.get("declaration").and_then(|d| d.get("disk_units")).and_then(Value::as_array).map(|u| u[0].clone()).unwrap();
        let u = unit(&v);
        assert_eq!(u.get("format").and_then(Value::as_str), Some("qcow2"));
        assert_eq!(u.get("dirty").and_then(Value::as_bool), Some(false));
        assert_eq!(u.get("snapshots").and_then(Value::as_array).map(<[Value]>::len), Some(0));
        assert_eq!(u.get("pinned").and_then(Value::as_i64), Some(0));
        let image = dir.join("storage/dasd0.qcow2");
        let mut q = solstice_devices::qcow2::Qcow2::open(&image, true).unwrap();
        q.write(0, &[1; 512], &mut solstice_devices::qcow2::zeros).unwrap();
        q.snapshot_create("snapshot-a-1").unwrap();
        q.write(0, &[2; 512], &mut solstice_devices::qcow2::zeros).unwrap();
        drop(q);
        let u = unit(&read());
        let snaps = u.get("snapshots").and_then(Value::as_array).unwrap();
        assert_eq!(snaps.len(), 1);
        assert_eq!(snaps[0].get("name").and_then(Value::as_str), Some("snapshot-a-1"));
        assert!(snaps[0].get("taken").and_then(Value::as_i64).is_some_and(|t| t > 0));
        assert_eq!(u.get("pinned").and_then(Value::as_i64), Some(64 << 10));
        // no package in storage/snapshots keeps it: warned of, with what only it pins
        let w = u.get("without_package").unwrap();
        assert_eq!(w.get("snapshots").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_str).collect::<Vec<_>>()), Some(vec!["snapshot-a-1"]));
        assert_eq!(w.get("pinned").and_then(Value::as_i64), Some(64 << 10));
        let text = describe_lines(&shown(&dir)).unwrap();
        let warning = text.iter().find(|l| l.starts_with("WARNING    the snapshot table keeps 1 (snapshot-a-1) with no package in storage/snapshots/")).expect("the warning");
        assert!(warning.contains("pinning 1 MiB only they hold") && warning.contains("--delete NAME"), "{warning}");
        std::fs::create_dir_all(dir.join("storage/snapshots")).unwrap();
        std::fs::write(dir.join("storage/snapshots/snapshot-a-1.tar"), b"").unwrap();
        let u = unit(&read());
        assert_eq!(u.get("without_package").and_then(|w| w.get("snapshots")).and_then(Value::as_array).map(<[Value]>::len), Some(0));
        assert!(!describe_lines(&shown(&dir)).unwrap().iter().any(|l| l.starts_with("WARNING")));
        std::fs::remove_file(dir.join("storage/snapshots/snapshot-a-1.tar")).unwrap();
        let lines = crate::dasd::info_lines(&crate::dasd::describe(&shown(&image)).unwrap());
        assert!(lines.iter().any(|l| l.starts_with("pinned     65536 bytes (1 MiB):")), "rounded up as the SNAPSHOT event rounds: {lines:?}");
        let mut s = session::open_session(&dir, session::TerminalMode::Trace, false, false, Box::new(std::io::sink())).unwrap();
        let v = read();
        let run = v.get("run").unwrap();
        assert_eq!(run.get("pid").and_then(Value::as_i64), Some(i64::from(std::process::id())));
        assert_eq!(run.get("session").and_then(Value::as_str), s.dir.file_name().and_then(|n| n.to_str()));
        s.finish(None);
        drop(s);
        let v = read();
        assert_eq!(v.get("run"), Some(&Value::Null));
        assert_eq!(v.get("sessions").and_then(Value::as_i64), Some(1));
        assert!(v.get("last_stop").and_then(Value::as_str).is_some_and(|l| l.starts_with("== STOP")), "{}", v.dump());
        crate::remove_test_dir(&dir);
    }

    /// `config DIR` edits a machine that is not running: what changed is said line by line, an
    /// added disk unit gets its image, one taken off leaves its image, a unit with an image keeps
    /// its type, and a machine in use is refused.
    #[test]
    fn config_edits_the_declaration_of_a_machine_at_rest() {
        let dir = std::env::temp_dir().join(format!("solstice-config-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        init(&shown(&dir), &InitRequest::default()).unwrap();
        let edit = |e: Edits| configure(&shown(&dir), &e).map_err(|e| e.0);
        // a display and a disk unit added, the listen addresses and the control port set
        let done = edit(Edits {
            stations: vec![Given::station("1.0=3477-FC:2324")],
            disk_units: vec![Given::disk_unit("2=6607")],
            listen: Some(Given::listen("127.0.0.1,::1")),
            control_port: Some(Given::control_port("9600")),
            ..Edits::default()
        })
        .unwrap();
        assert!(done.lines.contains(&"+ [station.\"1.0\"]".to_string()), "{:?}", done.lines);
        assert!(done.lines.iter().any(|l| l.starts_with("+ addresses = [\"127.0.0.1\", \"::1\"]")), "{:?}", done.lines);
        assert!(done.lines.iter().any(|l| l.starts_with("+ control_port = 9600")), "{:?}", done.lines);
        assert!(done.lines.iter().any(|l| l.starts_with(&format!("DASD image {} -- a blank 6607-050", shown(&dir.join("storage").join("dasd1.qcow2"))))), "{:?}", done.lines);
        let c = load_chassis(&shown(&dir)).unwrap();
        assert_eq!(c.disk_units.iter().map(|u| (u.number, u.load_source)).collect::<Vec<_>>(), [(1, true), (2, false)]);
        assert_eq!(c.listen.control_port, 9600);
        assert!(!dir.join(format!("{CHASSIS_FILE}.tmp")).exists());
        // the same again changes nothing
        let again = edit(Edits { stations: vec![Given::station("1.0=3477-FC:2324")], ..Edits::default() }).unwrap();
        assert_eq!(again.lines, ["no change: the declaration is as it was"]);
        // a unit with an image keeps its type; one taken off leaves its image
        let e = edit(Edits { disk_units: vec![Given::disk_unit("1=6602")], ..Edits::default() }).unwrap_err();
        assert!(e.starts_with("--disk-unit 1=6602-050: disk unit 1 is a 6607-050 whose image") && e.contains("--remove-disk-unit 1 takes it off"), "{e}");
        let done = edit(Edits { remove_disk_units: vec![Given::removed_unit("2")], remove_stations: vec![Given::address("--remove-station", "1.0")], ..Edits::default() }).unwrap();
        assert!(done.lines.contains(&format!("DASD image {} -- left as it is: disk unit 2 is no longer declared", shown(&dir.join("storage").join("dasd1.qcow2")))), "{:?}", done.lines);
        assert!(dir.join("storage/dasd1.qcow2").is_file());
        assert!(done.lines.contains(&"- [station.\"1.0\"]".to_string()), "{:?}", done.lines);
        // a refusal names its flag and writes nothing
        let before = std::fs::read_to_string(dir.join(CHASSIS_FILE)).unwrap();
        assert!(edit(Edits { main_store: Some(100), ..Edits::default() }).unwrap_err().starts_with("--main-store 100: "));
        assert_eq!(std::fs::read_to_string(dir.join(CHASSIS_FILE)).unwrap(), before);
        // the machine in use: refused
        let mut s = session::open_session(&dir, session::TerminalMode::Trace, false, false, Box::new(std::io::sink())).unwrap();
        let e = edit(Edits { main_store: Some(256), ..Edits::default() }).unwrap_err();
        assert!(e.contains("in use"), "{e}");
        s.finish(None);
        drop(s);
        edit(Edits { main_store: Some(256), ..Edits::default() }).unwrap();
        crate::remove_test_dir(&dir);
    }

    /// The machine a running instance holds: `init --force` and `init --blank-image` refuse to
    /// remake it, naming the instance's process, and touch nothing; once it ends, both may.
    #[test]
    fn init_refuses_to_remake_a_machine_while_an_instance_holds_it() {
        let dir = std::env::temp_dir().join(format!("solstice-init-in-use-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let req = InitRequest { edits: Edits { disk_units: vec![Given::disk_unit("1=6602")], ..Edits::default() }, ..InitRequest::default() };
        init(&shown(&dir), &req).unwrap();
        let declared = std::fs::read(dir.join(CHASSIS_FILE)).unwrap();
        std::fs::remove_file(dir.join("storage/dasd0.qcow2")).unwrap();
        // an instance: the lock taken as a run takes it
        let s = session::open_session(&dir, session::TerminalMode::Trace, false, false, Box::new(std::io::sink())).unwrap();
        let refusal = format!("{} is in use (pid {}): the machine cannot be changed while it runs", shown(&dir), std::process::id());
        assert_eq!(init(&shown(&dir), &InitRequest { force: true, ..req.clone() }).unwrap_err().0, refusal, "init --force");
        assert_eq!(blank_image(&shown(&dir), 1).unwrap_err().0, refusal, "init --blank-image");
        assert_eq!(crate::snapshot::init_from(&shown(&dir), "no-such.tar", true).unwrap_err(), refusal, "init --from --force");
        assert_eq!(std::fs::read(dir.join(CHASSIS_FILE)).unwrap(), declared, "the declaration untouched");
        assert!(!dir.join("storage/dasd0.qcow2").exists(), "no image made");
        drop(s);
        // the instance gone: both remake it
        blank_image(&shown(&dir), 1).unwrap();
        init(&shown(&dir), &InitRequest { force: true, ..req }).unwrap();
        crate::remove_test_dir(&dir);
    }

    #[test]
    fn a_flag_the_chassis_refuses_is_named_and_makes_nothing() {
        let refused = |req: InitRequest| init_chassis(&req).unwrap_err().0;
        let with = |stations: &[&str], printers: &[&str]| InitRequest {
            edits: Edits { stations: stations.iter().map(|s| Given::station(s)).collect(), printers: printers.iter().map(|s| Given::printer(s)).collect(), ..Edits::default() },
            ..InitRequest::default()
        };
        assert_eq!(
            refused(with(&["0.0=3477-FC:2323", "1.0=3477-FC:2323"], &[])),
            "--station 1.0=3477-FC:2323: [station.\"1.0\"] port 2323: station 0.0 already listens on it"
        );
        assert!(refused(with(&["1.0=5555-1:2324"], &[])).starts_with("--station 1.0=5555-1:2324: the bus: [station.\"1.0\"]: ccin '5555' model '001'"));
        assert_eq!(refused(with(&["1.0=3477-FC:2324"], &["1.0"])), "--printer 1.0: station 1.0 is --station 1.0=3477-FC:2324 already -- one device at each address");
        let e = refused(InitRequest { edits: Edits { ethernet: Some(Some("no/such".into())), ..Edits::default() }, ..InitRequest::default() });
        assert!(e.starts_with("--ethernet no/such: [lan] tap = 'no/such': an interface name is"), "{e}");
        let e = refused(InitRequest { edits: Edits { main_store: Some(100), ..Edits::default() }, ..InitRequest::default() });
        assert!(e.starts_with("--main-store 100: [machine] main_store = 100 MB: refused"), "{e}");
        // --no-tape leaves the tape out; --ethernet "" declares the card with no wire
        let c = init_chassis(&InitRequest { edits: Edits { remove_tape: true, ethernet: Some(None), ..Edits::default() }, ..InitRequest::default() }).unwrap();
        assert!(c.tape.is_none() && c.tape_controller.is_none());
        assert_eq!(c.lan.as_ref().map(|l| l.tap.as_deref()), Some(None));
        // on a CISC 9402, --ethernet declares its LAN card, the 2617 LAN IOP
        let a02 = InitRequest { edits: Edits { model: Some("A02".into()), ethernet: Some(Some("sol3".into())), ..Edits::default() }, ..InitRequest::default() };
        let lan = init_chassis(&a02).unwrap().lan.unwrap();
        assert_eq!((lan.part.ccin.to_string(), lan.part.model.as_str(), lan.tap.as_deref()), ("2617".into(), "001", Some("sol3")));
        // on the D02 the 2625, on the F04 the 2617
        for (model, ccin) in [("D02", "2625"), ("F04", "2617")] {
            let v2 = InitRequest { edits: Edits { model: Some(model.into()), ethernet: Some(Some("sol3".into())), ..Edits::default() }, ..InitRequest::default() };
            let lan = init_chassis(&v2).unwrap().lan.unwrap();
            assert_eq!((lan.part.ccin.to_string(), lan.part.model.as_str()), (ccin.into(), "001"), "{model}");
        }
        // a refusal leaves no directory behind
        let dir = std::env::temp_dir().join(format!("solstice-init-flags-{}", std::process::id()));
        let machine = dir.join("machine");
        let e = init(&shown(&machine), &with(&["0.0=3477-FC:2323", "1.0=3477-FC:2323"], &[])).unwrap_err().0;
        assert!(e.starts_with("--station 1.0=3477-FC:2323"), "{e}");
        assert!(!machine.exists());
    }

    #[test]
    fn default_shared_guest_suggestion_uses_suid_and_survives_readback() {
        if !config::shared_nat_by_default() {
            return;
        }
        let dir = std::env::temp_dir().join(format!("solstice-suid-ip-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let req = InitRequest { unique_id: Some(Given::unique_id("0004AC1A2233")), ..InitRequest::default() };
        init(&shown(&dir), &req).unwrap();
        let lan = config::load(&shown(&dir.join(CHASSIS_FILE))).unwrap().lan.unwrap();
        let id = req.unique_id.as_ref().unwrap().read.clone().unwrap();
        assert_eq!(lan.guest_address, Some(config::macos_shared_guest_for_id(&id)));
        assert_ne!(ethernet::spelled(&lan.guest_address), "192.168.251.150");
        crate::remove_test_dir(&dir);
    }

    #[test]
    fn info_lists_the_stations_the_printers_the_tape_unit_and_the_lan_port() {
        let dir = std::env::temp_dir().join(format!("solstice-info-attach-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let req = InitRequest { unique_id: Some(Given::unique_id("0004AC1A2233")), edits: Edits { disk_units: vec![Given::disk_unit("1=6602")], ..tour().edits }, ..tour() };
        init(&shown(&dir), &req).unwrap();
        let info = describe_lines(&shown(&dir)).unwrap();
        let from = info.iter().position(|l| l.starts_with("station ")).unwrap();
        let tap = if ethernet::exists("sol0") { "" } else { "; not on this host now" };
        assert_eq!(
            info[from..from + 6].to_vec(),
            [
                "station    0.0 3179-2 (LU 0)  tn5250 127.0.0.1:2323  (the console)".to_string(),
                "station    1.0 3179-2 (LU 7)  tn5250 127.0.0.1:2324".to_string(),
                "station    2.0 3477-FC (LU 14)  tn5250 127.0.0.1:2325".to_string(),
                format!("printer    3.0 3812-1 (LU 21)  jobs into {}: none yet", shown(&dir.join("printers").join("3.0"))),
                format!("tape unit  6380-001: empty at power-on (`{PROGRAM} boot --tape TAP` or `{PROGRAM} media --tape load` loads a cartridge)"),
                format!("LAN port   2723-001: tap sol0 (attached at power-on{tap}); MAC 02:04:ac:1a:22:33 (from the system unique ID 0004ac1a2233)"),
            ]
        );
        assert!(info[from + 6].starts_with("media      "), "{}", info[from + 6]);
        crate::remove_test_dir(&dir);
        // a machine without them says so
        let req = InitRequest { edits: Edits { disk_units: vec![Given::disk_unit("1=6602")], remove_tape: true, ..Edits::default() }, ..InitRequest::default() };
        init(&shown(&dir), &req).unwrap();
        let info = describe_lines(&shown(&dir)).unwrap();
        assert!(info.contains(&"tape unit  none: the chassis declares no tape unit".to_string()), "{info:?}");
        if !config::shared_nat_by_default() {
            assert!(info.contains(&"LAN port   none: the chassis declares no LAN card".to_string()), "{info:?}");
        } else {
            let ip = config::load(&shown(&dir.join(CHASSIS_FILE))).unwrap().lan.unwrap().guest_address.unwrap();
            assert!(info.iter().any(|line| line.contains("vmnet shared NAT") && line.contains(&format!("static OS/400 IP {ip}"))), "{info:?}");
        }
        crate::remove_test_dir(&dir);
    }
}

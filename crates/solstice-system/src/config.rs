//! The machine declaration: what machine this is, in one TOML file (`chassis.toml`).
//!
//! ```text
//!     solstice init DIR [--chassis CHASSIS.toml] [flags]   # writes DIR/chassis.toml
//!     solstice boot DIR --ipl A|B|C|D --keyswitch M|N [--cdrom ISO] [--tape TAP]
//!     solstice config                      # the schema: every table and key, its default, its meaning
//!     solstice config --config CHASSIS.toml   # a file, validated, written back as it declares
//! ```
//!
//! The file is the machine: the hardware the IOP reports, each part once, and what each device
//! is attached to on the host (each disk unit's image, each display's TN5250 port, each
//! printer's folder, the LAN's TAP interface), with the clock it keeps and how its runs are
//! logged.  Every fact is said in one place:
//!
//! ```text
//!     format = 2                the machine format: this schema and the directory's layout
//!     [machine]                 model, feature, main_store, environment
//!     [iop]                     type
//!     [workstation_controller]  type
//!     [station."P.S"]           a display at twinax port P, switch setting S: device, port
//!     [printer."P.S"]           a printer: device, output
//!     [listen]                  addresses every socket binds; the control socket's port
//!     [disk_controller]         type
//!     [disk_unit.N]             disk unit N on the disk controller: type, image, load_source
//!     [optical_controller]      type          [optical]   type
//!     [tape_controller]         type          [tape]      type
//!     [lan]                     the adapter and its port, one card: type, tap
//!     [clock]                   what the time base follows, where the time of day starts
//!     [log]                     how much a run's logs say
//!     [debug]                   the run's debugger: its endpoints, what a client may do
//! ```
//!
//! A type is "CCIN-model" (a CCIN alone is a blank model).  A required key has no default and
//! is always written; an optional key has one default and is written only when it differs from
//! it.  What is derived is never written: resource keys, unit-address formats, the 16- or
//! 32-bit form, a unit's serial when it is the reference pattern, the LAN's address.  What one
//! IPL chooses -- the IPL type, the keylock, the media in the drives -- is the boot's command
//! line ([`IplSelection`]), never the file.  A key the schema does not know is refused by name, and a
//! file of another machine format ([`MACHINE_FORMAT`]) is refused, naming both formats.
//!
//! [`load`] reads and validates a file, [`emit`] writes a [`ChassisConfig`] back (`load(emit(c)) ==
//! c`), [`banner_lines`] is the declaration as the run's configuration banner prints it.

use solstice_machine_impi::mfiop::LanCard;
use std::collections::{BTreeMap, BTreeSet};
use std::net::{IpAddr, Ipv4Addr};
use std::path::{Path, PathBuf};

use solstice_formats::json;
use solstice_formats::sha256;
use solstice_formats::toml::{self, Table, Value};
use solstice_media::medium::absolute;
use solstice_devices::stations;
use solstice_devices::UnitKind;
use solstice_machine_impi::MainStoreCards;
pub use solstice_environment::cisc::ImageKind;
pub use solstice_environment::placement::MachineEnvironment;

use crate::dasd;
use crate::debug::DebugAccess;
use crate::ethernet;
use crate::topology::{self, py_repr, Ccin, Role, Topology, TopologyError, Unit, UnitKey};
use crate::twinax::{self, Station};

/// The program's name, as its messages name it.
pub const PROGRAM: &str = "solstice";

/// The machine format this program reads and `init` writes: one number for the declaration's
/// schema and the machine directory's layout together, the first key of `chassis.toml`.  It goes
/// up when a machine `init` makes could not be read by the program before, or the layout moves;
/// a key added with a default leaves it.  A file with no key is format 1, everything before it.
pub const MACHINE_FORMAT: u32 = 2;
/// The key that carries it.
pub const FORMAT_KEY: &str = "format";
/// The comment `emit` writes above it.
const FORMAT_COMMENT: &str = "the machine format: the schema of this file and the layout of its directory, together";

/// A chassis file the machine cannot be built from.  Always names the key.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConfigError(pub String);

impl std::fmt::Display for ConfigError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ConfigError {}

impl From<TopologyError> for ConfigError {
    fn from(e: TopologyError) -> Self {
        ConfigError(e.0)
    }
}

impl From<twinax::TwinaxError> for ConfigError {
    fn from(e: twinax::TwinaxError) -> Self {
        ConfigError(e.0)
    }
}

impl From<ethernet::EthernetError> for ConfigError {
    fn from(e: ethernet::EthernetError) -> Self {
        ConfigError(e.0)
    }
}

fn refuse<T>(message: String) -> Result<T, ConfigError> {
    Err(ConfigError(message))
}

/// The time-of-day clock's rate: TOD units per second (one unit is 2^-12 microseconds).  The
/// time base's declared rate must divide it, so the TOD advances a whole number of units per
/// time-base tick.
pub const TOD_HZ: i64 = 4_096_000_000;

/// A keylock position an operator selects.  (The keylock has two more, auto and secure,
/// which this machine does not offer.)
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Keylock {
    Manual,
    #[default]
    Normal,
}

impl Keylock {
    pub const ALL: [Keylock; 2] = [Keylock::Manual, Keylock::Normal];

    /// The position's one-hot code, as the IPL parameter block and the panel's status carry it.
    pub fn code(self) -> u8 {
        match self {
            Keylock::Manual => solstice_sp::KEYLOCK_MANUAL,
            Keylock::Normal => solstice_sp::KEYLOCK_NORMAL,
        }
    }

    /// The position a code names; `None` for auto, secure and anything else.
    pub fn from_code(code: u8) -> Option<Keylock> {
        Keylock::ALL.into_iter().find(|k| k.code() == code)
    }

    pub fn name(self) -> &'static str {
        match self {
            Keylock::Manual => "manual",
            Keylock::Normal => "normal",
        }
    }
}

impl std::fmt::Display for Keylock {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.pad(self.name())
    }
}

impl std::str::FromStr for Keylock {
    type Err = ();

    /// A position by its name or its letter, in either case.
    fn from_str(s: &str) -> Result<Keylock, ()> {
        match s.trim().to_ascii_lowercase().as_str() {
            "m" | "manual" => Ok(Keylock::Manual),
            "n" | "normal" => Ok(Keylock::Normal),
            _ => Err(()),
        }
    }
}

/// The System/38's two hexadecimal rotary switches on the operator/service panel, which select
/// what the Load switch does (PDG SC21-7876 p.1-68): the left one 1 Alt IMPL Abbr, 2 Alt IMPL,
/// 4 IMPL Abbr, 5 IMPL ...; the right one 0 Normal, 2 AIPL, C ...  A boot of an `s38` machine
/// names them as `--ipl` does the AS/400's IPL type, two hex digits, left then right (`--ipl 20`,
/// `--ipl 50`, `--ipl 52`), and a trailing `M` when the panel's maintenance mode switch is on
/// (`--ipl 20M`; the PDG's name for the control, code 191B: "set for service mode, but the
/// maintenance mode switch is off").
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RotarySwitches {
    pub left: u8,
    pub right: u8,
    /// The maintenance mode switch: on, the service mode (SM1's CE menus).
    pub maintenance: bool,
}

impl RotarySwitches {
    /// The two bytes SCA command X'12' (read rotary switches) returns: the left switch's
    /// position, then the right's (the reading the VMC's tests of the second byte suggest: its
    /// IPL takes the AIPL path exactly when it is 2, bit X'02' set and X'0D' clear, GA21-9800's
    /// "rotary switch 2 in position 2 (AIPL)"; its shutdown acts when it is nonzero).  The first
    /// byte's bits are then the left position's, X'08' (the VMC keeps the time of day on it) in
    /// positions 8-F, with X'04' for the maintenance mode switch: SM1 shows its CE menus when
    /// that bit is on, and the switch as this bit is chosen here (no Alt IMPL position, 1 or 2,
    /// has it).
    pub fn reply(self) -> [u8; 2] {
        [self.left | if self.maintenance { Self::MAINTENANCE } else { 0 }, self.right]
    }

    /// The first byte's bit for the maintenance mode switch ([`RotarySwitches::reply`]).
    pub const MAINTENANCE: u8 = 0x04;

    /// The boot's spelling: the two positions in hex, `M` when the maintenance mode switch is on.
    pub fn digits(self) -> String {
        format!("{:X}{:X}{}", self.left, self.right, if self.maintenance { "M" } else { "" })
    }
}

impl std::str::FromStr for RotarySwitches {
    type Err = ();
    /// `LR` or `LRM`: two hex digits, then `M` (either case) for the maintenance mode switch.
    fn from_str(s: &str) -> Result<RotarySwitches, ()> {
        let (digits, maintenance) = match s.strip_suffix(['M', 'm']) {
            Some(d) => (d, true),
            None => (s, false),
        };
        let d: Vec<u8> = digits.chars().map(|c| c.to_digit(16).map(|v| v as u8)).collect::<Option<_>>().ok_or(())?;
        match d[..] {
            [left, right] => Ok(RotarySwitches { left, right, maintenance }),
            _ => Err(()),
        }
    }
}

/// The IPL types: A and B IPL from the primary and alternate licensed internal code copies on
/// the load-source disk unit; C IPLs the B copy for service (the system starts the interactive
/// device exerciser); D IPLs from the tape unit or the optical drive.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum IplType {
    #[default]
    A,
    B,
    C,
    D,
}

impl IplType {
    pub const ALL: [IplType; 4] = [IplType::A, IplType::B, IplType::C, IplType::D];

    /// The type as the IPL parameter block and the service processor's panel carry it.
    pub fn code(self) -> u8 {
        self as u8
    }

    /// The type a code names (its two low bits).
    pub fn from_code(code: u8) -> IplType {
        IplType::ALL[usize::from(code & 3)]
    }

    pub fn letter(self) -> &'static str {
        match self {
            IplType::A => "A",
            IplType::B => "B",
            IplType::C => "C",
            IplType::D => "D",
        }
    }

    /// The unit an IPL of this type reads its licensed internal code from: for A, B and C the
    /// load-source disk unit; for D the tape unit when it holds a `cartridge` (however it is
    /// named), else the optical drive (the alternate IPL device's search order, which nothing
    /// overrides).
    pub fn load_source<T>(self, cartridge: Option<&T>) -> UnitKind {
        match (self, cartridge) {
            (IplType::D, Some(_)) => UnitKind::Tape,
            (IplType::D, None) => UnitKind::Optical,
            _ => UnitKind::Disk,
        }
    }

    /// The installed load source's copy the type places: A the A copy; B and C the B copy (the
    /// one a machine normally runs, A is the spare); D none -- it places the medium's objects.
    pub fn side(self) -> &'static str {
        match self {
            IplType::A => "a",
            IplType::B | IplType::C => "b",
            IplType::D => "",
        }
    }
}

impl std::fmt::Display for IplType {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.pad(self.letter())
    }
}

impl std::str::FromStr for IplType {
    type Err = ();

    /// A type by its letter, in either case.
    fn from_str(s: &str) -> Result<IplType, ()> {
        let s = s.trim();
        IplType::ALL.into_iter().find(|t| t.letter().eq_ignore_ascii_case(s)).ok_or(())
    }
}

/// When chassis power is applied and the processor is off: the machine's power-up behaviour.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum PowerUp {
    /// Applying chassis power starts an IPL.
    #[default]
    Ipl,
    /// Applying chassis power waits: the run begins in standby until the processor is powered on.
    Standby,
}

/// When the system powers off with no restart: how far down the machine goes.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum AtPowerOff {
    /// AC stays, the service processor is alive, the host process persists.
    Standby,
    /// AC is removed: the host process ends via `chassis.unplug()`, and only the non-volatile
    /// store and the battery clock persist.
    #[default]
    Unplug,
}

/// Main store is presented as main-store cards of one size, generated from the size declared:
/// (the largest total, the card size) for each range, in steps of the card size, at most
/// [`MAIN_STORE_CARD_SLOTS`] cards -- the room the memory configuration has.
pub const MAIN_STORE_CARD_SLOTS: i64 = 8;
pub const MAIN_STORE_STEPS: [(i64, i64); 3] = [(512, 64), (1024, 128), (2048, 256)];

/// The main-store cards, MB each in card order, that present `mb` MB of main store, or `None`
/// when `mb` is not a size the machine can present.
pub fn main_store_cards(mb: i64) -> Option<Vec<u64>> {
    let mut low = 0;
    for (top, card) in MAIN_STORE_STEPS {
        if low < mb && mb <= top {
            let (n, rest) = (mb / card, mb % card);
            return (rest == 0 && n <= MAIN_STORE_CARD_SLOTS).then(|| vec![card as u64; n as usize]);
        }
        low = top;
    }
    None
}

/// Every main-store size, in MB, the machine can present as cards, ascending: the sizes
/// [`main_store_cards`] accepts.
pub fn main_store_sizes() -> Vec<i64> {
    let step = MAIN_STORE_STEPS.iter().map(|(_, card)| *card).min().unwrap_or(64);
    let top = MAIN_STORE_STEPS[MAIN_STORE_STEPS.len() - 1].0;
    (step..=top).step_by(step as usize).filter(|mb| main_store_cards(*mb).is_some()).collect()
}

/// Why `mb` MB of main store is refused, with the sizes nearest it that are accepted.
pub fn main_store_refusal(mb: i64) -> String {
    let sizes = main_store_sizes();
    let below: Vec<i64> = sizes.iter().copied().filter(|s| *s < mb).collect();
    let above: Vec<i64> = sizes.iter().copied().filter(|s| *s > mb).collect();
    let steps: Vec<String> = MAIN_STORE_STEPS.iter().map(|(top, card)| format!("{card} MB steps up to {top} MB")).collect();
    let mut near: Vec<i64> = below.last().copied().into_iter().collect();
    near.extend(above.first().copied());
    format!(
        "{mb} MB: refused -- main store is presented as 1 to {MAIN_STORE_CARD_SLOTS} main-store cards of one size, so it is {} \
         to {} MB in {}; the nearest {} {} MB",
        sizes[0],
        sizes[sizes.len() - 1],
        steps.join(", "),
        if near.len() > 1 { "sizes are" } else { "size is" },
        near.iter().map(|n| n.to_string()).collect::<Vec<_>>().join(" or ")
    )
}

// ---- the tables ------------------------------------------------------------------------------

/// `[machine]`: the system unit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MachineSection {
    /// The system unit's model (4 characters of its VPD); "" leaves it unwritten.
    pub model: String,
    /// The processor feature code; "" leaves it unwritten.
    pub feature: String,
    /// Main store, MB.
    pub main_store: i64,
    /// The firmware environment the licensed internal code runs under.
    pub environment: MachineEnvironment,
    /// Experimental physical panel function activation and notification support.
    pub panel_services: bool,
    /// The model whose system unit the hardware environment presents -- its vector object --
    /// when it is not `model`'s own; None = `model`'s.
    pub hardware_model: Option<String>,
    /// What the image is, and so which processor runs it and how it is placed (`image`): the
    /// RISC I_BASE placement on the PowerPC AS processor, or V3R2's IML hand-over from its
    /// install tape on the IMPI system processor.
    pub image: ImageKind,
    /// The image file of an `s38-toy` machine (`image_file`, relative to the chassis file).
    pub image_file: Option<String>,
}

impl MachineSection {
    /// The main-store cards presented, MB each, in card order: the CISC hand-over's
    /// main-storage cards on a CISC image (the model's, [`CiscModel::main_store_cards`]), none
    /// on a System/38.
    pub fn cards(&self) -> Option<Vec<u64>> {
        if self.image.is_cisc() {
            let l = CiscModel::of(&self.model)?.main_store_cards(self.main_store)?;
            Some(vec![u64::from(l.card_mb); l.cards as usize])
        } else if self.image.is_s38() {
            None
        } else {
            main_store_cards(self.main_store)
        }
    }
}

/// One part of the hardware: its type (CCIN and model) and its serial.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct Part {
    pub ccin: Ccin,
    pub model: String,
    pub serial: String,
}

impl Part {
    pub fn new(ccin: &str, model: &str, serial: &str) -> Part {
        Part { ccin: Ccin::new(ccin), model: model.to_string(), serial: serial.to_string() }
    }

    /// The type as the file spells it: "CCIN-model", or the CCIN alone for a blank model.
    pub fn type_text(&self) -> String {
        type_text(&self.ccin, &self.model)
    }
}

/// "CCIN-model", or the CCIN alone for a blank model.
pub fn type_text(ccin: &Ccin, model: &str) -> String {
    if model.is_empty() {
        ccin.to_string()
    } else {
        format!("{ccin}-{model}")
    }
}

/// (CCIN, model) of a type as the file spells it: "6717-050", "6756" (a blank model), "-001"
/// (a blank CCIN, the reference tape unit's).  The fields are the wire's: at most 4 and 3
/// characters of digits, capitals and blanks.
pub fn parse_type(at: &str, text: &str) -> Result<(Ccin, String), ConfigError> {
    let (ccin, model) = text.split_once('-').unwrap_or((text, ""));
    if text.ends_with('-') {
        return refuse(format!("{at}: type {}: a type is \"CCIN-model\", or the CCIN alone for a blank model", py_repr(text)));
    }
    topology::check_field(at, "type's CCIN", ccin, 4, false)?;
    topology::check_field(at, "type's model", model, 3, false)?;
    Ok((Ccin::new(ccin), model.to_string()))
}

/// `[disk_unit.N]`: one disk unit on the disk controller.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiskUnit {
    /// N: its unit number on the controller, 1..126 (its resource key is 0x01NN0000, NN 01 to 7E).
    pub number: u32,
    pub part: Part,
    /// The DASD image the unit is, as the file writes it (a relative path is relative to the
    /// file).
    pub image: String,
    /// The load-source disk unit: the one an A, B or C IPL reads (a D install writes the disk the
    /// system picks).
    pub load_source: bool,
}

impl DiskUnit {
    /// "CCIN-model".
    pub fn unit(&self) -> String {
        self.part.type_text()
    }

    pub fn key(&self) -> UnitKey {
        topology::dasd_key(self.number as usize)
    }
}

/// The serial a disk unit takes when the file writes none: 1 and its unit number, seven
/// characters (`1000001` for unit 1).
pub fn disk_unit_serial(number: u32) -> String {
    dasd::unit_serial(number as usize - 1)
}

/// `[lan]`: the LAN adapter and its port, one card, and the host interface its wire is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LanSection {
    pub part: Part,
    /// The host TAP interface the port's frames go to and come from; `None` (the file writes
    /// "") = no wire.
    pub tap: Option<String>,
    pub create: bool,
    pub host_address: Option<ethernet::LanAddress>,
    /// The adapter's address; `None` = derived from the system unique ID.
    pub mac: Option<ethernet::LanMac>,
    /// The wire: the TAP interface, or a macOS vmnet mode; omitted without `tap` resolves to
    /// shared NAT on macOS.
    pub mode: LanMode,
    pub interface: Option<String>,
    pub network_id: Option<String>,
    pub guest_address: Option<ethernet::LanAddress>,
    pub dhcp_end: Option<ethernet::LanAddress>,
    pub gateway: Option<ethernet::LanAddress>,
    pub dns: Option<ethernet::LanAddress>,
    /// Whose code a 2617 LAN IOP runs.
    pub code: LanCode,
}

/// `[lan] code`: whose code a 2617 LAN IOP runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum LanCode {
    /// The emulator's own port stands in for the card.
    #[default]
    StandIn,
    /// The card's own code, on the card's processor: its ROM is the user's, from the install
    /// tape (`init --lan-code-from TAP`).
    Own,
}

impl LanCode {
    pub const ALL: [LanCode; 2] = [LanCode::StandIn, LanCode::Own];

    pub const fn name(self) -> &'static str {
        match self {
            LanCode::StandIn => "stand-in",
            LanCode::Own => "own",
        }
    }
}

/// The spellings `[lan] code` takes.
pub const LAN_CODES: [&str; 2] = [LanCode::StandIn.name(), LanCode::Own.name()];

/// `[mfiop] code`: whose code a 9404 B10's 2507 MFIOP runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum MfiopCode {
    /// The emulator's service processor and MFIOP stand in for the card.
    #[default]
    StandIn,
    /// The card's own program from the machine's media, on the card's processor, with the
    /// emulator's stand-in for the card's ROM; the panel's firmware is the user's (`init
    /// --panel-rom FILE`).
    Own,
}

impl MfiopCode {
    pub const ALL: [MfiopCode; 2] = [MfiopCode::StandIn, MfiopCode::Own];

    pub const fn name(self) -> &'static str {
        match self {
            MfiopCode::StandIn => "stand-in",
            MfiopCode::Own => "own",
        }
    }
}

/// The spellings `[mfiop] code` takes.
pub const MFIOP_CODES: [&str; 2] = [MfiopCode::StandIn.name(), MfiopCode::Own.name()];

/// `[mfiop] rom`: what is in the place of the 2507's ROM when the card runs its own code.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum MfiopRom {
    /// The emulator's stand-in for the ROM: nothing of the user's is needed.
    #[default]
    StandIn,
    /// The user's ROM image in the machine's storage (`init --mfiop-rom FILE`).
    Image,
}

impl MfiopRom {
    pub const ALL: [MfiopRom; 2] = [MfiopRom::StandIn, MfiopRom::Image];

    pub const fn name(self) -> &'static str {
        match self {
            MfiopRom::StandIn => "stand-in",
            MfiopRom::Image => "image",
        }
    }
}

/// The spellings `[mfiop] rom` takes.
pub const MFIOP_ROMS: [&str; 2] = [MfiopRom::StandIn.name(), MfiopRom::Image.name()];

/// `[mfiop] panel`: what the 2507's control panel is when the card runs its own code.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum MfiopPanel {
    /// The emulator's stand-in for the panel: nothing of the user's is needed.
    #[default]
    StandIn,
    /// The panel's processor on the user's firmware image in the machine's storage (`init
    /// --panel-rom FILE`).
    Image,
}

impl MfiopPanel {
    pub const ALL: [MfiopPanel; 2] = [MfiopPanel::StandIn, MfiopPanel::Image];

    pub const fn name(self) -> &'static str {
        match self {
            MfiopPanel::StandIn => "stand-in",
            MfiopPanel::Image => "image",
        }
    }
}

/// The spellings `[mfiop] panel` takes.
pub const MFIOP_PANELS: [&str; 2] = [MfiopPanel::StandIn.name(), MfiopPanel::Image.name()];

/// `[mfiop]`: a 9404 B10's 2507.  Undeclared, the card runs its own code when the machine's
/// storage holds the panel's firmware, and the stand-ins answer otherwise.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MfiopSection {
    pub code: MfiopCode,
    pub rom: MfiopRom,
    pub panel: MfiopPanel,
    /// `[mfiop] rate`: the card's seconds per second of the machine's time
    /// ([`MFIOP_RATES`]; [`MFIOP_RATE`] undeclared).
    pub rate: u32,
    /// `[mfiop] line_speed`: the 6152 line's bits a second, in the card's time
    /// ([`MFIOP_LINE_SPEEDS`]; [`MFIOP_LINE_SPEED`] undeclared).
    pub line_speed: u32,
    /// `[mfiop] line`: the 6152 line's far end, if it has one.
    pub line: Option<LineEnd>,
}

/// What is at the far end of a machine's line: the other end of the serial pseudowire over UDP,
/// or Meridian, in this run (`[meridian]`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LineEnd {
    Udp(MfiopLine),
    Meridian,
}

impl LineEnd {
    /// As the file spells it.
    pub fn spelled(self) -> String {
        match self {
            LineEnd::Udp(l) => l.spelled(),
            LineEnd::Meridian => MERIDIAN_LINE.to_string(),
        }
    }

    /// The UDP end, if the line is carried over UDP.
    pub fn udp(self) -> Option<MfiopLine> {
        match self {
            LineEnd::Udp(l) => Some(l),
            LineEnd::Meridian => None,
        }
    }
}

/// A line's value for "Meridian, in this run".
pub const MERIDIAN_LINE: &str = "meridian";

/// `[meridian]`: Meridian inside the machine's run, carrying its lines set to `"meridian"`
/// (`[mfiop] line`, `[communications_line."OU"] line`): Meridian's own configuration
/// ([`solstice_meridian::config::from_table`]), its lines' `machine` one of the machine's lines.
#[derive(Clone, Debug, PartialEq)]
pub struct MeridianSection {
    /// The table as the file wrote it (written back as it was).
    pub table: Table,
    pub config: solstice_meridian::Config,
}

/// The far end of the 6152's line: the two ends are peers on the serial pseudowire over UDP,
/// this end on `local` and the far end at `peer`, if given (not given, this end answers whoever
/// sends).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MfiopLine {
    pub local: std::net::SocketAddr,
    pub peer: Option<std::net::SocketAddr>,
}

impl MfiopLine {
    /// As the file spells it.
    pub fn spelled(self) -> String {
        match self.peer {
            None => format!("udp {}", self.local),
            Some(p) => format!("udp {} {p}", self.local),
        }
    }
}

/// `[mfiop] line` read: "" is no line (nothing at the line's far end), "udp ADDRESS:PORT
/// [PEER:PORT]" an end of one over UDP, "meridian" Meridian in this run.
pub fn mfiop_line(text: &str) -> Result<Option<LineEnd>, ConfigError> {
    let wrong = || ConfigError(format!("[mfiop] line = {}: \"\" (no line), \"udp ADDRESS:PORT [PEER:PORT]\", e.g. \"udp 127.0.0.1:24001 127.0.0.1:24002\", or \"meridian\" (Meridian in this run, [meridian])", toml_str(text)));
    let mut words = text.split_whitespace();
    let addr = |a: &str| a.parse::<std::net::SocketAddr>().map_err(|_| wrong());
    match (words.next(), words.next(), words.next()) {
        (None, ..) => Ok(None),
        (Some(MERIDIAN_LINE), None, _) => Ok(Some(LineEnd::Meridian)),
        (Some("udp"), Some(a), peer) if words.next().is_none() => Ok(Some(LineEnd::Udp(MfiopLine { local: addr(a)?, peer: peer.map(addr).transpose()? }))),
        _ => Err(wrong()),
    }
}

/// The keys that name lines `names` (`mfiop`, a System/38 line's transmit OU), as the file
/// spells them.
fn line_keys(names: &[String]) -> String {
    names.iter().map(|n| if n == "mfiop" { "[mfiop] line".to_string() } else { format!("[communications_line.\"{n}\"] line") }).collect::<Vec<_>>().join(", ")
}

/// `[meridian]` with its `[snusnu] token_file` relative to the declaration's directory, as
/// every path the declaration names is (Meridian reads it as it reads the table).
fn meridian_files(m: &Table, path: Option<&str>) -> Table {
    let mut m = m.clone();
    let dir = path.and_then(|p| Path::new(p).parent()).filter(|d| !d.as_os_str().is_empty());
    if let (Some(dir), Some(Value::Table(s))) = (dir, m.get_mut("snusnu")) {
        if let Some(Value::String(f)) = s.get("token_file") {
            if Path::new(f).is_relative() {
                let at = dir.join(f).to_string_lossy().into_owned();
                s.insert("token_file", Value::String(at));
            }
        }
    }
    m
}

impl Default for MfiopSection {
    fn default() -> MfiopSection {
        MfiopSection { code: MfiopCode::default(), rom: MfiopRom::default(), panel: MfiopPanel::default(), rate: MFIOP_RATE, line_speed: MFIOP_LINE_SPEED, line: None }
    }
}

/// The rates `[mfiop] rate` takes, and the one it has undeclared.
pub const MFIOP_RATES: std::ops::RangeInclusive<u32> = 1..=16;
pub const MFIOP_RATE: u32 = 4;

/// The speeds `[mfiop] line_speed` takes (an EIA-232 / V.24 line's), and the one it has
/// undeclared.
pub const MFIOP_LINE_SPEEDS: std::ops::RangeInclusive<u32> = solstice_machine_impi::mfiop_2507::LINE_SPEEDS;
pub const MFIOP_LINE_SPEED: u32 = solstice_machine_impi::mfiop_2507::LINE_SPEED;

impl LanSection {
    /// The card is a LAN IOP of its own (a 2617, or OS/400 V2's 2625), not an adapter under the
    /// IOP: a card on the bus beside it, with its own Resource Scan Table.
    pub fn is_lan_iop(&self) -> bool {
        self.lan_iop().is_some()
    }

    /// The LAN IOP the card is, if it is one.
    pub fn lan_iop(&self) -> Option<LanCard> {
        LanCard::of(self.part.ccin.as_str(), self.part.model.as_str())
    }

    pub fn declaration(&self) -> ethernet::EthernetDeclaration<'_> {
        ethernet::EthernetDeclaration {
            tap: self.tap.as_deref(),
            create: self.create,
            host_address: self.host_address.as_ref(),
            mac: self.mac.as_ref(),
        }
    }
}

/// Whether a `[lan]` that names no wire is a vmnet shared NAT: on a host that carries vmnet
/// (macOS), not one whose wire is a TAP interface the declaration must name.
pub fn shared_nat_by_default() -> bool {
    solstice_host::net::wires().contains(&solstice_host::net::Wire::Vmnet)
}

/// The tested macOS shared-NAT subnet. OS/400 still needs its address, route and DNS
/// configured by the operator; these values are printed when vmnet attaches.
pub fn macos_shared_lan() -> LanSection {
    LanSection {
        part: Part::new("2723", "001", ""),
        tap: None,
        create: false,
        host_address: Some(ethernet::LanAddress::new("192.168.251.1/24")),
        mac: None,
        mode: LanMode::Shared,
        interface: None,
        network_id: None,
        guest_address: Some(ethernet::LanAddress::new("192.168.251.150")),
        dhcp_end: Some(ethernet::LanAddress::new("192.168.251.100")),
        gateway: None,
        dns: Some(ethernet::LanAddress::new("1.1.1.1")),
        code: LanCode::StandIn,
    }
}

/// Pick a repeatable address beyond the default shared vmnet DHCP pool. This is a
/// suggestion recorded at init, not a setting that vmnet applies inside OS/400.
pub fn macos_shared_guest_for_id(id: &[u8; 6]) -> ethernet::LanAddress {
    let hash = id.iter().fold(0xcbf29ce484222325_u64, |h, b| (h ^ u64::from(*b)).wrapping_mul(0x100000001b3));
    ethernet::LanAddress::new(&format!("192.168.251.{}", 101 + hash % 154))
}

/// `[clock] source`: what the time base follows.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum ClockSource {
    /// The host's wall clock: an idle request sleeps the host.
    #[default]
    Host,
    /// The retired-instruction count: a run reproduces instruction for instruction.
    Instructions,
}

impl ClockSource {
    pub const ALL: [ClockSource; 2] = [ClockSource::Host, ClockSource::Instructions];

    pub const fn name(self) -> &'static str {
        match self {
            ClockSource::Host => "host",
            ClockSource::Instructions => "instructions",
        }
    }
}

/// `[clock] decrementer`: what the decrementer counts.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Decrementer {
    /// Time-base ticks.
    #[default]
    TimeBase,
    /// Retired instructions.
    Instructions,
}

impl Decrementer {
    pub const ALL: [Decrementer; 2] = [Decrementer::TimeBase, Decrementer::Instructions];

    pub const fn name(self) -> &'static str {
        match self {
            Decrementer::TimeBase => "time-base",
            Decrementer::Instructions => "instructions",
        }
    }
}

/// `[clock] fast_forward`: the operating system's timer fast-forward.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum FastForward {
    /// Turned away at its entry, so every timer waits for the time base.
    #[default]
    Refused,
    /// It runs.
    Allowed,
}

impl FastForward {
    pub const ALL: [FastForward; 2] = [FastForward::Refused, FastForward::Allowed];

    pub const fn name(self) -> &'static str {
        match self {
            FastForward::Refused => "refused",
            FastForward::Allowed => "allowed",
        }
    }
}

/// `[log] level`: the logs' volume.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum LogLevel {
    /// The per-command dumps sampled, what is left out counted.
    #[default]
    Quiet,
    /// Every line.
    Verbose,
}

impl LogLevel {
    pub const ALL: [LogLevel; 2] = [LogLevel::Quiet, LogLevel::Verbose];

    pub const fn name(self) -> &'static str {
        match self {
            LogLevel::Quiet => "quiet",
            LogLevel::Verbose => "verbose",
        }
    }
}

/// `[log] lan_trace` and `[log] twinax_trace`: how many of a port's per-frame trace lines are
/// written, quietest first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum LanTrace {
    /// None of them.
    Silent,
    /// The first few of each kind; the rest are counted.
    #[default]
    Quiet,
    /// Every one.
    Verbose,
}

impl LanTrace {
    pub const ALL: [LanTrace; 3] = [LanTrace::Silent, LanTrace::Quiet, LanTrace::Verbose];

    pub const fn name(self) -> &'static str {
        match self {
            LanTrace::Silent => "silent",
            LanTrace::Quiet => "quiet",
            LanTrace::Verbose => "verbose",
        }
    }
}

/// `[lan] mode`: what the LAN port's wire is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum LanMode {
    /// No vmnet mode (the file writes ""): the Linux TAP interface `tap` names, or no wire when
    /// it names none.
    #[default]
    Tap,
    /// macOS vmnet shared NAT.
    Shared,
    /// macOS vmnet host-only: an isolated network with the host.
    HostOnly,
    /// macOS vmnet bridged to a physical interface.
    Bridged,
    /// No wire: the adapter is declared and nothing reaches it.
    Unwired,
}

impl LanMode {
    pub const ALL: [LanMode; 5] = [LanMode::Tap, LanMode::Shared, LanMode::HostOnly, LanMode::Bridged, LanMode::Unwired];

    pub const fn name(self) -> &'static str {
        match self {
            LanMode::Tap => "",
            LanMode::Shared => "shared",
            LanMode::HostOnly => "host-only",
            LanMode::Bridged => "bridged",
            LanMode::Unwired => "none",
        }
    }

    /// A macOS vmnet interface is the wire: shared, host-only or bridged.
    pub fn vmnet(self) -> bool {
        matches!(self, LanMode::Shared | LanMode::HostOnly | LanMode::Bridged)
    }
}

/// The closed sets of spellings a key takes: each prints and parses by its name, exactly as the
/// file spells it.
macro_rules! named_choice {
    ($($t:ident),+) => {$(
        impl std::fmt::Display for $t {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.pad(self.name())
            }
        }

        impl std::str::FromStr for $t {
            type Err = ();

            fn from_str(s: &str) -> Result<$t, ()> {
                $t::ALL.into_iter().find(|c| c.name() == s).ok_or(())
            }
        }
    )+};
}

named_choice!(ClockSource, Decrementer, FastForward, LogLevel, LanTrace, LanMode, LanCode, MfiopCode, MfiopRom, MfiopPanel);

/// `[clock] tod_start`: where the time-of-day clock starts.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub enum TodStart {
    /// The host's clock when the machine is built.
    #[default]
    Host,
    /// A pinned start: an ISO date and time, or raw time-of-day units after 0x, as the file
    /// spells it.
    Pinned(String),
}

impl TodStart {
    /// The start as the file spells it.
    pub fn text(&self) -> &str {
        match self {
            TodStart::Host => "host",
            TodStart::Pinned(s) => s,
        }
    }
}

impl std::fmt::Display for TodStart {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.pad(self.text())
    }
}

/// `[clock]`.
#[derive(Clone, Debug, PartialEq)]
pub struct ClockSection {
    pub source: ClockSource,
    pub rate: i64,
    pub tod_start: TodStart,
    pub decrementer: Decrementer,
    pub fast_forward: FastForward,
    pub idle_advance: bool,
    pub idle_wait_max: f64,
    /// The longest one idle request may advance the time base, in guest seconds; unset, the
    /// clock source's own default.
    pub idle_jump_max: Option<f64>,
    pub service_processor_ticks: bool,
}

impl Default for ClockSection {
    fn default() -> Self {
        ClockSection {
            source: ClockSource::default(),
            rate: 51_200_000,
            tod_start: TodStart::default(),
            decrementer: Decrementer::default(),
            fast_forward: FastForward::default(),
            idle_advance: true,
            idle_wait_max: 0.02,
            idle_jump_max: None,
            service_processor_ticks: true,
        }
    }
}

/// `[log]`: how much a run's logs say.  A boot flag of the same name applies to that boot only.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LogSection {
    /// The trace log takes lines while the machine runs (opt-in); false, the default = only the
    /// stop's dump and STOP block, at the end: no trace volume, the stop still on record.
    pub trace: bool,
    pub level: LogLevel,
    pub wall_clock: bool,
    pub bus_trace: bool,
    /// CISC: the trace log carries every service-processor message and SP-storage transfer.
    pub sp_trace: bool,
    pub lan_trace: LanTrace,
    /// CISC: how many of the twinax line's per-poll trace lines are written.
    pub twinax_trace: LanTrace,
    pub show_hidden_input: bool,
    pub keep_state_at_stop: bool,
    /// CISC: how many of the last instructions retired the stop dump shows.
    pub ring: u32,
}

impl Default for LogSection {
    fn default() -> Self {
        LogSection {
            trace: false,
            level: LogLevel::default(),
            wall_clock: true,
            bus_trace: false,
            sp_trace: false,
            lan_trace: LanTrace::default(),
            twinax_trace: LanTrace::default(),
            show_hidden_input: false,
            keep_state_at_stop: false,
            ring: 32,
        }
    }
}

/// `[snapshots]`: the snapshot packages a machine keeps in `storage/snapshots`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SnapshotsSection {
    /// After each snapshot, the oldest packages beyond this many are removed, with the disks
    /// their images' snapshot tables keep for them; 0 keeps every one.
    pub keep: u32,
}

/// `[debug]`: the run's debugger.  Both endpoints "" (the default): the run has none, and
/// nothing of it is built.  Validated by [`crate::debug::options::check`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DebugSection {
    /// The GDB remote protocol's endpoint, `ADDRESS:PORT`; "" = none.
    pub gdb_listen: String,
    /// The native JSON endpoint, `ADDRESS:PORT`; "" = none.
    pub api_listen: String,
    pub access: DebugAccess,
    /// An endpoint may listen beyond the loopback address.
    pub allow_remote: bool,
    /// Where checkpoints and their disk overlays are kept; "" = no checkpoints.
    pub checkpoints: String,
    /// The native API's token file besides the session's; "" = the session's only.
    pub token_file: String,
    /// What becomes of the disk writes under the checkpoints' overlays when the run ends:
    /// `discard`, `keep` or `new`.
    pub disk_writes: String,
    /// The new machine directory `disk_writes = "new"` writes; "" with the other policies.
    pub disk_writes_to: String,
    /// The IMPI debugger's command line over TCP, `ADDRESS:PORT`; "" = none (a CISC machine's).
    pub console_listen: String,
    /// The commands the IMPI debugger runs before the first instruction.
    pub console_commands: Vec<String>,
    /// The IMPI processor's delegated forms that take their implicit SVL instead of being
    /// computed: by default the float-to-packed conversions, whose zero results keep the
    /// source's sign there.
    pub implicit_svl: Vec<solstice_cpu_impi::system::Delegated>,
    /// What a fatal stop does ([`ON_FATAL`]): `stop`, or `debugger` -- the debugger holds the
    /// machine where it stopped, waiting for a client.
    pub on_fatal: String,
}

impl Default for DebugSection {
    fn default() -> DebugSection {
        DebugSection {
            gdb_listen: String::new(),
            api_listen: String::new(),
            access: DebugAccess::default(),
            allow_remote: false,
            checkpoints: String::new(),
            token_file: String::new(),
            disk_writes: "discard".to_string(),
            disk_writes_to: String::new(),
            console_listen: String::new(),
            console_commands: Vec::new(),
            implicit_svl: vec![solstice_cpu_impi::system::Delegated::Clfmf2, solstice_cpu_impi::system::Delegated::Csfmf2, solstice_cpu_impi::system::Delegated::Cvlfpd, solstice_cpu_impi::system::Delegated::Cvsfpd],
            on_fatal: "stop".to_string(),
        }
    }
}

/// `[listen]`: where the machine's sockets bind -- each display station's TN5250 listener and
/// the control socket, every one on each address.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Listen {
    /// The IP addresses every socket binds, at least one.
    pub addresses: Vec<IpAddr>,
    /// The control socket's TCP port; 0 = any free one, which the session names.
    pub control_port: u16,
}

/// The address every socket binds when the file names none: this host only.
pub const DEFAULT_ADDRESS: IpAddr = IpAddr::V4(Ipv4Addr::LOCALHOST);

impl Default for Listen {
    fn default() -> Listen {
        Listen { addresses: vec![DEFAULT_ADDRESS], control_port: 0 }
    }
}

impl Listen {
    /// Refuse a list no socket can bind as declared: none, one twice, or an address of every
    /// interface beside an address it covers -- 0.0.0.0 covers every IPv4 address, and :: every
    /// address on a host whose IPv6 sockets take IPv4 too, as most do -- whose bind would find
    /// the port taken.
    pub fn check(&self) -> Result<(), String> {
        if self.addresses.is_empty() {
            return Err("[listen] addresses = []: want at least one IP address (\"127.0.0.1\": this host only)".to_string());
        }
        let covers = |u: &IpAddr, b: &IpAddr| u != b && u.is_unspecified() && (u.is_ipv6() || b.is_ipv4());
        for (i, a) in self.addresses.iter().enumerate() {
            if self.addresses[..i].contains(a) {
                return Err(format!("[listen] addresses: \"{a}\" is named twice"));
            }
            if let Some(b) = self.addresses.iter().find(|b| covers(a, b)) {
                return Err(format!("[listen] addresses: \"{a}\" is every interface's, so \"{b}\" beside it is bound already"));
            }
        }
        Ok(())
    }
}

/// The reference serials of the storage controllers and units the file writes only when they
/// differ.
pub const SERIALS: [(&str, &str); 5] = [
    ("disk_controller", "1000000"),
    ("optical_controller", "2000000"),
    ("optical", "2000001"),
    ("tape_controller", "3000000"),
    ("tape", "3000001"),
];

fn serial_default(table: &str) -> &'static str {
    SERIALS.iter().find(|(t, _)| *t == table).map_or("", |(_, s)| *s)
}

/// One machine's declaration.
#[derive(Clone, Debug, PartialEq)]
pub struct ChassisConfig {
    pub machine: MachineSection,
    pub iop: Part,
    pub workstation_controller: Option<Part>,
    /// The twinax devices, displays and printers, by address.
    pub stations: Vec<Station>,
    /// An s38 machine's work station controllers (`[work_station_controller."OU"]`), in OU
    /// order.
    pub work_station_controllers: Vec<crate::work_station::Controller>,
    /// An s38 machine's work stations (`[work_station."OU-UU"]`), in key order.
    pub work_stations: Vec<crate::work_station::WorkStation>,
    /// An s38 machine's communications lines (`[communications_line."OU"]`), in OU order.
    pub communications_lines: Vec<crate::communications_line::Line>,
    /// A 9402's twinax workstation controller that runs its own code
    /// (`[twinax_controller."C"]`), and the displays on its cable (`[twinax_station."C.P.A"]`), in
    /// key order.
    pub twinax_controllers: Vec<crate::twinax_controller::Controller>,
    pub twinax_stations: Vec<crate::twinax_controller::Station>,
    /// `[listen]`: the addresses every socket binds, and the control socket's port.
    pub listen: Listen,
    pub disk_controller: Option<Part>,
    /// The disk units, by unit number.
    pub disk_units: Vec<DiskUnit>,
    pub optical_controller: Option<Part>,
    pub optical: Option<Part>,
    pub tape_controller: Option<Part>,
    pub tape: Option<Part>,
    pub lan: Option<LanSection>,
    pub mfiop: Option<MfiopSection>,
    /// `[meridian]`: Meridian in the machine's run, if a line goes to it.
    pub meridian: Option<MeridianSection>,
    pub clock: ClockSection,
    pub log: LogSection,
    /// `[snapshots]`: how many snapshot packages the machine keeps.
    pub snapshots: SnapshotsSection,
    pub debug: DebugSection,
    /// The keys the file wrote, dotted as the banner names them (`disk_unit.1.image`).
    pub declared: BTreeSet<String>,
    pub path: Option<String>,
    pub sha256: Option<String>,
    /// Where the declaration came from when there is no file (the built-in default chassis).
    pub origin: Option<String>,
    /// Dotted name -> how a key got its value when it was not the file (a boot flag).
    pub notes: BTreeMap<String, String>,
}

/// The built-in default chassis: the reference 9401-150 (processor feature 2270, 128 MB of main
/// store, a 6756 IOP, a 266C-001 workstation controller with the system console at 0.0, one
/// 6607-050 disk unit, a 6320-002 optical drive, a 63A0-001 tape controller with its 6380-001
/// unit).
pub const DEFAULT_ORIGIN: &str = "the built-in default chassis: the reference 9401-150";

/// The TN5250 listener of the console the built-in chassis declare: a [`stations::CONSOLE`] at
/// port 0, switch setting 0, where the system looks for its console.  A `--station 0.0=...` takes
/// its place; `--remove-station 0.0` makes a machine with no console.
pub const DEFAULT_CONSOLE_PORT: u16 = 2323;

/// The system console every built-in chassis declares, `[station."0.0"]`: a
/// [`stations::CONSOLE`] (the 3179-2) listening on [`DEFAULT_CONSOLE_PORT`].
pub fn default_console() -> Station {
    Station::display(twinax::Address::CONSOLE, stations::CONSOLE.devtype, &twinax::resource_model(stations::CONSOLE.model), DEFAULT_CONSOLE_PORT)
}

/// The machine `solstice init` declares when no chassis file is named.
pub fn default_chassis() -> ChassisConfig {
    let c = ChassisConfig {
        machine: MachineSection { model: "150".into(), feature: "2270".into(), main_store: 128, environment: MachineEnvironment::Simulator, panel_services: false, hardware_model: None, image: ImageKind::RiscIBase, image_file: None },
        iop: Part::new("6756", "", ""),
        workstation_controller: Some(Part::new("266C", "001", "")),
        stations: vec![default_console()],
        work_station_controllers: Vec::new(),
        work_stations: Vec::new(),
        communications_lines: Vec::new(),
        meridian: None,
        twinax_controllers: Vec::new(),
        twinax_stations: Vec::new(),
        listen: Listen::default(),
        disk_controller: Some(Part::new("6607", "050", "1000000")),
        disk_units: vec![DiskUnit {
            number: 1,
            part: Part::new("6607", "050", &disk_unit_serial(1)),
            image: dasd_image_file(1),
            load_source: true,
        }],
        optical_controller: Some(Part::new("6320", "002", "2000000")),
        optical: Some(Part::new("6320", "002", "2000001")),
        tape_controller: Some(Part::new("63A0", "001", "3000000")),
        tape: Some(Part::new("6380", "001", "3000001")),
        lan: None,
        mfiop: None,
        clock: ClockSection::default(),
        log: LogSection::default(),
        snapshots: SnapshotsSection::default(),
        debug: DebugSection::default(),
        declared: BTreeSet::new(),
        path: None,
        sha256: None,
        origin: Some(DEFAULT_ORIGIN.to_string()),
        notes: BTreeMap::new(),
    };
    validate(&c).expect("the built-in chassis validates");
    c
}

/// A CISC chassis the machine models: a 9401, 9402 or 9404 whose MFIOP holds its disk units and tape.
/// The A02, F02 and 200 are V3R2's (the install tape's model table lists A02, F02, and 00B for
/// the 9404-200).  The A02 and F02 differ in their name, their processor feature and whether
/// Restore LIC asks them for the model-unique LIC tape; their MFIOP, units and main-store sizes
/// are the same ([`CISC_MFIOP`], [`CISC_DISK`], [`CISC_TAPE`], [`CiscModel::takes_main_store`]).
/// The 9404-200 uses processor feature 2030 (pseudomodel `00B`), MFIOP 917B-001, a 6606-030 disk
/// unit, a 6378-001 tape unit at bus position 07, and 8, 16 or 24 MB of main store.  The F04 and
/// the D02 are OS/400 V2 systems, each with its own MFIOP card, disk unit and tape unit.
/// P02 and P03 are experimental identities with observed MULIC keys and provisional device profiles.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CiscModel {
    /// The default: its install from a blank load source asks for no model-unique LIC tape.
    A02,
    F02,
    /// A V2R3 system: MFIOP 9143-001, a 6104-030 disk unit, a 6343-001 tape unit.
    F04,
    /// Experimental 9401-P02 identity, using the F04 device profile.
    P02,
    /// Experimental 9401-P03 identity, using the 917B device profile.
    P03,
    /// A V2R1 system: MFIOP 9146-001, 6103-030 disk units, a 6341-001 tape unit, a 2638
    /// workstation function.
    D02,
    /// An OS/400 V1R1 system, the 9404 B10 of 1988: its load-source IOP card type 2507 (the
    /// type V1R1's bus manager tests the IPL parameters for, #BMKERNR+508), processor feature
    /// 2508 (its model-unique LIC tape's file QFILEMCD.2508.B10).  Its workstation
    /// function is a 6140.  The 2507 and the 6140 are the B10's own (a B10's hardware manager
    /// displays show them), as is its disk unit, the 6100-015; its tape is the D02's.
    B10,
    /// The 9404-200 (9404 CISC system unit, OS/400 V3R2): processor feature 2030 (pseudomodel
    /// `"00B"`, control-store load `84800030`), MFIOP 917B-001, a 6606-030 load-source disk, a
    /// 6378-001 tape unit at bus position 07, and 8, 16 or 24 MB of main store (16 MB by default).
    M200,
}

impl CiscModel {
    pub const ALL: [CiscModel; 8] = [CiscModel::A02, CiscModel::F02, CiscModel::F04, CiscModel::P02, CiscModel::P03, CiscModel::D02, CiscModel::B10, CiscModel::M200];
    /// The model the machine takes when nothing names one.  A machine directory's chassis.toml
    /// names its own model, so this changes no machine already declared.
    pub const DEFAULT: CiscModel = CiscModel::A02;

    /// The CISC model `name` names, if the machine models it.
    pub fn of(name: &str) -> Option<CiscModel> {
        CiscModel::ALL.into_iter().find(|m| m.name().trim() == name.trim())
    }

    pub const fn name(self) -> &'static str {
        match self {
            CiscModel::A02 => "A02",
            CiscModel::F02 => "F02",
            CiscModel::F04 => "F04",
            CiscModel::P02 => "P02",
            CiscModel::P03 => "P03",
            CiscModel::D02 => "D02",
            CiscModel::B10 => "B10",
            CiscModel::M200 => "200",
        }
    }

    /// The model's 4-character machine type, as the service processor's system VPD and
    /// non-volatile store carry it (`"9401"`, `"9402"` or `"9404"`).  B10 stays `"9402"` for now so
    /// existing B10 machine directories keep their type until a dedicated B10 PR changes it.
    pub const fn machine_type(self) -> &'static str {
        match self {
            CiscModel::A02 | CiscModel::F02 | CiscModel::F04 | CiscModel::D02 | CiscModel::B10 => "9402",
            CiscModel::M200 => "9404",
            CiscModel::P02 | CiscModel::P03 => "9401",
        }
    }

    /// The model as the service processor's system VPD holds it at `sp::SYSTEM_MODEL`
    /// (SP 0x0A35), 4 characters.  `818002F1` and system VPD `+1EC` write every display model
    /// blank-first (`" A02"`, `" F02"`, `" 200"`), while the lettered models keep a trailing
    /// blank here because the existing QA packs pass with it.
    pub const fn sp_model(self) -> &'static str {
        match self {
            CiscModel::A02 => "A02 ",
            CiscModel::F02 => "F02 ",
            CiscModel::F04 => "F04 ",
            CiscModel::P02 => "P02 ",
            CiscModel::P03 => "P03 ",
            CiscModel::D02 => "D02 ",
            CiscModel::B10 => "B10 ",
            CiscModel::M200 => " 200",
        }
    }

    /// The distinct 3-character pseudomodel used for VLIC model-table (`818002F0`) and extended
    /// model-feature table (`818002F1`) lookup when different from [`CiscModel::name`]: `"00B"`
    /// for the 9404-200 feature 2030, `F04` for the P02 and `00E` for the P03 (experimental),
    /// `None` for models looked up under their own name.
    pub const fn pseudomodel(self) -> Option<&'static str> {
        match self {
            CiscModel::M200 => Some("00B"),
            CiscModel::P02 => Some("F04"),
            CiscModel::P03 => Some("00E"),
            CiscModel::A02 | CiscModel::F02 | CiscModel::F04 | CiscModel::D02 | CiscModel::B10 => None,
        }
    }

    /// The processor feature, as the install tape's model table lists it; what the system VPD
    /// holds for VLIC.
    pub const fn feature(self) -> &'static str {
        match self {
            CiscModel::A02 => "25A0",
            // Keep the established F04/D02 default; F04 also accepts 2534.
            CiscModel::F02 | CiscModel::F04 | CiscModel::D02 => "2584",
            CiscModel::B10 => "2508",
            CiscModel::M200 => "2030",
            CiscModel::P02 => "2583",
            CiscModel::P03 => "2031",
        }
    }

    /// Whether the declared processor feature is accepted for this model.
    pub fn takes_feature(self, feature: &str) -> bool {
        feature == self.feature() || (self == CiscModel::F04 && feature == "2534")
    }

    /// The control-store load id the system VPD holds, where the model's is known: the B10's is
    /// the load its model-unique LIC tape carries (81740110, QFILEMCD.2508.B10), which V1R1's
    /// install compares with the VPD (B6006168 otherwise); the 9404-200's is `84800030`, read
    /// from a live 9404-200 `#2030` main-storage VPD capture (`M+0x40..+0x4B = 84800030
    /// F2F0F3F0 40F0F0C2`, `#RJSAUBD` reading `+0` of processor 1's record as the expected
    /// `QFILEMCD.2030.00B` load in `QFILEMCD`, outside the V3R2 master tape's `QFILEIML`).
    /// `None`: the VPD's own value.
    pub const fn control_store_load(self) -> Option<u32> {
        match self {
            CiscModel::B10 => Some(0x8174_0110),
            CiscModel::M200 => Some(0x8480_0030),
            CiscModel::P02 => Some(0x8180_00E1),
            CiscModel::P03 => Some(0x8480_0015),
            CiscModel::A02 | CiscModel::F02 | CiscModel::F04 | CiscModel::D02 => None,
        }
    }

    /// Whether the system VPD keeps the model in the processor's entry too: the B10's does,
    /// where OS/400 V1R1 reads it.
    pub const fn model_in_processor_entry(self) -> bool {
        matches!(self, CiscModel::B10)
    }

    /// Whether Restore LIC, from a blank load source, asks this model for the model-unique LIC
    /// tape (A6xx 6004, then A6xx 6051): the F02 does, the A02 and 200 do not.
    pub const fn asks_for_model_unique_tape(self) -> bool {
        matches!(self, CiscModel::F02)
    }

    /// The tape a blank machine of the model installs from, as `init`'s next step names it: its
    /// file name and what it is.  The A02, F02 and 200 take the V3R2 master tape; the F04 and
    /// D02, OS/400 V2, a distribution tape or a SAVSYS cartridge.
    pub const fn install_tape(self) -> (&'static str, &'static str) {
        match self {
            CiscModel::A02 | CiscModel::F02 | CiscModel::M200 | CiscModel::P03 => ("os400_v3r2master.tap", "the V3R2 master tape"),
            CiscModel::F04 | CiscModel::P02 | CiscModel::D02 => ("v2dist.tap", "an OS/400 V2 distribution tape or SAVSYS cartridge"),
            CiscModel::B10 => ("v1savsys.tap", "an OS/400 V1R1 SAVSYS cartridge"),
        }
    }

    /// Where the model's declaration came from when there is no file.
    pub const fn origin(self) -> &'static str {
        match self {
            CiscModel::A02 => "the built-in A02 chassis: a 9402 A02 (CISC)",
            CiscModel::F02 => "the built-in F02 chassis: a 9402 F02 for OS/400 V3R2 (CISC)",
            CiscModel::F04 => "the built-in F04 chassis: a 9402 F04 for OS/400 V2R3 (CISC)",
            CiscModel::P02 => "the experimental 9401 P02 chassis (CISC)",
            CiscModel::P03 => "the experimental 9401 P03 chassis (CISC)",
            CiscModel::D02 => "the built-in D02 chassis: a 9402 D02 for OS/400 V2R1 (CISC)",
            CiscModel::B10 => "the built-in B10 chassis: a B10 for OS/400 V1R1 (CISC)",
            CiscModel::M200 => "the built-in 200 chassis: a 9404 200 for OS/400 V3R2 (CISC)",
        }
    }

    /// The MFIOP's card type and model (its RST entry; IPL parameters +20, SP 0x0AA0).
    pub const fn mfiop(self) -> (&'static str, &'static str) {
        match self {
            CiscModel::A02 | CiscModel::F02 => CISC_MFIOP,
            CiscModel::F04 | CiscModel::P02 => ("9143", "001"),
            CiscModel::D02 => ("9146", "001"),
            CiscModel::B10 => ("2507", "001"),
            CiscModel::M200 | CiscModel::P03 => ("917B", "001"),
        }
    }

    /// Optional system-package byte written at IPL parameters +24 (`SP 0x0AA4`).
    ///
    /// Read from V3R2 `#BMKERNR` (build `96.045`, classifier at `+0x147A`, helper `+0x1780`):
    /// when IPL parameters `+0x20` (`SP 0x0AA0`) is in `9152`/`9153`/`917A..917E` (`917B` on the
    /// 9404-200), helper `+0x1780` decodes the high nibble of IPL parameters `+0x24`
    /// (`SP 0x0AA4`) and ORs bit `0x01` into `#RTVCA+0x164` when that nibble is `0x70` or `0xB0`,
    /// which lets Restore LIC recognize processor feature `2030` as requiring no model-unique
    /// LIC tape (`A6026051`).  Models on older MFIOPs (`2642`, `9143`, `9146`, `2507`) return
    /// `None`.
    pub const fn sp_ipl_system_package(self) -> Option<u8> {
        match self {
            CiscModel::M200 | CiscModel::P03 => Some(0x70),
            CiscModel::A02 | CiscModel::F02 | CiscModel::F04 | CiscModel::P02 | CiscModel::D02 | CiscModel::B10 => None,
        }
    }

    /// The workstation function's card type and model (the console's IOP: its BUIP answer and
    /// RST entries).  A 9402 D02's workstation function is a 2638-001; V2R1 classes an IOP by
    /// its type from a table that has 2638 and not 2661.
    pub const fn workstation(self) -> (&'static str, &'static str) {
        match self {
            CiscModel::A02 | CiscModel::F02 | CiscModel::F04 | CiscModel::P02 | CiscModel::P03 | CiscModel::M200 => solstice_machine_impi::mfiop::WSC_IOP_PART,
            CiscModel::D02 => ("2638", "001"),
            // the B10's own twinax workstation IOP, as a B10's hardware manager displays show
            // it; V1R1's IOP type table classes 6040, 6140 and 6141 as workstation IOPs and
            // has no 2638
            CiscModel::B10 => ("6140", "001"),
        }
    }

    /// The twinax workstation controller card that runs its own code, where the model takes one
    /// (`[twinax_controller."C"]`): a 9402 A02's, F02's or 9404 200's 2661, a B10's 6140.
    pub const fn twinax_card(self) -> Option<solstice_machine_impi::twinax_card::CardKind> {
        use solstice_machine_impi::twinax_card::CardKind;
        match self {
            CiscModel::A02 | CiscModel::F02 | CiscModel::M200 | CiscModel::P03 => Some(CardKind::C2661),
            CiscModel::B10 => Some(CardKind::C6140),
            CiscModel::F04 | CiscModel::P02 | CiscModel::D02 => None,
        }
    }

    /// The load-source disk unit `init` declares (type, model, serial).
    pub const fn disk(self) -> (&'static str, &'static str, &'static str) {
        match self {
            CiscModel::A02 | CiscModel::F02 => CISC_DISK,
            CiscModel::F04 => ("6104", "030", "0000001"),
            CiscModel::P02 => ("6602", "030", "0000001"),
            CiscModel::D02 => ("6103", "030", "0000001"),
            // the B10's own 315 MB unit, on its MFIOP (two of them: [`CiscModel::disk_units`])
            CiscModel::B10 => ("6100", "015", "0000001"),
            CiscModel::M200 | CiscModel::P03 => ("6606", "030", "0000001"),
        }
    }

    /// The disk units the model comes with: a B10's two, as its configuration list shows them
    /// (`--remove-disk-unit 2` takes the second out); the other models' one.
    pub const fn disk_units(self) -> u32 {
        match self {
            CiscModel::B10 => 2,
            CiscModel::A02 | CiscModel::F02 | CiscModel::F04 | CiscModel::P02 | CiscModel::P03 | CiscModel::D02 | CiscModel::M200 => 1,
        }
    }

    /// The printer the model comes with, if any: a B10's 5225 model 1 at port 1, switch setting
    /// 0, its jobs into printers/1.0 (`--remove-printer 1.0` takes it out).  OS/400 V1R1's
    /// automatic configuration creates a device for a 5225, and none for the 3812.
    pub fn printer(self) -> Option<Station> {
        match self {
            CiscModel::B10 => {
                let mut row = Table::new();
                row.insert("device", Value::String(B10_PRINTER.1.into()));
                row.insert("output", Value::String(format!("printers/{}", B10_PRINTER.0)));
                Some(crate::twinax::printer_from_table(B10_PRINTER.0, &Value::Table(row)).expect("the B10's printer is a printer"))
            }
            CiscModel::A02 | CiscModel::F02 | CiscModel::F04 | CiscModel::P02 | CiscModel::P03 | CiscModel::D02 | CiscModel::M200 => None,
        }
    }

    /// The MFIOP's tape unit (type, model, serial).
    pub const fn tape(self) -> (&'static str, &'static str, &'static str) {
        match self {
            CiscModel::A02 | CiscModel::F02 => CISC_TAPE,
            CiscModel::F04 | CiscModel::P02 => ("6343", "001", "0000000"),
            CiscModel::D02 | CiscModel::B10 => ("6341", "001", "0000000"),
            CiscModel::M200 | CiscModel::P03 => ("6378", "001", "0000000"),
        }
    }

    /// The tape unit's bus position under the MFIOP: byte 0 of its controller's key (`nnFFFFFF`)
    /// and of its own (`nn000000`).  A 917B MFIOP (Model 200) places its internal tape drive at
    /// position 07 ([`solstice_machine_impi::mfiop::P03_TAPE_POSITION`], after the disk
    /// positions); the A02/F02/F04/D02/B10 MFIOPs keep position 00
    /// ([`solstice_machine_impi::mfiop::TAPE_POSITION`]).
    pub const fn tape_position(self) -> u8 {
        match self {
            CiscModel::M200 | CiscModel::P03 => solstice_machine_impi::mfiop::P03_TAPE_POSITION,
            CiscModel::A02 | CiscModel::F02 | CiscModel::F04 | CiscModel::P02 | CiscModel::D02 | CiscModel::B10 => solstice_machine_impi::mfiop::TAPE_POSITION,
        }
    }

    /// The LAN IOP `--ethernet` declares for the model: the 2625 on the D02 and B10 (V2R1's table
    /// of IOP types has no 2617), the 2617 on the others.
    pub const fn lan_card(self) -> LanCard {
        match self {
            CiscModel::A02 | CiscModel::F02 | CiscModel::F04 | CiscModel::P02 | CiscModel::P03 | CiscModel::M200 => LanCard::C2617,
            CiscModel::D02 | CiscModel::B10 => LanCard::C2625,
        }
    }

    /// The discrete main-store sizes (MB, ascending) for models with fixed hardware/tested sizes:
    /// the OS/400 V2 models (F04, D02) and the 9404-200 feature #2030 (8 MB base + optional 8 MB
    /// #3117 or 16 MB #3118 -> 8, 16, or 24 MB).  `None` for the A02 and F02 (any size their
    /// cards present) and the B10 (every whole MB from 4 to [`B10_MAIN_STORE_MAX`]).
    fn fixed_main_store_sizes(self) -> Option<&'static [i64]> {
        match self {
            CiscModel::A02 | CiscModel::F02 | CiscModel::B10 => None,
            CiscModel::F04 => Some(&[8, 12, 16]),
            CiscModel::P02 => Some(&[8, 16]),
            CiscModel::D02 => Some(&[4, 8, 12, 16]),
            CiscModel::M200 | CiscModel::P03 => Some(&[8, 16, 24]),
        }
    }

    /// The smallest and the largest main store the model takes, MB.
    fn main_store_bounds(self) -> (i64, i64) {
        match self.fixed_main_store_sizes() {
            Some(s) => (s[0], s[s.len() - 1]),
            None if self == CiscModel::B10 => (B10_MAIN_STORE_MIN, B10_MAIN_STORE_MAX),
            None => (CISC_MAIN_STORE_MIN, i64::from(MainStoreCards::MAX_MB)),
        }
    }

    /// How the model presents `mb` MB of main store, or `None` when it cannot: as
    /// main-storage cards ([`MainStoreCards::of`]), or on the B10 as one entry of the
    /// main-storage VPD ([`MainStoreCards::whole`]), as before cards were modelled -- OS/400
    /// V1R1 takes main store's extent from it, not its cards (two cards change nothing).
    pub fn main_store_cards(self, mb: i64) -> Option<MainStoreCards> {
        let mb = u32::try_from(mb).ok()?;
        match self {
            CiscModel::B10 => MainStoreCards::whole(mb),
            _ => MainStoreCards::of(mb),
        }
    }

    /// Whether the model takes `mb` MB of main store.  The A02 and the F02 take every whole
    /// size from [`CISC_MAIN_STORE_MIN`] to [`MainStoreCards::MAX_MB`] that main-storage cards
    /// present ([`MainStoreCards`]); the F04, D02 and 200 take their discrete sizes;
    /// the B10 takes every whole MB from [`B10_MAIN_STORE_MIN`] to [`B10_MAIN_STORE_MAX`].
    pub fn takes_main_store(self, mb: i64) -> bool {
        match self.fixed_main_store_sizes() {
            Some(s) => s.contains(&mb),
            None => {
                let (min, max) = self.main_store_bounds();
                (min..=max).contains(&mb) && self.main_store_cards(mb).is_some()
            }
        }
    }

    /// The main store `init` declares, MB.
    pub const fn default_main_store(self) -> i64 {
        match self {
            CiscModel::A02 | CiscModel::F02 => 32,
            CiscModel::M200 | CiscModel::P03 => 16,
            CiscModel::F04 | CiscModel::P02 | CiscModel::D02 | CiscModel::B10 => 8,
        }
    }

    /// Why the model refuses `mb` MB of main store, naming the nearest sizes it takes -- or the
    /// largest, or the smallest, when `mb` is beyond them -- or `None` when it takes it.
    pub fn main_store_refusal(self, mb: i64) -> Option<String> {
        if self.takes_main_store(mb) {
            return None;
        }
        let (min, max) = self.main_store_bounds();
        let name = self.name();
        Some(if mb > max {
            format!("{mb} MB: the {name} takes at most {max} MB of main store")
        } else if mb < min {
            format!("{mb} MB: the {name} takes at least {min} MB of main store")
        } else {
            let below = (min..mb).rev().find(|&n| self.takes_main_store(n));
            let above = (mb + 1..=max).find(|&n| self.takes_main_store(n));
            let near: Vec<String> = below.into_iter().chain(above).map(|n| n.to_string()).collect();
            let why = match self {
                CiscModel::A02 | CiscModel::F02 => format!(
                    "the {name} cannot present it -- main store is 1 to {} main-storage cards of one size, whole MB, of at most {} MB each up to {} MB and of at most {} MB each above",
                    MainStoreCards::SLOTS,
                    MainStoreCards::TYPE0_CARD_MB,
                    MainStoreCards::TYPE0_MAX_MB,
                    MainStoreCards::TYPE1_CARD_MB
                ),
                CiscModel::B10 => format!("the {name} takes {min} to {max} MB of main store"),
                CiscModel::F04 | CiscModel::P02 | CiscModel::P03 | CiscModel::D02 | CiscModel::M200 => {
                    format!("the {name} takes {} MB of main store", self.fixed_main_store_sizes().unwrap_or_default().iter().map(|n| n.to_string()).collect::<Vec<_>>().join(", "))
                }
            };
            format!("{mb} MB: {why}; the nearest sizes are {} MB", near.join(" or "))
        })
    }
}

/// The MFIOP's card type and model, the same on every CISC model (its RST entry; IPL parameters
/// +20, SP 0x0AA0).
pub const CISC_MFIOP: (&str, &str) = solstice_machine_impi::mfiop::MFIOP_PART;
/// The load-source disk unit `init` declares on a CISC model: a 6607-030, a row of the V3R2
/// licensed internal code's own DASD table (class 0x32); its size is the unit table's,
/// `dasd::CISC_UNITS`.  `--disk-unit 1=TYPE-MODEL` names any other unit of that table.  The
/// serial is an assumed value.
pub const CISC_DISK: (&str, &str, &str) = ("6607", "030", "0000001");
/// The MFIOP's tape unit: 6335, an assumed type, and an assumed serial.
pub const CISC_TAPE: (&str, &str, &str) = ("6335", "001", "0000000");
/// The tape units a CISC MFIOP holds, (type, model): the 6335 the A02 and F02 declare (an
/// assumed type), the D02's and B10's 6341, the F04's 6343, and the 917B's 6378.  A
/// model's own is what `init` declares; `[tape] type` may name any of them, the drive being a
/// feature of the unit and not of the model -- a V2R3 system saved on a 6343 asks the machine
/// that restores it for a 6343, whatever its model.  A 6378 writes *QIC525, a 6343 writes
/// *QIC1000, and the others the 6380's *QIC2GB (`TapeDensity::of_type`).
pub const CISC_TAPE_UNITS: [(&str, &str); 4] = [("6335", "001"), ("6341", "001"), ("6343", "001"), ("6378", "001")];

/// The LAN card a CISC model takes in `[lan]`: a 2617 LAN IOP, its Ethernet port (OS/400 V2's
/// models: [`CiscModel::lan_card`]).
pub const CISC_LAN: (&str, &str) = LanCard::C2617.part();
/// The smallest main store the A02 and the F02 take, MB.
pub const CISC_MAIN_STORE_MIN: i64 = 8;
/// The smallest main store a B10 is declared with, MB.
pub const B10_MAIN_STORE_MIN: i64 = 4;
/// The most main store a B10 is declared with, MB.  A real B10 had at most 16 MB; the emulated
/// one takes more, any whole MB up to 255, the most OS/400 V1R1 runs at.  At 256 MB and above its
/// storage management creates no page-out tasks -- the table it sizes them by ends below 2^19
/// pages of 512 bytes, 256 MB -- and the system hangs at the first shortage of free frames, so
/// 256 is refused.  256 MB is also as far as V1's three-byte frame word (frame x 32) reaches
/// (docs/impi.md, OS/400 V1).
pub const B10_MAIN_STORE_MAX: i64 = 255;

/// The machine `solstice init --model F02` declares: a 9402 F02 (processor feature 2584, 32 MB of
/// main store -- 8 to 2040 MB are taken, [`CiscModel::takes_main_store`] -- the hardware environment: its service processor is bus unit 0) whose MFIOP holds a
/// 6607-030 load-source disk and a 6335 tape unit, and the system console at 0.0 on the MFIOP's
/// twinax port ([`default_console`]); no workstation controller, optical drive or LAN card.  The
/// image is V3R2's, D-IPLed from its install tape (`image = "cisc-v3r2-tape"`).
pub fn f02_chassis() -> ChassisConfig {
    cisc_chassis(CiscModel::F02)
}

/// The machine `solstice init --model A02` declares, the default CISC model
/// ([`CiscModel::DEFAULT`]): a 9402 A02 (processor feature 25A0) with the F02's MFIOP, disk and
/// tape units and console.
pub fn a02_chassis() -> ChassisConfig {
    cisc_chassis(CiscModel::A02)
}

/// The chassis `solstice init --model M` declares for a CISC model (see [`a02_chassis`], [`f02_chassis`]).
/// The B10's printer: its address and device.
pub const B10_PRINTER: (&str, &str) = ("1.0", "5225-1");

pub fn cisc_chassis(k: CiscModel) -> ChassisConfig {
    let c = ChassisConfig {
        machine: MachineSection {
            model: k.name().into(),
            feature: k.feature().into(),
            main_store: k.default_main_store(),
            environment: MachineEnvironment::Hardware,
            panel_services: false,
            hardware_model: None,
            image: ImageKind::CiscV3r2Tape,
            image_file: None,
        },
        iop: Part::new("", "", ""),
        workstation_controller: None,
        stations: [default_console()].into_iter().chain(k.printer()).collect(),
        work_station_controllers: Vec::new(),
        work_stations: Vec::new(),
        communications_lines: Vec::new(),
        meridian: None,
        twinax_controllers: Vec::new(),
        twinax_stations: Vec::new(),
        listen: Listen::default(),
        disk_controller: None,
        disk_units: (1..=k.disk_units())
            .map(|n| DiskUnit { number: n, part: Part::new(k.disk().0, k.disk().1, &if n == 1 { k.disk().2.to_string() } else { disk_unit_serial(n) }), image: dasd_image_file(n), load_source: n == 1 })
            .collect(),
        optical_controller: None,
        optical: None,
        tape_controller: None,
        tape: Some(Part::new(k.tape().0, k.tape().1, k.tape().2)),
        lan: None,
        mfiop: None,
        clock: ClockSection::default(),
        log: LogSection::default(),
        snapshots: SnapshotsSection::default(),
        debug: DebugSection::default(),
        declared: BTreeSet::new(),
        path: None,
        sha256: None,
        origin: Some(k.origin().to_string()),
        notes: BTreeMap::new(),
    };
    validate(&c).expect("the built-in CISC chassis validates");
    c
}

/// The 4-character machine type for a CISC `[machine] model` declaration.
pub fn cisc_machine_type(model: &str) -> &'static str {
    CiscModel::of(model).map_or(CiscModel::DEFAULT.machine_type(), CiscModel::machine_type)
}

/// The exact 4-character model text for `sp::SYSTEM_MODEL` (SP 0x0A35), from
/// [`CiscModel::sp_model`].  `validate_cisc` refuses unknown models; unknown inputs fall back to
/// [`CiscModel::DEFAULT`].
pub fn cisc_sp_model(model: &str) -> &'static str {
    CiscModel::of(model).map_or(CiscModel::DEFAULT.sp_model(), CiscModel::sp_model)
}

/// The MFIOP tape bus position for a CISC `[machine] model` declaration: `0x00`
/// ([`solstice_machine_impi::mfiop::TAPE_POSITION`]) for A02/F02/F04/D02/B10, and `0x07`
/// ([`solstice_machine_impi::mfiop::P03_TAPE_POSITION`]) for 917B-based models (`"200"` /
/// `" 200"` and experimental `"P03"`).
pub fn cisc_tape_position(model: &str) -> u8 {
    CiscModel::of(model).map_or(CiscModel::DEFAULT.tape_position(), CiscModel::tape_position)
}

/// The model `solstice init --model S38` declares: a System/38.
pub const S38_MODEL: &str = "S38";
/// The main store `init --model S38` gives the System/38, in MB: 8, as docs/s38.md declares it.
pub const S38_MAIN_STORE: i64 = 8;
/// The image file a System/38 toy names in the tests (relative to the chassis file).
pub const S38_IMAGE_FILE: &str = "s38-toy.img";

/// The machine `solstice init --model S38` declares: a System/38 (`image = "s38"`) that IMPLs
/// from its media -- the Service Library diskettes in its magazine drive
/// (`storage/diskettes/`), its 62PC drives (`storage/62PC1.img`, `storage/62PC2.img`) -- with 8
/// MB of main store, the 3430 tape unit, its console at 0.0 with its TN5250 listener on the
/// console's port, as the A02's, and a work station controller with four display stations
/// ([`crate::work_station::DEFAULT_CONTROLLER`], [`crate::work_station::WorkStation::s38_defaults`]);
/// no IOP, disk unit, optical drive or LAN card.
pub fn s38_chassis() -> ChassisConfig {
    let mut c = s38_toy_chassis();
    c.machine.image = ImageKind::S38;
    c.machine.image_file = None;
    c.machine.main_store = S38_MAIN_STORE;
    c.work_station_controllers = vec![crate::work_station::DEFAULT_CONTROLLER];
    c.work_stations = crate::work_station::WorkStation::s38_defaults();
    // the [tape] table's default serial, so the file says only the type
    c.tape = Some(Part::new(S38_TAPE, "", "3000001"));
    c.origin = Some("the System/38 machine (init --model S38)".to_string());
    validate(&c).expect("the built-in S/38 chassis validates");
    c
}

/// A System/38 toy (`image = "s38-toy"`), as a file declares one: 2 MB of main store, its image
/// the flat file `s38-toy.img` beside the declaration (placed at real 0 and started on the IMPI
/// processor as an S/38), and the console at 0.0; no disk, tape, optical drive or LAN card.
pub fn s38_toy_chassis() -> ChassisConfig {
    let c = ChassisConfig {
        machine: MachineSection {
            model: S38_MODEL.into(),
            feature: String::new(),
            main_store: (solstice_environment::s38::MAIN_STORE_DEFAULT >> 20) as i64,
            environment: MachineEnvironment::Hardware,
            panel_services: false,
            hardware_model: None,
            image: ImageKind::S38Toy,
            image_file: Some(S38_IMAGE_FILE.into()),
        },
        iop: Part::new("", "", ""),
        workstation_controller: None,
        stations: vec![default_console()],
        work_station_controllers: Vec::new(),
        work_stations: Vec::new(),
        communications_lines: Vec::new(),
        meridian: None,
        twinax_controllers: Vec::new(),
        twinax_stations: Vec::new(),
        listen: Listen::default(),
        disk_controller: None,
        disk_units: Vec::new(),
        optical_controller: None,
        optical: None,
        tape_controller: None,
        tape: None,
        lan: None,
        mfiop: None,
        clock: ClockSection::default(),
        log: LogSection::default(),
        snapshots: SnapshotsSection::default(),
        debug: DebugSection::default(),
        declared: BTreeSet::new(),
        path: None,
        sha256: None,
        origin: Some("a System/38 toy".to_string()),
        notes: BTreeMap::new(),
    };
    validate(&c).expect("the S/38 toy chassis validates");
    c
}

/// The most work stations an s38 machine serves: each one's link is keyed past the twinax LUs
/// (100 and up, `s38::work_station_lu`).
pub const MAX_WORK_STATIONS: usize = 150;

/// The type of an s38 machine's `[tape]`: the 3430, `solstice init --model S38`'s.
pub const S38_TAPE: &str = "3430";
/// The other type an s38 machine's `[tape]` takes: the 3410 on its 3411 control (OU X'15').
pub const S38_TAPE_3410: &str = "3410";

/// The System/38's rules (`image = "s38-toy"` or `"s38"`): model S38; an image file for a toy, none
/// for an s38 machine (it IMPLs from its media); a main store in the S/38's V=R window (1 to 32
/// MB), the hardware environment; at most the console at 0.0 as its one station; no IOP type,
/// controllers, disk units, optical drive or LAN card; a `[tape]` only on an s38 machine, of
/// type "3430" or "3410".
fn validate_s38(c: &ChassisConfig, unread: Unread) -> Result<(), ConfigError> {
    let m = &c.machine;
    if m.model != S38_MODEL {
        return refuse(format!("[machine] model = {}: the System/38 toy machine's model is {S38_MODEL} (`solstice init --model S38`)", toml_str(&m.model)));
    }
    let has_file = m.image_file.as_deref().is_some_and(|f| !f.trim().is_empty());
    if m.image == ImageKind::S38Toy && !has_file {
        return refuse("[machine] image_file: the System/38 toy's flat image (relative to this file) is required".to_string());
    }
    if m.image == ImageKind::S38 && has_file {
        return refuse("[machine] image_file: an s38 machine IMPLs from its media (storage/diskettes/, storage/62PC1.img), not an image file -- remove it, or image = \"s38-toy\"".to_string());
    }
    if !(1..=(solstice_environment::s38::MAIN_STORE_MAX >> 20) as i64).contains(&m.main_store) {
        return refuse(format!("[machine] main_store = {}: the System/38 takes 1 to {} MB (its V=R window)", m.main_store, solstice_environment::s38::MAIN_STORE_MAX >> 20));
    }
    if m.environment != MachineEnvironment::Hardware {
        return refuse("[machine] environment = \"simulator\": the System/38 toy machine is environment = \"hardware\"".to_string());
    }
    if !c.iop.ccin.is_empty() || !c.iop.model.is_empty() {
        return refuse(format!("[iop] type = {}: the System/38 toy machine has no IOP -- type = \"\"", toml_str(&c.iop.type_text())));
    }
    for (name, there) in [
        ("workstation_controller", c.workstation_controller.is_some()),
        ("disk_controller", c.disk_controller.is_some()),
        ("disk_unit.N", !c.disk_units.is_empty()),
        ("optical_controller", c.optical_controller.is_some()),
        ("optical", c.optical.is_some()),
        ("tape_controller", c.tape_controller.is_some()),
        ("tape", c.tape.is_some() && m.image != ImageKind::S38),
        ("lan", c.lan.is_some()),
    ] {
        if there {
            let devices = if m.image == ImageKind::S38 {
                "an s38 machine's are the SCA panel, the console, the storage/diskettes/ magazine, the storage/62PC1.img to 62PC6.img drives and a [tape] 3430 or 3410"
            } else {
                "a toy's are the SCA panel and the console behind its channel"
            };
            return refuse(format!("[{name}]: the System/38 has none ({devices}) -- remove it"));
        }
    }
    // an s38 machine's tape: one of the two its machine configuration record names, the 3430
    // (OU X'52') or the 3410 (OU X'15'); the reel goes on that one
    if let Some(t) = c.tape.as_ref().filter(|t| t.type_text() != S38_TAPE && t.type_text() != S38_TAPE_3410) {
        return refuse(format!("[tape] type = {}: the System/38's tape units are {} (OU X'52') and {} (OU X'15'), the two its configuration record names", toml_str(&t.type_text()), toml_str(S38_TAPE), toml_str(S38_TAPE_3410)));
    }
    if let Some(st) = c.stations.iter().find(|st| st.printer() || !st.console()) {
        return refuse(format!("[{}.\"{}\"]: the System/38 toy machine's one station is its console, [station.\"0.0\"]", if st.printer() { "printer" } else { "station" }, st.name()));
    }
    c.listen.check().map_err(ConfigError)?;
    twinax::check_stations(&c.stations, c.listen.control_port)?;
    // the work station controllers and their stations: an s38 machine's, each station on a
    // port of its own
    if let (Some(w), ImageKind::S38Toy) = (c.work_station_controllers.first(), m.image) {
        return refuse(format!("[work_station_controller.\"{}\"]: the System/38 toy has no work station controller -- image = \"s38\"", w.name()));
    }
    if let (Some(w), ImageKind::S38Toy) = (c.work_stations.first(), m.image) {
        return refuse(format!("[work_station.\"{}\"]: the System/38 toy has no work station controller -- image = \"s38\"", w.name()));
    }
    crate::work_station::check(&c.work_station_controllers, &c.work_stations).map_err(ConfigError)?;
    if let (Some(l), ImageKind::S38Toy) = (c.communications_lines.first(), m.image) {
        return refuse(format!("[communications_line.\"{}\"]: the System/38 toy has no communications IOC -- image = \"s38\"", l.name()));
    }
    if c.work_stations.len() > MAX_WORK_STATIONS {
        return refuse(format!("[work_station]: {} work stations declared; the machine serves at most {MAX_WORK_STATIONS}", c.work_stations.len()));
    }
    let mut ports: Vec<(u16, String)> = c.stations.iter().filter_map(|s| s.listen_port.map(|p| (p, format!("[station.\"{}\"]", s.name())))).collect();
    ports.push((c.listen.control_port, "the control socket ([listen] control_port)".to_string()));
    let mut folders: Vec<(&str, String)> = Vec::new();
    for w in &c.work_stations {
        // a printer has no listener; two printers may not write their jobs into one folder
        if let Some(o) = w.output.as_deref() {
            if let Some((_, other)) = folders.iter().find(|(f, _)| *f == o) {
                return refuse(format!("[work_station.\"{}\"] output {o:?}: {other} already writes its jobs there", w.name()));
            }
            folders.push((o, format!("[work_station.\"{}\"]", w.name())));
            continue;
        }
        if let Some((_, other)) = ports.iter().find(|(p, _)| *p == w.port && *p != 0) {
            return refuse(format!("[work_station.\"{}\"] port {}: {other} already listens on it", w.name(), w.port));
        }
        ports.push((w.port, format!("[work_station.\"{}\"]", w.name())));
    }
    validate_clock(c, unread)
}

/// The extension of a DASD image the machine makes: it makes qcow2 images
/// ([`solstice_devices::dasd::DEFAULT_FORMAT`]).  The format is read from the file, never from
/// this name: an image named otherwise (an earlier `init`'s `.img`) is used as it is.
pub const DASD_IMAGE_EXTENSION: &str = "qcow2";

/// The image `init` names for disk unit N: `storage/dasd<N-1>.qcow2` (unit 1's is
/// storage/dasd0.qcow2).
pub fn dasd_image_file(number: u32) -> String {
    format!("{}/dasd{}.{DASD_IMAGE_EXTENSION}", crate::assets::STORAGE, number - 1)
}

impl ChassisConfig {
    /// The directory the file's relative paths are relative to: the file's own, else
    /// `fallback` (a declaration not yet written: the directory it will be written into).
    pub fn base(&self, fallback: &Path) -> PathBuf {
        match &self.path {
            Some(p) => absolute(p).parent().map_or_else(|| PathBuf::from("/"), Path::to_path_buf),
            None => fallback.to_path_buf(),
        }
    }

    /// The load-source disk unit.
    pub fn load_source_unit(&self) -> Option<&DiskUnit> {
        self.disk_units.iter().find(|u| u.load_source)
    }

    /// The displays and printers in address order.
    pub fn sorted_stations(&self) -> Vec<&Station> {
        let mut out: Vec<&Station> = self.stations.iter().collect();
        out.sort_by_key(|s| s.address);
        out
    }

    /// The printers in address order, each with the folder its jobs go into (`fallback`: the
    /// directory relative paths are relative to when the file is not yet written).
    pub fn printers(&self, fallback: &Path) -> Vec<(&Station, PathBuf)> {
        let base = self.base(fallback);
        self.sorted_stations().into_iter().filter_map(|st| st.output.as_ref().map(|o| (st, resolve(o, &base)))).collect()
    }

    /// The units on the bus, in the order the IOP reports them: the IOP, the workstation
    /// controller and its devices by address, the disk controller and its units by number, the
    /// optical controller and unit, the tape controller and unit, the LAN adapter and its port.
    /// Every key is derived (a disk unit's from its number, a twinax device's from its
    /// address); the load-source disk unit is flagged.
    pub fn units(&self) -> Vec<Unit> {
        let keyless = |role: Role, p: &Part| Unit::keyless(role, &p.ccin, &p.model, &p.serial);
        let mut units = vec![keyless(Role::Iop, &self.iop)];
        if let Some(w) = &self.workstation_controller {
            units.push(keyless(Role::WorkstationController, w));
        }
        if let Some(d) = &self.disk_controller {
            units.push(keyless(Role::DasdController, d));
        }
        for d in &self.disk_units {
            let mut u = Unit::new(Role::Dasd, &d.part.ccin, d.key(), &d.part.model, &d.part.serial);
            u.load_source = d.load_source;
            units.push(u);
        }
        for (role, p) in [
            (Role::OpticalController, &self.optical_controller),
            (Role::Optical, &self.optical),
            (Role::TapeController, &self.tape_controller),
            (Role::Tape, &self.tape),
        ] {
            if let Some(p) = p {
                units.push(keyless(role, p));
            }
        }
        // a LAN IOP of its own reports its resources itself, not in the IOP's table
        if let Some(lan) = self.lan.as_ref().filter(|l| !l.is_lan_iop()) {
            units.push(keyless(Role::LanAdapter, &lan.part));
            units.push(keyless(Role::LanPort, &lan.part));
        }
        topology::derive_keys(&mut units);
        if let Some(at) = units.iter().position(|u| u.role == Role::WorkstationController) {
            let ckey = units[at].key;
            let rows: Vec<Unit> = self
                .sorted_stations()
                .iter()
                .map(|st| {
                    let role = if st.printer() { Role::Printer } else { Role::Display };
                    Unit::new(role, &Ccin::new(&st.ccin), st.key(ckey), &st.model, "")
                })
                .collect();
            units.splice(at + 1..at + 1, rows);
        }
        units
    }

    /// The declared bus topology as the bus takes it.  The IPL names its load source
    /// ([`Topology::load_source`]).
    pub fn topology_declaration(&self) -> Result<Topology, TopologyError> {
        let topology = Topology {
            model: self.machine.model.clone(),
            feature: self.machine.feature.clone(),
            units: self.units(),
            io_present: true,
            console_mode: Some(1),
        };
        topology.validate()?;
        Ok(topology)
    }
}

// ---- the schema --------------------------------------------------------------------------------

/// The tables, in file order.
pub const SECTIONS: [&str; 24] = [
    "machine",
    "iop",
    "workstation_controller",
    "station",
    "printer",
    "work_station_controller",
    "work_station",
    "communications_line",
    "twinax_controller",
    "twinax_station",
    "listen",
    "disk_controller",
    "disk_unit",
    "optical_controller",
    "optical",
    "tape_controller",
    "tape",
    "lan",
    "mfiop",
    "meridian",
    "clock",
    "log",
    "snapshots",
    "debug",
];

/// One key of the schema: its table, name, default ("" for a required key), the values it
/// takes, and its one-paragraph meaning -- what `solstice config` prints.
#[derive(Debug)]
pub struct Field {
    pub table: &'static str,
    pub name: &'static str,
    pub default: &'static str,
    pub choices: &'static [&'static str],
    pub doc: &'static str,
}

const fn f(table: &'static str, name: &'static str, default: &'static str, doc: &'static str) -> Field {
    Field { table, name, default, choices: &[], doc }
}

const fn fc(table: &'static str, name: &'static str, default: &'static str, choices: &'static [&'static str], doc: &'static str) -> Field {
    Field { table, name, default, choices, doc }
}

/// The marker of a required key in [`FIELDS`].
pub const REQUIRED: &str = "required";

pub const CLOCK_SOURCES: [&str; 2] = [ClockSource::Host.name(), ClockSource::Instructions.name()];
pub const DECREMENTERS: [&str; 2] = [Decrementer::TimeBase.name(), Decrementer::Instructions.name()];
pub const FAST_FORWARDS: [&str; 2] = [FastForward::Refused.name(), FastForward::Allowed.name()];
pub const ENVIRONMENTS: [&str; 2] = [MachineEnvironment::Simulator.name(), MachineEnvironment::Hardware.name()];
pub const IMAGES: [&str; 4] = [ImageKind::RiscIBase.name(), ImageKind::CiscV3r2Tape.name(), ImageKind::S38Toy.name(), ImageKind::S38.name()];
pub const LOG_LEVELS: [&str; 2] = [LogLevel::Quiet.name(), LogLevel::Verbose.name()];
pub const LAN_TRACES: [&str; 3] = [LanTrace::Silent.name(), LanTrace::Quiet.name(), LanTrace::Verbose.name()];
pub const DEBUG_ACCESSES: [&str; 3] = [DebugAccess::Read.name(), DebugAccess::Checkpoint.name(), DebugAccess::Write.name()];
pub const DISK_WRITES: [&str; 3] = ["discard", "keep", "new"];

/// `[debug] on_fatal`: what a fatal stop does -- `stop`: the run ends; `debugger`: the
/// debugger holds the machine where it stopped for a postmortem (the CISC and the PowerPC AS
/// machine).
pub const ON_FATAL: [&str; 2] = ["stop", "debugger"];

/// Every key of the schema, in file order; the machine format's table is "", the top of the file.
pub static FIELDS: [Field; 101] = [
    f("", FORMAT_KEY, REQUIRED, "the machine format: one number for this file's schema and the machine directory's layout, written first by `solstice init`.  A program reads only its own format and refuses a file of another, naming both; format 2 is read by solstice 0.4.0 and later, and a machine of format 1 (no key: made before 0.4.0) is made again with `init`"),
    f("machine", "model", REQUIRED, "the system unit's model (4 characters of its VPD, e.g. \"150\"); \"\" leaves the field unwritten, which the service tools show as ***; `init` writes its machine type into a new machine's store (9406 for \"810\" and \"820\", else 9401)"),
    f("machine", "feature", REQUIRED, "the processor feature code (4 characters of the system unit's VPD, e.g. \"2270\"); \"\" leaves it unwritten"),
    f("machine", "main_store", REQUIRED, "main store, in MB: 64 MB steps up to 512 MB (as 64 MB cards), 128 MB steps up to 1024 MB, 256 MB steps up to 2048 MB"),
    f("machine", "panel_services", "false", "experimental physical control-panel service-function activation and notifications; off unless explicitly declared, and only with environment = \"hardware\" (refused under the simulator)"),
    fc("machine", "environment", "\"simulator\"", &ENVIRONMENTS, "the firmware environment the licensed internal code runs under (`init` declares hardware; a file without the key is the simulator's): simulator = the simulator firmware's, whose services the machine supplies; hardware = a real system unit's: the service processor is a unit of the bus, the machine presents the hardware's I/O VPD, processor cache description and IPL source and places the vector object of hardware_model, else of model (the image profile must name one for it), its spinning idle loop is recognised, and an IPL the system asks for is carried out by the service processor within the run"),
    f("machine", "hardware_model", "\"\"", "the model whose system unit the hardware environment presents -- the vector object it places -- when it is not [machine] model's own (\"\" = model's, not written back; 4 characters, as model is; refused under the simulator environment).  model and feature stay what the system unit's VPD says: a machine may present the 150's system unit under another model's VPD"),
    fc("machine", "image", "\"risc-i-base\"", &IMAGES, "what the image is, and so which processor runs it and how it is placed: risc-i-base = SLIC from the install disc's or the load source's I_BASE objects, on the PowerPC AS processor; cisc-v3r2-tape = OS/400 V3R2's licensed internal code from its install tape (`boot --tape`), the IML hand-over, on the IMPI system processor, a 9402 A02 (`init --model A02` declares it; written only when it is not the default); s38-toy = a System/38 toy: the flat image image_file names placed at real 0 and started on the IMPI processor as an S/38 (`init --model S38` declares it); s38 = a System/38 that IMPLs from its media as `boot --ipl` sets the rotary switches: the alternate IMPL from the Service Library diskette in slot M1.1 (storage/diskettes.json), or the IMPL from the 62PC's SCA directory page (storage/62PC1.img)"),
    f("machine", "image_file", "\"\"", "the flat image of an s38-toy machine (relative to this file; `init --model S38` names s38-toy.img): an IMP program whose first bytes are its CAT, placed at real 0"),
    f("iop", "type", REQUIRED, "the IOP's type, \"CCIN-model\" (\"6756\": CCIN 6756, a blank model)"),
    f("iop", "serial", "\"\"", "the IOP's serial, seven characters"),
    f("workstation_controller", "type", REQUIRED, "the twinax workstation controller's type (\"266C-001\"); required when a station or printer is declared"),
    f("workstation_controller", "serial", "\"\"", "its serial"),
    f("station.\"P.S\"", "device", REQUIRED, "a display at twinax port P (0..7), switch setting S (0..6), as its terminal type spells it without the IBM- prefix (\"3477-FC\", \"3179-2\"); \"0.0\" is the system console.  A machine with no 0.0 has no console on the cable"),
    f("station.\"P.S\"", "port", REQUIRED, "the TCP port its TN5250 listener binds on each [listen] address; a client must announce the station's terminal type, IBM-<type>-<model>"),
    f("station.\"P.S\"", "text_assist", "false", "its TN5250 client does Text Assist: the station takes the 5250 text data stream (OfficeVision/400's editor) and arms its Read Text Screen for the client"),
    f("printer.\"P.S\"", "device", REQUIRED, "a printer at twinax port P, switch setting S: \"3812-1\" or \"5225-1\""),
    f("printer.\"P.S\"", "output", REQUIRED, "the folder its jobs go into, one text file each (relative to this file; `init` names printers/P.S)"),
    f("work_station_controller.\"OU\"", "type", "\"WSCE\"", "an s38 machine's work station controller at transmit OU OU (hex: 30, 32, 70, 72, B0, B2, F0, F2; up to four): \"WSCE\", 32 display stations at unit addresses 00..31, or \"WSC\", 20 at 00..19.  Declare each controller CPF varies on"),
    f("work_station.\"OU-UU\"", "device", "\"5251-11\"", "an s38 machine's display or printer station on the work station controller at transmit OU OU (hex: 30, 32, 70, 72, B0, B2, F0, F2), unit address UU (decimal, 00..31: the xx of the device description's WSCADR): a display as its terminal type spells it without the IBM- prefix (\"5251-11\", \"5291-1\", \"5292-2\"), a printer as its type and model (\"5256-1\"; 5256, 5224, 5225, 5219, 4214, 4224, 4234, 3812)"),
    f("work_station.\"OU-UU\"", "port", REQUIRED, "the TCP port its TN5250 listener binds on each [listen] address; a client must announce the station's terminal type, IBM-<type>-<model>.  A printer has none"),
    f("work_station.\"OU-UU\"", "output", "\"\"", "a printer station's folder, where its jobs go, one text file and its raw SCS each (relative to this file); the key makes the station a printer, which takes no port.  Two printers do not share a folder"),
    f("communications_line.\"OU\"", "protocol", "\"sdlc\"", "an s38 machine's communications line at transmit OU OU (hex, 20 to 27: the LINNBR of CPF's CRTLIND; its receive OU is eight above), a line of the communications IOC the VMC can vary on.  \"sdlc\" is the only protocol"),
    f("communications_line.\"OU\"", "line", "\"\"", "the line's far end: \"\" none (a frame written goes nowhere and every poll ends with the idle time-out), or \"udp ADDRESS:PORT [PEER:PORT]\" -- the line carried on the serial pseudowire over UDP, this end on ADDRESS:PORT, the far end (another machine's line, Meridian, an SDLC station) at PEER:PORT, or whichever sends first when PEER:PORT is not given; or \"meridian\" -- the line to Meridian in this run, as [meridian] describes (no socket between them)"),
    f("twinax_controller.\"C\"", "keymap", "\"mac\"", "an A02's or F02's 2661 twinax workstation controller, or a B10's 6140, that runs its own code (the system loads it at the IPL), in bus card position C (2..15; one controller): 2 takes the built-in workstation function's place -- its display 2.0.0 is then the system console, and no [station] or [printer] is declared -- any other is a card beside the built-in function.  keymap: how its displays' terminals' keys are read, \"mac\" (the 5250 keys a laptop lacks on Option), \"pc\" (on Alt), or a keymap file relative to this file"),
    f("twinax_station.\"C.P.A\"", "device", "\"3179-2\"", "a display or a printer on the cable of the twinax controller at card position C, port P (0..7), address A (0..6), as its type and model spell it: a display \"3179-2\" (color), \"3196-A1\", \"3180-2\", \"5251-11\"; a printer \"5225-1\", \"3812-1\", which prints into printers/C.P.A/printer.txt in the machine's directory, a numbered file once idle for 30 s.  `config --station C.P.A=TYPE:PORT` declares a display, `--printer C.P.A=TYPE` a printer"),
    f("twinax_station.\"C.P.A\"", "port", "a display's: required", "the TCP port a display's terminal listener binds on each [listen] address: a plain terminal (telnet), not a TN5250 client -- the controller's own code drives the display.  A printer has none"),
    f("twinax_station.\"C.P.A\"", "link", "none", "\"twinax\": the display is another program's, an emulated terminal that runs its own firmware.  The station's `port` listens, on each [listen] address, for that program instead of a terminal: it takes the cable itself (protocol TWX1: each message of frames out, the station's answer back), and `device` is not used.  A display only; the display is not drawn or traced here, and `init`/`config` do not write the key"),
    f("listen", "addresses", "[\"127.0.0.1\"]", "the IP addresses every socket of the machine binds -- each display station's TN5250 listener and the control socket: 127.0.0.1 = this host only; 0.0.0.0 = every IPv4 interface; or interfaces' own addresses.  Whoever reaches a station's port has that station (the link asks for no password), and whoever reaches the control socket can operate the machine: it asks for none either"),
    f("listen", "control_port", "0", "the control socket's TCP port, on each [listen] address: what the panel, the commands and a manager connect to.  0 = any free port, which the session names in sessions/<stamp>/control.port"),
    f("disk_controller", "type", REQUIRED, "the disk controller's type (\"6607-050\"); required with a disk unit.  `init --disk-unit` declares it from the units"),
    f("disk_controller", "serial", "\"1000000\"", "its serial"),
    f("disk_unit.N", "type", REQUIRED, "disk unit N on the disk controller (N = 1..126; its resource key is 0x01NN0000, NN 01 to 7E): its type, \"CCIN-model\" (\"6717-050\")"),
    f("disk_unit.N", "image", REQUIRED, "the DASD image the unit is (relative to this file; `init` names storage/dasd<N-1>.qcow2); `solstice boot` IPLs only DASD images that exist, and the unit writes through"),
    f("disk_unit.N", "load_source", "false", "the load-source disk unit: the one the system record names and an A, B or C IPL reads (its Resource Scan Table entry carries the load-source flag).  Exactly one unit carries it, any unit.  A D install writes the licensed internal code to the disk the system picks -- one that already carries it, else unit 1 -- so name the disk it is on"),
    f("disk_unit.N", "serial", "\"1\" + N, 7 digits", "its serial (\"1000001\" for unit 1)"),
    f("optical_controller", "type", REQUIRED, "the optical controller's type (\"6320-002\"); declared with [optical] or not at all"),
    f("optical_controller", "serial", "\"2000000\"", "its serial"),
    f("optical", "type", REQUIRED, "the optical drive's type (\"6320-002\")"),
    f("optical", "serial", "\"2000001\"", "its serial"),
    f("tape_controller", "type", REQUIRED, "the tape controller's type (\"63A0-001\"); declared with [tape] or not at all"),
    f("tape_controller", "serial", "\"3000000\"", "its serial"),
    f("tape", "type", REQUIRED, "the tape unit's type (\"6380-001\"; \"-001\" is a blank CCIN, as the reference 9401-150 reports its tape unit)"),
    f("tape", "serial", "\"3000001\"", "its serial"),
    f("lan", "type", REQUIRED, "the LAN card's type (\"2723-001\"): the adapter and its port, two resources of one card; \"2617-001\", a LAN IOP of its own (a CISC model's LAN card; on a RISC model under the hardware environment); \"2625-001\", OS/400 V2's LAN IOP (a CISC model only)"),
    f("lan", "tap", "\"\"", "Linux TAP interface; required without a vmnet mode. Empty gives the guest port no wire"),
    f("lan", "create", "false", "make the TAP interface at power-on and remove it at the stop (needs CAP_NET_ADMIN); false = attach to one that exists"),
    f("lan", "mode", "\"\"", "macOS vmnet mode: shared NAT by default, host-only, bridged or none; omitted with no tap means shared on macOS"),
    f("lan", "interface", "\"\"", "physical host interface, required in bridged mode (for example en0)"),
    f("lan", "network_id", "\"\"", "UUID of an isolated host-only network; the same ID joins its other guests"),
    f("lan", "guest_address", "\"\"", "static IPv4 address to configure in OS/400; required for vmnet"),
    f("lan", "dhcp_end", "\"\"", "last address in vmnet's DHCP pool; shared mode's static guest address must be above it"),
    f("lan", "gateway", "\"\"", "the physical network's gateway in bridged mode, for OS/400"),
    f("lan", "dns", "\"\"", "DNS server to configure in OS/400; optional when name lookup is not needed"),
    f("lan", "host_address", "\"\"", "Linux TAP host address with create; macOS shared/host-only host address and prefix (\"192.168.251.1/24\")"),
    f("lan", "mac", "\"\"", "the adapter's address, six hex bytes separated by colons; \"\" = the system unique ID's six bytes with the locally-administered bit set, or 02:00:35:27:23:01 when the service processor holds no ID"),
    fc("lan", "code", "\"stand-in\"", &LAN_CODES, "whose code a 2617 LAN IOP runs: stand-in = the emulator's own port in the card's place; own = the card's own code on the card's processor, its ROM taken from the user's V3R2 install tape (`init --lan-code-from TAP` fetches it and sets this)"),
    f("lan", "serial", "\"\"", "the card's serial: seven characters, optionally after a plant and a dash (\"10-4000000\")"),
    f("mfiop", "rate", "4", "the 2507's pace when it runs its own code: card seconds per second of the machine's time, 1 to 16 (1 = the card at its own pace).  The whole card runs faster -- its processor, panel, timer and devices keep their own ratios --, its real-time clock keeps the machine's time"),
    fc("mfiop", "code", REQUIRED, &MFIOP_CODES, "whose code a 9404 B10's 2507 MFIOP runs: stand-in = the emulator's service processor and MFIOP in the card's place; own = the card's own program from the machine's media on the card's processor, the emulator standing in for the card's ROM and its control panel (no file of the user's is needed).  Required in [mfiop]; with no [mfiop] the card runs its own code when the panel's firmware is in the machine's storage, the stand-in otherwise"),
    f("mfiop", "line_speed", "9600", "the speed of the line on the 2507's 6152 Comm Adaptor (EIA-232 / V.24) when the card runs its own code, in bits a second of the card's time, 600 to 19200 (with [mfiop] rate above 1 the line runs that much faster in the machine's time, as the rest of the card does)"),
    f("mfiop", "line", "\"\"", "the far end of the line on the 2507's 6152 Comm Adaptor when the card runs its own code: \"\" nothing; \"udp ADDRESS:PORT [PEER:PORT]\", this end of a line to another machine's 6152 port, Meridian or an SDLC station program (its frames and signals as datagrams over UDP; a lost one is a frame lost on the line), the two ends peers (without PEER, the far end is whoever sends first); \"meridian\", Meridian in this run, as [meridian] describes (no socket between them)"),
    fc("mfiop", "panel", "\"stand-in\"", &MFIOP_PANELS, "what the 2507's control panel is when the card runs its own code: stand-in = the emulator's stand-in for the panel, which needs no file; image = the panel's own processor on the user's firmware image in the machine's storage (`init --panel-rom FILE`)"),
    fc("mfiop", "rom", "\"stand-in\"", &MFIOP_ROMS, "what is in the place of the 2507's ROM when the card runs its own code: stand-in = the emulator's stand-in for it, which needs no file; image = the user's ROM image in the machine's storage (`init --mfiop-rom FILE`), run as the card's own start-up and services"),
    f("meridian", "line", "none", "[[meridian.line]], one table each line that goes to Meridian in this run: Meridian's own line keys (name, station, tap / dlsw = true / snusnu, cp, lu, own, other, role, status, commands), its machine the machine's line: \"mfiop\" (the 6152's, [mfiop] line = \"meridian\") or a System/38 line's transmit OU (\"22\", [communications_line.\"22\"] line = \"meridian\"); two naming one machine are the stations of a multipoint line.  Relative status and commands files are the session directory's; the log is the session's meridian.log"),
    f("meridian", "dlsw", "none", "[meridian.dlsw]: the data link switch for the lines with dlsw = true (listen, peers, window), as Meridian's [dlsw]"),
    f("meridian", "lan", "none", "[[meridian.lan]]: an Ethernet whose stations reach far ones through the switch (name, tap, stations, remotes), as Meridian's [[lan]]"),
    f("meridian", "snusnu", "none", "[meridian.snusnu]: the snusnu concentrator for the lines with snusnu = \"NETID.NAME\" (url, host, token or token_file -- relative to this file, insecure), as Meridian's [snusnu]"),
    f("meridian", "summary", "none", "[meridian.summary]: the summary of every line (file, json -- relative to the session directory -- and http), as Meridian's [summary]"),
    fc("clock", "source", "\"host\"", &CLOCK_SOURCES, "what the time base follows: host = the host's wall clock (the processor runs no faster than rate, its time base never ahead of the wall, and an idle request sleeps the host); instructions = the retired-instruction count, so a run reproduces instruction for instruction"),
    f("clock", "rate", "51200000", "the time base's declared rate, in ticks per second; must divide 4,096,000,000, the time-of-day clock's rate.  On the IMPI processor (a CISC image) with source = instructions: instructions per guest second, any rate above 0; undeclared there, 1000000 (1 µs an instruction)"),
    f("clock", "tod_start", "\"host\"", "where the time-of-day clock starts: host = the host's clock when the machine is built; an ISO date and time (YYYY-MM-DD[THH:MM[:SS]]) pins it; or a raw 0x value in TOD units (0x0 = zero)"),
    fc("clock", "decrementer", "\"time-base\"", &DECREMENTERS, "what the decrementer counts: time-base = time-base ticks; instructions = retired instructions"),
    fc("clock", "fast_forward", "\"refused\"", &FAST_FORWARDS, "the operating system's timer fast-forward: refused = turned away at its entry, so every timer waits for the time base; allowed = it runs"),
    f("clock", "idle_advance", "true", "an idle request (the dispatcher asking to be woken at a deadline) advances the time base to that deadline; false = the processor runs on until it arrives"),
    f("clock", "idle_wait_max", "0.02", "with source = host, the longest one idle request sleeps the host, in seconds; refused with any other source"),
    f("clock", "idle_jump_max", "unset", "with source = instructions, the longest one idle request advances the time base, in guest seconds, above 0 (a system left waiting for the operator otherwise leaps months: an idle jumps to its next timer, however far); unset, the source's default: 0.1 s on the IMPI machine, the declared 2^34 ticks on the PowerPC AS machine"),
    f("clock", "service_processor_ticks", "true", "the service processor's battery clock keeps what the system writes to it -- across IPLs, standby and runs: the offset from the host's wall clock the system's last time-of-day write set is kept in storage/sp-nvram.json, and every write is said in the operator's log -- and tracks the host's wall clock (under a pinned tod_start it advances with the machine's time and each IPL starts from the pin); false = it answers the instant the machine was built"),
    f("log", "trace", "false", "the trace log (sessions/<stamp>/trace.log) takes lines while the machine runs: tracing is opt-in.  false = none of them: only the stop's dump and STOP block are written into it, when the run ends, so a machine left running writes no trace volume and its stop is still on record.  The other [log] keys that set trace lines apply only with it true; the operator log and events.jsonl are written either way.  Boot flags: --trace, --no-trace"),
    fc("log", "level", "\"quiet\"", &LOG_LEVELS, "the logs' volume: quiet samples the per-command dumps and counts what it leaves out; verbose prints every line.  Boot flag: --log-level"),
    f("log", "wall_clock", "true", "each line of the operator log begins with the local date and time; false = the seconds since the run started and the instruction count only.  Boot flags: --wall-clock, --no-wall-clock"),
    f("log", "bus_trace", "false", "the trace log carries a line per I/O command the bus answers and the IOP's own lines; false = only the bus's notable events.  Boot flags: --bus-trace, --no-bus-trace"),
    f("log", "sp_trace", "false", "on the IMPI machine, the trace log carries every message the service processor answers and every transfer between its storage and main store; false = only its notable events.  A PowerPC AS chassis that declares it is refused"),
    fc("log", "lan_trace", "\"quiet\"", &LAN_TRACES, "how many of the LAN port's per-frame trace lines are written: silent none, quiet the first 8 of each kind, verbose every one.  Boot flag: --lan-trace"),
    fc("log", "twinax_trace", "\"quiet\"", &LAN_TRACES, "on the IMPI machine, how many of the twinax line's per-poll trace lines are written: silent none, quiet the first 8 of each kind and after them every line whose station answers its poll otherwise than last time, verbose every one.  A PowerPC AS chassis that declares it is refused.  Boot flag: --twinax-trace"),
    f("log", "show_hidden_input", "false", "the operator log shows what is typed into a nondisplay field (a password); false = **MASKED**.  Boot flags: --show-hidden-input, --no-show-hidden-input"),
    f("log", "keep_state_at_stop", "false", "every stop but the instruction cap writes the machine's whole state into the session (stop.state, about the size of main store), which a later `panic` against the stopped machine packages; it holds what main store held, passwords typed since the IPL among it"),
    f("log", "ring", "32", "on the IMPI machine, how many of the last instructions retired the stop dump lists (each with its address, bytes and task); 1 to 65536.  A PowerPC AS chassis that declares it is refused"),
    f("snapshots", "keep", "0", "after each snapshot, the oldest snapshot packages beyond this many (by the instant each was taken, the manifest's taken time with its taken_offset, so a change of the clocks does not reorder them; then the step; never the one just written) are removed from storage/snapshots, with the disks copied beside them and the disks their qcow2 images' snapshot tables keep for them; 0 keeps every one.  No other table entry is dropped: one with no package in storage/snapshots is warned of"),
    f("debug", "gdb_listen", "\"\"", "the debugger's GDB remote protocol endpoint, \"ADDRESS:PORT\" (\"127.0.0.1:0\" = any free port, named in sessions/<stamp>/gdb.port); \"\" = none.  With gdb_listen and api_listen both \"\" the run has no debugger, whatever the other keys say, and nothing of it is built.  An address beyond the loopback needs allow_remote.  docs/debugger.md"),
    f("debug", "api_listen", "\"\"", "the debugger's native JSON endpoint, \"ADDRESS:PORT\" (named in sessions/<stamp>/debug.port, its token in debug.token), which `solstice debug DIR` talks to; \"\" = none"),
    fc("debug", "access", "\"read\"", &DEBUG_ACCESSES, "what a client may do: read = read, break, step and pause; checkpoint = also save and restore checkpoints; write = also write registers and memory, which taints the run (DEBUG-TAINTED in its STOP block and packages)"),
    f("debug", "allow_remote", "false", "an endpoint may listen beyond the loopback address, and the native endpoint takes connections from other hosts.  A debugger reads, and can change, all of guest memory and the GDB remote protocol has no authentication: reach it through a trusted tunnel"),
    f("debug", "checkpoints", "\"\"", "the directory checkpoints and the disk overlays under them are kept in (relative to this file), with access checkpoint or write; \"\" = no checkpoints.  From the first checkpoint saved the guest's disk writes go only to the overlays; disk_writes says what becomes of them when the run ends.  Each checkpoint is a package `init --from` resumes in a later process"),
    f("debug", "token_file", "\"\"", "a file (relative to this file, mode 0600) the native endpoint's token is read from when it exists and written to when it does not, beside the session's debug.token; needs api_listen"),
    fc("debug", "disk_writes", "\"discard\"", &DISK_WRITES, "what becomes of the guest's disk writes under the checkpoints' overlays when the run ends: discard = removed, the DASD images keep what they held at the first checkpoint saved (the run's checkpoints stay resumable); keep = folded into the same DASD images; new = written as a new machine directory, disk_writes_to (the images are not changed).  keep and new need checkpoints"),
    f("debug", "disk_writes_to", "\"\"", "the new machine directory disk_writes = \"new\" writes (relative to this file; absent or empty); \"\" with discard and keep"),
    f("debug", "console_listen", "\"\"", "a CISC machine's debugger, \"ADDRESS:PORT\": a command line over TCP (any line-oriented client: one command a line, each answer ending with a line holding a single `.`; `help` lists the commands).  Breakpoints, exception traps and watchpoints pause the processor at an instruction boundary; the debugger and its client stay across the re-IPL.  \"\" = none.  An address beyond the loopback needs allow_remote.  The PowerPC AS machine's debugger is gdb_listen and api_listen"),
    f("debug", "console_commands", "[]", "the commands the CISC machine's debugger runs before the first instruction (the breakpoints a run needs from its start, say), their answers in the operator log; needs console_listen"),
    f("debug", "implicit_svl", "[\"CLFMF2\", \"CSFMF2\", \"CVLFPD\", \"CVSFPD\"]", "the IMPI processor's delegated forms (CLFMF2, CSFMF2, CVLFPD, CVPDLF, CVPDSF, CVSFPD) that take their implicit SVL -- the routine at the SVL table entry of the opcode does the work -- instead of being computed by the emulator; [] = all computed.  The default routes the float-to-packed conversions, whose routine keeps a zero result's sign, and the float power, whose routine differs from the emulator's, which follows the manual.  On a System/38 only a declared list routes.  A PowerPC AS chassis that declares it is refused"),
    fc("debug", "on_fatal", "\"stop\"", &ON_FATAL, "what a fatal stop does: stop = the run ends, its STOP block and stop dump written; debugger = the debugger holds the machine where it stopped for a postmortem, and the run then ends as it would have.  The CISC machine: a guest check stop, a machine check, a bus or IOP stop, an instruction not implemented, a task that can never run, a path the architecture lacks; its debugger listens on console_listen, or on any free loopback port when it is \"\" (named in the session's console.port either way), and `q` or `kill` ends the run.  The PowerPC AS machine: the guest's attn, an interrupt with no delivery vector, an emulator fault, a hang; its debugger on gdb_listen and api_listen, or on any free port when both are \"\" (named in the session's gdb.port and debug.port), a step is refused, and continue or detach ends the run.  The System/38 toy machine has no debugger.  Boot flag: --debug-on-fatal"),
];

/// Every field, in file order.
pub fn fields() -> impl Iterator<Item = &'static Field> {
    FIELDS.iter()
}

/// The keys a table takes.
fn table_keys(table: &str) -> Vec<&'static str> {
    fields().filter(|f| f.table.split('.').next() == Some(table)).map(|f| f.name).collect()
}

// ---- reading -----------------------------------------------------------------------------------

/// A value as the messages spell it: a string quoted ([`py_repr`]), `True`/`False`, `datetime(..)`,
/// an array in brackets and a table in braces.
pub fn py_value_repr(v: &Value) -> String {
    match v {
        Value::String(s) => py_repr(s),
        Value::Integer(n) => n.to_string(),
        Value::Float(f) => json::float_repr(*f),
        Value::Boolean(b) => if *b { "True" } else { "False" }.to_string(),
        Value::Datetime(d) => format!("datetime({d})"),
        Value::Array(a) => format!("[{}]", a.iter().map(py_value_repr).collect::<Vec<_>>().join(", ")),
        Value::Table(t) => format!("{{{}}}", t.iter().map(|(k, v)| format!("{}: {}", py_repr(k), py_value_repr(v))).collect::<Vec<_>>().join(", ")),
    }
}

/// One table's keys, read by name and type; every key read is recorded as declared.
struct Keys<'a> {
    at: String,
    dotted: String,
    table: &'a Table,
    declared: &'a mut BTreeSet<String>,
}

impl<'a> Keys<'a> {
    fn new(at: &str, dotted: &str, value: &'a Value, allowed: &[&str], declared: &'a mut BTreeSet<String>) -> Result<Keys<'a>, ConfigError> {
        let Value::Table(table) = value else { return refuse(format!("{at} must be a table ({})", allowed.join(", "))) };
        let mut bad: Vec<&str> = table.keys().filter(|k| !allowed.contains(k)).collect();
        bad.sort_unstable();
        if !bad.is_empty() {
            return refuse(format!("{at}: unknown key {} (keys: {})", bad.join(", "), allowed.join(", ")));
        }
        Ok(Keys { at: at.to_string(), dotted: dotted.to_string(), table, declared })
    }

    fn get(&mut self, key: &str) -> Option<&'a Value> {
        let v = self.table.get(key)?;
        self.declared.insert(format!("{}.{key}", self.dotted));
        Some(v)
    }

    fn text(&mut self, key: &str) -> Result<Option<String>, ConfigError> {
        match self.get(key) {
            None => Ok(None),
            Some(Value::String(s)) => Ok(Some(s.clone())),
            Some(v) => refuse(format!("{}: {key} = {}: want text", self.at, py_value_repr(v))),
        }
    }

    /// The key's value, an array of text.
    fn texts(&mut self, key: &str) -> Result<Option<Vec<String>>, ConfigError> {
        let at = self.at.clone();
        match self.get(key) {
            None => Ok(None),
            Some(Value::Array(items)) => items
                .iter()
                .map(|v| match v {
                    Value::String(s) => Ok(s.clone()),
                    v => refuse(format!("{at}: {key}: {}: want text", py_value_repr(v))),
                })
                .collect::<Result<Vec<_>, _>>()
                .map(Some),
            Some(v) => refuse(format!("{at}: {key} = {}: want an array of text", py_value_repr(v))),
        }
    }

    /// The key's value among `choices`, the spellings of `T`.
    fn choice<T: std::str::FromStr>(&mut self, key: &str, choices: &[&str]) -> Result<Option<T>, ConfigError> {
        match self.text(key)? {
            None => Ok(None),
            Some(s) => match s.parse() {
                Ok(v) => Ok(Some(v)),
                Err(_) => refuse(format!("{}: {key} = {}: want one of {}", self.at, py_repr(&s), choices.join(", "))),
            },
        }
    }

    fn int(&mut self, key: &str) -> Result<Option<i64>, ConfigError> {
        match self.get(key) {
            None => Ok(None),
            Some(Value::Integer(n)) => Ok(Some((*n).clamp(i64::MIN as i128, i64::MAX as i128) as i64)),
            Some(v) => refuse(format!("{}: {key} = {}: want an integer", self.at, py_value_repr(v))),
        }
    }

    fn float(&mut self, key: &str) -> Result<Option<f64>, ConfigError> {
        match self.get(key) {
            None => Ok(None),
            Some(Value::Integer(n)) => Ok(Some(*n as f64)),
            Some(Value::Float(x)) => Ok(Some(*x)),
            Some(v) => refuse(format!("{}: {key} = {}: want a number", self.at, py_value_repr(v))),
        }
    }

    fn boolean(&mut self, key: &str) -> Result<Option<bool>, ConfigError> {
        match self.get(key) {
            None => Ok(None),
            Some(Value::Boolean(b)) => Ok(Some(*b)),
            Some(v) => refuse(format!("{}: {key} = {}: want true or false", self.at, py_value_repr(v))),
        }
    }

    fn required<T>(&self, key: &str, v: Option<T>) -> Result<T, ConfigError> {
        v.ok_or_else(|| ConfigError(format!("{}: {key} required", self.at)))
    }

    /// The table's type and serial, as one part (`serial` the default when it writes none).
    fn part(&mut self, serial: &str) -> Result<Part, ConfigError> {
        let t = self.text("type")?;
        let t = self.required("type", t)?;
        let (ccin, model) = parse_type(&self.at, &t)?;
        let serial = self.text("serial")?.unwrap_or_else(|| serial.to_string());
        Ok(Part { ccin, model, serial })
    }
}

/// The machine format a document declares, refused unless it is [`MACHINE_FORMAT`]: no key (format
/// 1) or a lower number names the remedy, a higher one the program that reads it.
fn read_format(doc: &Table, where_: &str) -> Result<(), ConfigError> {
    let version = env!("CARGO_PKG_VERSION");
    let format = match doc.get(FORMAT_KEY) {
        None => 1,
        Some(Value::Integer(n)) => *n,
        Some(v) => {
            return refuse(format!(
                "{where_}: {FORMAT_KEY} = {}: want an integer, the machine format (this {PROGRAM} reads {MACHINE_FORMAT})",
                py_value_repr(v)
            ))
        }
    };
    match format.cmp(&i128::from(MACHINE_FORMAT)) {
        std::cmp::Ordering::Equal => Ok(()),
        std::cmp::Ordering::Less => refuse(format!(
            "{where_}: machine format {format}; this {PROGRAM} ({version}) reads format {MACHINE_FORMAT} -- make the machine again with init"
        )),
        std::cmp::Ordering::Greater => refuse(format!(
            "{where_}: machine format {format}: a newer {PROGRAM} made this machine; this one ({version}) reads format {MACHINE_FORMAT}"
        )),
    }
}

/// A ChassisConfig from a parsed TOML document.
pub fn from_table(doc: &Table, path: Option<&str>, sha256: Option<String>) -> Result<ChassisConfig, ConfigError> {
    let where_ = path.unwrap_or("chassis");
    read_format(doc, where_)?;
    let mut unknown: Vec<&str> = doc.keys().filter(|k| *k != FORMAT_KEY && !SECTIONS.contains(k)).collect();
    unknown.sort_unstable();
    if !unknown.is_empty() {
        return refuse(format!("{where_}: unknown table or key {} (tables: {})", unknown.join(", "), SECTIONS.join(", ")));
    }
    let mut declared = BTreeSet::new();
    let table = |name: &str| doc.get(name);

    // [machine]
    let Some(v) = table("machine") else { return refuse(format!("{where_}: [machine] required (model, feature, main_store)")) };
    let mut k = Keys::new("[machine]", "machine", v, &table_keys("machine"), &mut declared)?;
    let (model, feature, main_store) = (k.text("model")?, k.text("feature")?, k.int("main_store")?);
    let environment = k.choice("environment", &ENVIRONMENTS)?.unwrap_or_default();
    // a CISC model's image is the CISC one when the key is left out: the model says it
    let image = k.choice("image", &IMAGES)?.unwrap_or_else(|| match model.as_deref().and_then(CiscModel::of) {
        Some(_) => ImageKind::CiscV3r2Tape,
        None if model.as_deref() == Some(S38_MODEL) => ImageKind::S38,
        None => ImageKind::default(),
    });
    let image_file = k.text("image_file")?.filter(|f| !f.trim().is_empty());
    let machine = MachineSection {
        model: k.required("model", model)?,
        feature: k.required("feature", feature)?,
        main_store: k.required("main_store", main_store)?,
        environment,
        panel_services: k.boolean("panel_services")?.unwrap_or(false),
        hardware_model: k.text("hardware_model")?.map(|m| m.trim().to_string()).filter(|m| !m.is_empty()),
        image,
        image_file,
    };
    if machine.panel_services && machine.environment != MachineEnvironment::Hardware {
        return refuse("[machine]: panel_services = true: the simulator environment delivers no panel service functions; declare environment = \"hardware\"".into());
    }

    // the parts
    let part = |name: &str, declared: &mut BTreeSet<String>| -> Result<Option<Part>, ConfigError> {
        match table(name) {
            None => Ok(None),
            Some(v) => Keys::new(&format!("[{name}]"), name, v, &table_keys(name), declared)?.part(serial_default(name)).map(Some),
        }
    };
    let Some(iop) = part("iop", &mut declared)? else { return refuse(format!("{where_}: [iop] required (type)")) };
    let workstation_controller = part("workstation_controller", &mut declared)?;
    let disk_controller = part("disk_controller", &mut declared)?;
    let optical_controller = part("optical_controller", &mut declared)?;
    let optical = part("optical", &mut declared)?;
    let tape_controller = part("tape_controller", &mut declared)?;
    let tape = part("tape", &mut declared)?;

    // the twinax devices
    let mut stations = Vec::new();
    for (kind, read) in [("station", twinax::station_from_table as fn(&str, &Value) -> _), ("printer", twinax::printer_from_table)] {
        let Some(v) = table(kind) else { continue };
        let Value::Table(t) = v else { return refuse(format!("{where_}: {kind} must be [{kind}.\"P.S\"] tables")) };
        for (name, row) in t.iter() {
            stations.push(read(name, row)?);
            if let Value::Table(row) = row {
                declared.extend(row.keys().map(|key| format!("{kind}.\"{name}\".{key}")));
            }
        }
    }
    stations.sort_by_key(|s: &Station| s.address);
    // an s38 machine's work station controllers and work stations
    let mut work_station_controllers = Vec::new();
    if let Some(v) = table("work_station_controller") {
        let Value::Table(t) = v else { return refuse(format!("{where_}: work_station_controller must be [work_station_controller.\"OU\"] tables")) };
        for (name, row) in t.iter() {
            work_station_controllers.push(crate::work_station::controller_from_table(name, row).map_err(ConfigError)?);
            if let Value::Table(row) = row {
                declared.extend(row.keys().map(|key| format!("work_station_controller.\"{name}\".{key}")));
            }
        }
    }
    work_station_controllers.sort_by_key(|c: &crate::work_station::Controller| c.ou);
    let mut work_stations = Vec::new();
    if let Some(v) = table("work_station") {
        let Value::Table(t) = v else { return refuse(format!("{where_}: work_station must be [work_station.\"OU-UU\"] tables")) };
        for (name, row) in t.iter() {
            work_stations.push(crate::work_station::from_table(name, row).map_err(ConfigError)?);
            if let Value::Table(row) = row {
                declared.extend(row.keys().map(|key| format!("work_station.\"{name}\".{key}")));
            }
        }
    }
    work_stations.sort_by_key(crate::work_station::WorkStation::key);
    // an s38 machine's communications lines
    let mut communications_lines = Vec::new();
    if let Some(v) = table("communications_line") {
        let Value::Table(t) = v else { return refuse(format!("{where_}: communications_line must be [communications_line.\"OU\"] tables")) };
        for (name, row) in t.iter() {
            communications_lines.push(crate::communications_line::from_table(name, row).map_err(ConfigError)?);
            if let Value::Table(row) = row {
                declared.extend(row.keys().map(|key| format!("communications_line.\"{name}\".{key}")));
            }
        }
    }
    communications_lines.sort_by_key(|l: &crate::communications_line::Line| l.ou);
    // two lines do not take one UDP address: the second would fail to bind only at the IML
    for (n, a) in communications_lines.iter().enumerate() {
        for b in &communications_lines[n + 1..] {
            if let (Some(x), Some(y)) = (a.far.and_then(LineEnd::udp), b.far.and_then(LineEnd::udp)) {
                let (x, y) = (x.local, y.local);
                if x.port() == y.port() && (x.ip() == y.ip() || x.ip().is_unspecified() || y.ip().is_unspecified()) {
                    return refuse(format!("[communications_line.\"{}\"] line and [communications_line.\"{}\"] line both take UDP {x}{}: each line needs its own local address", a.name(), b.name(), if x == y { String::new() } else { format!(" / {y}") }));
                }
            }
        }
    }
    // a 9402's twinax controllers that run their own code, and their displays
    let mut twinax_controllers = Vec::new();
    if let Some(v) = table("twinax_controller") {
        let Value::Table(t) = v else { return refuse(format!("{where_}: twinax_controller must be [twinax_controller.\"C\"] tables")) };
        for (name, row) in t.iter() {
            twinax_controllers.push(crate::twinax_controller::controller_from_table(name, row).map_err(ConfigError)?);
            if let Value::Table(row) = row {
                declared.extend(row.keys().map(|key| format!("twinax_controller.\"{name}\".{key}")));
            }
        }
    }
    twinax_controllers.sort_by_key(|c: &crate::twinax_controller::Controller| c.position);
    let mut twinax_stations = Vec::new();
    if let Some(v) = table("twinax_station") {
        let Value::Table(t) = v else { return refuse(format!("{where_}: twinax_station must be [twinax_station.\"C.P.A\"] tables")) };
        for (name, row) in t.iter() {
            twinax_stations.push(crate::twinax_controller::station_from_table(name, row).map_err(ConfigError)?);
            if let Value::Table(row) = row {
                declared.extend(row.keys().map(|key| format!("twinax_station.\"{name}\".{key}")));
            }
        }
    }
    twinax_stations.sort_by_key(|s: &crate::twinax_controller::Station| (s.position, s.port, s.address));
    let listen = match table("listen") {
        None => Listen::default(),
        Some(v) => {
            let mut k = Keys::new("[listen]", "listen", v, &table_keys("listen"), &mut declared)?;
            let addresses = match k.texts("addresses")? {
                None => Listen::default().addresses,
                Some(texts) => texts
                    .iter()
                    .map(|a| {
                        a.parse::<IpAddr>().map_err(|_| {
                            ConfigError(format!(
                                "[listen] addresses: {}: an IP address this host listens on -- \"127.0.0.1\" (this host only), \
                                 \"0.0.0.0\" (every interface) or one interface's own address",
                                py_repr(a)
                            ))
                        })
                    })
                    .collect::<Result<Vec<_>, _>>()?,
            };
            let control_port = match k.int("control_port")? {
                None => 0,
                Some(p) => u16::try_from(p).map_err(|_| ConfigError(format!("[listen] control_port = {p}: want a TCP port, 1..65535, or 0 for any free one")))?,
            };
            Listen { addresses, control_port }
        }
    };

    // the disk units
    let mut disk_units = Vec::new();
    if let Some(v) = table("disk_unit") {
        let Value::Table(t) = v else { return refuse(format!("{where_}: disk_unit must be [disk_unit.N] tables")) };
        for (n, row) in t.iter() {
            let at = format!("[disk_unit.{n}]");
            let number = match n.parse::<u32>() {
                Ok(v) if (1..=dasd::MAX_UNITS as u32).contains(&v) && v.to_string() == n => v,
                _ => {
                    return refuse(format!(
                        "{at}: N is the unit's number on the disk controller, 1..{} (its key 0x01NN0000, NN 01 to 7E: the \
                         device numbers the system reads as they are)",
                        dasd::MAX_UNITS
                    ))
                }
            };
            let mut k = Keys::new(&at, &format!("disk_unit.{n}"), row, &table_keys("disk_unit"), &mut declared)?;
            let p = k.part(&disk_unit_serial(number))?;
            let image = k.text("image")?;
            let image = k.required("image", image)?;
            let load_source = k.boolean("load_source")?.unwrap_or(false);
            disk_units.push(DiskUnit { number, part: p, image, load_source });
        }
    }
    disk_units.sort_by_key(|d| d.number);

    // what the file spells that no choice takes, refused where validation reaches the key
    let mut unread = Unread::default();

    // [lan]
    let lan = match table("lan") {
        None => None,
        Some(v) => {
            let mut k = Keys::new("[lan]", "lan", v, &table_keys("lan"), &mut declared)?;
            let part = k.part("")?;
            let tap = k.text("tap")?;
            let spelled = k.text("mode")?.unwrap_or_default();
            let mode = spelled.parse::<LanMode>().unwrap_or_else(|_| {
                unread.lan_mode = Some(ConfigError(format!("[lan] mode = {spelled:?}: choose shared, host-only, bridged or none")));
                LanMode::Unwired
            });
            let default_shared = shared_nat_by_default() && spelled.is_empty() && tap.is_none();
            let given = |t: Option<String>| t.filter(|t| !t.is_empty());
            let address = |t: Option<String>| given(t).map(|t| ethernet::LanAddress::new(&t));
            let mut lan = LanSection {
                part,
                tap: given(if spelled.is_empty() && !default_shared { Some(k.required("tap", tap)?) } else { tap }),
                create: k.boolean("create")?.unwrap_or(false),
                host_address: address(k.text("host_address")?),
                mac: given(k.text("mac")?).map(|t| ethernet::LanMac::new(&t)),
                mode,
                interface: given(k.text("interface")?),
                network_id: given(k.text("network_id")?),
                guest_address: address(k.text("guest_address")?),
                dhcp_end: address(k.text("dhcp_end")?),
                gateway: address(k.text("gateway")?),
                dns: address(k.text("dns")?),
                code: k.choice("code", &LAN_CODES)?.unwrap_or_default(),
            };
            if default_shared {
                lan.mode = LanMode::Shared;
                if lan.host_address.is_none() && lan.guest_address.is_none() && lan.dhcp_end.is_none() {
                    let defaults = macos_shared_lan();
                    lan.host_address = defaults.host_address;
                    lan.guest_address = defaults.guest_address;
                    lan.dhcp_end = defaults.dhcp_end;
                    if lan.dns.is_none() {
                        lan.dns = defaults.dns;
                    }
                }
            }
            Some(lan)
        }
    };

    let mfiop = match table("mfiop") {
        None => None,
        Some(v) => {
            let mut k = Keys::new("[mfiop]", "mfiop", v, &table_keys("mfiop"), &mut declared)?;
            // a section that does not say whose code the card runs is refused, not taken for the
            // stand-in (a rate on its own would be taken and do nothing)
            let Some(code) = k.choice("code", &MFIOP_CODES)? else {
                return refuse("[mfiop]: code is required, \"stand-in\" or \"own\" (with no [mfiop] at all the card runs its own code when the machine's storage holds the panel's firmware)".to_string());
            };
            let rom: MfiopRom = k.choice("rom", &MFIOP_ROMS)?.unwrap_or_default();
            if rom == MfiopRom::Image && code == MfiopCode::StandIn {
                return refuse("[mfiop] rom = \"image\": a ROM image is for the card on its own code (code = \"own\"); with code = \"stand-in\" no ROM runs".to_string());
            }
            let rate = match k.int("rate")? {
                None => MFIOP_RATE,
                Some(r) if (i64::from(*MFIOP_RATES.start())..=i64::from(*MFIOP_RATES.end())).contains(&r) => r as u32,
                Some(r) => return refuse(format!("[mfiop] rate = {r}: the card's seconds per second of the machine's, {} to {}", MFIOP_RATES.start(), MFIOP_RATES.end())),
            };
            let panel: MfiopPanel = k.choice("panel", &MFIOP_PANELS)?.unwrap_or_default();
            if panel == MfiopPanel::Image && code == MfiopCode::StandIn {
                return refuse("[mfiop] panel = \"image\": the panel's firmware is for the card on its own code (code = \"own\"); with code = \"stand-in\" the service processor's stand-in is the panel".to_string());
            }
            let line_speed = match k.int("line_speed")? {
                None => MFIOP_LINE_SPEED,
                Some(_) if code == MfiopCode::StandIn => {
                    return refuse("[mfiop] line_speed: the 6152 line is the card's on its own code (code = \"own\"); with code = \"stand-in\" the card has no line".to_string())
                }
                Some(r) if (i64::from(*MFIOP_LINE_SPEEDS.start())..=i64::from(*MFIOP_LINE_SPEEDS.end())).contains(&r) => r as u32,
                Some(r) => return refuse(format!("[mfiop] line_speed = {r}: the 6152 line's bits a second, {} to {}", MFIOP_LINE_SPEEDS.start(), MFIOP_LINE_SPEEDS.end())),
            };
            let line = match k.text("line")? {
                None => None,
                Some(t) => {
                    let line = mfiop_line(&t)?;
                    if line.is_some() && code == MfiopCode::StandIn {
                        return refuse("[mfiop] line: the 6152 line is the card's on its own code (code = \"own\"); with code = \"stand-in\" the card has no line".to_string());
                    }
                    line
                }
            };
            Some(MfiopSection { code, rom, panel, rate, line_speed, line })
        }
    };
    // [clock] and [log]
    let mut clock = ClockSection::default();
    if let Some(v) = table("clock") {
        let mut k = Keys::new("[clock]", "clock", v, &table_keys("clock"), &mut declared)?;
        let d = ClockSection::default();
        clock = ClockSection {
            source: k.choice("source", &CLOCK_SOURCES)?.unwrap_or(d.source),
            rate: k.int("rate")?.unwrap_or(d.rate),
            tod_start: match k.text("tod_start")? {
                None => d.tod_start,
                Some(s) => parse_tod_start(&s).unwrap_or_else(|e| {
                    unread.tod_start = Some(e);
                    TodStart::Host
                }),
            },
            decrementer: k.choice("decrementer", &DECREMENTERS)?.unwrap_or(d.decrementer),
            fast_forward: k.choice("fast_forward", &FAST_FORWARDS)?.unwrap_or(d.fast_forward),
            idle_advance: k.boolean("idle_advance")?.unwrap_or(d.idle_advance),
            idle_wait_max: k.float("idle_wait_max")?.unwrap_or(d.idle_wait_max),
            idle_jump_max: k.float("idle_jump_max")?.or(d.idle_jump_max),
            service_processor_ticks: k.boolean("service_processor_ticks")?.unwrap_or(d.service_processor_ticks),
        };
    }
    let mut log = LogSection::default();
    if let Some(v) = table("log") {
        let mut k = Keys::new("[log]", "log", v, &table_keys("log"), &mut declared)?;
        let d = LogSection::default();
        log = LogSection {
            trace: k.boolean("trace")?.unwrap_or(d.trace),
            level: k.choice("level", &LOG_LEVELS)?.unwrap_or(d.level),
            wall_clock: k.boolean("wall_clock")?.unwrap_or(d.wall_clock),
            bus_trace: k.boolean("bus_trace")?.unwrap_or(d.bus_trace),
            sp_trace: k.boolean("sp_trace")?.unwrap_or(d.sp_trace),
            lan_trace: k.choice("lan_trace", &LAN_TRACES)?.unwrap_or(d.lan_trace),
            twinax_trace: k.choice("twinax_trace", &LAN_TRACES)?.unwrap_or(d.twinax_trace),
            show_hidden_input: k.boolean("show_hidden_input")?.unwrap_or(d.show_hidden_input),
            keep_state_at_stop: k.boolean("keep_state_at_stop")?.unwrap_or(d.keep_state_at_stop),
            ring: match k.int("ring")? {
                None => d.ring,
                Some(n @ 1..=65536) => n as u32,
                Some(n) => return refuse(format!("[log]: ring = {n}: want 1 to 65536")),
            },
        };
    }
    let mut snapshots = SnapshotsSection::default();
    if let Some(v) = table("snapshots") {
        let mut k = Keys::new("[snapshots]", "snapshots", v, &table_keys("snapshots"), &mut declared)?;
        snapshots.keep = match k.int("keep")? {
            None => 0,
            Some(n @ 0..=1_000_000) => n as u32,
            Some(n) => return refuse(format!("[snapshots]: keep = {n}: want 0 (every one) to 1000000")),
        };
    }
    let mut debug = DebugSection::default();
    if let Some(v) = table("debug") {
        let mut k = Keys::new("[debug]", "debug", v, &table_keys("debug"), &mut declared)?;
        let d = DebugSection::default();
        debug = DebugSection {
            gdb_listen: k.text("gdb_listen")?.unwrap_or(d.gdb_listen),
            api_listen: k.text("api_listen")?.unwrap_or(d.api_listen),
            access: k.choice("access", &DEBUG_ACCESSES)?.unwrap_or(d.access),
            allow_remote: k.boolean("allow_remote")?.unwrap_or(d.allow_remote),
            checkpoints: k.text("checkpoints")?.unwrap_or(d.checkpoints),
            token_file: k.text("token_file")?.unwrap_or(d.token_file),
            disk_writes: k.choice("disk_writes", &DISK_WRITES)?.unwrap_or(d.disk_writes),
            disk_writes_to: k.text("disk_writes_to")?.unwrap_or(d.disk_writes_to),
            console_listen: k.text("console_listen")?.unwrap_or(d.console_listen),
            console_commands: k.texts("console_commands")?.unwrap_or(d.console_commands),
            implicit_svl: match k.texts("implicit_svl")? {
                None => d.implicit_svl,
                Some(names) => names.iter().map(|n| implicit_svl_form(n)).collect::<Result<_, _>>()?,
            },
            on_fatal: k.choice("on_fatal", &ON_FATAL)?.unwrap_or(d.on_fatal),
        };
        if !ON_FATAL.contains(&debug.on_fatal.as_str()) {
            return refuse(format!("[debug]: on_fatal = {}: want one of {}", py_repr(&debug.on_fatal), ON_FATAL.join(", ")));
        }
    }
    // [meridian]: Meridian in this run, for the lines set to "meridian"
    let mut to_meridian: Vec<String> = Vec::new();
    if mfiop.is_some_and(|m| m.line == Some(LineEnd::Meridian)) {
        to_meridian.push("mfiop".to_string());
    }
    to_meridian.extend(communications_lines.iter().filter(|l| l.far == Some(LineEnd::Meridian)).map(|l| l.name()));
    let meridian = match table("meridian") {
        None if to_meridian.is_empty() => None,
        None => return refuse(format!("{where_}: {} set to \"meridian\" and no [meridian] table: [[meridian.line]] machine = \"{}\" says where it goes", line_keys(&to_meridian), to_meridian[0])),
        Some(_) if to_meridian.is_empty() => return refuse(format!("{where_}: [meridian]: no line is set to \"meridian\" ([mfiop] line, or [communications_line.\"OU\"] line)")),
        Some(Value::Table(m)) => {
            declared.insert("meridian".to_string());
            let config = solstice_meridian::config::from_table(&meridian_files(m, path), &solstice_meridian::Machines::Named(to_meridian.clone())).map_err(|e| ConfigError(format!("{where_}: [meridian]: {e}")))?;
            if let Some(n) = to_meridian.iter().find(|n| !config.lines.iter().any(|l| &l.machine == *n)) {
                return refuse(format!("{where_}: {} = \"meridian\": no [[meridian.line]] with machine = \"{n}\"", line_keys(std::slice::from_ref(n))));
            }
            Some(MeridianSection { table: m.clone(), config })
        }
        Some(_) => return refuse(format!("{where_}: meridian must be a [meridian] table")),
    };
    let c = ChassisConfig {
        machine,
        iop,
        workstation_controller,
        stations,
        work_station_controllers,
        work_stations,
        communications_lines,
        twinax_controllers,
        twinax_stations,
        listen,
        disk_controller,
        disk_units,
        optical_controller,
        optical,
        tape_controller,
        tape,
        lan,
        mfiop,
        meridian,
        clock,
        log,
        snapshots,
        debug,
        declared,
        path: path.map(str::to_string),
        sha256,
        origin: None,
        notes: BTreeMap::new(),
    };
    validate_read(&c, unread).map_err(|e| ConfigError(format!("{where_}: {e}")))?;
    Ok(c)
}

/// Read and validate a chassis file.
pub fn load(path: &str) -> Result<ChassisConfig, ConfigError> {
    let abs = absolute(path);
    let shown = abs.display().to_string();
    let raw = match std::fs::read(&abs) {
        Ok(raw) => raw,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return refuse(format!("chassis file {shown}: not found")),
        Err(e) => return refuse(format!("chassis file {shown}: {e}")),
    };
    load_bytes(&raw, path)
}

/// The declaration `raw` as [`load`] reads it from a chassis file at `path`, which need not
/// be written yet.
pub fn load_bytes(raw: &[u8], path: &str) -> Result<ChassisConfig, ConfigError> {
    let shown = absolute(path).display().to_string();
    let text = String::from_utf8(raw.to_vec()).map_err(|e| ConfigError(format!("chassis file {shown}: {e}")))?;
    let doc = toml::parse(&text).map_err(|e| ConfigError(format!("chassis file {shown}: {e}")))?;
    from_table(&doc, Some(&shown), Some(sha256::hex_digest(raw)))
}

// ---- validation -------------------------------------------------------------------------------

/// A TOD start as the file spells it: host (in any case, blanks around it), an ISO date and
/// time, or 0x units.
fn parse_tod_start(s: &str) -> Result<TodStart, ConfigError> {
    let low = s.trim().to_lowercase();
    if low == "host" {
        return Ok(TodStart::Host);
    }
    if let Some(hex) = low.strip_prefix("0x") {
        let digits: String = hex.chars().filter(|c| *c != '_').collect();
        if !digits.is_empty() && !hex.starts_with('_') && !hex.ends_with('_') && !hex.contains("__") && digits.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Ok(TodStart::Pinned(s.to_string()));
        }
    }
    if strptime_like(s.trim()) {
        return Ok(TodStart::Pinned(s.to_string()));
    }
    refuse(format!(
        "[clock] tod_start = {}: want host, an ISO date and time (YYYY-MM-DD[THH:MM[:SS]]) or a raw 0x value (0x0 = zero)",
        py_repr(s)
    ))
}

/// `strptime` on one of the accepted date and time forms: a 4-digit year, 1- or 2-digit
/// fields, a date that exists.
fn strptime_like(s: &str) -> bool {
    let (date, time) = match s.find(['T', ' ']) {
        Some(at) => (&s[..at], Some(&s[at + 1..])),
        None => (s, None),
    };
    let num = |t: &str, max: u32| -> Option<u32> {
        (!t.is_empty() && t.len() <= 2 && t.bytes().all(|b| b.is_ascii_digit())).then(|| t.parse::<u32>().ok().filter(|v| *v <= max)).flatten()
    };
    let mut d = date.split('-');
    let (Some(y), Some(m), Some(dd), None) = (d.next(), d.next(), d.next(), d.next()) else { return false };
    if y.len() != 4 || !y.bytes().all(|b| b.is_ascii_digit()) {
        return false;
    }
    let year: i64 = y.parse().unwrap_or(0);
    let (Some(month), Some(day)) = (num(m, 12).filter(|v| *v >= 1), num(dd, 31).filter(|v| *v >= 1)) else { return false };
    let leap = (year % 4 == 0 && year % 100 != 0) || year % 400 == 0;
    let days = [31, if leap { 29 } else { 28 }, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31][(month - 1) as usize];
    if day > days || year < 1 {
        return false;
    }
    let Some(time) = time else { return true };
    let mut t = time.split(':');
    let (Some(h), Some(mi), sec, None) = (t.next(), t.next(), t.next(), t.next()) else { return false };
    if num(h, 23).is_none() || num(mi, 59).is_none() {
        return false;
    }
    sec.map_or(true, |sec| num(sec, 61).is_some())
}

/// Refuse a declaration the machine cannot be built from, naming the table and key.
fn check_vmnet(lan: &LanSection) -> Result<(), ConfigError> {
    use std::net::Ipv4Addr;

    let mode = lan.mode;
    if lan.tap.is_some() || lan.create {
        return refuse("[lan] tap/create are Linux TAP settings; leave them empty for a vmnet mode".into());
    }
    if let Some(mac) = &lan.mac {
        mac.read().map_err(ethernet::EthernetError::clone)?;
    }
    if lan.dns.as_ref().is_some_and(|d| d.address().is_none()) {
        return refuse("[lan] dns: give an IPv4 address for OS/400".into());
    }
    if mode == LanMode::Unwired {
        if lan.host_address.is_some() || lan.guest_address.is_some() || lan.interface.is_some() || lan.network_id.is_some()
            || lan.dhcp_end.is_some() || lan.gateway.is_some() || lan.dns.is_some()
        {
            return refuse("[lan] mode = \"none\": no network addresses or interface may be set".into());
        }
        return Ok(());
    }
    let Some(guest_address) = &lan.guest_address else {
        return refuse("[lan] guest_address: set the static IPv4 address OS/400 will use".into());
    };
    if mode == LanMode::Bridged {
        ethernet::check_name(lan.interface.as_deref().unwrap_or(""))?;
        let g = guest_address.read()
            .map_err(|_| ConfigError("[lan] guest_address: use an IPv4 address with prefix, e.g. 192.168.1.50/24".into()))?;
        let (guest, prefix) = match g.prefix {
            Some(prefix) if prefix <= 30 => (g.ip, prefix),
            _ => return refuse("[lan] guest_address: bridged mode needs an IPv4 prefix, e.g. 192.168.1.50/24".into()),
        };
        let mask = u32::MAX << (32 - prefix);
        let net = u32::from(guest) & mask;
        if u32::from(guest) == net || u32::from(guest) == (net | !mask) {
            return refuse("[lan] guest_address: choose a usable host address, not the network or broadcast address".into());
        }
        if let Some(gateway) = &lan.gateway {
            let gateway: Ipv4Addr = gateway.address()
                .ok_or_else(|| ConfigError("[lan] gateway: give an IPv4 address or leave it empty for local-only access".into()))?;
            if u32::from(gateway) & mask != net || gateway == guest {
                return refuse("[lan] gateway: it must be a different address on the bridged guest's subnet".into());
            }
        }
        if lan.host_address.is_some() || lan.network_id.is_some() || lan.dhcp_end.is_some() {
            return refuse("[lan] bridged mode takes interface and guest_address, not host_address, network_id or dhcp_end".into());
        }
        return Ok(());
    }
    if lan.interface.is_some() || lan.gateway.is_some() {
        return refuse("[lan] interface/gateway belong to bridged mode; shared and host-only derive the gateway from host_address".into());
    }
    let h = lan.host_address.as_ref().and_then(|a| a.read().ok())
        .ok_or_else(|| ConfigError("[lan] host_address: use a private IPv4 address with prefix, e.g. 192.168.108.1/24".into()))?;
    let (host, prefix) = (h.ip, h.prefix_len());
    if h.prefix.is_none() || !host.is_private() || !(8..=30).contains(&prefix) {
        return refuse("[lan] host_address: use a private IPv4 address with prefix /8 through /30".into());
    }
    let mask = u32::MAX << (32 - prefix);
    let net = u32::from(host) & mask;
    let broadcast = net | !mask;
    if u32::from(host) == net || u32::from(host) == broadcast {
        return refuse("[lan] host_address: choose a usable host address, not the network or broadcast address".into());
    }
    let guest: Ipv4Addr = guest_address.address()
        .ok_or_else(|| ConfigError("[lan] guest_address: give a static IPv4 address without a prefix".into()))?;
    let g = u32::from(guest);
    if g & mask != net || g <= net || g >= broadcast || guest == host {
        return refuse(format!("[lan] guest_address = {guest}: choose a different usable address in {host}/{prefix}"));
    }
    if mode == LanMode::Shared {
        if lan.network_id.is_some() {
            return refuse("[lan] network_id belongs to host-only mode".into());
        }
        let end: Ipv4Addr = lan.dhcp_end.as_ref().and_then(ethernet::LanAddress::address)
            .ok_or_else(|| ConfigError("[lan] dhcp_end: set the last IPv4 address in vmnet's DHCP pool".into()))?;
        if u32::from(end) & mask != net || u32::from(end) <= u32::from(host) || u32::from(end) >= broadcast || g <= u32::from(end) {
            return refuse(format!("[lan] shared mode: dhcp_end must follow the gateway {host}; guest_address must follow dhcp_end and stay in {host}/{prefix}"));
        }
    } else {
        if lan.dhcp_end.is_some() {
            return refuse("[lan] dhcp_end belongs to shared mode; an isolated host-only network has no DHCP".into());
        }
        let groups: Vec<&str> = lan.network_id.as_deref().unwrap_or("").split('-').collect();
        if groups.iter().map(|s| s.len()).collect::<Vec<_>>() != [8, 4, 4, 4, 12]
            || !groups.iter().all(|s| s.bytes().all(|b| b.is_ascii_hexdigit()))
        {
            return refuse("[lan] network_id: give a UUID for this host-only network, e.g. 12345678-1234-1234-1234-123456789abc".into());
        }
    }
    Ok(())
}

/// The refusals of values a file spells that no choice takes, each made where validation reaches
/// its key: a file is refused by the first key validation finds wrong.
#[derive(Default)]
struct Unread {
    lan_mode: Option<ConfigError>,
    tod_start: Option<ConfigError>,
}

pub fn validate(c: &ChassisConfig) -> Result<(), ConfigError> {
    validate_read(c, Unread::default())
}

/// The delegated form `[debug] implicit_svl` names by `name`.
fn implicit_svl_form(name: &str) -> Result<solstice_cpu_impi::system::Delegated, ConfigError> {
    use solstice_cpu_impi::system::Delegated;
    Delegated::named(name).ok_or_else(|| {
        let names: Vec<_> = Delegated::ALL.iter().map(|d| d.name()).collect();
        ConfigError(format!("[debug] implicit_svl: {name:?}: want one of {}", names.join(", ")))
    })
}

/// The twinax controller that runs its own code (`[twinax_controller]`, `[twinax_station]`),
/// whatever the image: one, on a model that takes the card ([`CiscModel::twinax_card`]: an A02's
/// or F02's 2661, a B10's 6140), its displays each on a TCP port of their own; in the built-in
/// workstation function's place, the console is its 2.0.0.
fn validate_twinax_controller(c: &ChassisConfig) -> Result<(), ConfigError> {
    let m = &c.machine;
    let mut ports: Vec<(u16, String)> = c.stations.iter().filter_map(|s| s.listen_port.map(|p| (p, format!("[station.\"{}\"]", s.name())))).collect();
    ports.extend(c.work_stations.iter().map(|w| (w.port, format!("[work_station.\"{}\"]", w.name()))));
    ports.push((c.listen.control_port, "the control socket ([listen] control_port)".to_string()));
    ports.retain(|(p, _)| *p != 0);
    if let Some(t) = c.twinax_controllers.first() {
        // the image alone is not enough: the F04 and the D02 take it too
        let model = CiscModel::of(&m.model).unwrap_or(CiscModel::DEFAULT);
        let Some(card) = model.twinax_card().filter(|_| m.image == ImageKind::CiscV3r2Tape) else {
            return refuse(format!("[twinax_controller.\"{}\"]: an A02's, an F02's, a B10's, a P03's or a 200's (machine model \"{}\") -- this machine's displays are [station.\"P.S\"]", t.name(), m.model));
        };
        if c.lan.is_some() && t.position == solstice_machine_impi::mfiop::LAN_CARD {
            return refuse(format!(
                "[twinax_controller.\"{}\"]: card position {} is the 2617 LAN IOP's ([lan]) -- put the {} in another card position (2, or 4..15)",
                t.name(),
                solstice_machine_impi::mfiop::LAN_CARD,
                card.name()
            ));
        }
        if c.twinax_controllers.len() > 1 {
            return refuse(format!("[twinax_controller]: {} controllers declared; the machine takes one", c.twinax_controllers.len()));
        }
        if let (true, Some(st)) = (t.replaces_built_in(), c.stations.first()) {
            return refuse(format!(
                "[{}.\"{}\"]: [twinax_controller.\"2\"] takes the built-in workstation function's place -- its display 2.0.0 is the console; remove the [station] and [printer] tables, or put the controller in another card position",
                if st.printer() { "printer" } else { "station" },
                st.name()
            ));
        }
    }
    if let Some(s) = c.twinax_stations.first().filter(|_| c.twinax_controllers.is_empty()) {
        return refuse(format!("[twinax_station.\"{}\"]: no twinax controller at card position {} -- declare [twinax_controller.\"{}\"]", s.name(), s.position, s.position));
    }
    crate::twinax_controller::check(&c.twinax_controllers, &c.twinax_stations).map_err(ConfigError)?;
    for s in c.twinax_stations.iter().filter(|s| s.printer().is_none()) {
        if let Some((_, other)) = ports.iter().find(|(p, _)| *p == s.listen_port) {
            return refuse(format!("[twinax_station.\"{}\"] port {}: {other} already listens on it", s.name(), s.listen_port));
        }
        ports.push((s.listen_port, format!("[twinax_station.\"{}\"]", s.name())));
    }
    Ok(())
}

fn validate_read(c: &ChassisConfig, unread: Unread) -> Result<(), ConfigError> {
    validate_twinax_controller(c)?;
    if c.machine.image.is_cisc() {
        return validate_cisc(c, unread);
    }
    if c.machine.image.is_s38() {
        return validate_s38(c, unread);
    }
    if let Some(w) = c.work_station_controllers.first() {
        return refuse(format!("[work_station_controller.\"{}\"]: a System/38's work station controller (image = \"s38\") -- this machine's is [workstation_controller]", w.name()));
    }
    if let Some(w) = c.work_stations.first() {
        return refuse(format!("[work_station.\"{}\"]: a System/38's work station (image = \"s38\") -- this machine's displays are [station.\"P.S\"]", w.name()));
    }
    if let Some(l) = c.communications_lines.first() {
        return refuse(format!("[communications_line.\"{}\"]: a System/38's communications line (image = \"s38\") -- this machine has none", l.name()));
    }
    if c.machine.image_file.is_some() {
        return refuse("[machine] image_file: the System/38 toy's key (image = \"s38-toy\") -- remove it".to_string());
    }
    // the IMPI machine's own log keys do nothing on this one
    if let Some(key) = ["ring", "sp_trace", "twinax_trace"].into_iter().find(|k| c.declared.contains(&format!("log.{k}"))) {
        return refuse(format!("[log] {key}: the IMPI machine's (a CISC image); the PowerPC AS machine has none -- remove it"));
    }
    if c.declared.contains("debug.implicit_svl") {
        return refuse("[debug] implicit_svl: the IMPI processor's (a CISC image); the PowerPC AS machine has none -- remove it".to_string());
    }
    let m = &c.machine;
    topology::check_field("[machine]", "model", &m.model, 4, false)?;
    topology::check_field("[machine]", "feature", &m.feature, 4, false)?;
    if let Some(hardware) = &m.hardware_model {
        topology::check_field("[machine]", "hardware_model", hardware, 4, false)?;
        if m.environment == MachineEnvironment::Simulator {
            return refuse(format!(
                "[machine] hardware_model = {hardware:?}: the hardware environment's key; the simulator environment places the simulator's vector object"
            ));
        }
    }
    if main_store_cards(m.main_store).is_none() {
        return refuse(format!("[machine] main_store = {}", main_store_refusal(m.main_store)));
    }
    if c.iop.ccin.is_empty() {
        return refuse("[iop] type: the IOP's CCIN is required".to_string());
    }
    for (name, p) in [
        ("workstation_controller", &c.workstation_controller),
        ("disk_controller", &c.disk_controller),
        ("optical_controller", &c.optical_controller),
        ("optical", &c.optical),
        ("tape_controller", &c.tape_controller),
    ] {
        if p.as_ref().is_some_and(|p| p.ccin.is_empty()) {
            return refuse(format!("[{name}] type: a CCIN is required (only the tape unit's may be blank)"));
        }
    }
    // the twinax devices
    if let (Some(st), None) = (c.stations.first(), &c.workstation_controller) {
        return refuse(format!(
            "[{}.\"{}\"]: a twinax device is on the workstation controller's cable -- declare [workstation_controller] type",
            if st.printer() { "printer" } else { "station" },
            st.name()
        ));
    }
    c.listen.check().map_err(ConfigError)?;
    twinax::check_stations(&c.stations, c.listen.control_port)?;
    // the disk units
    if c.disk_units.is_empty() {
        return refuse(
            "no [disk_unit.N]: the machine has a load-source disk unit -- declare [disk_unit.1] with type, image and \
             load_source = true"
                .to_string(),
        );
    }
    if c.disk_controller.is_none() {
        return refuse(format!("[disk_unit.{}]: a disk unit is behind the disk controller -- declare [disk_controller] type", c.disk_units[0].number));
    }
    let flagged: Vec<String> = c.disk_units.iter().filter(|u| u.load_source).map(|u| format!("[disk_unit.{}]", u.number)).collect();
    if flagged.len() != 1 {
        let all: Vec<String> = c.disk_units.iter().map(|u| u.number.to_string()).collect();
        return refuse(format!(
            "{}: exactly one disk unit is the load source (load_source = true); the units declared are {}",
            if flagged.is_empty() { "no disk unit says load_source = true".to_string() } else { format!("{} each say load_source = true", flagged.join(" and ")) },
            all.join(", ")
        ));
    }
    for u in &c.disk_units {
        let at = format!("[disk_unit.{}]", u.number);
        if let Err(e) = dasd::unit_geometry(&u.unit()) {
            return refuse(format!("{at} type = {}: {e}", toml_str(&u.unit())));
        }
        if u.image.trim().is_empty() {
            return refuse(format!("{at} image = \"\": the DASD image file the unit is (relative to this file)"));
        }
    }
    let base = c.base(Path::new("/"));
    let mut named: Vec<(PathBuf, u32)> = Vec::new();
    for u in &c.disk_units {
        let path = resolve(&u.image, &base);
        if let Some((_, other)) = named.iter().find(|(p, _)| *p == path) {
            return refuse(format!(
                "[disk_unit.{}] image = {}: [disk_unit.{other}] names that file too, and each disk unit is its own DASD image",
                u.number,
                toml_str(&u.image)
            ));
        }
        named.push((path, u.number));
    }
    for (a, b) in [("optical_controller", "optical"), ("tape_controller", "tape")] {
        let has = |n: &str| match n {
            "optical_controller" => c.optical_controller.is_some(),
            "optical" => c.optical.is_some(),
            "tape_controller" => c.tape_controller.is_some(),
            _ => c.tape.is_some(),
        };
        if has(a) != has(b) {
            let (with, without) = if has(a) { (a, b) } else { (b, a) };
            return refuse(format!("[{with}] without [{without}]: the controller and its unit are declared together, or neither"));
        }
    }
    if c.mfiop.is_some() && CiscModel::of(&c.machine.model) != Some(CiscModel::B10) {
        return refuse(format!("[mfiop]: the 2507 MFIOP that runs its own code is a 9404 B10's card (`--model B10`); this machine is {}", toml_str(&c.machine.model)));
    }
    if let Some(lan) = &c.lan {
        if lan.part.ccin.is_empty() {
            return refuse("[lan] type: a CCIN is required".to_string());
        }
        if let Some(e) = unread.lan_mode {
            return Err(e);
        }
        if lan.lan_iop() == Some(LanCard::C2625) {
            return refuse(format!("[lan] type = {}: the 2625 is OS/400 V2's LAN IOP, a CISC machine's card (a 2617 is the LAN IOP of its own a RISC model takes)", toml_str(&lan.part.type_text())));
        }
        if lan.is_lan_iop() {
            // a 2617 LAN IOP: a card of its own, which the system's slot walk finds only on a
            // bus the service processor carries; its wire the host's, as the adapter's
            if c.machine.environment != MachineEnvironment::Hardware {
                return refuse(format!("[lan] type = {}: a LAN IOP of its own is a card on the bus, which the system finds by its slot walk under the hardware environment ([machine] environment = \"hardware\")", toml_str(&lan.part.type_text())));
            }
        }
        if lan.code == LanCode::Own {
            return refuse("[lan] code = \"own\": the card's own code runs on a CISC model's 2617 LAN IOP; this machine's LAN card has the emulator's port only (code = \"stand-in\")".into());
        }
        if lan.mode == LanMode::Tap {
            ethernet::check_section(&lan.declaration())?;
        } else {
            check_vmnet(lan)?;
        }
    }
    validate_clock(c, unread)?;
    c.topology_declaration().and_then(|t| t.resolved()).map_err(|e| ConfigError(format!("the bus: {e}")))?;
    Ok(())
}

/// The CISC machine's rules (`image = "cisc-v3r2-tape"`): a 9402 [`CiscModel`] -- the A02
/// (the default), the F02, the F04 or the D02: its model and processor feature, the main
/// store it takes, the hardware environment (its service processor is bus unit 0) -- whose MFIOP holds its disk units (one or more of
/// `dasd::CISC_UNITS`, each its own DASD image at its position N, one the load source) and a tape unit; it has no IOP CCIN of its own (its Resource Scan Table entry
/// carries none), no separate controllers, no optical drive; a LAN card is a 2617 LAN IOP
/// (`[lan] type = "2617-001"`); its tape unit is one of [`CISC_TAPE_UNITS`]; its twinax workstation
/// function is declared by the one station it serves, the console `[station."0.0"]`.
fn validate_cisc(c: &ChassisConfig, unread: Unread) -> Result<(), ConfigError> {
    let m = &c.machine;
    let why = "the CISC machines modelled are the 9402 A02, F02, F04 and D02, the B10, the 9404 200, and experimental 9401 P02 and P03 (`solstice init --model A02|F02|F04|D02|B10|200|P02|P03`)";
    let Some(k) = CiscModel::of(&m.model) else {
        return refuse(format!("[machine] model = {}: {why}", toml_str(&m.model)));
    };
    if !k.takes_feature(&m.feature) {
        if k == CiscModel::F04 {
            return refuse(format!("[machine] feature = {}: the F04's processor feature is 2584 or 2534", toml_str(&m.feature)));
        }
        return refuse(format!("[machine] feature = {}: the {}'s processor feature is {}", toml_str(&m.feature), k.name(), k.feature()));
    }
    if c.mfiop.is_some() && k != CiscModel::B10 {
        return refuse(format!("[mfiop]: the 2507 MFIOP that runs its own code is a 9404 B10's card (`--model B10`); this machine is the {}", k.name()));
    }
    if let Some(why) = k.main_store_refusal(m.main_store) {
        return refuse(format!("[machine] main_store = {why}"));
    }
    if m.environment != MachineEnvironment::Hardware {
        return refuse("[machine] environment = \"simulator\": the CISC machine's service processor is bus unit 0 -- environment = \"hardware\"".to_string());
    }
    if !c.iop.ccin.is_empty() || !c.iop.model.is_empty() {
        return refuse(format!("[iop] type = {}: the {}'s MFIOP reports no type of its own (its Resource Scan Table entry, key FFFFFFFF, carries none) -- type = \"\"", toml_str(&c.iop.type_text()), k.machine_type()));
    }
    for (name, there) in [
        ("workstation_controller", c.workstation_controller.is_some()),
        ("disk_controller", c.disk_controller.is_some()),
        ("optical_controller", c.optical_controller.is_some()),
        ("optical", c.optical.is_some()),
        ("tape_controller", c.tape_controller.is_some()),
    ] {
        if there {
            return refuse(format!("[{name}]: {why}, whose MFIOP holds its disk and tape itself and which has no {name} -- remove it"));
        }
    }
    // The console: `[station."0.0"]` declares the MFIOP's twinax workstation function with the
    // primary console on port 0 address 0; without it the MFIOP has no workstation function and
    // no console.  One display, at 0.0; printers beside it at any other
    // address (`[printer."P.S"]`), each a station of the same function.
    let console = c.stations.iter().any(|st| st.console() && !st.printer());
    for st in &c.stations {
        if st.printer() && console && !st.console() {
            continue;
        }
        if st.printer() || !st.console() {
            return refuse(format!(
                "[{}.\"{}\"]: the {}'s twinax port is the MFIOP's workstation function: its primary console at [station.\"0.0\"] and printers beside it ([printer.\"P.S\"], not 0.0)",
                if st.printer() { "printer" } else { "station" },
                st.name(),
                k.machine_type()
            ));
        }
    }
    if let Some(l) = &c.lan {
        // a 2617 LAN IOP, a card of its own on the bus; its wire the host's, declared as the
        // RISC port's is: a TAP interface, or a vmnet mode
        if l.lan_iop().is_none() {
            return refuse(format!(
                "[lan] type = {}: the {}'s LAN card is a {}-{} (a 2617 LAN IOP) or, for OS/400 V2, a {}-{} (a 2625)",
                toml_str(&format!("{}-{}", l.part.ccin, l.part.model)),
                k.name(),
                CISC_LAN.0,
                CISC_LAN.1,
                LanCard::C2625.part().0,
                LanCard::C2625.part().1
            ));
        }
        // the own code is the 2617's ROM: a 2625 has the emulator's port only
        if l.code == LanCode::Own && l.lan_iop() == Some(LanCard::C2625) {
            return refuse(format!(
                "[lan] code = \"own\": the card's own code is the 2617's ROM, and this card is a 2625 ({}); a 2625 has the emulator's port only (code = \"stand-in\")",
                toml_str(&l.part.type_text())
            ));
        }
        if let Some(e) = unread.lan_mode.clone() {
            return Err(e);
        }
        if l.mode == LanMode::Tap {
            ethernet::check_section(&l.declaration())?;
        } else {
            check_vmnet(l)?;
        }
    }
    c.listen.check().map_err(ConfigError)?;
    twinax::check_stations(&c.stations, c.listen.control_port)?;
    // the disk units: one or more on the MFIOP (a D02 has two), each a CISC unit type over its
    // own image at its number (its position, key NN000000, NN 01 to 7E), one of them the load source
    let units = || dasd::CISC_UNITS.map(|(u, _)| u).join(", ");
    if c.disk_units.is_empty() {
        return refuse(format!(
            "no [disk_unit.N]: the {}'s MFIOP holds its load-source disk unit -- declare [disk_unit.1] type = \"{}-{}\" (or one of {}), its image, load_source = true",
            k.name(),
            k.disk().0,
            k.disk().1,
            units()
        ));
    }
    let flagged: Vec<String> = c.disk_units.iter().filter(|u| u.load_source).map(|u| format!("[disk_unit.{}]", u.number)).collect();
    if flagged.len() != 1 {
        return refuse(format!(
            "{}: the {}'s MFIOP holds one load-source disk unit among its disk units (load_source = true on exactly one)",
            if flagged.is_empty() { "no disk unit says load_source = true".to_string() } else { format!("{} each say load_source = true", flagged.join(" and ")) },
            k.name()
        ));
    }
    let tape_position = k.tape_position();
    let base = c.base(Path::new("/"));
    let mut named: Vec<(PathBuf, u32)> = Vec::new();
    for u in &c.disk_units {
        let at = format!("[disk_unit.{}]", u.number);
        if !(1..=0x7E).contains(&u.number) {
            return refuse(format!("{at}: the unit's number is its position on the {}'s MFIOP, 1..126 (its key NN000000, NN 01 to 7E)", k.name()));
        }
        if u.number == u32::from(tape_position) {
            return refuse(format!(
                "{at}: position {tape_position:02X} on the {}'s MFIOP is the tape unit's (key {tape_position:02X}000000)",
                k.name()
            ));
        }
        if dasd::cisc_geometry(&u.unit()).is_err() {
            return refuse(format!("{at} type = {}: the {}'s MFIOP holds disk units of type \"{}-{}\" (or one of {})", toml_str(&u.unit()), k.name(), k.disk().0, k.disk().1, units()));
        }
        if u.image.trim().is_empty() {
            return refuse(format!("{at} image = \"\": the DASD image file the unit is (relative to this file)"));
        }
        let path = resolve(&u.image, &base);
        if let Some((_, other)) = named.iter().find(|(p, _)| *p == path) {
            return refuse(format!("{at} image = {}: [disk_unit.{other}] names that file too, and each disk unit is its own DASD image", toml_str(&u.image)));
        }
        named.push((path, u.number));
    }
    let tape = c.tape.as_ref().map(|t| (t.ccin.to_string(), t.model.clone()));
    if !CISC_TAPE_UNITS.iter().any(|(u, m)| tape.as_ref() == Some(&(u.to_string(), m.to_string()))) {
        return refuse(format!(
            "[tape] type: the {}'s MFIOP holds one tape unit, type = \"{}-{}\" (or one of {})",
            k.name(),
            k.tape().0,
            k.tape().1,
            CISC_TAPE_UNITS.map(|(u, m)| format!("{u}-{m}")).join(", ")
        ));
    }
    validate_clock(c, unread)
}

/// The `[clock]` rules, the same for every machine but the rate's: the IMPI processor's
/// instruction clock carries the remainder of TOD units an instruction (any rate above 0 is
/// exact), where the PowerPC time base ticks whole units.
fn validate_clock(c: &ChassisConfig, unread: Unread) -> Result<(), ConfigError> {
    let k = &c.clock;
    if c.machine.image.is_impi() {
        if k.rate <= 0 {
            return refuse(format!("[clock] rate = {}: instructions per guest second, above 0", k.rate));
        }
    } else if k.rate <= 0 || TOD_HZ % k.rate != 0 {
        return refuse(format!(
            "[clock] rate = {}: must divide {TOD_HZ}, the time-of-day clock's rate, so each tick is a whole number of TOD units \
             (e.g. 51200000, 16000000, 32000000, 64000000, 128000000)",
            k.rate
        ));
    }
    if let Some(e) = unread.tod_start {
        return Err(e);
    }
    if let Some(v) = k.idle_jump_max.filter(|v| v.partial_cmp(&0.0) != Some(std::cmp::Ordering::Greater)) {
        return refuse(format!("[clock] idle_jump_max = {}: a bound in guest seconds, above 0 (leave it out for the default)", json::float_repr(v)));
    }
    if k.idle_wait_max.partial_cmp(&0.0) != Some(std::cmp::Ordering::Greater) {
        return refuse(format!("[clock] idle_wait_max = {}: a sleep bound in seconds, above 0", json::float_repr(k.idle_wait_max)));
    }
    if c.declared.contains("clock.idle_wait_max") && k.source != ClockSource::Host {
        return refuse(format!(
            "[clock] idle_wait_max: only a clock that follows the host sleeps it; with source = {} an idle request never sleeps \
             -- remove it",
            toml_str(k.source.name())
        ));
    }
    crate::debug::options::check(&c.debug).map_err(ConfigError)?;
    Ok(())
}

/// `~` and `~/...` as the home directory; any other path as it is.
fn expanduser(p: &str) -> String {
    solstice_host::user::expand_home(p)
}

/// `p` made absolute against `base` (an absolute path as it is, a relative one joined and
/// normalised).
pub fn resolve(p: &str, base: &Path) -> PathBuf {
    let p = expanduser(p);
    if Path::new(&p).is_absolute() {
        absolute(&p)
    } else {
        absolute(&base.join(p).to_string_lossy())
    }
}

// ---- emit ---------------------------------------------------------------------------------------

fn toml_str(s: &str) -> String {
    json::quoted(s)
}

/// A value as the chassis file spells it.
pub fn toml_value(v: &Value) -> String {
    match v {
        Value::Boolean(b) => if *b { "true" } else { "false" }.to_string(),
        Value::Integer(n) => n.to_string(),
        Value::Float(f) => json::float_repr(*f),
        Value::String(s) => toml_str(s),
        Value::Datetime(d) => d.clone(),
        Value::Array(a) => format!("[{}]", a.iter().map(toml_value).collect::<Vec<_>>().join(", ")),
        Value::Table(t) => format!("{{ {} }}", t.iter().map(|(k, v)| format!("{k} = {}", toml_value(v))).collect::<Vec<_>>().join(", ")),
    }
}

/// One key of a declaration as the file writes it: its table's header, the key, its value,
/// its default (`None`: required, always written) and the comments.
#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub table: String,
    pub table_comment: Option<String>,
    pub key: &'static str,
    pub value: Value,
    pub default: Option<Value>,
    pub comment: Option<&'static str>,
}

impl Entry {
    /// The dotted name the banner and the notes use: `disk_unit.1.image`.
    pub fn dotted(&self) -> String {
        format!("{}.{}", self.table, self.key)
    }

    /// Written to the file: required, or not its default.
    pub fn written(&self) -> bool {
        self.default.as_ref().map_or(true, |d| *d != self.value)
    }
}

/// The comment a clock or log key carries when it is written.
const BRIEF: [(&str, &str); 10] = [
    ("source", "host (wall clock) or instructions"),
    ("rate", "time-base ticks per second"),
    ("tod_start", "host, an ISO date and time, or 0x units"),
    ("decrementer", "counts time-base ticks or instructions"),
    ("fast_forward", "the system's timer fast-forward: refused or allowed"),
    ("idle_advance", "an idle request advances the time base to its deadline"),
    ("idle_wait_max", "the longest one sleep, in seconds"),
    ("service_processor_ticks", "the service processor's clock advances"),
    ("level", "quiet or verbose"),
    ("wall_clock", "operator log lines begin with the local date and time"),
];

fn brief(key: &str) -> Option<&'static str> {
    BRIEF.iter().find(|(k, _)| *k == key).map(|(_, b)| *b)
}

impl ChassisConfig {
    /// Every key of the declaration, in file order, with its value and default.
    pub fn entries(&self) -> Vec<Entry> {
        let s = |v: &str| Value::String(v.to_string());
        let i = |v: i64| Value::Integer(v as i128);
        let b = Value::Boolean;
        let mut out = Vec::new();
        let mut put = |table: &str, table_comment: Option<String>, key: &'static str, value: Value, default: Option<Value>, comment: Option<&'static str>| {
            out.push(Entry { table: table.to_string(), table_comment, key, value, default, comment });
        };
        let m = &self.machine;
        put("machine", None, "model", s(&m.model), None, Some("the system unit's model (\"\" = not written)"));
        put("machine", None, "feature", s(&m.feature), None, Some("the processor feature (\"\" = not written)"));
        put("machine", None, "main_store", i(m.main_store), None, Some("MB"));
        put("machine", None, "panel_services", b(m.panel_services), Some(b(false)), Some("experimental physical panel services"));
        put("machine", None, "environment", s(m.environment.name()), Some(s(MachineEnvironment::default().name())), Some("the firmware environment: simulator or hardware"));
        put("machine", None, "hardware_model", s(m.hardware_model.as_deref().unwrap_or("")), Some(s("")), Some("the system unit presented, when not model's own (\"\" = model's)"));
        // the image kind is said only of a machine that is not RISC, in the file and in the
        // banner alike, so a RISC machine's declaration reads as it always did
        if m.image != ImageKind::default() {
            put("machine", None, "image", s(m.image.name()), Some(s(ImageKind::default().name())), Some("the image: cisc-v3r2-tape = V3R2's IML hand-over from its install tape, on the IMPI processor; s38 = a System/38 that IMPLs from its media; s38-toy = a System/38 image file"));
        }
        if let Some(f) = &m.image_file {
            put("machine", None, "image_file", s(f), Some(s("")), Some("the System/38 toy's flat image, relative to this file"));
        }
        type Put<'a> = dyn FnMut(&str, Option<String>, &'static str, Value, Option<Value>, Option<&'static str>) + 'a;
        let part = |put: &mut Put<'_>, table: &str, p: &Part, serial: &str| {
            put(table, None, "type", s(&p.type_text()), None, None);
            put(table, None, "serial", s(&p.serial), Some(s(serial)), None);
        };
        part(&mut put, "iop", &self.iop, "");
        if let Some(w) = &self.workstation_controller {
            part(&mut put, "workstation_controller", w, "");
        }
        let stations = self.sorted_stations();
        for (n, st) in stations.iter().filter(|s| !s.printer()).enumerate() {
            let table = format!("station.\"{}\"", st.name());
            let console = st.console().then(|| "the system console".to_string());
            put(&table, console.clone(), "device", s(&st.device()), None, None);
            put(&table, console.clone(), "port", i(i64::from(st.listen_port.unwrap_or(0))), None, (n == 0).then_some("its TN5250 listener"));
            put(&table, console, "text_assist", Value::Boolean(st.text_assist), Some(Value::Boolean(false)), Some("its client does Text Assist (OfficeVision/400's editor)"));
        }
        for (n, st) in stations.iter().filter(|s| s.printer()).enumerate() {
            let table = format!("printer.\"{}\"", st.name());
            put(&table, None, "device", s(&st.device()), None, None);
            put(&table, None, "output", s(st.output.as_deref().unwrap_or("")), None, (n == 0).then_some("one file per job, relative to this file"));
        }
        for (n, w) in self.work_station_controllers.iter().enumerate() {
            let table = format!("work_station_controller.\"{}\"", w.name());
            put(&table, (n == 0).then(|| "transmit OU (hex)".to_string()), "type", s(w.kind.name()), None, (n == 0).then_some("WSCE: 32 stations; WSC: 20"));
        }
        for (n, w) in self.work_stations.iter().enumerate() {
            let table = format!("work_station.\"{}\"", w.name());
            let tc = (n == 0).then(|| "controller OU (hex) - unit address (decimal)".to_string());
            put(&table, tc.clone(), "device", s(&w.device()), None, None);
            match &w.output {
                // a printer: its jobs' folder, and no listener
                Some(o) => put(&table, tc, "output", s(o), None, Some("a printer: one file per job, relative to this file")),
                None => put(&table, tc, "port", i(i64::from(w.port)), None, (n == 0).then_some("its TN5250 listener")),
            }
        }
        for (n, l) in self.communications_lines.iter().enumerate() {
            let table = format!("communications_line.\"{}\"", l.name());
            put(&table, (n == 0).then(|| "transmit OU (hex): CPF's CRTLIND LINNBR".to_string()), "protocol", s(crate::communications_line::SDLC), None, None);
            match l.far {
                None => put(&table, None, "line", s(""), None, (n == 0).then_some("nothing at the far end: every poll goes unanswered")),
                Some(far) => put(&table, None, "line", s(&far.spelled()), None, (n == 0).then_some("the line's far end: the serial pseudowire, or Meridian in this run")),
            }
        }
        for (n, t) in self.twinax_controllers.iter().enumerate() {
            let table = format!("twinax_controller.\"{}\"", t.name());
            let card = CiscModel::of(&self.machine.model).and_then(CiscModel::twinax_card).map_or("2661", |k| k.name());
            let tc = (n == 0).then(|| format!("a {card} that runs its own code, in this card position"));
            put(&table, tc, "keymap", s(t.keymap.name()), None, (n == 0).then_some("its terminals' keys: mac, pc, or a file"));
        }
        for (n, st) in self.twinax_stations.iter().enumerate() {
            let table = format!("twinax_station.\"{}\"", st.name());
            let tc = (n == 0).then(|| "controller card position . cable port . address".to_string()).or_else(|| st.console().then(|| "the system console".to_string()));
            put(&table, tc.clone(), "device", s(&st.device()), None, st.printer().map(|_| "a printer: its jobs go to the folder printers/<this table's C.P.A> in this directory"));
            if st.printer().is_none() {
                put(&table, tc, "port", i(i64::from(st.listen_port)), None, (n == 0).then_some("its terminal listener: telnet, not TN5250"));
            }
        }
        let addresses = |l: &Listen| Value::Array(l.addresses.iter().map(|a| s(&a.to_string())).collect());
        put("listen", None, "addresses", addresses(&self.listen), Some(addresses(&Listen::default())), Some("every socket: 127.0.0.1 = this host only"));
        put("listen", None, "control_port", i(i64::from(self.listen.control_port)), Some(i(0)), Some("the control socket: 0 = any free port"));
        if let Some(d) = &self.disk_controller {
            part(&mut put, "disk_controller", d, serial_default("disk_controller"));
        }
        for (n, u) in self.disk_units.iter().enumerate() {
            let table = format!("disk_unit.{}", u.number);
            let tc = (n == 0).then(|| format!("unit {} on the disk controller", u.number));
            put(&table, tc.clone(), "type", s(&u.unit()), None, None);
            put(&table, tc.clone(), "image", s(&u.image), None, (n == 0).then_some("relative to this file"));
            put(&table, tc.clone(), "load_source", b(u.load_source), Some(b(false)), Some("the load-source disk unit"));
            put(&table, tc, "serial", s(&u.part.serial), Some(s(&disk_unit_serial(u.number))), None);
        }
        for (table, p) in [
            ("optical_controller", &self.optical_controller),
            ("optical", &self.optical),
            ("tape_controller", &self.tape_controller),
            ("tape", &self.tape),
        ] {
            if let Some(p) = p {
                part(&mut put, table, p, serial_default(table));
            }
        }
        if let Some(lan) = &self.lan {
            let tc = Some("the adapter and its port: one card".to_string());
            put("lan", tc.clone(), "type", s(&lan.part.type_text()), None, None);
            let spelled = |v: &Option<ethernet::LanAddress>| s(ethernet::spelled(v));
            put("lan", tc.clone(), "tap", s(lan.tap.as_deref().unwrap_or("")), if lan.mode == LanMode::Tap { None } else { Some(s("")) }, Some("the host TAP interface its frames go to"));
            put("lan", tc.clone(), "create", b(lan.create), Some(b(false)), Some("made at power-on, removed at the stop"));
            put("lan", tc.clone(), "mode", s(lan.mode.name()), Some(s("")), Some("macOS vmnet: shared, host-only, bridged or none"));
            put("lan", tc.clone(), "interface", s(lan.interface.as_deref().unwrap_or("")), Some(s("")), Some("physical interface to bridge"));
            put("lan", tc.clone(), "network_id", s(lan.network_id.as_deref().unwrap_or("")), Some(s("")), Some("host-only network UUID"));
            put("lan", tc.clone(), "guest_address", spelled(&lan.guest_address), Some(s("")), Some("suggested static IP: set it in OS/400, or change both places"));
            put("lan", tc.clone(), "dhcp_end", spelled(&lan.dhcp_end), Some(s("")), Some("end of shared mode's DHCP pool"));
            put("lan", tc.clone(), "gateway", spelled(&lan.gateway), Some(s("")), Some("bridged network gateway"));
            put("lan", tc.clone(), "dns", spelled(&lan.dns), Some(s("")), Some("DNS server for OS/400"));
            put("lan", tc.clone(), "host_address", spelled(&lan.host_address), Some(s("")), Some(if lan.mode == LanMode::Tap { "the host side's address, with create" } else { "vmnet host/gateway address and prefix" }));
            put("lan", tc.clone(), "mac", s(ethernet::spelled(&lan.mac)), Some(s("")), Some("the adapter's address; \"\" = from the system unique ID"));
            put("lan", tc.clone(), "code", s(lan.code.name()), Some(s(LanCode::StandIn.name())), Some("a 2617 LAN IOP: stand-in, or own (the card's own code, its ROM from the install tape)"));
            put("lan", tc, "serial", s(&lan.part.serial), Some(s("")), None);
        }
        if let Some(mf) = &self.mfiop {
            put("mfiop", Some("the B10's 2507 MFIOP".to_string()), "code", s(mf.code.name()), None, Some("stand-in, or own (the card's own program from the machine's media)"));
            put("mfiop", None, "panel", s(mf.panel.name()), Some(s(MfiopPanel::StandIn.name())), Some("the card's control panel on its own code: the emulator's stand-in, or image (the user's firmware image)"));
            put("mfiop", None, "rom", s(mf.rom.name()), Some(s(MfiopRom::StandIn.name())), Some("the card's ROM on its own code: the emulator's stand-in, or image (the user's ROM image)"));
            put("mfiop", None, "rate", i(i64::from(mf.rate)), Some(i(i64::from(MFIOP_RATE))), Some("the card's seconds per second of the machine's, 1 to 16"));
            put("mfiop", None, "line_speed", i(i64::from(mf.line_speed)), Some(i(i64::from(MFIOP_LINE_SPEED))), Some("the 6152 line's bits a second on the card's own code, 600 to 19200"));
            put("mfiop", None, "line", s(&mf.line.map(LineEnd::spelled).unwrap_or_default()), Some(s("")), Some("the 6152 line's far end: \"\", \"udp ADDRESS:PORT [PEER:PORT]\" or \"meridian\""));
        }
        let (k, d) = (&self.clock, ClockSection::default());
        put("clock", None, "source", s(k.source.name()), Some(s(d.source.name())), brief("source"));
        put("clock", None, "rate", i(k.rate), Some(i(d.rate)), brief("rate"));
        put("clock", None, "tod_start", s(k.tod_start.text()), Some(s(d.tod_start.text())), brief("tod_start"));
        put("clock", None, "decrementer", s(k.decrementer.name()), Some(s(d.decrementer.name())), brief("decrementer"));
        put("clock", None, "fast_forward", s(k.fast_forward.name()), Some(s(d.fast_forward.name())), brief("fast_forward"));
        put("clock", None, "idle_advance", b(k.idle_advance), Some(b(d.idle_advance)), brief("idle_advance"));
        put("clock", None, "idle_wait_max", Value::Float(k.idle_wait_max), Some(Value::Float(d.idle_wait_max)), brief("idle_wait_max"));
        put("clock", None, "service_processor_ticks", b(k.service_processor_ticks), Some(b(d.service_processor_ticks)), brief("service_processor_ticks"));
        let (l, d) = (&self.log, LogSection::default());
        put("log", None, "trace", b(l.trace), Some(b(d.trace)), Some("false = nothing in trace.log until the run stops"));
        put("log", None, "level", s(l.level.name()), Some(s(d.level.name())), brief("level"));
        put("log", None, "wall_clock", b(l.wall_clock), Some(b(d.wall_clock)), brief("wall_clock"));
        put("log", None, "bus_trace", b(l.bus_trace), Some(b(d.bus_trace)), Some("a line per I/O command the bus answers"));
        put("log", None, "sp_trace", b(l.sp_trace), Some(b(d.sp_trace)), Some("IMPI: every service-processor message and storage transfer"));
        put("log", None, "lan_trace", s(l.lan_trace.name()), Some(s(d.lan_trace.name())), Some("the LAN port's per-frame lines: silent, quiet or verbose"));
        put("log", None, "twinax_trace", s(l.twinax_trace.name()), Some(s(d.twinax_trace.name())), Some("IMPI: the twinax line's per-poll lines: silent, quiet or verbose"));
        put("log", None, "show_hidden_input", b(l.show_hidden_input), Some(b(d.show_hidden_input)), Some("the operator log shows what is typed into a nondisplay field"));
        put("log", None, "keep_state_at_stop", b(l.keep_state_at_stop), Some(b(d.keep_state_at_stop)), Some("every stop but the cap writes stop.state"));
        put("log", None, "ring", i(l.ring as i64), Some(i(d.ring as i64)), Some("IMPI: the last instructions the stop dump lists"));
        put("snapshots", None, "keep", i(self.snapshots.keep as i64), Some(i(0)), Some("snapshot packages kept; 0 = every one"));
        let (g, d) = (&self.debug, DebugSection::default());
        put("debug", None, "gdb_listen", s(&g.gdb_listen), Some(s(&d.gdb_listen)), Some("the GDB endpoint: \"\" = none"));
        put("debug", None, "api_listen", s(&g.api_listen), Some(s(&d.api_listen)), Some("the native endpoint: \"\" = none"));
        put("debug", None, "access", s(g.access.name()), Some(s(d.access.name())), Some("read, checkpoint or write"));
        put("debug", None, "allow_remote", b(g.allow_remote), Some(b(d.allow_remote)), Some("an endpoint beyond the loopback address"));
        put("debug", None, "checkpoints", s(&g.checkpoints), Some(s(&d.checkpoints)), Some("the checkpoints' directory"));
        put("debug", None, "token_file", s(&g.token_file), Some(s(&d.token_file)), Some("the native endpoint's token, mode 0600"));
        put("debug", None, "disk_writes", s(&g.disk_writes), Some(s(&d.disk_writes)), Some("discard, keep or new"));
        put("debug", None, "disk_writes_to", s(&g.disk_writes_to), Some(s(&d.disk_writes_to)), Some("the new machine directory disk_writes = \"new\" writes"));
        put("debug", None, "console_listen", s(&g.console_listen), Some(s(&d.console_listen)), Some("a CISC machine's debugger: \"\" = none"));
        let commands = |c: &[String]| Value::Array(c.iter().map(|x| s(x)).collect());
        put("debug", None, "console_commands", commands(&g.console_commands), Some(commands(&d.console_commands)), Some("its first commands"));
        let forms = |f: &[solstice_cpu_impi::system::Delegated]| Value::Array(f.iter().map(|x| s(x.name())).collect());
        put("debug", None, "implicit_svl", forms(&g.implicit_svl), Some(forms(&d.implicit_svl)), Some("forms taking their implicit SVL"));
        put("debug", None, "on_fatal", s(&g.on_fatal), Some(s(&d.on_fatal)), Some("stop, or debugger: a postmortem at a fatal stop"));
        out
    }
}

/// The header `init` writes at the top of a machine's chassis.toml.
pub const MACHINE_HEADER: &str = "The machine's declaration, written by `solstice init`.  Every boot of this directory reads it\n\
and never rewrites it; a boot names the IPL type, the keylock and the media on its command line.";

/// The TOML text of a ChassisConfig: every required key, and every optional key that differs from its
/// default, each table once, in file order.  `load(emit(c))` declares the same machine.
/// The keys `emit` writes even at their default, each followed by commented alternatives that show
/// how to change it.  This is the one deliberate exception to "an optional key is written only when
/// it differs from its default": where the machine's sockets bind decides who can reach the
/// system, so every file says it, and how to open it to other hosts, where the operator will look.
pub const ALWAYS_WRITTEN: [(&str, &[(&str, &str)]); 1] = [(
    "listen.addresses",
    &[
        ("# addresses = [\"0.0.0.0\"]", "every interface: other hosts reach the stations and the control socket"),
        ("# addresses = [\"127.0.0.1\", \"192.168.1.20\"]", "this host, and one interface by its own address"),
    ],
)];

fn always_written(e: &Entry) -> Option<&'static [(&'static str, &'static str)]> {
    let dotted = e.dotted();
    ALWAYS_WRITTEN.iter().find(|(k, _)| *k == dotted).map(|(_, samples)| *samples)
}

pub fn emit(c: &ChassisConfig, header: Option<&str>) -> String {
    let mut out: Vec<String> = Vec::new();
    if let Some(header) = header {
        out.extend(header.lines().map(|h| if h.is_empty() { "#".to_string() } else { format!("# {h}") }));
        out.push(String::new());
    }
    out.push(format!("# {FORMAT_COMMENT}"));
    out.push(format!("{FORMAT_KEY} = {MACHINE_FORMAT}"));
    let entries = c.entries();
    let mut i = 0;
    while i < entries.len() {
        let table = &entries[i].table;
        let group: Vec<&Entry> = entries[i..].iter().take_while(|e| &e.table == table).collect();
        i += group.len();
        let written: Vec<&&Entry> = group.iter().filter(|e| e.written() || always_written(e).is_some()).collect();
        if written.is_empty() {
            continue;
        }
        if !out.is_empty() {
            out.push(String::new());
        }
        let head = format!("[{table}]");
        out.push(match &group[0].table_comment {
            Some(comment) => format!("{head:<30} # {comment}"),
            None => head,
        });
        for e in written {
            let line = format!("{} = {}", e.key, toml_value(&e.value));
            out.push(match e.comment {
                Some(comment) => format!("{line:<30} # {comment}"),
                None => line,
            });
            for (sample, comment) in always_written(e).unwrap_or(&[]) {
                out.push(format!("{sample:<30} # {comment}"));
            }
        }
    }
    if let Some(m) = &c.meridian {
        emit_meridian(&mut out, &m.table);
    }
    out.push(String::new());
    out.join("\n")
}

/// `[meridian]` as the file wrote it: its keys, its tables (`[meridian.dlsw]`) and its arrays of
/// tables (`[[meridian.line]]`).
fn emit_meridian(out: &mut Vec<String>, m: &Table) {
    let is_tables = |v: &Value| matches!(v, Value::Array(a) if !a.is_empty() && a.iter().all(|x| matches!(x, Value::Table(_))));
    let plain: Vec<_> = m.iter().filter(|(_, v)| !matches!(v, Value::Table(_)) && !is_tables(v)).collect();
    let keys = |out: &mut Vec<String>, t: &Table| out.extend(t.iter().map(|(k, v)| format!("{k} = {}", toml_value(v))));
    if !plain.is_empty() {
        out.push(String::new());
        out.push("[meridian]".to_string());
        out.extend(plain.iter().map(|(k, v)| format!("{k} = {}", toml_value(v))));
    }
    for (k, v) in m.iter() {
        match v {
            Value::Table(t) => {
                out.push(String::new());
                out.push(format!("[meridian.{k}]"));
                keys(out, t);
            }
            Value::Array(a) if is_tables(v) => {
                for x in a {
                    if let Value::Table(t) = x {
                        out.push(String::new());
                        out.push(format!("[[meridian.{k}]]"));
                        keys(out, t);
                    }
                }
            }
            _ => {}
        }
    }
}

// ---- the boot's choices -------------------------------------------------------------------------

/// What an IPL takes from the control panel: the IPL type and the keylock, each noted with how it
/// got its value -- and how the media in the drives got there.  The media are the drives'
/// ([`crate::media::Media`]).  None of it is the machine's declaration.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct IplSelection {
    pub ipl_type: IplType,
    pub keylock: Keylock,
    /// A System/38's rotary switches (an `s38` machine's `--ipl`); `None` on every other machine.
    pub rotary: Option<RotarySwitches>,
    /// The machine directory, where every log of the run goes.
    pub machine: PathBuf,
    /// Name -> how it got its value (the flag, or why it follows one).
    pub notes: BTreeMap<String, String>,
}

/// The media a boot names for the drives at power-on, as its command line or its snapshot named
/// them: a file made absolute, or a URL.  `None` where a drive starts empty.  The boot resolves
/// them into what the drives hold ([`crate::media::Media`]).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NamedMedia {
    pub cdrom: Option<solstice_media::medium::Named>,
    pub tape: Option<solstice_media::medium::Named>,
}

impl IplSelection {
    /// The IPL's choices as the configuration banner prints them: the panel's, the unit the IPL
    /// reads, `load_source`, and what the operator named for the media in the drives, `media`.
    pub fn banner_lines(&self, media: &crate::media::Media, load_source: UnitKind, prefix: &str) -> Vec<String> {
        let shown = |named: Option<&solstice_media::medium::Named>| named.map_or("\"\" (empty)".to_string(), |n| toml_str(&n.to_string()));
        let note = |k: &str| self.notes.get(k).map_or(String::new(), |n| format!("  ({n})"));
        vec![
            format!("{prefix}ipl_type = {}{}", toml_str(self.ipl_type.letter()), note("ipl_type")),
            format!("{prefix}keylock = {}{}", toml_str(self.keylock.name()), note("keylock")),
            format!("{prefix}ipl_from = {}{}", toml_str(topology::unit_role(load_source).as_str()), note("ipl_from")),
            format!("{prefix}cdrom = {}{}", shown(media.disc.as_ref().map(|d| &d.named)), note("cdrom")),
            format!("{prefix}tape = {}{}", shown(media.cartridge.as_ref().map(|c| &c.named)), note("tape")),
            format!("{prefix}machine = {}", toml_str(&self.machine.display().to_string())),
        ]
    }
}

// ---- the banner ----------------------------------------------------------------------------------

/// How a key got its value, as the banner marks it.
pub const DECLARED: &str = "declared";
pub const DEFAULT: &str = "default";

/// The declaration as the run's configuration banner prints it: the file, then every key with
/// its value and how it got it -- declared by the file, its default, or the note a boot flag
/// left (a `[log]` key the boot's command line set for that boot).
pub fn banner_lines(c: &ChassisConfig, prefix: &str) -> Vec<String> {
    let mut out = vec![format!(
        "{prefix}{}",
        match (&c.path, &c.origin) {
            (Some(path), _) => format!("file {path}  sha256 {}", c.sha256.as_deref().unwrap_or("?")),
            (None, Some(origin)) => format!("{origin} (no chassis file)"),
            (None, None) => "file none".to_string(),
        }
    )];
    for e in c.entries() {
        let dotted = e.dotted();
        let how = match c.notes.get(&dotted) {
            Some(note) => note.clone(),
            None if e.default.is_none() || c.declared.contains(&dotted) => DECLARED.to_string(),
            None => DEFAULT.to_string(),
        };
        out.push(format!("{prefix}[{}] {:<30} ({how})", e.table, format!("{} = {}", e.key, toml_value(&e.value))));
    }
    out
}

// ---- the schema, as text ---------------------------------------------------------------------

/// Every table and key of the schema with its default and meaning -- `solstice config`.
pub fn schema_text(md: bool) -> String {
    let mut rows: Vec<String> = Vec::new();
    if md {
        rows.extend(["| table | key | default | meaning |", "|---|---|---|---|"].map(str::to_string));
    }
    let mut last = "";
    for f in fields() {
        let mut doc = f.doc.to_string();
        if !f.choices.is_empty() {
            doc = format!("{doc} ({})", f.choices.join(" | "));
        }
        if md {
            let table = if f.table.is_empty() { "(the top)".to_string() } else { format!("`[{}]`", f.table) };
            rows.push(format!("| {table} | `{}` | {} | {doc} |", f.name, if f.default == REQUIRED { REQUIRED.to_string() } else { format!("`{}`", f.default) }));
        } else if f.table.is_empty() {
            rows.push(format!("{:<26} {:<14} {doc}", f.name, f.default));
        } else {
            if f.table != last {
                rows.push(String::new());
                rows.push(format!("[{}]", f.table));
                last = f.table;
            }
            rows.push(format!("  {:<24} {:<14} {doc}", f.name, f.default));
        }
    }
    rows.join("\n").trim_start_matches('\n').to_string()
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn parse(text: &str) -> Result<ChassisConfig, ConfigError> {
        from_table(&toml::parse(text).unwrap(), None, None)
    }

    /// `--ipl 52` (IMPL, AIPL) reads back as the positions, left then right: the second byte
    /// is 2, the value the VMC's IPL takes the AIPL path on.
    #[test]
    fn the_rotary_switches_read_back_as_their_positions() {
        let r: RotarySwitches = "52".parse().unwrap();
        assert_eq!((r.reply(), r.digits()), ([0x05, 0x02], "52".to_string()));
        assert_eq!("50".parse::<RotarySwitches>().unwrap().reply(), [0x05, 0x00]);
        // the maintenance mode switch: bit X'04' of the first byte
        let m: RotarySwitches = "20M".parse().unwrap();
        assert_eq!((m.left, m.right, m.maintenance, m.reply(), m.digits()), (2, 0, true, [0x06, 0x00], "20M".to_string()));
        assert_eq!("20m".parse::<RotarySwitches>(), Ok(m));
        for bad in ["20X", "20MM", "2", "205", "M", "", "2G"] {
            assert!(bad.parse::<RotarySwitches>().is_err(), "{bad:?}");
        }
    }

    /// An s38 machine's work stations are read and written back; each listens on a port of its
    /// own; a toy and an AS/400 refuse them.
    #[test]
    fn an_s38_machines_work_stations_are_its_own_and_listen_apart() {
        let s38 = "format = 2\n[machine]\nmodel = \"S38\"\nfeature = \"\"\nmain_store = 8\nenvironment = \"hardware\"\nimage = \"s38\"\n[iop]\ntype = \"\"\n[station.\"0.0\"]\ndevice = \"3179-2\"\nport = 2399\n";
        let ws = "[work_station_controller.\"32\"]\n[work_station_controller.\"30\"]\ntype = \"WSC\"\n[work_station.\"30-05\"]\nport = 2401\n[work_station.\"32-00\"]\ndevice = \"5291-1\"\nport = 2402\n";
        let c = parse(&format!("{s38}{ws}")).unwrap();
        assert_eq!(c.work_station_controllers.iter().map(|w| (w.name(), w.kind.name())).collect::<Vec<_>>(), [("30".to_string(), "WSC"), ("32".to_string(), "WSCE")], "in OU order");
        assert_eq!(c.work_stations.iter().map(|w| (w.name(), w.device(), w.port)).collect::<Vec<_>>(), [("30-05".to_string(), "5251-11".to_string(), 2401), ("32-00".to_string(), "5291-1".to_string(), 2402)]);
        let again = parse(&emit(&c, None)).unwrap();
        assert_eq!((again.work_station_controllers, again.work_stations), (c.work_station_controllers.clone(), c.work_stations.clone()), "written back as read");
        assert!(parse(&format!("{s38}[work_station_controller.\"30\"]\n[work_station.\"30-01\"]\nport = 2399\n")).unwrap_err().0.contains("[station.\"0.0\"] already listens on it"));
        assert!(parse(&format!("{s38}[work_station.\"30-01\"]\nport = 2401\n")).unwrap_err().0.contains("no work station controller at OU 30"));
        assert!(parse(&format!("{s38}[work_station_controller.\"30\"]\ntype = \"WSC\"\n[work_station.\"30-25\"]\nport = 2401\n")).unwrap_err().0.contains("past the WSC at OU 30's stations"));
        let toy = s38.replace("image = \"s38\"", "image = \"s38-toy\"\nimage_file = \"s38-toy.img\"");
        assert!(parse(&format!("{toy}{ws}")).unwrap_err().0.contains("the System/38 toy has no work station controller"));
        let base = emit(&default_chassis(), None);
        assert!(parse(&format!("{base}{ws}")).unwrap_err().0.contains("a System/38's work station"));
    }

    /// An s38 machine's printer station is written back with its output folder and no port; two
    /// printers may not share a folder.
    #[test]
    fn an_s38_printer_station_is_written_back_with_its_folder() {
        let s38 = "format = 2\n[machine]\nmodel = \"S38\"\nfeature = \"\"\nmain_store = 8\nenvironment = \"hardware\"\nimage = \"s38\"\n[iop]\ntype = \"\"\n[station.\"0.0\"]\ndevice = \"3179-2\"\nport = 2399\n";
        let ws = "[work_station_controller.\"30\"]\n[work_station.\"30-05\"]\nport = 2401\n[work_station.\"30-31\"]\ndevice = \"5256-1\"\noutput = \"printers/prt31\"\n";
        let c = parse(&format!("{s38}{ws}")).unwrap();
        let p = c.work_stations.iter().find(|w| w.printer()).unwrap();
        assert_eq!((p.name(), p.device(), p.output.as_deref()), ("30-31".to_string(), "5256-1".to_string(), Some("printers/prt31")));
        let text = emit(&c, None);
        assert!(text.contains("output = \"printers/prt31\"") && !text.contains("port = 0"), "{text}");
        assert_eq!(parse(&text).unwrap().work_stations, c.work_stations, "written back as read");
        let two = format!("{ws}[work_station.\"30-30\"]\ndevice = \"5256-1\"\noutput = \"printers/prt31\"\n");
        assert!(parse(&format!("{s38}{two}")).unwrap_err().0.contains("already writes its jobs there"));
    }

    /// An s38 machine takes a `[tape]` 3430 or 3410 and no image file; a toy takes no tape; a disk unit
    /// is refused on either, the refusal naming that kind's devices.
    #[test]
    fn the_s38_kinds_take_their_own_devices() {
        let s38 = "format = 2\n[machine]\nmodel = \"S38\"\nfeature = \"\"\nmain_store = 8\nenvironment = \"hardware\"\nimage = \"s38\"\n[iop]\ntype = \"\"\n[station.\"0.0\"]\ndevice = \"3179-2\"\nport = 2399\n";
        let tape = "[tape]\ntype = \"3430\"\n";
        assert!(parse(&format!("{s38}{tape}")).is_ok());
        assert!(parse(&format!("{s38}[tape]\ntype = \"3410\"\n")).is_ok());
        let e = parse(&format!("{s38}[tape]\ntype = \"6380\"\n")).unwrap_err().0;
        assert!(e.contains("3430") && e.contains("3410"), "{e}");
        let toy = s38.replace("image = \"s38\"", "image = \"s38-toy\"\nimage_file = \"s38-toy.img\"");
        assert!(parse(&toy).is_ok());
        assert!(parse(&format!("{toy}{tape}")).unwrap_err().0.contains("a toy's are"));
        let disk = "[disk_unit.1]\ntype = \"6107-030\"\nimage = \"storage/dasd0.qcow2\"\n";
        for (text, kind) in [(&toy, "a toy's are"), (&s38.to_string(), "an s38 machine's are")] {
            let e = parse(&format!("{text}{disk}")).unwrap_err().0;
            assert!(e.contains(kind), "{e}");
        }
    }

    #[test]
    fn main_store_is_cards_of_one_size() {
        assert_eq!(main_store_cards(128), Some(vec![64, 64]));
        assert_eq!(main_store_cards(512), Some(vec![64; 8]));
        assert_eq!(main_store_cards(576), None);
        assert_eq!(main_store_cards(640), Some(vec![128; 5]));
        assert_eq!(main_store_cards(2048), Some(vec![256; 8]));
        assert_eq!(main_store_cards(0), None);
        assert_eq!(main_store_sizes().len(), 8 + 4 + 4);
        assert_eq!(
            main_store_refusal(100),
            "100 MB: refused -- main store is presented as 1 to 8 main-store cards of one size, so it is 64 to 2048 MB in 64 MB \
             steps up to 512 MB, 128 MB steps up to 1024 MB, 256 MB steps up to 2048 MB; the nearest sizes are 64 or 128 MB"
        );
    }

    /// The operator's machine, as `init` writes it from the operator's flags.
    pub(crate) const TOUR: &str = r#"# The machine's declaration, written by `solstice init`.  Every boot of this directory reads it
# and never rewrites it; a boot names the IPL type, the keylock and the media on its command line.

# the machine format: the schema of this file and the layout of its directory, together
format = 2

[machine]
model = "150"                  # the system unit's model ("" = not written)
feature = "2270"               # the processor feature ("" = not written)
main_store = 256               # MB
environment = "hardware"       # the firmware environment: simulator or hardware

[iop]
type = "6756"

[workstation_controller]
type = "266C-001"

[station."0.0"]                # the system console
device = "3179-2"
port = 2323                    # its TN5250 listener

[station."1.0"]
device = "3179-2"
port = 2324

[station."2.0"]
device = "3477-FC"
port = 2325

[printer."3.0"]
device = "3812-1"
output = "printers/3.0"        # one file per job, relative to this file

[listen]
addresses = ["127.0.0.1"]      # every socket: 127.0.0.1 = this host only
# addresses = ["0.0.0.0"]      # every interface: other hosts reach the stations and the control socket
# addresses = ["127.0.0.1", "192.168.1.20"] # this host, and one interface by its own address

[disk_controller]
type = "6717-050"

[disk_unit.1]                  # unit 1 on the disk controller
type = "6717-050"
image = "storage/dasd0.qcow2"  # relative to this file
load_source = true             # the load-source disk unit

[disk_unit.2]
type = "6717-050"
image = "storage/dasd1.qcow2"

[disk_unit.3]
type = "6607-050"
image = "storage/dasd2.qcow2"

[disk_unit.4]
type = "6607-050"
image = "storage/dasd3.qcow2"

[optical_controller]
type = "6320-002"

[optical]
type = "6320-002"

[tape_controller]
type = "63A0-001"

[tape]
type = "6380-001"

[lan]                          # the adapter and its port: one card
type = "2723-001"
tap = "sol0"                   # the host TAP interface its frames go to
"#;

    #[test]
    fn the_tour_file_reads_and_writes_back_byte_identical() {
        let c = parse(TOUR).unwrap();
        assert_eq!(emit(&c, Some(MACHINE_HEADER)), TOUR);
        assert_eq!(c.disk_units.len(), 4);
        assert_eq!(c.disk_units[2].part.serial, "1000003");
        assert_eq!(c.load_source_unit().map(|u| u.number), Some(1));
        let units = c.units();
        assert_eq!(units.len(), 17);
        let roles: Vec<&str> = units.iter().map(|u| u.role.as_str()).collect();
        assert_eq!(
            roles,
            [
                "iop", "workstation-controller", "display", "display", "display", "printer", "dasd-controller", "dasd", "dasd",
                "dasd", "dasd", "optical-controller", "optical", "tape-controller", "tape", "lan-adapter", "lan-port"
            ]
        );
        let keys: Vec<u32> = units.iter().map(|u| u.key.0).collect();
        assert_eq!(
            keys,
            [
                0xFFFF_0000, 0x00FF_0000, 0x0000_0000, 0x0100_0000, 0x0200_0000, 0x0300_0000, 0x01FF_0000, 0x0101_0000, 0x0102_0000,
                0x0103_0000, 0x0104_0000, 0x02FF_0000, 0x0201_0000, 0x03FF_0000, 0x0301_0000, 0xE0FF_0000, 0xE001_0000
            ]
        );
    }

    #[test]
    fn the_default_chassis_is_the_reference_machine_with_its_console() {
        let d = default_chassis();
        assert_eq!((d.machine.model.as_str(), d.machine.feature.as_str(), d.machine.main_store), ("150", "2270", 128));
        assert!(d.clock.idle_advance);
        let console: Vec<(String, String, Option<u16>)> = d.stations.iter().map(|s| (s.name(), s.device(), s.listen_port)).collect();
        assert_eq!(console, [("0.0".to_string(), "3179-2".to_string(), Some(2323))]);
        assert!(d.stations[0].console() && !d.stations[0].printer());
        let t = d.topology_declaration().unwrap().resolved().unwrap().load_source(UnitKind::Optical).unwrap();
        assert_eq!(t.units.len(), 9);
        assert!(t.optical().unwrap().load_source);
        let text = emit(&d, None);
        assert!(text.starts_with(&format!("# {FORMAT_COMMENT}\nformat = 2\n\n[machine]\nmodel = \"150\"")), "{text}");
        assert!(!text.contains("[clock]") && !text.contains("[log]") && !text.contains("serial"), "{text}");
        assert!(text.contains(&format!("\n[listen]\n{:<30} # every socket", "addresses = [\"127.0.0.1\"]")), "always written: {text}");
        let back = parse(&text).unwrap();
        assert_eq!(back.entries(), d.entries());
        assert!(banner_lines(&d, "chassis: ")[0].starts_with(&format!("chassis: {DEFAULT_ORIGIN}")));
    }

    #[test]
    fn an_optional_key_is_written_only_when_it_differs() {
        let mut c = default_chassis();
        c.clock.source = ClockSource::Instructions;
        c.log.bus_trace = true;
        c.listen = Listen { addresses: vec![IpAddr::from([0, 0, 0, 0])], control_port: 9600 };
        c.disk_units[0].part.serial = "1234567".into();
        let text = emit(&c, None);
        assert!(text.contains("\n[listen]\naddresses = [\"0.0.0.0\"]"), "{text}");
        assert!(text.contains("\ncontrol_port = 9600 "), "{text}");
        assert!(text.contains(&format!("\n[clock]\n{:<30} # host (wall clock) or instructions\n\n[log]\nbus_trace = true", "source = \"instructions\"")), "{text}");
        assert!(text.contains("serial = \"1234567\""), "{text}");
        let back = parse(&text).unwrap();
        assert_eq!(back.entries(), c.entries());
        let banner = banner_lines(&back, "");
        assert!(banner.contains(&format!("[clock] {:<30} (declared)", "source = \"instructions\"")), "{banner:?}");
        assert!(banner.contains(&format!("[clock] {:<30} (default)", "rate = 51200000")), "{banner:?}");
    }

    /// Every [clock] and [log] choice away from its default, and a LAN card with no wire.
    const CHOICES: &str = "\n[lan]\ntype = \"2723-001\"\nmode = \"none\"\n\n[clock]\nsource = \"instructions\"\nrate = 16000000\n\
        tod_start = \"2026-9-7\"\ndecrementer = \"instructions\"\nfast_forward = \"allowed\"\nidle_advance = false\n\
        service_processor_ticks = false\n\n[log]\nlevel = \"verbose\"\nwall_clock = false\nbus_trace = true\n\
        lan_trace = \"silent\"\nshow_hidden_input = true\nkeep_state_at_stop = true\n";

    /// `[snapshots] keep`: a count, written back; 0 (every one) is the default and is not
    /// written; a negative count is refused.
    #[test]
    fn the_snapshots_keep_count_parses_writes_back_and_refuses_a_negative_or_too_many() {
        let base = emit(&default_chassis(), None);
        assert_eq!(parse(&base).unwrap().snapshots.keep, 0);
        let c = parse(&format!("{base}\n[snapshots]\nkeep = 3\n")).unwrap();
        assert_eq!(c.snapshots.keep, 3);
        assert_eq!(parse(&emit(&c, None)).unwrap().snapshots.keep, 3);
        let e = parse(&format!("{base}\n[snapshots]\nkeep = -1\n")).unwrap_err().0;
        assert!(e.contains("keep = -1"), "{e}");
        assert_eq!(parse(&format!("{base}\n[snapshots]\nkeep = 1000000\n")).unwrap().snapshots.keep, 1_000_000);
        let e = parse(&format!("{base}\n[snapshots]\nkeep = 1000001\n")).unwrap_err().0;
        assert!(e.contains("keep = 1000001: want 0 (every one) to 1000000"), "{e}");
        assert!(parse(&format!("{base}\n[snapshots]\ncount = 1\n")).is_err(), "an unknown key");
    }

    #[test]
    fn the_clock_log_and_lan_choices_write_back_as_the_file_spells_them() {
        let base = emit(&default_chassis(), None);
        let c = parse(&format!("{base}{CHOICES}")).unwrap();
        let text = emit(&c, None);
        let tail = &text[text.find("\n[lan]").unwrap()..];
        assert_eq!(tail, r#"
[lan]                          # the adapter and its port: one card
type = "2723-001"
mode = "none"                  # macOS vmnet: shared, host-only, bridged or none

[clock]
source = "instructions"        # host (wall clock) or instructions
rate = 16000000                # time-base ticks per second
tod_start = "2026-9-7"         # host, an ISO date and time, or 0x units
decrementer = "instructions"   # counts time-base ticks or instructions
fast_forward = "allowed"       # the system's timer fast-forward: refused or allowed
idle_advance = false           # an idle request advances the time base to its deadline
service_processor_ticks = false # the service processor's clock advances

[log]
level = "verbose"              # quiet or verbose
wall_clock = false             # operator log lines begin with the local date and time
bus_trace = true               # a line per I/O command the bus answers
lan_trace = "silent"           # the LAN port's per-frame lines: silent, quiet or verbose
show_hidden_input = true       # the operator log shows what is typed into a nondisplay field
keep_state_at_stop = true      # every stop but the cap writes stop.state
"#);
        let banner = banner_lines(&c, "").into_iter().filter(|l| l.starts_with("[lan]") || l.starts_with("[clock]") || l.starts_with("[log]")).collect::<Vec<_>>().join("\n");
        assert_eq!(banner, r#"[lan] type = "2723-001"              (declared)
[lan] tap = ""                       (default)
[lan] create = false                 (default)
[lan] mode = "none"                  (declared)
[lan] interface = ""                 (default)
[lan] network_id = ""                (default)
[lan] guest_address = ""             (default)
[lan] dhcp_end = ""                  (default)
[lan] gateway = ""                   (default)
[lan] dns = ""                       (default)
[lan] host_address = ""              (default)
[lan] mac = ""                       (default)
[lan] code = "stand-in"              (default)
[lan] serial = ""                    (default)
[clock] source = "instructions"        (declared)
[clock] rate = 16000000                (declared)
[clock] tod_start = "2026-9-7"         (declared)
[clock] decrementer = "instructions"   (declared)
[clock] fast_forward = "allowed"       (declared)
[clock] idle_advance = false           (declared)
[clock] idle_wait_max = 0.02           (default)
[clock] service_processor_ticks = false (declared)
[log] trace = false                  (default)
[log] level = "verbose"              (declared)
[log] wall_clock = false             (declared)
[log] bus_trace = true               (declared)
[log] sp_trace = false               (default)
[log] lan_trace = "silent"           (declared)
[log] twinax_trace = "quiet"         (default)
[log] show_hidden_input = true       (declared)
[log] keep_state_at_stop = true      (declared)
[log] ring = 32                      (default)"#);
        assert_eq!(parse(&text).unwrap().entries(), c.entries());
    }

    #[test]
    fn a_file_with_two_faults_is_refused_by_the_first_validation_reads() {
        let base = emit(&default_chassis(), None);
        let refusal = |extra: &str| parse(&format!("{base}{extra}")).unwrap_err().0;
        let lan = "[lan]\ntype = \"2723-001\"\nmode = \"wired\"\n";
        let no_optical = base.replace("[optical]\ntype = \"6320-002\"\n", "");
        let refusals = [
            refusal(&format!("{lan}[clock]\nrate = 3\n")),
            refusal("[clock]\nrate = 3\ntod_start = \"boot\"\n"),
            refusal("[clock]\ntod_start = \"boot\"\nsource = \"instructions\"\nidle_wait_max = 0.005\n"),
            parse(&format!("{no_optical}{lan}")).unwrap_err().0,
            parse(&format!("{no_optical}[clock]\ntod_start = \"boot\"\n")).unwrap_err().0,
            refusal("[lan]\ntype = \"\"\nmode = \"wired\"\n"),
        ];
        assert_eq!(refusals.map(|r| r.split(" (e.g.").next().unwrap().to_string()), [
                "chassis: [lan] mode = \"wired\": choose shared, host-only, bridged or none",
                "chassis: [clock] rate = 3: must divide 4096000000, the time-of-day clock's rate, so each tick is a whole number of TOD units",
                "chassis: [clock] tod_start = 'boot': want host, an ISO date and time (YYYY-MM-DD[THH:MM[:SS]]) or a raw 0x value (0x0 = zero)",
                "chassis: [optical_controller] without [optical]: the controller and its unit are declared together, or neither",
                "chassis: [optical_controller] without [optical]: the controller and its unit are declared together, or neither",
                "chassis: [lan] type: a CCIN is required",
            ]
            .map(String::from));
    }

    const MERIDIAN: &str = "[meridian.dlsw]\npeers = [\"192.0.2.7\"]\n\n[[meridian.line]]\nmachine = \"22\"\nstation = \"01\"\ndlsw = true\nown = \"02:00:00:00:38:22\"\nother = \"02:00:00:00:0b:20\"\nstatus = \"line22.status\"\n";

    #[test]
    fn a_line_set_to_meridian_goes_to_the_meridian_table_and_is_written_back() {
        let base = emit(&s38_chassis(), None);
        let c = parse(&format!("{base}[communications_line.\"22\"]\nline = \"meridian\"\n\n{MERIDIAN}")).unwrap();
        assert_eq!(c.communications_lines[0].far, Some(LineEnd::Meridian));
        let m = c.meridian.as_ref().expect("[meridian]");
        assert_eq!(m.config.lines.len(), 1);
        assert_eq!(m.config.lines[0].machine, "22");
        assert_eq!(m.config.lines[0].name.as_deref(), Some("22"), "named after its line");
        let written = emit(&c, None);
        assert!(written.contains("line = \"meridian\""), "{written}");
        assert!(written.contains("[[meridian.line]]\nmachine = \"22\""), "{written}");
        let again = parse(&written).unwrap();
        assert_eq!(again.meridian, c.meridian, "written back as it was");
        assert_eq!(again.communications_lines, c.communications_lines);
    }

    #[test]
    fn meridian_and_its_lines_name_each_other() {
        let base = emit(&s38_chassis(), None);
        let line = "[communications_line.\"22\"]\nline = \"meridian\"\n\n";
        let e = parse(&format!("{base}{line}")).unwrap_err().0;
        assert!(e.contains("[communications_line.\"22\"] line set to \"meridian\" and no [meridian] table"), "{e}");
        let e = parse(&format!("{base}{MERIDIAN}")).unwrap_err().0;
        assert!(e.contains("[meridian]: no line is set to \"meridian\""), "{e}");
        let other = MERIDIAN.replace("machine = \"22\"", "machine = \"23\"");
        let e = parse(&format!("{base}{line}{other}")).unwrap_err().0;
        assert!(e.contains("not one of this machine's lines set to \"meridian\" (22)"), "{e}");
        let two = "[communications_line.\"22\"]\nline = \"meridian\"\n[communications_line.\"23\"]\nline = \"meridian\"\n\n";
        let e = parse(&format!("{base}{two}{MERIDIAN}")).unwrap_err().0;
        assert!(e.contains("[communications_line.\"23\"] line = \"meridian\": no [[meridian.line]] with machine = \"23\""), "{e}");
        let e = parse(&format!("{base}{line}{}", MERIDIAN.replace("dlsw = true", "dlsw = true\nmachine_x = 1"))).unwrap_err().0;
        assert!(e.contains("[meridian]: line 1: machine_x: not a line setting"), "Meridian's own checks: {e}");
    }

    #[test]
    fn two_communications_lines_do_not_share_a_udp_address() {
        let base = emit(&s38_chassis(), None);
        let lines = |a: &str, b: &str| parse(&format!("{base}[communications_line.\"22\"]\nline = \"udp {a}\"\n[communications_line.\"23\"]\nline = \"udp {b}\"\n"));
        let same = lines("127.0.0.1:24101", "127.0.0.1:24101").unwrap_err().0;
        assert!(same.contains("[communications_line.\"22\"] line and [communications_line.\"23\"] line both take UDP 127.0.0.1:24101"), "{same}");
        assert!(lines("0.0.0.0:24101", "127.0.0.1:24101").unwrap_err().0.contains("0.0.0.0:24101 / 127.0.0.1:24101"), "any address takes the port on each");
        assert_eq!(lines("127.0.0.1:24101", "127.0.0.1:24103").map(|c| c.communications_lines.len()), Ok(2));
        assert_eq!(lines("127.0.0.1:24101", "127.0.0.2:24101").map(|c| c.communications_lines.len()), Ok(2), "the same port on two addresses");
    }

    #[test]
    fn a_file_is_refused_by_the_key_it_gets_wrong() {
        let base = emit(&default_chassis(), None);
        let refusal = |extra: &str| parse(&format!("{base}{extra}")).unwrap_err().0;
        assert_eq!(refusal("[bogus]\n"), "chassis: unknown table or key bogus (tables: machine, iop, workstation_controller, station, printer, work_station_controller, work_station, communications_line, twinax_controller, twinax_station, listen, disk_controller, disk_unit, optical_controller, optical, tape_controller, tape, lan, mfiop, meridian, clock, log, snapshots, debug)");
        assert_eq!(refusal("[clock]\nrate = \"fast\"\n"), "[clock]: rate = 'fast': want an integer");
        assert_eq!(refusal("[clock]\nsource = \"wall\"\n"), "[clock]: source = 'wall': want one of host, instructions");
        assert_eq!(refusal("[clock]\nrate = 3\n").split(" (e.g.").next().unwrap(), "chassis: [clock] rate = 3: must divide 4096000000, the time-of-day clock's rate, so each tick is a whole number of TOD units");
        assert_eq!(refusal("[clock]\ntod_start = \"boot\"\n"), "chassis: [clock] tod_start = 'boot': want host, an ISO date and time (YYYY-MM-DD[THH:MM[:SS]]) or a raw 0x value (0x0 = zero)");
        assert!(refusal("[clock]\nsource = \"instructions\"\nidle_wait_max = 0.005\n").contains("[clock] idle_wait_max: only a clock that follows the host sleeps it"));
        assert!(refusal("[clock]\nsource = \"instructions\"\nidle_jump_max = 0\n").contains("[clock] idle_jump_max = 0"), "a bound of 0 is refused, not taken as the default");
        assert!(refusal("[log]\nring = 64\n").contains("[log] ring: the IMPI machine's"), "an IMPI key on a RISC chassis is refused");
        assert!(refusal("[log]\ntwinax_trace = \"verbose\"\n").contains("[log] twinax_trace: the IMPI machine's"));
        assert_eq!(refusal("[log]\nlan_trace = \"loud\"\n"), "[log]: lan_trace = 'loud': want one of silent, quiet, verbose");
        assert_eq!(refusal("[disk_unit.2]\ntype = \"6607-050\"\nimage = \"storage/dasd0.qcow2\"\n"), "chassis: [disk_unit.2] image = \"storage/dasd0.qcow2\": [disk_unit.1] names that file too, and each disk unit is its own DASD image");
        assert!(refusal("[disk_unit.2]\ntype = \"6607-050\"\nimage = \"d1.img\"\nload_source = true\n").contains("[disk_unit.1] and [disk_unit.2] each say load_source = true"));
        assert!(refusal("[disk_unit.2]\ntype = \"6607\"\nimage = \"d1.img\"\n").contains("[disk_unit.2] type = \"6607\": unit 6607: the machine models"));
        assert!(refusal("[disk_unit.02]\ntype = \"6607-050\"\nimage = \"d1.img\"\n").starts_with("[disk_unit.02]: N is the unit's number"));
        assert!(refusal("[disk_unit.2]\ntype = \"6607-050\"\n").starts_with("[disk_unit.2]: image required"));
        assert!(refusal("[station.\"1.0\"]\ndevice = \"IBM-3477-FC\"\nport = 2324\n").contains("device 'IBM-3477-FC': a device is"));
        if !shared_nat_by_default() {
            assert!(refusal("[lan]\ntype = \"2723-001\"\n").starts_with("[lan]: tap required"));
            assert!(refusal("[lan]\ntype = \"2723-001\"\ntap = \"\"\nhost_address = \"10.0.0.1/24\"\n").contains("[lan] host_address = 10.0.0.1/24: only an interface the machine makes"));
        }
        let no_wsc = base.replace("[workstation_controller]\ntype = \"266C-001\"\n", "");
        assert!(no_wsc.contains("[station.\"0.0\"]"), "the console stays: {no_wsc}");
        let e = parse(&no_wsc).unwrap_err().0;
        assert!(e.contains("[station.\"0.0\"]: a twinax device is on the workstation controller's cable"), "{e}");
        let only_unit_2 = base.replace("[disk_unit.1]", "[disk_unit.2]");
        assert_eq!(parse(&only_unit_2).unwrap().load_source_unit().map(|u| u.number), Some(2));
        let no_optical = base.replace("[optical]\ntype = \"6320-002\"\n", "");
        assert!(parse(&no_optical).unwrap_err().0.contains("[optical_controller] without [optical]"));
    }

    #[test]
    fn vmnet_modes_require_explicit_static_guest_settings() {
        let base = emit(&default_chassis(), None);
        let parse_lan = |settings: &str| parse(&format!("{base}[lan]\ntype = \"2723-001\"\n{settings}"));
        let shared = "mode = \"shared\"\nhost_address = \"192.168.108.1/24\"\ndhcp_end = \"192.168.108.100\"\nguest_address = \"192.168.108.101\"\n";
        let declared = parse_lan(shared).unwrap();
        assert_eq!(ethernet::spelled(&declared.lan.as_ref().unwrap().guest_address), "192.168.108.101");
        assert_eq!(parse(&emit(&declared, None)).unwrap().lan, declared.lan);
        assert!(parse_lan(&shared.replace("192.168.108.101", "192.168.108.50")).unwrap_err().0.contains("guest_address must follow dhcp_end"));
        let host_only = "mode = \"host-only\"\nnetwork_id = \"12345678-1234-1234-1234-123456789abc\"\nhost_address = \"192.168.109.1/24\"\nguest_address = \"192.168.109.2\"\n";
        assert_eq!(parse_lan(host_only).unwrap().lan.unwrap().mode, LanMode::HostOnly);
        assert!(parse_lan(&host_only.replace("12345678-1234-1234-1234-123456789abc", "bad")).unwrap_err().0.contains("network_id: give a UUID"));
        let bridged = "mode = \"bridged\"\ninterface = \"en0\"\nguest_address = \"192.168.1.50/24\"\ngateway = \"192.168.1.1\"\n";
        assert_eq!(parse_lan(bridged).unwrap().lan.unwrap().interface.as_deref(), Some("en0"));
        assert!(parse_lan(&bridged.replace("192.168.1.50/24", "192.168.1.50")).unwrap_err().0.contains("needs an IPv4 prefix"));
        assert!(parse_lan("mode = \"shared\"\n").unwrap_err().0.contains("guest_address"));
        assert_eq!(parse_lan("mode = \"none\"\n").unwrap().lan.unwrap().mode, LanMode::Unwired);
    }

    #[test]
    fn the_lan_section_is_written_back_as_the_file_spells_it() {
        let base = emit(&default_chassis(), None);
        let spelled = [
            ("tap", "sol0"),
            ("host_address", "10.99.0.1/255.255.255.0"),
            ("mac", "02:0A:35:27:23:01"),
            ("dns", "one.one.one.one"),
            ("guest_address", "010.99.0.2"),
            ("gateway", "10.99.0.1/24"),
            ("interface", "en0"),
            ("network_id", "x"),
            ("dhcp_end", "10.99.0.100"),
        ];
        let lan: String = spelled.iter().map(|(k, v)| format!("{k} = \"{v}\"\n")).collect();
        let c = parse(&format!("{base}[lan]\ntype = \"2723-001\"\ncreate = true\n{lan}")).unwrap();
        let text = emit(&c, None);
        let banner = banner_lines(&c, "").join("\n");
        for (key, value) in spelled {
            assert!(text.contains(&format!("{key} = \"{value}\"")), "{key}: {text}");
            assert!(banner.contains(&format!("[lan] {key} = \"{value}\"")), "{key}: {banner}");
        }
        assert_eq!(parse(&text).unwrap().entries(), c.entries());
        let lan = c.lan.unwrap();
        assert_eq!(lan.mac.unwrap().read().unwrap().to_string(), "02:0a:35:27:23:01");
        assert_eq!(lan.host_address.unwrap().read().unwrap().prefix, Some(24));
        assert_eq!(lan.guest_address.unwrap().read(), Err(&ethernet::AddressFault::NotAnAddress), "an octet with a leading zero");
    }

    #[test]
    fn unspecified_mac_lan_mode_uses_shared_nat_and_static_guest_defaults() {
        if !shared_nat_by_default() {
            return;
        }
        let base = emit(&default_chassis(), None);
        let parsed = parse(&format!("{base}[lan]\ntype = \"2723-001\"\n")).unwrap();
        assert_eq!(parsed.lan, Some(macos_shared_lan()));
        assert_eq!(parse(&emit(&parsed, None)).unwrap().lan, parsed.lan);
        let explicit_none = parse(&format!("{base}[lan]\ntype = \"2723-001\"\nmode = \"none\"\n")).unwrap();
        assert_eq!(explicit_none.lan.unwrap().mode, LanMode::Unwired);
        let tap = parse(&format!("{base}[lan]\ntype = \"2723-001\"\ntap = \"sol0\"\n")).unwrap();
        assert_eq!(tap.lan.unwrap().tap.as_deref(), Some("sol0"));
        let partial = parse(&format!("{base}[lan]\ntype = \"2723-001\"\nhost_address = \"192.168.251.1/24\"\n")).unwrap_err();
        assert!(partial.0.contains("guest_address"), "{partial}");
    }

    #[test]
    fn panel_services_are_explicit_boolean_and_preserved_by_emission() {
        let base = emit(&default_chassis(), None);
        assert!(!parse(&base).unwrap().machine.panel_services);
        let hardware = base.replacen("[machine]\n", "[machine]\nenvironment = \"hardware\"\n", 1);
        let enabled = parse(&hardware.replacen("[machine]\n", "[machine]\npanel_services = true\n", 1)).unwrap();
        assert!(enabled.machine.panel_services);
        assert!(parse(&emit(&enabled, None)).unwrap().machine.panel_services);
        assert!(parse(&hardware.replacen("[machine]\n", "[machine]\npanel_services = 1\n", 1)).is_err());
    }

    #[test]
    fn panel_services_are_refused_under_the_simulator() {
        let base = emit(&default_chassis(), None);
        let enabled = base.replacen("[machine]\n", "[machine]\npanel_services = true\n", 1);
        assert!(parse(&enabled).unwrap_err().0.starts_with("[machine]: panel_services = true: the simulator environment"));
        let declared = enabled.replacen("[machine]\n", "[machine]\nenvironment = \"simulator\"\n", 1);
        assert!(parse(&declared).is_err());
        assert!(!parse(&base.replacen("[machine]\n", "[machine]\npanel_services = false\n", 1)).unwrap().machine.panel_services);
    }

    #[test]
    fn the_machines_environment_is_one_of_two_words_and_the_simulator_unless_declared() {
        let base = emit(&default_chassis(), None);
        assert!(!base.contains("environment"), "the default is not written: {base}");
        assert_eq!(parse(&base).unwrap().machine.environment, MachineEnvironment::Simulator);
        let with = |value: &str| parse(&base.replacen("[machine]\n", &format!("[machine]\nenvironment = {value}\n"), 1));
        let hardware = with("\"hardware\"").unwrap();
        assert_eq!(hardware.machine.environment, MachineEnvironment::Hardware);
        assert!(emit(&hardware, None).contains("environment = \"hardware\""));
        assert_eq!(parse(&emit(&hardware, None)).unwrap().machine, hardware.machine);
        assert!(banner_lines(&hardware, "").contains(&format!("[machine] {:<30} (declared)", "environment = \"hardware\"")));
        assert_eq!(with("\"simulator\"").unwrap().machine.environment, MachineEnvironment::Simulator);
        // one spelling: no other word, no case, no number
        assert_eq!(with("\"Hardware\"").unwrap_err().0, "[machine]: environment = 'Hardware': want one of simulator, hardware");
        assert_eq!(with("\"hw\"").unwrap_err().0, "[machine]: environment = 'hw': want one of simulator, hardware");
        assert!(with("1").unwrap_err().0.starts_with("[machine]: environment = 1"), "{}", with("1").unwrap_err().0);
        // a key of no schema is refused by name
        let e = parse(&base.replacen("[machine]\n", "[machine]\nenvironment_mode = 1\n", 1)).unwrap_err().0;
        assert!(e.starts_with("[machine]: unknown key environment_mode"), "{e}");
    }

    #[test]
    fn the_hardware_model_is_the_models_own_unless_declared_and_is_written_back() {
        let mut hardware = default_chassis();
        hardware.machine.environment = MachineEnvironment::Hardware;
        let base = emit(&hardware, None);
        assert!(!base.contains("hardware_model"), "the default is not written: {base}");
        assert_eq!(parse(&base).unwrap().machine.hardware_model, None);
        let with = |value: &str| parse(&base.replacen("[machine]\n", &format!("[machine]\nhardware_model = {value}\n"), 1));
        // read trimmed, as the model it names is placed
        let mut presented = with("\" 150 \"").unwrap();
        presented.machine.model = "820".into();
        assert_eq!((presented.machine.model.as_str(), presented.machine.hardware_model.as_deref()), ("820", Some("150")));
        assert!(emit(&presented, None).contains("hardware_model = \"150\""));
        assert_eq!(parse(&emit(&presented, None)).unwrap().machine, presented.machine);
        // four characters of a model, as the model is
        let e = with("\"15000\"").unwrap_err().0;
        assert!(e.contains("hardware_model"), "{e}");
        assert!(with("150").is_err());
        // the hardware environment's key: refused under the simulator environment
        let simulator = base.replacen("[machine]\n", "[machine]\nhardware_model = \"150\"\n", 1).replace("environment = \"hardware\"", "environment = \"simulator\"");
        let e = parse(&simulator).unwrap_err().0;
        assert!(e.contains("[machine] hardware_model = \"150\": the hardware environment's key"), "{e}");
    }

    #[test]
    fn the_machine_format_is_the_files_first_key_and_another_format_is_refused_naming_both() {
        let base = emit(&default_chassis(), Some(MACHINE_HEADER));
        let lines: Vec<&str> = base.lines().collect();
        assert_eq!(lines[3..6], [format!("# {FORMAT_COMMENT}").as_str(), "format = 2", ""], "the first key, under its comment");
        assert_eq!(MACHINE_FORMAT, 2);
        parse(&base).unwrap();
        let version = env!("CARGO_PKG_VERSION");
        let older = format!("chassis: machine format 1; this solstice ({version}) reads format 2 -- make the machine again with init");
        // no key: format 1, everything made before the key
        assert_eq!(parse(&base.replace("format = 2\n", "")).unwrap_err().0, older);
        assert_eq!(parse(&base.replace("format = 2\n", "format = 1\n")).unwrap_err().0, older);
        assert_eq!(parse("[machine]\nipl_type = \"B\"\n").unwrap_err().0, older, "a file of the first schema");
        assert_eq!(
            parse(&base.replace("format = 2\n", "format = 3\n")).unwrap_err().0,
            format!("chassis: machine format 3: a newer solstice made this machine; this one ({version}) reads format 2")
        );
        assert_eq!(
            parse(&base.replace("format = 2\n", "format = \"2\"\n")).unwrap_err().0,
            "chassis: format = '2': want an integer, the machine format (this solstice reads 2)"
        );
        // a file says where it is
        let dir = std::env::temp_dir().join(format!("solstice-format-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("chassis.toml");
        std::fs::write(&path, base.replace("format = 2\n", "")).unwrap();
        let e = load(&path.display().to_string()).unwrap_err().0;
        assert_eq!(e, format!("{}: machine format 1; this solstice ({version}) reads format 2 -- make the machine again with init", path.display()));
        crate::remove_test_dir(&dir);
        // the schema documents the key, first
        assert!(schema_text(true).lines().nth(2).unwrap().starts_with("| (the top) | `format` | required | the machine format"), "{}", schema_text(true));
        assert!(schema_text(false).starts_with("format "), "{}", schema_text(false));
    }

    #[test]
    fn the_cisc_models_declare_their_own_disk_unit_and_the_console() {
        for (model, disk) in [
            (CiscModel::F02, "6607-030"),
            (CiscModel::F04, "6104-030"),
            (CiscModel::D02, "6103-030"),
            (CiscModel::A02, "6607-030"),
            (CiscModel::M200, "6606-030"),
        ] {
            let c = cisc_chassis(model);
            let units: Vec<String> = c.disk_units.iter().map(|u| u.part.type_text()).collect();
            assert_eq!(units, [disk], "{model:?}");
            assert!(dasd::cisc_geometry(disk).is_ok() && c.disk_units[0].load_source, "{model:?}");
            assert_eq!(c.stations, [default_console()], "{model:?}");
            // each declares its own units, and the declaration validates
            assert_eq!(c.tape.as_ref().map(|t| t.type_text()), Some(format!("{}-{}", model.tape().0, model.tape().1)), "{model:?}");
            assert!(validate(&c).is_ok(), "{model:?}");
        }
        assert_eq!((CiscModel::F04.mfiop(), CiscModel::D02.mfiop(), CiscModel::M200.mfiop()), (("9143", "001"), ("9146", "001"), ("917B", "001")));
        assert_eq!((CiscModel::F02.workstation(), CiscModel::D02.workstation(), CiscModel::M200.workstation()), (("2661", "001"), ("2638", "001"), ("2661", "001")));
        assert_eq!((CiscModel::A02.mfiop(), CiscModel::F02.mfiop()), (CISC_MFIOP, CISC_MFIOP), "the V3R2 models unchanged");
        let mut d02 = cisc_chassis(CiscModel::D02);
        d02.machine.main_store = 4;
        assert!(validate(&d02).is_ok(), "the D02 takes 4 MB");
        let mut f04 = cisc_chassis(CiscModel::F04);
        f04.machine.main_store = 4;
        assert!(validate(&f04).is_err(), "the F04 does not");
    }

    #[test]
    fn a_cisc_main_store_is_any_size_its_cards_present_up_to_2040_mb() {
        // the defaults: 32 MB on A02/F02, 16 MB on 200, 8 MB on the V2 ones
        for (model, mb) in [(CiscModel::A02, 32), (CiscModel::F02, 32), (CiscModel::M200, 16), (CiscModel::F04, 8), (CiscModel::D02, 8)] {
            assert_eq!(cisc_chassis(model).machine.main_store, mb, "{model:?}");
            assert!(model.takes_main_store(mb), "{model:?}");
        }
        assert_eq!(CiscModel::A02.main_store_bounds(), (8, 2040));
        assert!(!CiscModel::A02.takes_main_store(7) && !CiscModel::A02.takes_main_store(2041));
        for mb in [8, 12, 16, 20, 24, 32, 36, 64, 128, 256, 300, 512, 1280, 1536, 1792, 2040] {
            assert!(CiscModel::A02.takes_main_store(mb), "{mb}");
            let mut c = cisc_chassis(CiscModel::F02);
            c.machine.main_store = mb;
            assert!(validate(&c).is_ok(), "{mb}");
        }
        let refusal = |model: CiscModel, mb| model.main_store_refusal(mb).unwrap();
        assert_eq!(CiscModel::A02.main_store_refusal(32), None);
        // above the largest: the largest is named
        for mb in [2041, 2047, 2048, 4096] {
            assert_eq!(refusal(CiscModel::A02, mb), format!("{mb} MB: the A02 takes at most 2040 MB of main store"));
        }
        assert_eq!(refusal(CiscModel::F02, 4), "4 MB: the F02 takes at least 8 MB of main store");
        // a size no cards present: the nearest sizes below and above
        assert_eq!(
            refusal(CiscModel::A02, 37),
            "37 MB: the A02 cannot present it -- main store is 1 to 8 main-storage cards of one size, whole MB, of at most 32 MB each up to 256 MB \
             and of at most 256 MB each above; the nearest sizes are 36 or 38 MB"
        );
        assert!(refusal(CiscModel::A02, 257).ends_with("the nearest sizes are 256 or 258 MB"));
        assert!(refusal(CiscModel::A02, 2039).ends_with("the nearest sizes are 2032 or 2040 MB"));
        // the V2 models keep their sizes
        assert_eq!(refusal(CiscModel::F04, 10), "10 MB: the F04 takes 8, 12, 16 MB of main store; the nearest sizes are 8 or 12 MB");
        assert_eq!(refusal(CiscModel::D02, 32), "32 MB: the D02 takes at most 16 MB of main store");
        assert_eq!(refusal(CiscModel::D02, 2), "2 MB: the D02 takes at least 4 MB of main store");
        // the B10 keeps every whole MB from 4 to 255, presented as one entry, not as cards
        assert_eq!(cisc_chassis(CiscModel::B10).machine.main_store, 8);
        assert_eq!(CiscModel::B10.main_store_bounds(), (4, 255));
        for mb in [4, 16, 17, 37, 41, 255] {
            assert!(CiscModel::B10.takes_main_store(mb), "the B10 at {mb} MB");
            let l = CiscModel::B10.main_store_cards(mb).unwrap();
            assert_eq!((l.cards, i64::from(l.card_mb), l.storage_type), (1, mb, 0x00), "the B10 at {mb} MB");
        }
        assert_eq!(CiscModel::A02.main_store_cards(37), None);
        assert_eq!(refusal(CiscModel::B10, 256), "256 MB: the B10 takes at most 255 MB of main store");
        assert_eq!(refusal(CiscModel::B10, 3), "3 MB: the B10 takes at least 4 MB of main store");
        let mut c = cisc_chassis(CiscModel::A02);
        c.machine.main_store = 3000;
        assert_eq!(validate(&c).unwrap_err().0, "[machine] main_store = 3000 MB: the A02 takes at most 2040 MB of main store");
    }

    /// A dual-drive feature in B10 location 1 uses positions 1 and 5;
    /// positions 2 and 3 can hold the older single-drive units.
    #[test]
    fn b10_accepts_mixed_dasd_with_a_gap_in_mfiop_positions() {
        let mut c = cisc_chassis(CiscModel::B10);
        c.machine.main_store = 16;
        c.disk_units = [(1, "6105", "020"), (2, "6100", "015"), (3, "6100", "015"), (5, "6105", "020")]
            .into_iter()
            .map(|(number, ccin, model)| DiskUnit {
                number,
                part: Part::new(ccin, model, &disk_unit_serial(number)),
                image: format!("storage/dasd{number}.img"),
                load_source: number == 1,
            })
            .collect();
        validate(&c).unwrap();
        let roundtrip = parse(&emit(&c, None)).unwrap();
        assert_eq!(roundtrip.disk_units, c.disk_units);
        validate(&roundtrip).unwrap();
    }

    /// The tape unit is a feature of the 9402, not of its model: a V2R3 system saved on a 6343
    /// (the F04's) restores onto an A02 only when the A02 holds a 6343 too (with a 6335 the OS
    /// install finds no tape unit).  Any unit of the table validates on any model; a unit the
    /// MFIOP does not hold is refused, the table named.
    #[test]
    fn a_cisc_model_takes_any_tape_unit_the_mfiop_holds() {
        for model in CiscModel::ALL {
            for (u, m) in CISC_TAPE_UNITS {
                let mut c = cisc_chassis(model);
                c.tape = Some(Part::new(u, m, "0000000"));
                assert!(validate(&c).is_ok(), "{model:?} with a {u}-{m}");
            }
            let mut c = cisc_chassis(model);
            c.tape = Some(Part::new("6380", "001", "0000000"));
            let e = validate(&c).unwrap_err().0;
            assert!(e.contains("[tape] type") && e.contains("6335-001, 6341-001, 6343-001, 6378-001"), "{model:?}: {e}");
            c.tape = None;
            assert!(validate(&c).is_err(), "{model:?} without a tape unit");
        }
        let text = emit(&a02_chassis(), None).replace("type = \"6335-001\"", "type = \"6378-001\"");
        let c = parse(&text).unwrap();
        assert_eq!(c.tape.as_ref().map(|t| t.type_text()), Some("6378-001".to_string()));
        assert!(validate(&c).is_ok(), "an A02 declared with a 6378-001");
        let text = emit(&a02_chassis(), None).replace("type = \"6335-001\"", "type = \"6343-001\"");
        let c = parse(&text).unwrap();
        assert_eq!(c.tape.as_ref().map(|t| t.type_text()), Some("6343-001".to_string()));
        assert!(validate(&c).is_ok(), "an A02 declared with the F04's 6343");
    }

    /// Each CISC model specifies its MFIOP tape bus position: position 00 for existing
    /// A02/F02/F04/D02/B10 models and position 07 for 917B-based models (Model 200).
    #[test]
    fn every_cisc_model_declares_its_mfiop_tape_bus_position() {
        use solstice_machine_impi::mfiop::{P03_TAPE_POSITION, TAPE_POSITION};
        for model in [CiscModel::A02, CiscModel::F02, CiscModel::F04, CiscModel::D02, CiscModel::B10] {
            assert_eq!(model.tape_position(), TAPE_POSITION, "{}", model.name());
            assert_eq!(cisc_tape_position(model.name()), TAPE_POSITION, "{}", model.name());
        }
        assert_eq!(CiscModel::M200.tape_position(), P03_TAPE_POSITION);
        assert_eq!(cisc_tape_position("200"), P03_TAPE_POSITION);
        assert_eq!(cisc_tape_position(" 200"), P03_TAPE_POSITION);
    }

    #[test]
    fn portable_chassis_and_f04_feature_validate() {
        let mut f04 = cisc_chassis(CiscModel::F04);
        assert_eq!(f04.machine.feature, "2584");
        f04.machine.feature = "2534".into();
        assert_eq!(parse(&emit(&f04, None)).unwrap().machine.feature, "2534");
        f04.machine.feature = "2031".into();
        assert!(validate(&f04).is_err());
        let mut f02 = cisc_chassis(CiscModel::F02);
        f02.machine.feature = "2534".into();
        assert!(validate(&f02).is_err());

        for (model, feature, lookup, lid, pos) in [
            (CiscModel::P02, "2583", "F04", 0x8180_00E1, 0),
            (CiscModel::P03, "2031", "00E", 0x8480_0015, 7),
        ] {
            let c = cisc_chassis(model);
            assert_eq!(CiscModel::of(model.name()), Some(model));
            assert_eq!(model.machine_type(), "9401");
            assert_eq!(model.pseudomodel(), Some(lookup));
            assert_eq!(model.control_store_load(), Some(lid));
            assert_eq!(model.tape_position(), pos);
            let mut roundtrip = parse(&emit(&c, None)).unwrap();
            assert_eq!(roundtrip.machine.model, model.name());
            assert_eq!(roundtrip.machine.feature, feature);
            roundtrip.machine.feature = "2584".into();
            assert!(validate(&roundtrip).is_err());
        }
        assert!(!CiscModel::P02.takes_main_store(12));
    }

    /// Model 200 (9404-200 feature 2030) validates its authentic hardware bounds, multi-disk
    /// layouts, and refuses mismatched features, out-of-spec memory, position-07 disk collisions,
    /// B10-only `[mfiop]`, and unsupported devices.
    #[test]
    fn model_200_validates_defaults_bounds_multi_disk_and_position_07_tape_collision() {
        use solstice_machine_impi::twinax_card::CardKind;
        assert_eq!(CiscModel::of("200"), Some(CiscModel::M200));
        assert_eq!(CiscModel::of(" 200"), Some(CiscModel::M200));
        assert_eq!(CiscModel::M200.machine_type(), "9404");
        assert_eq!(CiscModel::M200.sp_model(), " 200");
        assert_eq!(CiscModel::M200.pseudomodel(), Some("00B"));
        assert_eq!(CiscModel::M200.feature(), "2030");
        assert_eq!(CiscModel::M200.control_store_load(), Some(0x8480_0030));
        assert_eq!(CiscModel::M200.mfiop(), ("917B", "001"));
        assert_eq!(CiscModel::M200.sp_ipl_system_package(), Some(0x70));
        for model in [CiscModel::A02, CiscModel::F02, CiscModel::F04, CiscModel::D02, CiscModel::B10] {
            assert_eq!(model.sp_ipl_system_package(), None, "{}", model.name());
        }
        assert_eq!(CiscModel::M200.workstation(), ("2661", "001"));
        assert_eq!(CiscModel::M200.twinax_card(), Some(CardKind::C2661));
        assert_eq!(CiscModel::M200.disk(), ("6606", "030", "0000001"));
        assert_eq!(CiscModel::M200.tape(), ("6378", "001", "0000000"));
        assert_eq!(CiscModel::M200.lan_card(), LanCard::C2617);
        assert_eq!(CiscModel::M200.default_main_store(), 16);
        assert_eq!(CiscModel::M200.main_store_bounds(), (8, 24));
        assert!(!CiscModel::M200.asks_for_model_unique_tape());

        let base = cisc_chassis(CiscModel::M200);
        assert_eq!(base.machine.image, ImageKind::CiscV3r2Tape);
        assert_eq!(parse(&emit(&base, None)).unwrap().machine.model, "200");
        validate(&parse(&emit(&base, None)).unwrap()).unwrap();

        // Hardware main-store sizes: 8, 16, 24 MB accepted; anything else refused clearly.
        for mb in [8, 16, 24] {
            let mut c = base.clone();
            c.machine.main_store = mb;
            assert!(CiscModel::M200.takes_main_store(mb), "{mb} MB");
            validate(&c).unwrap();
        }
        for (mb, want) in [
            (4, "4 MB: the 200 takes at least 8 MB of main store"),
            (12, "12 MB: the 200 takes 8, 16, 24 MB of main store; the nearest sizes are 8 or 16 MB"),
            (20, "20 MB: the 200 takes 8, 16, 24 MB of main store; the nearest sizes are 16 or 24 MB"),
            (32, "32 MB: the 200 takes at most 24 MB of main store"),
        ] {
            let mut c = base.clone();
            c.machine.main_store = mb;
            assert_eq!(validate(&c).unwrap_err().0, format!("[machine] main_store = {want}"));
        }

        // Valid multi-disk layouts (6602-030, 6606-030, 6607-030) on non-tape positions.
        let mut multi = base.clone();
        multi.disk_units = [
            (1, "6606", "030"),
            (2, "6602", "030"),
            (3, "6607", "030"),
            (4, "6606", "030"),
            (8, "6607", "030"),
        ]
        .into_iter()
        .map(|(number, ccin, model)| DiskUnit {
            number,
            part: Part::new(ccin, model, &disk_unit_serial(number)),
            image: dasd_image_file(number),
            load_source: number == 1,
        })
        .collect();
        validate(&multi).unwrap();
        let rt = parse(&emit(&multi, None)).unwrap();
        assert_eq!(rt.disk_units, multi.disk_units);
        validate(&rt).unwrap();

        // [disk_unit.7] collides with the 917B MFIOP's position-07 tape drive.
        let mut collides = base.clone();
        collides.disk_units.push(DiskUnit {
            number: 7,
            part: Part::new("6606", "030", &disk_unit_serial(7)),
            image: dasd_image_file(7),
            load_source: false,
        });
        let err = validate(&collides).unwrap_err().0;
        assert_eq!(err, "[disk_unit.7]: position 07 on the 200's MFIOP is the tape unit's (key 07000000)");

        // Mismatched feature, B10-only [mfiop], and unsupported devices are refused clearly.
        let mut bad_feat = base.clone();
        bad_feat.machine.feature = "2584".into();
        assert_eq!(validate(&bad_feat).unwrap_err().0, "[machine] feature = \"2584\": the 200's processor feature is 2030");

        let with_mfiop = format!("{}[mfiop]\ncode = \"own\"\n", emit(&base, None));
        let err = parse(&with_mfiop).and_then(|c| validate(&c)).unwrap_err().0;
        assert!(err.contains("[mfiop]") && err.contains("B10") && err.contains("200"), "{err}");

        let mut bad_disk = base.clone();
        bad_disk.disk_units[0].part = Part::new("6718", "050", "0000001");
        assert!(validate(&bad_disk).unwrap_err().0.contains("[disk_unit.1] type = \"6718-050\""));

        let mut bad_opt = base.clone();
        bad_opt.optical = Some(Part::new("6320", "002", ""));
        assert!(validate(&bad_opt).unwrap_err().0.starts_with("[optical]"));
    }

    /// The A02 is the CISC default; the F02 keeps its own row, read by its model.
    #[test]
    fn the_cisc_default_is_the_a02_and_the_f02_stays() {
        assert_eq!((CiscModel::DEFAULT.name(), CiscModel::DEFAULT.feature()), ("A02", "25A0"));
        assert_eq!(a02_chassis().origin.as_deref(), Some(CiscModel::A02.origin()));
        let f = f02_chassis();
        assert_eq!((f.machine.model.as_str(), f.machine.feature.as_str(), f.origin.as_deref()), ("F02", "2584", Some(CiscModel::F02.origin())));
        assert!(validate(&a02_chassis()).is_ok() && validate(&f).is_ok());
    }

    /// Each CISC model declares its own 4-character machine type and exact 4-character SP VPD
    /// model field, preserving leading-space alignment such as `" 200"`.
    #[test]
    fn every_cisc_model_declares_its_machine_type_and_four_character_sp_model() {
        for (model, want_type, want_sp) in [
            (CiscModel::A02, "9402", "A02 "),
            (CiscModel::F02, "9402", "F02 "),
            (CiscModel::F04, "9402", "F04 "),
            (CiscModel::P02, "9401", "P02 "),
            (CiscModel::P03, "9401", "P03 "),
            (CiscModel::D02, "9402", "D02 "),
            (CiscModel::B10, "9402", "B10 "),
            (CiscModel::M200, "9404", " 200"),
        ] {
            assert_eq!(model.machine_type().len(), 4);
            assert_eq!(model.sp_model().len(), 4);
            assert_eq!(model.machine_type(), want_type, "{}", model.name());
            assert_eq!(model.sp_model(), want_sp, "{}", model.name());
            assert_eq!(cisc_machine_type(model.name()), want_type);
            assert_eq!(cisc_sp_model(model.name()), want_sp);
        }
        assert_eq!(cisc_machine_type(" 200"), "9404");
        assert_eq!(cisc_machine_type("200"), "9404");
        assert_eq!(cisc_sp_model(" 200"), " 200");
        assert_eq!(cisc_sp_model("200"), " 200");
    }

    /// `[debug] on_fatal` is `stop` or `debugger`, `stop` when absent, and written back as read.
    #[test]
    fn debug_on_fatal_is_stop_or_debugger() {
        let base = emit(&a02_chassis(), None);
        assert_eq!(parse(&base).unwrap().debug.on_fatal, "stop");
        let c = parse(&format!("{base}[debug]\non_fatal = \"debugger\"\n")).unwrap();
        assert_eq!(c.debug.on_fatal, "debugger");
        assert!(validate(&c).is_ok(), "{:?}", validate(&c));
        assert_eq!(parse(&emit(&c, None)).unwrap().debug.on_fatal, "debugger", "written back");
        let e = parse(&format!("{base}[debug]\non_fatal = \"pause\"\n")).unwrap_err();
        assert!(e.0.contains("on_fatal"), "{}", e.0);
    }

    /// A RISC model takes a 2617 as a LAN IOP of its own, under the hardware environment: its
    /// resources are not the IOP's.
    #[test]
    fn a_risc_model_takes_a_2617_as_a_lan_iop_of_its_own_under_the_hardware_environment() {
        let base = emit(&default_chassis(), None);
        let hardware = base.replacen("[machine]\n", "[machine]\nenvironment = \"hardware\"\n", 1);
        let c = parse(&format!("{hardware}[lan]\ntype = \"2617-001\"\ntap = \"sol1\"\n")).unwrap();
        assert!(validate(&c).is_ok(), "{:?}", validate(&c));
        assert!(c.lan.as_ref().unwrap().is_lan_iop());
        let t = c.topology_declaration().unwrap();
        assert!(!t.units.iter().any(|u| matches!(u.role, Role::LanAdapter | Role::LanPort)), "the IOP's table names none of the 2617's resources");
        let e = parse(&format!("{base}[lan]\ntype = \"2617-001\"\ntap = \"\"\n")).and_then(|c| validate(&c)).unwrap_err();
        assert!(e.0.contains("environment = \"hardware\""), "{}", e.0);
        // the 2723 stays an adapter and its port under the IOP
        let c = parse(&format!("{hardware}[lan]\ntype = \"2723-001\"\ntap = \"\"\n")).unwrap();
        assert!(!c.lan.as_ref().unwrap().is_lan_iop());
        assert!(c.topology_declaration().unwrap().units.iter().any(|u| u.role == Role::LanPort));
    }

    /// A CISC model takes a LAN card only as a 2617 LAN IOP.
    #[test]
    fn a_cisc_model_takes_a_2617_lan_iop_and_no_other_lan_card() {
        let with = |ty: &str| format!("{}[lan]\ntype = \"{ty}\"\ntap = \"\"\n", emit(&a02_chassis(), None));
        let c = parse(&with("2617-001")).unwrap();
        assert!(validate(&c).is_ok(), "{:?}", validate(&c));
        let e = parse(&with("2723-001")).and_then(|c| validate(&c)).unwrap_err();
        assert!(e.0.contains("a 2617-001") && e.0.contains("a 2625-001"), "{}", e.0);
        let wired = with("2617-001").replace("tap = \"\"", "tap = \"sol3\"");
        let c = parse(&wired).unwrap();
        assert!(validate(&c).is_ok(), "{:?}", validate(&c));
        assert_eq!(c.lan.as_ref().and_then(|l| l.tap.as_deref()), Some("sol3"));
    }

    /// `[mfiop] code` is a B10's: its two spellings read and write back; another model refuses it.
    #[test]
    fn mfiop_code_is_the_b10_s() {
        let with = |c: &ChassisConfig, code: &str| format!("{}[mfiop]\ncode = \"{code}\"\n", emit(c, None));
        let b10 = cisc_chassis(CiscModel::B10);
        for code in MfiopCode::ALL {
            let c = parse(&with(&b10, code.name())).unwrap();
            assert!(validate(&c).is_ok(), "{:?}", validate(&c));
            assert_eq!(c.mfiop, Some(MfiopSection { code, rom: MfiopRom::StandIn, panel: MfiopPanel::StandIn, rate: MFIOP_RATE, line_speed: MFIOP_LINE_SPEED, line: None }));
            assert_eq!(parse(&emit(&c, None)).unwrap().mfiop, c.mfiop, "written back");
        }
        assert_eq!(parse(&emit(&b10, None)).unwrap().mfiop, None, "undeclared");
        // its ROM: the stand-in undeclared; an image read and written back, on the card's own code only
        let on_image = parse(&format!("{}[mfiop]\ncode = \"own\"\nrom = \"image\"\n", emit(&b10, None))).unwrap();
        assert_eq!(on_image.mfiop.map(|m| m.rom), Some(MfiopRom::Image));
        assert_eq!(parse(&emit(&on_image, None)).unwrap().mfiop, on_image.mfiop, "written back");
        let no_rom_runs = parse(&format!("{}[mfiop]\ncode = \"stand-in\"\nrom = \"image\"\n", emit(&b10, None)));
        assert!(no_rom_runs.unwrap_err().0.contains("code = \"own\""));
        for no_code in ["", "rate = 8\n"] {
            let e = parse(&format!("{}[mfiop]\n{no_code}", emit(&b10, None))).unwrap_err().0;
            assert!(e.contains("code is required"), "{e}");
        }
        assert!(parse(&format!("{}[mfiop]\ncode = \"own\"\nrom = \"mine\"\n", emit(&b10, None))).is_err());
        // its panel: the same two, the same way
        let on_firmware = parse(&format!("{}[mfiop]\ncode = \"own\"\npanel = \"image\"\n", emit(&b10, None))).unwrap();
        assert_eq!(on_firmware.mfiop.map(|m| (m.panel, m.rom)), Some((MfiopPanel::Image, MfiopRom::StandIn)));
        assert_eq!(parse(&emit(&on_firmware, None)).unwrap().mfiop, on_firmware.mfiop, "written back");
        let no_panel_runs = parse(&format!("{}[mfiop]\ncode = \"stand-in\"\npanel = \"image\"\n", emit(&b10, None)));
        assert!(no_panel_runs.unwrap_err().0.contains("code = \"own\""));
        let a02 = parse(&with(&a02_chassis(), "own")).and_then(|c| validate(&c));
        assert!(a02.unwrap_err().0.contains("B10"));
        assert!(parse(&with(&b10, "mine")).is_err());
        // its rate: read and written back; outside 1 to 16 refused
        let rated = |r: &str| parse(&format!("{}[mfiop]\ncode = \"own\"\nrate = {r}\n", emit(&b10, None)));
        let c = rated("8").unwrap();
        assert_eq!(c.mfiop.map(|m| m.rate), Some(8));
        assert_eq!(parse(&emit(&c, None)).unwrap().mfiop, c.mfiop, "written back");
        assert!(rated("0").is_err() && rated("17").is_err() && rated("\"fast\"").is_err());
        // its line's speed: read and written back on the card's own code; outside 600 to 19200
        // refused, and so is any on the stand-ins (the card has no line there)
        let speed = |code: &str, s: &str| parse(&format!("{}[mfiop]\ncode = \"{code}\"\nline_speed = {s}\n", emit(&b10, None)));
        let c = speed("own", "2400").unwrap();
        assert_eq!(c.mfiop.map(|m| m.line_speed), Some(2400));
        assert_eq!(parse(&emit(&c, None)).unwrap().mfiop, c.mfiop, "written back");
        assert!(speed("own", "300").is_err() && speed("own", "56000").is_err());
        assert!(speed("stand-in", "9600").unwrap_err().0.contains("code = \"own\""));
        // its line's far end: read and written back on the card's own code
        let line = |code: &str, s: &str| parse(&format!("{}[mfiop]\ncode = \"{code}\"\nline = \"{s}\"\n", emit(&b10, None)));
        assert_eq!(line("own", "").unwrap().mfiop.and_then(|m| m.line), None);
        let c = line("own", "udp 0.0.0.0:24001 192.0.2.7:24002").unwrap();
        assert_eq!(c.mfiop.and_then(|m| m.line), Some(LineEnd::Udp(MfiopLine { local: "0.0.0.0:24001".parse().unwrap(), peer: Some("192.0.2.7:24002".parse().unwrap()) })));
        assert_eq!(parse(&emit(&c, None)).unwrap().mfiop, c.mfiop, "written back");
        let c = line("own", "udp 127.0.0.1:24001").unwrap();
        assert_eq!(c.mfiop.and_then(|m| m.line), Some(LineEnd::Udp(MfiopLine { local: "127.0.0.1:24001".parse().unwrap(), peer: None })));
        assert_eq!(parse(&emit(&c, None)).unwrap().mfiop, c.mfiop, "written back");
        assert!(line("own", "udp").is_err() && line("own", "udp 1.2.3.4:5 6.7.8.9:10 extra").is_err() && line("own", "udp 1.2.3.4:5 there").is_err());
        // the TCP forms are gone: the line is a pseudowire over UDP only
        assert!(line("own", "dial 5551234").is_err() && line("own", "listen 127.0.0.1:23711").is_err() && line("own", "connect 127.0.0.1:23711").is_err());
        assert!(line("stand-in", "udp 127.0.0.1:24001").unwrap_err().0.contains("code = \"own\""));
    }

    /// A CISC model takes OS/400 V2's 2625 as its LAN IOP too; a RISC model does not.
    #[test]
    fn a_cisc_model_takes_a_2625_and_a_risc_model_does_not() {
        let c = parse(&format!("{}[lan]\ntype = \"2625-001\"\ntap = \"\"\n", emit(&a02_chassis(), None))).unwrap();
        assert!(validate(&c).is_ok(), "{:?}", validate(&c));
        assert_eq!(c.lan.as_ref().and_then(|l| l.lan_iop()), Some(LanCard::C2625));
        let hardware = emit(&default_chassis(), None).replacen("[machine]\n", "[machine]\nenvironment = \"hardware\"\n", 1);
        let e = parse(&format!("{hardware}[lan]\ntype = \"2625-001\"\ntap = \"\"\n")).and_then(|c| validate(&c)).unwrap_err();
        assert!(e.0.contains("OS/400 V2"), "{}", e.0);
    }

    /// `[lan] code`: a 2617 runs the emulator's port unless the declaration says its own code;
    /// the key is written only when it does, and a card that is not a CISC 2617 has no own code.
    #[test]
    fn a_2617_runs_its_own_code_when_the_declaration_says_so() {
        let with = |more: &str| format!("{}[lan]\ntype = \"2617-001\"\ntap = \"\"\n{more}", emit(&a02_chassis(), None));
        let c = parse(&with("")).unwrap();
        assert_eq!(c.lan.as_ref().map(|l| l.code), Some(LanCode::StandIn));
        assert!(!emit(&c, None).contains("code ="), "the default is not written");
        let c = parse(&with("code = \"own\"\n")).unwrap();
        assert!(validate(&c).is_ok(), "{:?}", validate(&c));
        assert_eq!(c.lan.as_ref().map(|l| l.code), Some(LanCode::Own));
        assert!(emit(&c, None).contains("code = \"own\""));
        let e = parse(&with("code = \"rom\"\n")).unwrap_err();
        assert!(e.0.contains("stand-in, own"), "{}", e.0);
        // the ROM is the 2617's: a 2625 runs the emulator's port only
        let v2 = format!("{}[lan]\ntype = \"2625-001\"\ntap = \"\"\ncode = \"own\"\n", emit(&a02_chassis(), None));
        let e = parse(&v2).and_then(|c| validate(&c)).unwrap_err();
        assert!(e.0.contains("the 2617's ROM") && e.0.contains("2625"), "{}", e.0);
    }

    /// The 2617's wire is declared as the RISC adapter's is, on a CISC or a RISC model: a vmnet
    /// mode (macOS; on Windows a mode's TAP interface) is taken with the same rules, and a
    /// mode's rule still applies (TAP keys refused beside a mode, a guest address required).
    #[test]
    fn a_2617_takes_the_host_wire_modes_the_adapter_takes() {
        let host_only = "mode = \"host-only\"\nnetwork_id = \"6f1d0c2a-2617-4c15-9a3e-000000000003\"\nhost_address = \"10.99.3.1/24\"\nguest_address = \"10.99.3.2\"\n";
        let cisc = format!("{}[lan]\ntype = \"2617-001\"\n{host_only}", emit(&a02_chassis(), None));
        let c = parse(&cisc).unwrap();
        assert!(validate(&c).is_ok(), "{:?}", validate(&c));
        assert_eq!(c.lan.as_ref().map(|l| l.mode), Some(LanMode::HostOnly));
        let risc = emit(&default_chassis(), None).replacen("[machine]\n", "[machine]\nenvironment = \"hardware\"\n", 1);
        let c = parse(&format!("{risc}[lan]\ntype = \"2617-001\"\n{host_only}")).unwrap();
        assert!(validate(&c).is_ok(), "{:?}", validate(&c));
        let e = parse(&format!("{cisc}tap = \"sol3\"\n")).and_then(|c| validate(&c)).unwrap_err();
        assert!(e.0.contains("tap/create are Linux TAP settings"), "{}", e.0);
        let e = parse(&cisc.replace("guest_address = \"10.99.3.2\"\n", "")).and_then(|c| validate(&c)).unwrap_err();
        assert!(e.0.contains("[lan] guest_address"), "{}", e.0);
    }

    /// A CISC model's declaration that leaves out `[machine] image` is the CISC machine: the
    /// model says it (before, it validated as a RISC machine of an unknown model).
    #[test]
    fn a_cisc_model_without_an_image_key_is_the_cisc_machine() {
        let text = emit(&a02_chassis(), None);
        let without: String = text.lines().filter(|l| !l.trim_start().starts_with("image = \"cisc")).map(|l| format!("{l}\n")).collect();
        assert_ne!(text, without, "the emitted A02 names its image");
        let c = parse(&without).unwrap();
        assert_eq!(c.machine.image, ImageKind::CiscV3r2Tape);
        assert!(validate(&c).is_ok());
    }

    #[test]
    fn a_machine_without_a_console_is_a_declaration() {
        let mut none = default_chassis();
        none.stations.clear();
        let c = parse(&emit(&none, None)).unwrap();
        assert!(c.stations.is_empty());
        let one = format!("{}[station.\"1.0\"]\ndevice = \"3477-FC\"\nport = 2411\n", emit(&none, None));
        assert_eq!(parse(&one).unwrap().stations.len(), 1);
        // the built-in chassis's console reads back as it was declared
        assert_eq!(parse(&emit(&default_chassis(), None)).unwrap().stations, [default_console()]);
        assert_eq!(parse(&emit(&f02_chassis(), None)).unwrap().stations, [default_console()]);
        assert_eq!(parse(&emit(&a02_chassis(), None)).unwrap().stations, [default_console()]);
    }

    #[test]
    fn a_disk_unit_is_keyed_by_its_number_and_the_tape_may_have_a_blank_ccin() {
        let base = emit(&default_chassis(), None).replace("type = \"6380-001\"", "type = \"-001\"");
        let c = parse(&format!("{base}[disk_unit.5]\ntype = \"6607-050\"\nimage = \"dasd4.qcow2\"\n")).unwrap();
        let disks: Vec<(u32, String)> = c.units().iter().filter(|u| u.role == Role::Dasd).map(|u| (u.key.0, u.serial.clone())).collect();
        assert_eq!(disks, [(0x0101_0000, "1000001".to_string()), (0x0105_0000, "1000005".to_string())]);
        assert_eq!(c.tape.as_ref().map(|t| (t.ccin.as_str(), t.model.as_str())), Some(("", "001")));
        assert!(emit(&c, None).contains("[tape]\ntype = \"-001\""));
    }

    #[test]
    fn the_schema_lists_every_key_once() {
        let names: Vec<String> = fields().map(|f| format!("{}.{}", f.table, f.name)).collect();
        let unique: BTreeSet<&String> = names.iter().collect();
        assert_eq!(unique.len(), names.len());
        assert!(schema_text(true).starts_with("| table | key | default | meaning |"));
        for t in SECTIONS {
            assert!(!table_keys(t).is_empty(), "{t}");
        }
    }

    #[test]
    fn the_listen_addresses_are_this_host_only_by_default_and_any_ip_addresses_else() {
        let ips = |list: &[&str]| list.iter().map(|a| a.parse::<IpAddr>().unwrap()).collect::<Vec<_>>();
        assert_eq!(default_chassis().listen, Listen { addresses: ips(&["127.0.0.1"]), control_port: 0 });
        let base = emit(&default_chassis(), None);
        assert_eq!(parse(&base).unwrap().listen, Listen::default());
        let line = "\naddresses = [\"127.0.0.1\"]";
        assert!(base.contains(line), "the default is written: {base}");
        let declared = |list: &str| parse(&base.replacen(line, &format!("\naddresses = {list}"), 1));
        for list in [&["0.0.0.0"][..], &["192.168.1.20"], &["::"], &["::1"], &["127.0.0.1", "::1"], &["0.0.0.0", "::1"], &["127.0.0.1", "192.168.1.20"]] {
            let spelled = format!("[{}]", list.iter().map(|a| format!("\"{a}\"")).collect::<Vec<_>>().join(", "));
            assert_eq!(declared(&spelled).unwrap().listen.addresses, ips(list), "{spelled}");
        }
        for (list, want) in [
            ("[\"localhost\"]", "[listen] addresses: 'localhost': an IP address this host listens on"),
            ("[\"0.0.0.0:2323\"]", "[listen] addresses: '0.0.0.0:2323': an IP address"),
            ("[\"192.168.1.300\"]", "[listen] addresses: '192.168.1.300': an IP address"),
            ("[]", "[listen] addresses = []: want at least one IP address"),
            ("[\"127.0.0.1\", \"127.0.0.1\"]", "[listen] addresses: \"127.0.0.1\" is named twice"),
            ("[\"0.0.0.0\", \"192.168.1.20\"]", "[listen] addresses: \"0.0.0.0\" is every interface's, so \"192.168.1.20\" beside it is bound already"),
            ("[\"::1\", \"::\"]", "[listen] addresses: \"::\" is every interface's, so \"::1\" beside it is bound already"),
            ("[\"::\", \"127.0.0.1\"]", "[listen] addresses: \"::\" is every interface's, so \"127.0.0.1\""),
            ("\"127.0.0.1\"", "[listen]: addresses = '127.0.0.1': want an array of text"),
            ("[0]", "[listen]: addresses: 0: want text"),
        ] {
            let e = declared(list).unwrap_err().0;
            assert!(e.contains(want), "{list}: {e}");
        }
        // the control socket's port, and a station on it
        let with_port = |p: &str| parse(&base.replacen(line, &format!("{line}\ncontrol_port = {p}"), 1));
        assert_eq!(with_port("9600").unwrap().listen.control_port, 9600);
        assert!(with_port("70000").unwrap_err().0.contains("[listen] control_port = 70000: want a TCP port"));
        // the built-in console listens on 2323
        let station = base.replacen(line, &format!("{line}\ncontrol_port = 2323"), 1);
        assert!(parse(&station).unwrap_err().0.contains("port 2323: the control socket's port ([listen] control_port)"));
    }

    #[test]
    fn a_disk_unit_is_numbered_1_to_126() {
        let base = emit(&default_chassis(), None);
        let with = |n: &str| parse(&format!("{base}\n[disk_unit.{n}]\ntype = \"6607-050\"\nimage = \"d{n}.img\"\n"));
        let c = with("126").unwrap();
        let last = c.disk_units.iter().find(|u| u.number == 126).unwrap();
        assert_eq!((last.key(), last.part.serial.as_str()), (UnitKey(0x017E_0000), "1000126"), "the last unit number, 7E");
        for n in ["127", "128", "254", "255", "0", "01", "x"] {
            let e = with(n).unwrap_err().0;
            assert!(
                e.starts_with(&format!(
                    "[disk_unit.{n}]: N is the unit's number on the disk controller, 1..126 (its key 0x01NN0000, NN 01 to 7E"
                )),
                "{n}: {e}"
            );
        }
    }

    #[test]
    fn a_chassis_with_a_disk_unit_keyed_7f_is_refused_by_name() {
        // a chassis built past the file's own check of N: the bus check names the unit
        let mut c = default_chassis();
        c.disk_units.push(DiskUnit { number: 127, part: Part::new("6607", "050", "1000127"), image: dasd_image_file(127), load_source: false });
        let e = validate(&c).unwrap_err().0;
        assert!(e.starts_with("the bus: [disk_unit.127]: key 0x017f0000: its second byte, 0x7f, is the unit's device number"), "{e}");
    }
}

//! `solstice <command>`: the commands, given their parsed arguments.
//!
//! ```text
//!     init    DIR [--chassis CHASSIS.toml] [--serial PP-SSSSS] [--unique-id HEX12 [--any-unique-id]]
//!             [--factory-blank] [--factory-from TAP] [EDITS...] [--force]
//!             Make a machine: the directory DIR holds its declaration (chassis.toml: the built-in
//!             reference 9401-150 -- one 6607-050 disk unit, a 3179-2 console at 0.0 on TN5250 port
//!             2323, a 3812-1 printer at 3.0 -- or the file --chassis names, with the EDITS made;
//!             its first key is the machine format), its storage -- a blank DASD image of each disk
//!             unit (storage/dasd0.qcow2 for unit 1, storage/dasd1.qcow2 for unit 2, ...: qcow2,
//!             formatted, not yet initialized) and the service processor's non-volatile store
//!             (storage/sp-nvram.json: the serial number and system unique ID; from then on, the
//!             records the system writes to it) -- and the cache for decompressed discs.  A
//!             machine leaves the factory with its serial number and unique ID set: each not given
//!             is chosen at random (serial 10-SSSSS; a unique ID the licensed internal code
//!             keeps).  A --unique-id it would not keep is refused unless --any-unique-id.
//!             --factory-blank leaves both blank, for the service tools to ask for at the first
//!             attended IPL; it takes neither --serial nor --unique-id.  A directory that is not
//!             empty is refused unless --force.  The CISC models (--model A02, F02, F04, D02, B10, 200, P02, P03) declare
//!             their own disk unit and tape unit and the same console.  The A02 is the CISC
//!             machine to declare: Restore LIC asks it for no model-unique LIC tape, so its blank
//!             load-source disk installs from the V3R2 install tape alone.  The F02: --factory-from TAP, the
//!             V3R2 install tape, makes its load-source disk the factory's (a DASD unit descriptor,
//!             the tape's segment directory, the install table's VPD record), so Restore LIC
//!             needs no model-unique LIC tape; without it the disk is blank.
//!     EDITS   [--model M] [--feature F] [--hardware-model M] [--main-store MB]
//!             [--environment simulator|hardware]
//!             [--disk-unit N=TYPE[-MODEL] ...] [--load-source N] [--station P.S=TYPE-MODEL:PORT ...]
//!             [--keymap C=mac|pc|FILE ...] [--printer P.S|C.P.A[=TYPE-MODEL] ...] [--ethernet TAP] [--listen A[,B...]] [--control-port N]
//!             [--remove-station P.S ...] [--remove-printer P.S|C.P.A ...] [--remove-disk-unit N ...]
//!             [--remove-tape] [--remove-ethernet] [--work-station-controller OU=WSC|WSCE ...]
//!             [--remove-work-station-controller OU|C ...]
//!             The changes to a declaration init and config make, in one order whatever the flags':
//!             the removals, the machine's own values, the disk units, the LAN card, the twinax
//!             devices.  --model and --feature replace the system unit's model and processor
//!             feature, --hardware-model the model whose system unit the hardware environment
//!             presents when it is not --model's ("" = --model's), --main-store its main store
//!             in MB (64 MB steps up to 512, 128 MB steps up to 1024, 256 MB steps up to 2048),
//!             --environment the firmware environment the licensed internal code runs under
//!             (hardware, experimental, unless named; simulator for V5R1 and V5R2, measured under
//!             it only).  --disk-unit adds disk unit N, or replaces the unit of that number
//!             (2=6718 or 2=6718-050: unit 2, a 6718; N is 1 to 126, and the order of the flags
//!             means nothing); the disk controller follows the set.  --load-source names the
//!             load-source unit by its number: the disk an A, B or C IPL reads; the unit that
//!             carries it already keeps it, one unit alone is it, and otherwise it is required.  A
//!             D install writes the disk the system picks (one that carries a licensed internal
//!             code, else unit 1).  --station declares a display of the catalog (3477-FC, 3179-2,
//!             ...) at twinax port P, switch setting S, served to a TN5250 client on PORT, in place
//!             of the device at that address; 0.0 is the console, which every built-in chassis
//!             declares (a 3179-2 on port 2323), and --remove-station 0.0 makes a machine with no
//!             console on the cable.  On a System/38 (--model S38), --station OU-UU=TYPE-MODEL:PORT
//!             declares a display station on the work station controller at transmit OU OU (hex),
//!             unit address UU (decimal: the xx of CPF's WSCADR(xxyyzz)), in place of the one at
//!             that address, and declares a WSCE at OU where none is (the basic WSC for a
//!             5251-1 or 5252-1, the 960-character displays only it takes); --remove-station OU-UU
//!             takes it off, --work-station-controller OU=WSC|WSCE declares the controller at OU or
//!             makes it the other kind (a WSC at 30, 70, B0 or F0 only), and
//!             --remove-work-station-controller OU takes a controller out with its displays.  --model S38 declares a WSCE at OU 30 and four 3179-2s at 30-00 to
//!             30-03 on ports 2324 to 2327.  On an A02 or F02, --station C.P.A[=TYPE-MODEL]:PORT
//!             declares a display (3179-2 unless named) on the cable of the 2661 twinax
//!             workstation controller at card position C (2..15), cable port P, station address A,
//!             drawn on a plain terminal (telnet) at PORT, and declares the 2661 where none is;
//!             --keymap C=mac|pc|FILE sets how its terminals read their keys.  At card position 2
//!             the 2661 takes the built-in workstation function's place and 2.0.0 is the console
//!             (the built-in function's devices are removed first: --remove-station 0.0).  --remove-station
//!             C.P.A takes a display off, the 2661 with its last, and
//!             --remove-work-station-controller C takes the 2661 out with its displays.
//!             --printer declares a printer (3812-1 unless named) whose jobs
//!             go into printers/P.S.  --ethernet declares the LAN card, wired to the host TAP
//!             interface TAP ("" = no wire).  --listen names the IP addresses every socket binds
//!             and --control-port the control socket's port ([listen]).  The --remove flags take a
//!             display, a printer, a disk unit (its image is left), the tape unit or the LAN card
//!             out.  Each is refused by the chassis's own rules, naming the flag, and a refusal
//!             changes nothing.
//!     init    DIR --blank-image N
//!             Make disk unit N's DASD image, which DIR's declaration names and which is missing,
//!             blank as init made it; nothing else in DIR is touched, and an image that exists is
//!             refused.
//!     info    DIR [--json] | IMAGE
//!             What the machine keeps, read without booting it: its declaration, each DASD image
//!             (size, bytes on the host, whether the licensed internal code has initialized it and
//!             the machine initialization status record the install wrote: when, from which copy,
//!             the keylock, the system name, the language feature; whether a running machine holds
//!             it), the service processor's store, the disc cache and the last session's stop.  Given a
//!             DASD image file, that image alone.  --json prints one JSON object for a program
//!             (a manager of machines): the run that holds the machine and its control port's
//!             addresses, the declaration, the identity, the sessions and the last stop.
//!     session DIR
//!             The directory of the machine's current session -- the run in progress, else the
//!             last one (DIR/sessions/current) -- as an absolute path on one line.  A directory
//!             with no machine, or a machine with no session yet, is refused.
//!     boot    DIR --ipl A|B|C|D --keyswitch M|N [--cdrom ISO] [--tape TAP]
//!             [--stop N] [--terminal operator|trace] [--no-panel]
//!             [--log-level quiet|verbose] [--wall-clock | --no-wall-clock] [--trace | --no-trace]
//!             [--bus-trace | --no-bus-trace] [--lan-trace silent|quiet|verbose]
//!             [--twinax-trace silent|quiet|verbose] [--show-hidden-input |
//!             --no-show-hidden-input]
//!             IPL the machine DIR is: its declaration and its DASD images come from the
//!             directory, and every log of the run goes into a session of its own,
//!             DIR/sessions/<start time>/ (DIR/sessions/current names it).  The IPL type and the keylock are
//!             the panel's, named on every boot: A or B the licensed internal code's copy of that
//!             name on the load-source disk unit; C its B copy, told the IPL is type C, so the system
//!             starts the interactive device exerciser in place of the dedicated service tools; D
//!             the install disc or a SAVSYS tape.  --cdrom and --tape are the media in the drives at
//!             power-on; a type D IPL reads the tape when a cartridge is loaded, else the optical
//!             drive.  A [log] flag applies to this boot only (the
//!             banner marks it "on the command line").  The CISC machine (`init --model A02`)
//!             IPLs type D from the V3R2 install tape; the operator selects its control panel
//!             function (`panel DIR cpfunction N`) and changes the cartridge (`media DIR --tape
//!             load TAP`) as the licensed internal code asks.
//!             The run's debugger is the machine file's [debug] table (`crate::debug::options`):
//!             without an endpoint there the run has none.
//!     plugin  DIR [the flags of boot but --ipl, --keyswitch]
//!             Apply power to the machine DIR is and IPL nothing: the service processor, the
//!             control panel and the displays' listeners come up and the machine stands by, the
//!             control panel as the service processor's store keeps it (as `init` left it: type
//!             D, manual; changed at the panel) and --cdrom and --tape what the drives hold.  `panel ... power on` starts an IPL; a power-off with no restart
//!             returns the machine to standby instead of ending the run.  A debugger client
//!             that attaches with a pause in standby holds the next IPL at its first instruction.
//!             With --resume the first power-on resumes the snapshot `init --from` left (the panel
//!             and the drives are the state's, so standby changes neither): a client attached
//!             with a pause holds it at the instruction the snapshot stood at.
//!     pluginpanel DIR [the flags of plugin]
//!     pluginpanel --boot DIR [the flags of boot]
//!             plugin with the front panel in its terminal, as `panel` draws it: the process is
//!             the machine and the terminal its panel, and the operator log goes only to the
//!             session's operator.log.  --boot takes the flags of boot and starts the IPL they name
//!             when power is applied; a power-off still returns the machine to standby.  `q` on
//!             the panel stops the machine (asking first while the processor has power) and
//!             leaves once the run has ended.  With no terminal the log goes to stdout.
//!     panel   DIR [--once | --raw | --window | --png FILE]
//!             The front panel of the machine running in DIR, in the terminal: the system
//!             reference code, the activity meters, the chassis; keys load and eject a disc or a
//!             tape and stop the run.  --once (or no terminal) prints one frame as plain text and
//!             exits; --raw copies what the control port says (one JSON object a line: the hello,
//!             the panel's PANEL|, ACT| and MACHINE| lines as events); --window
//!             draws the panel in a window (GTK 4, the host's), --png one frame of that window
//!             into a PNG file, with no display.
//!     panel   DIR keylock M|N | ipl-type A|B|C|D | ipl [A|B|C|D] [--keyswitch M|N] | power on|off
//!             | switches LR[M] | load                         (a System/38's)
//!             | cpfunction 0..255
//!             | key select-up|select-down|enter|delayed-off   (a 2507 on its own code)
//!             The control panel of the machine running in DIR, worked: `keylock` turns the
//!             keylock (the system sees it at its next read of the panel), `ipl-type` selects the
//!             type the next IPL takes (function 02), `ipl` starts an IPL (function 03): with the
//!             keylock in manual the processor is stopped where it stands (no shutdown) and an
//!             IPL of the type the panel holds starts in the same run.  `cpfunction N` sends
//!             control panel function N; on the CISC machine it selects the function and presses
//!             Enter, what the licensed internal code asks for at A6xx 6001 (23 restores it), and
//!             is refused when the system has not enabled the function.  `key` presses one
//!             key of the panel once, on a 9404 B10 whose 2507 runs its own code: the two halves
//!             of the Select switch, Enter, or the power switch down (Delayed Off); the answer
//!             names what the panel showed when the press was asked for.
//!     s38tn   HOST[:PORT] | DIR [--log FILE] [--script FILE]
//!             A System/38 console client in the terminal, as tn5250 is a 5250 display's: it
//!             connects to the console's port (DIR: the machine's, from its chassis file),
//!             announces S38-CONSOLE, and keys as tn5250 does (`crate::s38tn`).  --log writes
//!             every record both ways (non-display data masked); --script runs a file of `wait`,
//!             `type`, `key`, `hex` and `print` lines without the terminal.
//!     debug   DIR [--json] REQUEST...
//!             A request to the debugger of the machine running in DIR, its [debug] api_listen set:
//!             `attach [--pause]`, `continue --wait`, `step --count N [--trace | --until-return]`,
//!             `registers [NAME...]`, `memory read --ea A --length N`, `break add --ea A`, ...
//!             (`crate::debug::native::cli`).  The answer is printed as one JSON line (--json) or
//!             as text; the exit status is 1 when the request is refused.
//!     config  [--md]                        the chassis schema: every table and key, its default,
//!                                           its meaning
//!     config  --config CHASSIS.toml         the file validated and written back as it declares
//!     config  DIR [EDITS...]
//!             The machine DIR is: its declaration, validated, as it reads; with EDITS, edited --
//!             refused while the machine runs -- and what changed said: the declaration's lines
//!             taken out (-) and put in (+), a blank image made for a disk unit added, the image of
//!             one taken off left where it is.  A disk unit whose image exists keeps its type.
//! ```

use std::path::Path;

use solstice_devices::UnitKind;
use solstice_media::medium::{absolute, Named};

use crate::assets::{self, Edits, Given, InitRequest};
use crate::boot::{boot, BootRequest};
use crate::feed::WindowMode;
use crate::config::{self, AtPowerOff, ChassisConfig, ConfigError, IplSelection, IplType, Keylock, NamedMedia, PowerUp, RotarySwitches, PROGRAM};
use crate::dasd;
use crate::media::PanelRequest;
use crate::run::Step;
use crate::session::TerminalMode;
use solstice_observe::{ContextNamer, Observer};

pub const ON_THE_COMMAND_LINE: &str = "on the command line";

/// The boot's flags.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct BootFlags {
    pub machine: Option<String>,
    pub ipl: Option<String>,
    pub keyswitch: Option<String>,
    pub cdrom: Option<String>,
    pub tape: Option<String>,
    pub stop: Option<Step>,
    pub terminal: Option<String>,
    pub log_level: Option<String>,
    pub wall_clock: Option<bool>,
    pub trace: Option<bool>,
    pub bus_trace: Option<bool>,
    pub lan_trace: Option<String>,
    pub twinax_trace: Option<String>,
    pub show_hidden_input: Option<bool>,
    /// `--debug-on-fatal`: `[debug] on_fatal = "debugger"` for this boot.
    pub debug_on_fatal: bool,
    pub no_panel: bool,
    /// `pluginpanel`: the front panel in the terminal, in place of the session's lines.
    pub terminal_panel: bool,
    /// `--snapshot-at N`: a snapshot at the first crossing at or past step N, then the stop.
    pub snapshot_at: Option<Step>,
    /// `--resume`: the snapshot `init --from` left in the directory, not a power-on.
    pub resume: bool,
    /// What applying power does: `boot` starts an IPL, `plugin` stands by.
    pub power_up: PowerUp,
    /// What a power-off with no restart does: `boot` removes AC and the run ends, `plugin`
    /// stands by.
    pub at_power_off: AtPowerOff,
}

fn refuse<T>(message: String) -> Result<T, ConfigError> {
    Err(ConfigError(message))
}

/// The boot's choices from its flags ([`IplSelection`]) and the media it names, and the `[log]` keys its flags set for this boot
/// (each noted in the chassis as set on the command line).  Refuses, naming the flag, a boot
/// that does not name its IPL type and keylock, an IPL the machine cannot perform, one that
/// lacks what it reads its licensed internal code from, and one whose disk units' DASD images
/// are not there.  `boot` names the IPL type and the keylock, and they override what the
/// service processor's store keeps; `plugin` names neither and begins with the control panel as
/// the store keeps it (as `init` left it: type D, manual).
pub fn ipl_from_flags(c: &mut ChassisConfig, machine: &str, a: &BootFlags) -> Result<(IplSelection, NamedMedia), ConfigError> {
    let mut ipl = IplSelection { machine: absolute(machine), ..IplSelection::default() };
    let mut named = NamedMedia::default();
    match a.power_up {
        // plugin: the control panel as the service processor's store keeps it, changed at the
        // panel and never on the command line
        PowerUp::Standby => {
            // a System/38: no service processor and no store; its operator/service panel's
            // switches stand at 0 Normal, set at the panel before Power On
            if c.machine.image == solstice_environment::cisc::ImageKind::S38 {
                for (given, flag) in [(a.ipl.is_some(), "--ipl"), (a.keyswitch.is_some(), "--keyswitch")] {
                    if given {
                        return refuse(format!(
                            "{flag}: plugin begins with the System/38's rotary switches at 0 Normal -- set them at the panel \
                             (`{PROGRAM} panel DIR switches LR[M]`), then press Power On (`{PROGRAM} panel DIR power on`)"
                        ));
                    }
                }
                ipl.notes.insert("ipl_type".into(), "the operator/service panel's rotary switches, both 0 Normal until the panel sets them".to_string());
            } else {
                for (given, flag) in [(a.ipl.is_some(), "--ipl"), (a.keyswitch.is_some(), "--keyswitch")] {
                    if given {
                        return refuse(format!(
                            "{flag}: plugin begins with the control panel as the service processor's store keeps it -- change it at \
                             the panel (`{PROGRAM} panel DIR ipl-type A|B|C|D`, `keylock M|N`)"
                        ));
                    }
                }
                let store = crate::assets::nv_store(&ipl.machine);
                let (panel, said) = match crate::chassis::read_panel(&store).or_else(|e| refuse(e.message().to_string()))? {
                    Some(panel) => (panel, "the control panel, as the service processor's store keeps it"),
                    None => (crate::chassis::PanelSelection::FACTORY, "the control panel as a new machine's stands (the store keeps none)"),
                };
                ipl.ipl_type = panel.ipl_type;
                ipl.keylock = panel.keylock;
                ipl.notes.insert("ipl_type".into(), said.to_string());
                ipl.notes.insert("keylock".into(), said.to_string());
            }
        }
        // boot: both named, and they override what the store keeps
        PowerUp::Ipl => {
            let Some(given) = &a.ipl else {
                return refuse(
                    "--ipl A|B|C|D: every boot names its IPL type (A, B or C from the load-source disk unit, D from the optical \
                     drive or the tape)"
                        .to_string(),
                );
            };
            if c.machine.image == solstice_environment::cisc::ImageKind::S38 {
                // the System/38's IPL selector is its two rotary switches
                let Ok(rotary) = given.parse::<RotarySwitches>() else {
                    return refuse(format!(
                        "--ipl {given}: a System/38 names its two rotary switches, left then right, as two hex digits, and M when the \
                         maintenance mode switch is on -- 20 (Alt IMPL, Normal), 20M (the same in service mode), 50 (IMPL, Normal), 52 \
                         (IMPL, AIPL)"
                    ));
                };
                ipl.rotary = Some(rotary);
            } else {
                let Ok(ipl_type) = given.parse::<IplType>() else {
                    return refuse(format!("--ipl {given}: want A, B, C or D"));
                };
                ipl.ipl_type = ipl_type;
            }
            ipl.notes.insert("ipl_type".into(), format!("--ipl {given}"));
            if matches!(c.machine.image, solstice_environment::cisc::ImageKind::S38 | solstice_environment::cisc::ImageKind::S38Toy) {
                // the System/38's operator/service panel has no keylock
                if a.keyswitch.is_some() {
                    return refuse(
                        "--keyswitch: the System/38 has no keylock -- its operator/service panel's rotary switches and maintenance mode \
                         switch are named by --ipl LR[M] (on an s38 machine), and its controls at run time are `panel DIR switches \
                         LR[M]`, `panel DIR load` and `panel DIR power on|off`"
                            .to_string(),
                    );
                }
            } else {
                let Some(keyswitch) = &a.keyswitch else {
                    return refuse("--keyswitch M|N: every boot names the keylock position (manual, normal)".to_string());
                };
                let Ok(keylock) = keyswitch.parse::<Keylock>() else {
                    return refuse(format!("--keyswitch {keyswitch}: the positions are M (manual), N (normal)"));
                };
                ipl.keylock = keylock;
                ipl.notes.insert("keylock".into(), format!("--keyswitch {keyswitch}"));
            }
        }
    }
    if let Some(cdrom) = a.cdrom.as_deref().filter(|s| !s.is_empty()) {
        named.cdrom = Some(Named::given(cdrom));
        ipl.notes.insert("cdrom".into(), "--cdrom".into());
    }
    if let Some(tape) = a.tape.as_deref().filter(|s| !s.is_empty()) {
        if c.tape.is_none() {
            return refuse(format!("--tape {tape}: the chassis declares no tape unit to hold it"));
        }
        named.tape = Some(Named::given(tape));
        ipl.notes.insert("tape".into(), "--tape".into());
    }
    if c.machine.image == solstice_environment::cisc::ImageKind::S38 {
        if let Some(rotary) = ipl.rotary {
            let Some(source) = solstice_machine_impi::s38_impl::ImplSource::of_left_switch(rotary.left) else {
                return refuse(format!("--ipl {}: left switch {:X} does no IMPL here -- 1 or 2 (Alt IMPL), 4 or 5 (IMPL)", rotary.digits(), rotary.left));
            };
            let from = match source {
                solstice_machine_impi::s38_impl::ImplSource::Magazine => "the alternate IMPL from the Service Library diskette in magazine position 1",
                solstice_machine_impi::s38_impl::ImplSource::Disk => "the IMPL from the load-source 62PC's SCA directory page",
            };
            ipl.notes.insert("ipl_from".into(), format!("follows --ipl {}: {from}", rotary.digits()));
        } else {
            // plugin: standby, and the IMPL the switches select when Power On is pressed
            ipl.notes.insert("ipl_from".into(), "the IMPL the rotary switches select when Power On is pressed".to_string());
        }
    } else if c.machine.image.is_s38() {
        // the System/38 toy IMPLs its image file: the alternate IMPL, type D (its devices are
        // the SCA and the console; no disk, tape or optical drive)
        if ipl.ipl_type != IplType::D {
            return refuse(format!("--ipl {}: the System/38 toy machine IMPLs its image file, the alternate IMPL -- --ipl D", ipl.ipl_type.letter()));
        }
        let image = c.machine.image_file.clone().unwrap_or_default();
        ipl.notes.insert("ipl_from".into(), format!("follows --ipl D: the System/38 toy's image file {image} (the alternate IMPL)"));
    } else if ipl.ipl_type == IplType::D {
        // a boot IPLs at once and needs the media now; plugin stands by, and each power-on
        // looks at the drives as they are then (an empty drive refuses that power-on)
        if named.tape.is_none() && named.cdrom.is_none() && a.power_up == PowerUp::Ipl {
            return refuse(
                "--ipl D: an IPL type D reads the licensed internal code from the install disc or from a SAVSYS tape -- name \
                 one with --cdrom ISO (an .iso or .udf, plain or .bz2 or .gz) or --tape TAP (a SIMH-format .tap)"
                    .to_string(),
            );
        }
        // the alternate IPL device's search order (IplType::load_source): the tape unit when a
        // cartridge is loaded, else the optical drive
        let why = if ipl.ipl_type.load_source(named.tape.as_ref()) == UnitKind::Tape {
            format!("follows --ipl D: a cartridge is loaded{}", if named.cdrom.is_some() { " (the tape is searched before the optical)" } else { "" })
        } else if c.machine.image.is_cisc() {
            // the CISC machine's type D reads its install tape: plugin stands by with the tape
            // unit empty, and the power-on looks at it then
            "follows --ipl D: the tape unit, as it holds a cartridge at the power-on".to_string()
        } else if c.optical.is_none() {
            return refuse("--ipl D: the chassis declares no optical drive to read the disc".to_string());
        } else {
            "follows --ipl D: the disc in the drive".to_string()
        };
        ipl.notes.insert("ipl_from".into(), why);
    } else {
        ipl.notes.insert("ipl_from".into(), format!("follows --ipl {}: the load-source disk unit", ipl.ipl_type.letter()));
    }
    // Every disk unit's image exists and is one of its unit's geometry: `init` makes each one,
    // so a missing one is a mistake to name.
    for disk in assets::dasd_image_paths(c, Path::new(machine)).units {
        let number = c.disk_units[disk.index].number;
        if !Path::new(&disk.image).is_file() {
            return refuse(format!(
                "[disk_unit.{number}] image {}: no such DASD image -- `{PROGRAM} init` made every unit's image, so this one was \
                 moved or removed, or the unit names another file; `{PROGRAM} init {machine} --blank-image {number}` makes a \
                 blank {} there",
                disk.image, disk.unit
            ));
        }
        let want = if c.machine.image.is_cisc() { dasd::cisc_geometry(&disk.unit) } else { dasd::unit_geometry(&disk.unit) }.map_err(|e| ConfigError(e.0))?;
        // the unit's bytes the image holds, raw or qcow2 (one this engine cannot open is named)
        let size = match solstice_devices::dasd::Store::open_read_only(Path::new(&disk.image)) {
            Ok(s) if s.is_dirty() => return refuse(format!("[disk_unit.{number}] image {}: {}", disk.image, solstice_devices::dasd::dirty_refusal(Path::new(&disk.image)))),
            Ok(s) => s.size(),
            Err(e) => Err(e),
        };
        let size = match size {
            Ok(size) => size,
            Err(e) => return refuse(format!("[disk_unit.{number}] image {}", dasd::of_file(&disk.image, e))),
        };
        if size != want.size() {
            return refuse(format!(
                "[disk_unit.{number}] image {}: {size} bytes is not a {} DASD image ({} bytes) -- `{PROGRAM} info {}` reads it",
                disk.image,
                disk.unit,
                want.size(),
                disk.image
            ));
        }
    }
    log_flags(c, a)?;
    Ok((ipl, named))
}

/// The [log] keys this boot's flags set, each noted as set on the command line.
fn log_flags(c: &mut ChassisConfig, a: &BootFlags) -> Result<(), ConfigError> {
    let note = |c: &mut ChassisConfig, key: &str, flag: String| {
        c.notes.insert(format!("log.{key}"), format!("{flag} {ON_THE_COMMAND_LINE}"));
    };
    if let Some(level) = &a.log_level {
        let Ok(parsed) = level.parse() else {
            return refuse(format!("--log-level {level}: want one of {}", config::LOG_LEVELS.join(", ")));
        };
        c.log.level = parsed;
        note(c, "level", format!("--log-level {level}"));
    }
    if let Some(on) = a.wall_clock {
        c.log.wall_clock = on;
        note(c, "wall_clock", if on { "--wall-clock" } else { "--no-wall-clock" }.to_string());
    }
    if let Some(on) = a.trace {
        c.log.trace = on;
        note(c, "trace", if on { "--trace" } else { "--no-trace" }.to_string());
    }
    if let Some(on) = a.bus_trace {
        c.log.bus_trace = on;
        note(c, "bus_trace", if on { "--bus-trace" } else { "--no-bus-trace" }.to_string());
    }
    if let Some(level) = &a.lan_trace {
        let Ok(parsed) = level.parse() else {
            return refuse(format!("--lan-trace {level}: want one of {}", config::LAN_TRACES.join(", ")));
        };
        c.log.lan_trace = parsed;
        note(c, "lan_trace", format!("--lan-trace {level}"));
    }
    if let Some(level) = &a.twinax_trace {
        let Ok(parsed) = level.parse() else {
            return refuse(format!("--twinax-trace {level}: want one of {}", config::LAN_TRACES.join(", ")));
        };
        c.log.twinax_trace = parsed;
        note(c, "twinax_trace", format!("--twinax-trace {level}"));
    }
    if let Some(on) = a.show_hidden_input {
        c.log.show_hidden_input = on;
        note(c, "show_hidden_input", if on { "--show-hidden-input" } else { "--no-show-hidden-input" }.to_string());
    }
    if a.debug_on_fatal {
        c.debug.on_fatal = "debugger".to_string();
        c.notes.insert("debug.on_fatal".to_string(), format!("--debug-on-fatal {ON_THE_COMMAND_LINE}"));
    }
    Ok(())
}

/// A resumed boot's choices: the snapshot's own (its manifest), never the command line's -- a
/// resume that named an IPL, a keylock or media would not be the machine that was saved.  The
/// [log] flags still apply.
fn resume_ipl(c: &mut ChassisConfig, machine: &str, a: &BootFlags) -> Result<(IplSelection, NamedMedia), String> {
    for (given, flag) in [
        (a.ipl.is_some(), "--ipl"),
        (a.keyswitch.is_some(), "--keyswitch"),
        (a.cdrom.is_some(), "--cdrom"),
        (a.tape.is_some(), "--tape"),
    ] {
        if given {
            return Err(format!("{flag}: a resumed machine IPLs as the snapshot says, not as the command line says"));
        }
    }
    let dir = absolute(machine);
    let text = std::fs::read_to_string(crate::assets::storage(&dir).join(crate::snapshot::RESUME_MANIFEST))
        .map_err(|_| format!("--resume: {} holds no snapshot -- `{PROGRAM} init DIR --from PACKAGE` makes one", dir.display()))?;
    let m = crate::snapshot::Manifest::parse(&text)?;
    let mut ipl = IplSelection { machine: dir, ..IplSelection::default() };
    if m.machine_kind == crate::snapshot::MachineKind::S38 {
        // a System/38 has neither an IPL type nor a keylock: its rotary switches, as `--ipl`
        // names them, stand as the snapshot saw them
        let v = solstice_formats::json::parse(&text).map_err(|e| format!("--resume: manifest.json: {e}"))?;
        let digits = v.get("boot").and_then(|b| b.get("rotary_switches")).and_then(solstice_formats::json::Value::as_str).unwrap_or("");
        ipl.rotary = Some(digits.parse().map_err(|_| format!("--resume: the snapshot's rotary switches {digits:?} are not a System/38's"))?);
    } else {
        ipl.ipl_type = m.ipl_type.parse().map_err(|_| format!("--resume: the snapshot's IPL type {} is not one this machine performs", m.ipl_type))?;
        ipl.keylock = m.keylock.parse().map_err(|_| format!("--resume: the snapshot's keylock position {} is not one this machine offers", m.keylock))?;
    }
    let named = NamedMedia { cdrom: m.cdrom.clone(), tape: m.tape.clone() };
    for k in ["ipl_type", "keylock", "ipl_from", "cdrom", "tape"] {
        ipl.notes.insert(k.into(), format!("the snapshot's (step {})", m.step));
    }
    let mut flags = a.clone();
    flags.ipl = None;
    log_flags(c, &flags).map_err(|e| e.0)?;
    Ok((ipl, named))
}

/// `solstice boot`: the machine the flags name, booted.  `origin` is the command line, for the
/// banner.
pub fn cmd_boot(a: &BootFlags, origin: &str, ext: &mut dyn Extension) -> i32 {
    let req = match boot_request(a, origin, ext) {
        Ok(req) => req,
        Err(why) => {
            eprintln!("boot: {why}");
            return 2;
        }
    };
    match boot(req) {
        Ok(ended) => ended.class.exit_status(),
        Err(e) => {
            eprintln!("{e}");
            2
        }
    }
}

/// What `boot` is asked, from its flags and the program's extension: the machine directory's
/// chassis, the IPL the flags choose (or the snapshot's, resumed), the run's observers.  A
/// snapshot that does not resume is refused before the flags are.
fn boot_request(a: &BootFlags, origin: &str, ext: &mut dyn Extension) -> Result<BootRequest, String> {
    let chosen = chassis_and_ipl(a);
    let resume = if a.resume { Some(crate::snapshot::resume_from(&absolute(a.machine.as_deref().unwrap_or(".")))?) } else { None };
    let (c, ipl, named) = chosen?;
    let debug = crate::debug::options::options(&c.debug, &c.base(&ipl.machine))?;
    let terminal = match a.terminal.as_deref().map(|t| t.trim().to_lowercase()).as_deref() {
        Some("trace") => TerminalMode::Trace,
        _ => TerminalMode::Operator,
    };
    let mut req = BootRequest {
        machine: ipl.machine.clone(),
        chassis: c,
        ipl,
        named,
        stop: a.stop.filter(|n| *n != Step(0)),
        terminal,
        terminal_panel: a.terminal_panel,
        origin: origin.to_string(),
        panel: if a.no_panel { WindowMode::Off } else { WindowMode::Auto },
        observers: Vec::new(),
        namers: Vec::new(),
        snapshot_at: a.snapshot_at,
        resume,
        at_power_off: a.at_power_off,
        power_up: a.power_up,
        debug,
    };
    let (observers, namers) = ext.observers(&req)?;
    req.observers.extend(observers);
    req.namers = namers;
    Ok(req)
}

/// The machine directory's chassis and the IPL and the media the flags choose, or a resumed
/// machine's.
fn chassis_and_ipl(a: &BootFlags) -> Result<(ChassisConfig, IplSelection, NamedMedia), String> {
    let Some(machine) = a.machine.as_deref().filter(|s| !s.is_empty()) else {
        return Err(format!("DIR: name the machine to IPL first -- `{PROGRAM} init DIR` makes one"));
    };
    let mut c = assets::load_chassis(machine).map_err(|e| e.0)?;
    let (ipl, named) = if a.resume { resume_ipl(&mut c, machine, a)? } else { ipl_from_flags(&mut c, machine, a).map_err(|e| e.0)? };
    Ok((c, ipl, named))
}

/// `solstice init DIR`.
pub fn cmd_init(directory: &str, req: &InitRequest) -> i32 {
    match assets::init(directory, req) {
        Ok(made) => {
            println!("{}", assets::made_lines(&made).join("\n"));
            0
        }
        Err(e) => {
            eprintln!("init: {e}");
            2
        }
    }
}

/// `solstice info DIR|IMAGE`.
pub fn cmd_info(path: &str) -> i32 {
    if Path::new(path).is_dir() {
        return match assets::describe_lines(path) {
            Ok(lines) => {
                println!("{}", lines.join("\n"));
                0
            }
            Err(e) => {
                eprintln!("info: {e}");
                2
            }
        };
    }
    match dasd::describe(path) {
        Ok(info) => {
            println!("{}", dasd::info_lines(&info).join("\n"));
            if info.is_dasd_image() { 0 } else { 1 }
        }
        Err(e) => {
            eprintln!("info: {e}");
            2
        }
    }
}

/// `solstice dasd repair IMAGE [--dry-run]`.
pub fn cmd_dasd_repair(path: &str, dry_run: bool) -> i32 {
    match dasd::repair(path, dry_run) {
        Ok(line) => {
            println!("{line}");
            0
        }
        Err(e) => {
            eprintln!("dasd repair: {e}");
            1
        }
    }
}

/// The directory of the current session of the machine in `machine`, absolute; why there is
/// none, otherwise.
fn session_dir(machine: &str) -> Result<std::path::PathBuf, String> {
    let dir = absolute(machine);
    if !dir.join(assets::CHASSIS_FILE).is_file() {
        return Err(format!("{}: no machine here", dir.display()));
    }
    crate::session::current(&dir).ok_or_else(|| format!("{} has no session yet", dir.display()))
}

/// `solstice session DIR`.
pub fn cmd_session(machine: &str) -> i32 {
    match session_dir(machine) {
        Ok(session) => {
            println!("{}", session.display());
            0
        }
        Err(why) => {
            eprintln!("session: {why}");
            2
        }
    }
}

/// How `solstice panel` shows the panel.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PanelView {
    /// In the terminal (`ansi`); one plain frame with no terminal.
    Terminal,
    /// One plain frame (`--once`).
    Once,
    /// The wire itself (`--raw`).
    Raw,
    /// In a window (`--window`).
    Window,
    /// One frame of the window, into a PNG file (`--png FILE`).
    Png(String),
}

/// `solstice panel DIR [--once | --raw | --window | --png FILE]`: attach to a running
/// machine's panel.  It is drawn in the terminal (`ansi`); `--once`, or no terminal, prints one
/// frame as plain text; `--raw` copies the wire to stdout; `--window` draws it in a window
/// (`window`), `--png` one frame of the window into a file.
pub fn cmd_panel(machine: &str, view: &PanelView) -> i32 {
    match view {
        PanelView::Raw => {
            crate::feed::attach_raw(Path::new(machine), &mut std::io::stdout(), &mut std::io::stderr())
        }
        PanelView::Terminal => crate::ansi::cmd_panel(machine, false),
        PanelView::Once => crate::ansi::cmd_panel(machine, true),
        PanelView::Window => crate::window::cmd_window(machine),
        PanelView::Png(file) => crate::window::cmd_png(machine, Path::new(file)),
    }
}

/// `solstice media DIR [--tape] load|eject|status [PATH]`.
pub fn cmd_media(machine: &str, tape: bool, action: &str, path: Option<&str>) -> i32 {
    crate::media::cmd_media(machine, tape, action, path)
}

/// `solstice media mk-s38-aipl-floppy TAPE.tap|TAPE.aws OUT.imd`: the System/38's AIPL floppy (the
/// installation diskette), built from the CPF distribution tape.
pub fn cmd_media_mk_s38_aipl_floppy(tape: &str, out: &str) -> i32 {
    crate::media::cmd_media_mk_s38_aipl_floppy(tape, out)
}

/// `solstice media mk-blank-diskette FORMAT OUT.imd`: a blank diskette, never initialized.
pub fn cmd_media_mk_blank_diskette(format: &str, out: &str) -> i32 {
    crate::media::cmd_media_mk_blank_diskette(format, out)
}

/// `solstice media mk-text-tape OUT.tap|OUT.aws`: a composed reel of text records, for tests.
pub fn cmd_media_mk_text_tape(out: &str) -> i32 {
    crate::media::cmd_media_mk_text_tape(out)
}

/// The instruction set `solstice dis` decodes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Isa {
    /// PowerPC AS (the default).
    Ppc,
    /// The CISC machine's IMPI.
    Impi,
    /// The twinax workstation controller's 16-bit x86 (an 80286 in real mode).
    X86,
}

/// `solstice dis WORD... | --file PATH [--offset N] [--count N] [--address EA] [--architected]
/// [--impi | --x86]`: instruction words given in hex, or the big-endian words of a raw file, with the
/// processor's own decoder: one line per word (address, word, text).  `--impi` reads IMPI, the
/// CISC machine's instruction set (2, 4 or 6 bytes an instruction; a WORD up to 12 hex digits),
/// with the IMPI processor's decoder (`--architected`: the architected listing's mnemonics).
/// `--x86` reads the twinax workstation controller's x86 (hex bytes; `--address` is the linear
/// address of the first byte, `--count` counts instructions).
pub fn cmd_dis(words: &[String], file: Option<&str>, offset: u64, count: u64, address: u64, architected: bool, isa: Isa) -> i32 {
    let impi = isa == Isa::Impi;
    use std::io::{Read, Seek, SeekFrom};
    let data: Vec<u8> = if let Some(path) = file {
        let read = (|| -> std::io::Result<Vec<u8>> {
            let mut f = std::fs::File::open(path)?;
            f.seek(SeekFrom::Start(offset))?;
            let mut data = Vec::new();
            if count != 0 {
                f.take(match isa { Isa::Impi => 6u64, Isa::X86 => 15, Isa::Ppc => 4 }.saturating_mul(count)).read_to_end(&mut data)?;
            } else {
                f.read_to_end(&mut data)?;
            }
            Ok(data)
        })();
        match read {
            Ok(d) => d,
            Err(e) => {
                eprintln!("dis: {path}: {}", crate::link::strerror(&e));
                return 1;
            }
        }
    } else if !words.is_empty() {
        let mut data = Vec::new();
        for w in words {
            let digits = w.trim().trim_start_matches("0x").trim_start_matches("0X");
            if isa == Isa::X86 {
                let ok = !digits.is_empty() && digits.len() % 2 == 0;
                match ok.then(|| (0..digits.len() / 2).map(|i| u8::from_str_radix(&digits[2 * i..2 * i + 2], 16).ok()).collect::<Option<Vec<u8>>>()).flatten() {
                    Some(v) => data.extend_from_slice(&v),
                    None => {
                        eprintln!("dis: an x86 WORD is hex bytes, an even number of digits");
                        return 1;
                    }
                }
                continue;
            }
            if impi {
                let ok = !digits.is_empty() && digits.len() <= 12 && digits.len() % 2 == 0;
                match ok.then(|| (0..digits.len() / 2).map(|i| u8::from_str_radix(&digits[2 * i..2 * i + 2], 16).ok()).collect::<Option<Vec<u8>>>()).flatten() {
                    Some(v) => data.extend_from_slice(&v),
                    None => {
                        eprintln!("dis: an IMPI WORD is 2 to 12 hex digits, an even number");
                        return 1;
                    }
                }
                continue;
            }
            match (digits.len() <= 8 && !digits.is_empty()).then(|| u32::from_str_radix(digits, 16).ok()).flatten() {
                Some(v) => data.extend_from_slice(&v.to_be_bytes()),
                None => {
                    eprintln!("dis: a WORD is up to eight hex digits");
                    return 1;
                }
            }
        }
        data
    } else {
        eprintln!("dis: give instruction words in hex, or --file PATH");
        return 1;
    };
    if isa == Isa::X86 {
        // linear addresses: CS is taken as the 64 KB block an instruction lies in
        let (mut at, mut n) = (0usize, 0u64);
        while at < data.len() && (count == 0 || n < count) {
            let lin = address.wrapping_add(at as u64) as u32;
            let insn = solstice_cpu_x86::decode((lin & 0xFFFF) as u16, |i| data.get(at + usize::from(i)).copied().unwrap_or(0));
            let len = usize::from(insn.len);
            if at + len > data.len() {
                let raw: String = data[at..].iter().map(|b| format!("{b:02x}")).collect();
                println!("{lin:05x}  {raw:<14}  (short: the instruction is longer than the bytes given)");
                break;
            }
            let raw: String = data[at..at + len].iter().map(|b| format!("{b:02x}")).collect();
            println!("{lin:05x}  {raw:<14}  {}", solstice_cpu_x86::Text { op: &insn.op, cs_base: lin & !0xFFFF });
            at += len;
            n += 1;
        }
        return 0;
    }
    use solstice_processor::{Processor, Style};
    let style = if architected { Style::Architected } else { Style::Simplified };
    if impi {
        let (mut at, mut n) = (0usize, 0u64);
        while at < data.len() && (count == 0 || n < count) {
            let ea = address.wrapping_add(at as u64);
            match solstice_machine_impi::Processor::<()>::disassemble(&data[at..], ea & 0xFFFF, style) {
                Some((text, len)) => {
                    let raw: String = data[at..at + len].iter().map(|b| format!("{b:02x}")).collect();
                    println!("{ea:012x}  {raw:<12}  {text}");
                    at += len;
                }
                None => {
                    let raw: String = data[at..].iter().map(|b| format!("{b:02x}")).collect();
                    println!("{ea:012x}  {raw:<12}  (short: the instruction is longer than the bytes given)");
                    break;
                }
            }
            n += 1;
        }
        return 0;
    }
    for (i, chunk) in data.chunks_exact(4).enumerate() {
        let w = u32::from_be_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
        let ea = address.wrapping_add(4 * i as u64);
        let text = solstice_machine_ppcas::Cpu::disassemble(chunk, ea, style).map(|(text, _)| text).unwrap_or_default();
        println!("{ea:08x}  {w:08x}  {text}");
    }
    0
}

/// `solstice info DIR --json`: the machine, read without booting or connecting to it, as one
/// JSON object ([`assets::describe_json`]).
pub fn cmd_info_json(path: &str) -> i32 {
    match assets::describe_json(path) {
        Ok(o) => {
            println!("{}", solstice_formats::json::Value::from(o).dump());
            0
        }
        Err(e) => {
            eprintln!("info: {e}");
            2
        }
    }
}

/// `solstice config DIR [EDITS...]`: the machine's declaration as it reads, validated; with
/// edits, the declaration edited ([`assets::configure`]) and what changed.
pub fn cmd_configure(directory: &str, edits: &Edits) -> i32 {
    if *edits == Edits::default() {
        return match assets::load_chassis(directory) {
            Ok(c) => {
                let header = format!("{}, validated", c.path.as_deref().unwrap_or("-"));
                print!("{}", config::emit(&c, Some(&header)));
                0
            }
            Err(e) => {
                eprintln!("config: {e}");
                2
            }
        };
    }
    match assets::configure(directory, edits) {
        Ok(done) => {
            println!("chassis    {}", done.chassis);
            for line in done.lines {
                println!("  {line}");
            }
            0
        }
        Err(e) => {
            eprintln!("config: {e}");
            2
        }
    }
}

/// `solstice config [--config FILE] [--md]`.
pub fn cmd_config(file: Option<&str>, md: bool) -> i32 {
    use std::io::Write;
    if let Some(path) = file {
        let c = match config::load(path) {
            Ok(c) => c,
            Err(e) => {
                eprintln!("chassis: {e}");
                return 1;
            }
        };
        let header = format!("{}, validated", c.path.as_deref().unwrap_or("-"));
        let _ = std::io::stdout().write_all(config::emit(&c, Some(&header)).as_bytes());
        return 0;
    }
    println!("{}", config::schema_text(md));
    0
}

// -- the command line --------------------------------------------------------------------------

/// How a second program adds to this command line: its name in the usage, the boot flags it
/// takes, and the observers of each run it boots.  The public binary's is [`NoExtension`].
pub trait Extension {
    /// The program's name, for the usage.
    fn program(&self) -> &str {
        PROGRAM
    }

    /// The `boot` flags it takes: `(flag, whether it takes a value, what it does)`.
    fn flags(&self) -> &[(&'static str, bool, &'static str)] {
        &[]
    }

    /// One of its flags, as given (`value` when the flag takes one).  An error is a usage error.
    fn take(&mut self, flag: &str, value: Option<&str>) -> Result<(), String> {
        let _ = value;
        Err(format!("unknown argument {flag}"))
    }

    /// What the program was built from, for the manifest a snapshot or a problem package
    /// carries ([`crate::version::Build`]): the binary's build script stamps it in.
    fn build(&self) -> crate::version::Build {
        crate::version::Build::unknown()
    }

    /// The observers (and the namers of tasks) for the run `req` asks: called once the chassis
    /// is read and before the machine is built.  An error refuses the boot.
    #[allow(clippy::type_complexity)]
    fn observers(&mut self, req: &BootRequest) -> Result<(Vec<Box<dyn Observer>>, Vec<Box<dyn ContextNamer>>), String> {
        let _ = req;
        Ok((Vec::new(), Vec::new()))
    }
}

/// The public binary's command line: no flag added, no observer.
pub struct NoExtension;

impl Extension for NoExtension {}

pub(crate) const USAGE: &str = "usage: solstice init DIR [--chassis CHASSIS.toml] [--serial PP-SSSSS] [--unique-id HEX12 [--any-unique-id]] [--factory-blank] [--factory-from TAP] [--lan-code-from TAP] [--own-code] [--panel-rom FILE] [--mfiop-rom FILE] [--model M] [--feature F] [--hardware-model M] [--environment simulator|hardware] \
[--main-store MB] [--disk-unit N=TYPE[-MODEL] ...] [--load-source N] [--station P.S=TYPE-MODEL:PORT ...] [--keymap C=mac|pc|FILE ...] [--printer P.S|C.P.A[=TYPE-MODEL] ...] \
[--ethernet TAP] [--listen A[,B...]] [--control-port N] [--remove-station P.S ...] [--remove-printer P.S|C.P.A ...] [--remove-disk-unit N ...] \
[--remove-tape] [--remove-ethernet] [--work-station-controller OU=WSC|WSCE ...] [--remove-work-station-controller OU|C ...] [--force]
       solstice init DIR --from PACKAGE [--force]
       solstice init DIR --blank-image N
       solstice info DIR [--json] | IMAGE
       solstice dasd repair IMAGE [--dry-run]   (a qcow2 DASD image left mid-update made whole)
       solstice session DIR
       solstice boot DIR --ipl A|B|C|D --keyswitch M|N [--cdrom ISO] [--tape TAP] \
[--stop N] [--terminal operator|trace] [--no-panel] [--log-level quiet|verbose] [--wall-clock | --no-wall-clock] \
[--trace | --no-trace] [--bus-trace | --no-bus-trace] [--lan-trace silent|quiet|verbose] [--twinax-trace silent|quiet|verbose] \
            [--show-hidden-input | --no-show-hidden-input] \
[--snapshot-at N] [--debug-on-fatal]
       solstice boot DIR --resume [--stop N] [--terminal operator|trace] [--no-panel] [log flags] [--debug-on-fatal]
       solstice plugin DIR [the flags of boot but --ipl, --keyswitch] | DIR --resume [the flags of boot --resume]
       solstice pluginpanel [--boot] DIR [the flags of plugin, or with --boot of boot]
       solstice config [--md] | --config CHASSIS.toml
       solstice config DIR [the edit flags of init]
       solstice panel DIR [--once | --raw | --window | --png FILE]
       solstice s38tn HOST[:PORT] | DIR [--log FILE] [--script FILE]   (a System/38 console client)
       solstice panel DIR keylock M|N | ipl-type A|B|C|D | ipl [A|B|C|D] [--keyswitch M|N] | power on|off | cpfunction 0..255 | key select-up|select-down|enter|delayed-off
                          | switches LR[M] | load   (a System/38's operator/service panel)
       solstice media DIR [--tape] load PATH | eject | status
       solstice media DIR --diskette load M1|M2 MAGAZINE-DIR|DISKETTE.imd | load M1.1-M2.10|S1|S2|S3 DISKETTE.imd | eject PLACE   (a System/38's)
       solstice media mk-s38-aipl-floppy TAPE.tap|TAPE.aws OUT.imd   (the System/38's AIPL floppy for the CPF install, made from the CPF tape)
       solstice media mk-blank-diskette FORMAT OUT.imd      (a blank System/38 diskette: format 1, 2d-256, 2d-512 or 2d-1k)
       solstice media mk-text-tape OUT.tap|OUT.aws   (a labeled reel of text records, for tests: SIMH or AWSTAPE by the name)
       solstice snapshot DIR [--stop] [reason...]
       solstice snapshot DIR --delete NAME   (a snapshot package, and the disks the images keep for it)
       solstice report DIR [tasks]
       solstice report PACKAGE [tasks | COMMAND ...]   (a CISC snapshot, offline: the census, or a debugger inspect command; help lists them)
       solstice panic DIR [reason...]
       solstice lan DIR down | up   (the LAN port's cable pulled out of its wire, or plugged back in)
       solstice debug DIR [--json] REQUEST... (attach, continue --wait, registers, memory read, step, break add, ...: solstice debug for the list)
       solstice dis WORD... | --file PATH [--offset N] [--count N] [--address EA] [--architected] [--impi | --x86]
       solstice twinax-station [--station TYPE-MODEL] [--address 0..6] [--listen [A:]PORT] [--keymap mac|pc|FILE] [--script FILE] [--key-bar] [--control [A:]PORT]
       solstice --version";

/// `media`'s forms, as its refusals name them.
const MEDIA_FORMS: &str = "media DIR [--tape] load PATH | eject | status, media DIR --diskette load PLACE PATH | eject PLACE";

/// The usage, for the program `prog` and the boot flags an extension adds.
fn usage_text(prog: &str, extra: &[(&'static str, bool, &'static str)]) -> String {
    let mut text = USAGE.replace("solstice ", &format!("{prog} "));
    if !extra.is_empty() {
        text.push_str(&format!("\n       {prog} boot also takes:"));
        for (flag, value, help) in extra {
            text.push_str(&format!("\n           {flag}{}  {help}", if *value { " VALUE" } else { "" }));
        }
    }
    text
}

/// `int(v, 0)`: a decimal, or a 0x/0o/0b number.
fn number(v: &str) -> Option<i64> {
    let (radix, digits) = radix_digits(v);
    i64::from_str_radix(&digits, radix).ok()
}

/// [`number`] over the whole unsigned 64 bits, none negative: an effective address, where
/// the kernel's (0xffffffff...) are above i64's range.
fn unsigned(v: &str) -> Option<u64> {
    let (radix, digits) = radix_digits(v);
    u64::from_str_radix(&digits, radix).ok()
}

/// A number's radix by its 0x/0o/0b prefix (10 without one) and its digits, `_` dropped.
fn radix_digits(v: &str) -> (u32, String) {
    let lower = v.trim().to_ascii_lowercase();
    let (radix, digits) = if let Some(d) = lower.strip_prefix("0x") {
        (16, d)
    } else if let Some(d) = lower.strip_prefix("0o") {
        (8, d)
    } else if let Some(d) = lower.strip_prefix("0b") {
        (2, d)
    } else {
        (10, lower.as_str())
    };
    (radix, digits.replace('_', ""))
}

/// The arguments, as `--flag VALUE` pairs and positionals.
struct Args {
    args: Vec<String>,
    i: usize,
}

impl Args {
    fn next(&mut self) -> Option<String> {
        let v = self.args.get(self.i).cloned();
        self.i += 1;
        v
    }

    /// The value after a flag, or the usage error's reason.
    fn value(&mut self, flag: &str) -> Result<String, String> {
        self.next().ok_or_else(|| format!("{flag} needs a value"))
    }
}

/// One of the flags `init` and `config` share, the edits to a declaration, taken into `e`; `None`
/// when `arg` is not one of them.  `--no-tape` and `--no-printer` are refused with their spellings
/// now.
fn edit_flag(arg: &str, a: &mut Args, e: &mut Edits) -> Option<Result<(), String>> {
    let set = |b: &mut bool| {
        *b = true;
        Ok(())
    };
    Some(match arg {
        "--model" => a.value(arg).map(|v| e.model = Some(v)),
        "--feature" => a.value(arg).map(|v| e.feature = Some(v)),
        "--hardware-model" => a.value(arg).map(|v| e.hardware_model = Some(v)),
        "--environment" => a.value(arg).map(|v| e.environment = Some(v)),
        "--main-store" => a.value(arg).and_then(|v| v.trim().parse::<i64>().map_err(|_| "--main-store takes MB".to_string())).map(|v| e.main_store = Some(v)),
        "--disk-unit" => a.value(arg).map(|v| e.disk_units.push(Given::disk_unit(&v))),
        "--load-source" => a.value(arg).map(|v| e.load_source = Some(Given::load_source(&v))),
        "--station" => a.value(arg).map(|v| {
            if assets::names_twinax_station(&v) {
                e.twinax_stations.push(Given::twinax_station(&v))
            } else if assets::names_work_station(&v) {
                e.work_stations.push(Given::work_station(&v))
            } else {
                e.stations.push(Given::station(&v))
            }
        }),
        "--keymap" => a.value(arg).map(|v| e.keymaps.push(Given::keymap(&v))),
        "--printer" => a.value(arg).map(|v| {
            if assets::names_twinax_station(&v) {
                e.twinax_stations.push(Given::twinax_printer(&v))
            } else {
                e.printers.push(Given::printer(&v))
            }
        }),
        "--ethernet" => a.value(arg).map(|v| e.ethernet = Some((!v.is_empty()).then_some(v))),
        "--listen" => a.value(arg).map(|v| e.listen = Some(Given::listen(&v))),
        "--control-port" => a.value(arg).map(|v| e.control_port = Some(Given::control_port(&v))),
        "--remove-station" => a.value(arg).map(|v| {
            if assets::names_twinax_station(&v) {
                e.remove_twinax_stations.push(Given::twinax_station_key(&v))
            } else if assets::names_work_station(&v) {
                e.remove_work_stations.push(Given::work_station_key(&v))
            } else {
                e.remove_stations.push(Given::address(arg, &v))
            }
        }),
        "--work-station-controller" => a.value(arg).map(|v| e.work_station_controllers.push(Given::work_station_controller_kind(&v))),
        "--remove-work-station-controller" => a.value(arg).map(|v| e.remove_work_station_controllers.push(Given::work_station_controller(&v))),
        "--remove-printer" => a.value(arg).map(|v| {
            if assets::names_twinax_station(&v) {
                e.remove_twinax_stations.push(Given::twinax_station_key(&v))
            } else {
                e.remove_printers.push(Given::address(arg, &v))
            }
        }),
        "--remove-disk-unit" => a.value(arg).map(|v| e.remove_disk_units.push(Given::removed_unit(&v))),
        "--remove-tape" => set(&mut e.remove_tape),
        "--remove-ethernet" => set(&mut e.remove_ethernet),
        "--no-tape" => Err("--no-tape: it is --remove-tape".to_string()),
        "--no-printer" => Err(format!(
            "--no-printer: it is --remove-printer {} (--remove-printer {} on a B10)",
            assets::DEFAULT_PRINTER_ADDRESS,
            crate::config::B10_PRINTER.0
        )),
        _ => return None,
    })
}

/// `--session`, refused: the machine directory is the first positional argument of every command
/// that names a machine, and the flag was a second spelling of it.
fn named_first(prog: &str, cmd: &str) -> String {
    format!("--session: the machine is named first: {prog} {cmd} DIR ...")
}

/// The command line: `args` is the program's arguments, the program's own path first.  `ext`
/// adds boot flags and the run's observers (`NoExtension`: the public binary's).  Returns the
/// exit status.
pub fn main(args: Vec<String>, ext: &mut dyn Extension) -> i32 {
    crate::version::stamp(ext.build());
    let origin = args.join(" ");
    let prog = ext.program().to_string();
    let extra = ext.flags().to_vec();
    let usage = |why: &str| -> i32 {
        if !why.is_empty() {
            eprintln!("{prog}: {why}");
        }
        eprintln!("{}", usage_text(&prog, &extra));
        2
    };
    let mut a = Args { args: args.get(1..).unwrap_or_default().to_vec(), i: 0 };
    let Some(cmd) = a.next() else { return usage("") };
    let code = match cmd.as_str() {
        "init" => {
            let mut dir = None;
            let mut from: Option<String> = None;
            let mut blank: Option<u32> = None;
            let mut req = InitRequest::default();
            while let Some(arg) = a.next() {
                if let Some(outcome) = edit_flag(&arg, &mut a, &mut req.edits) {
                    if let Err(why) = outcome {
                        return usage(&why);
                    }
                    continue;
                }
                let outcome = match arg.as_str() {
                    "--from" => a.value(&arg).map(|v| { from = Some(v); }),
                    "--blank-image" => a
                        .value(&arg)
                        .and_then(|v| v.trim().parse::<u32>().map_err(|_| "--blank-image takes a disk unit's number".to_string()))
                        .map(|v| { blank = Some(v); }),
                    "--chassis" => a.value(&arg).map(|v| { req.chassis_file = Some(v); }),
                    "--factory-from" => a.value(&arg).map(|v| { req.factory_from = Some(v); }),
                    "--lan-code-from" => a.value(&arg).map(|v| { req.lan_code_from = Some(v); }),
                    "--panel-rom" => a.value(&arg).map(|v| { req.panel_rom = Some(v); }),
                    "--own-code" => { req.own_code = true; Ok(()) }
                    "--mfiop-rom" => a.value(&arg).map(|v| { req.mfiop_rom = Some(v); }),
                    "--serial" => a.value(&arg).map(|v| { req.serial = (!v.is_empty()).then(|| Given::serial(&v)); }),
                    "--unique-id" => a.value(&arg).map(|v| { req.unique_id = (!v.is_empty()).then(|| Given::unique_id(&v)); }),
                    "--any-unique-id" => {
                        req.any_unique_id = true;
                        Ok(())
                    }
                    "--factory-blank" => {
                        req.factory_blank = true;
                        Ok(())
                    }
                    "--force" => {
                        req.force = true;
                        Ok(())
                    }
                    s if s.starts_with("--") => Err(format!("unknown flag {s}")),
                    _ if dir.is_none() => {
                        dir = Some(arg.clone());
                        Ok(())
                    }
                    _ => Err("init takes one DIR".to_string()),
                };
                if let Err(why) = outcome {
                    return usage(&why);
                }
            }
            let Some(dir) = dir else { return usage("init DIR: the machine's directory") };
            if let Some(number) = blank {
                if from.is_some() || req != InitRequest::default() {
                    return usage("init DIR --blank-image N takes no other flag");
                }
                return match assets::blank_image(&dir, number) {
                    Ok(x) => {
                        println!("{}", assets::blank_line(&x));
                        0
                    }
                    Err(e) => {
                        eprintln!("init: {e}");
                        2
                    }
                };
            }
            if let Some(from) = &from {
                return match crate::snapshot::init_from(&dir, from, req.force) {
                    Ok(lines) => {
                        println!("{}", lines.join("\n"));
                        0
                    }
                    Err(why) => {
                        eprintln!("init: {why}");
                        2
                    }
                };
            }
            cmd_init(&dir, &req)
        }
        "info" => {
            let words: Vec<String> = std::iter::from_fn(|| a.next()).collect();
            let json = words.iter().any(|w| w == "--json");
            match words.iter().filter(|w| *w != "--json").collect::<Vec<_>>()[..] {
                [path] if json => cmd_info_json(path),
                [path] => cmd_info(path),
                _ => return usage("info DIR [--json] | IMAGE"),
            }
        }
        "dasd" => {
            let words: Vec<String> = std::iter::from_fn(|| a.next()).collect();
            let dry_run = words.iter().any(|w| w == "--dry-run");
            match words.iter().filter(|w| *w != "--dry-run").map(String::as_str).collect::<Vec<_>>()[..] {
                ["repair", image] if !image.starts_with("--") => cmd_dasd_repair(image, dry_run),
                _ => return usage("dasd repair IMAGE [--dry-run]"),
            }
        }
        "session" => match (a.next(), a.next()) {
            (Some(machine), None) if !machine.starts_with("--") => cmd_session(&machine),
            _ => return usage("session DIR"),
        },
        "boot" | "plugin" | "pluginpanel" => {
            let mut f = BootFlags { terminal_panel: cmd == "pluginpanel", ..BootFlags::default() };
            if cmd != "boot" {
                (f.power_up, f.at_power_off) = (PowerUp::Standby, AtPowerOff::Standby);
            }
            while let Some(arg) = a.next() {
                let outcome = match arg.as_str() {
                    // pluginpanel --boot: an IPL at power-on, as boot; a power-off stands by, as
                    // plugin: the run is the panel's until it is quit
                    "--boot" if cmd == "pluginpanel" => {
                        f.power_up = PowerUp::Ipl;
                        Ok(())
                    }
                    "--session" => Err(named_first(&prog, &cmd)),
                    "--ipl" => a.value(&arg).map(|v| { f.ipl = Some(v); }),
                    "--keyswitch" => a.value(&arg).map(|v| { f.keyswitch = Some(v); }),
                    "--cdrom" => a.value(&arg).map(|v| { f.cdrom = Some(v); }),
                    "--tape" => a.value(&arg).map(|v| { f.tape = Some(v); }),
                    "--log-level" => a.value(&arg).map(|v| { f.log_level = Some(v); }),
                    "--lan-trace" => a.value(&arg).map(|v| { f.lan_trace = Some(v); }),
                    "--twinax-trace" => a.value(&arg).map(|v| { f.twinax_trace = Some(v); }),
                    "--trace" => {
                        f.trace = Some(true);
                        Ok(())
                    }
                    "--no-trace" => {
                        f.trace = Some(false);
                        Ok(())
                    }
                    "--bus-trace" => {
                        f.bus_trace = Some(true);
                        Ok(())
                    }
                    "--debug-on-fatal" => {
                        f.debug_on_fatal = true;
                        Ok(())
                    }
                    "--no-bus-trace" => {
                        f.bus_trace = Some(false);
                        Ok(())
                    }
                    "--stop" => a.value(&arg).and_then(|v| number(&v).filter(|n| *n >= 0).ok_or_else(|| "--stop takes a count".to_string())).map(|v| { f.stop = Some(Step(v as u64)); }),
                    "--terminal" => a.value(&arg).and_then(|v| match v.as_str() {
                        "operator" | "trace" => {
                            f.terminal = Some(v);
                            Ok(())
                        }
                        _ => Err("--terminal operator|trace".to_string()),
                    }),
                    "--wall-clock" => {
                        f.wall_clock = Some(true);
                        Ok(())
                    }
                    "--no-wall-clock" => {
                        f.wall_clock = Some(false);
                        Ok(())
                    }
                    "--show-hidden-input" => {
                        f.show_hidden_input = Some(true);
                        Ok(())
                    }
                    "--no-show-hidden-input" => {
                        f.show_hidden_input = Some(false);
                        Ok(())
                    }
                    "--no-panel" => {
                        f.no_panel = true;
                        Ok(())
                    }
                    "--snapshot-at" => a.value(&arg).and_then(|v| number(&v).filter(|n| *n > 0).ok_or_else(|| "--snapshot-at takes a step".to_string())).map(|v| { f.snapshot_at = Some(Step(v as u64)); }),
                    "--resume" => {
                        f.resume = true;
                        Ok(())
                    }
                    s if !s.starts_with("--") && f.machine.is_none() => {
                        f.machine = Some(arg.clone());
                        Ok(())
                    }
                    s if !s.starts_with("--") => Err(format!("{cmd} names one machine, DIR; {s} is a second")),
                    s => match extra.iter().find(|(flag, _, _)| *flag == s) {
                        Some((flag, true, _)) => a.value(flag).and_then(|v| ext.take(flag, Some(&v))),
                        Some((flag, false, _)) => ext.take(flag, None),
                        None => Err(format!("unknown argument {s}")),
                    },
                };
                if let Err(why) = outcome {
                    return usage(&why);
                }
            }
            cmd_boot(&f, &origin, ext)
        }
        "panel" => {
            let (mut machine, mut views) = (None, Vec::new());
            let (mut words, mut keyswitch): (Vec<String>, Option<String>) = (Vec::new(), None);
            while let Some(arg) = a.next() {
                let outcome = match arg.as_str() {
                    "--session" => Err(named_first(&prog, &cmd)),
                    "--raw" => {
                        views.push(PanelView::Raw);
                        Ok(())
                    }
                    "--once" => {
                        views.push(PanelView::Once);
                        Ok(())
                    }
                    "--window" => {
                        views.push(PanelView::Window);
                        Ok(())
                    }
                    "--png" => a.value(&arg).map(|v| views.push(PanelView::Png(v))),
                    "--keyswitch" => a.value(&arg).and_then(|v| {
                        match v.parse::<Keylock>() {
                            Ok(k) => {
                                keyswitch = Some(k.name().to_string());
                                Ok(())
                            }
                            Err(()) => Err(format!("--keyswitch {v}: the positions are M (manual), N (normal)")),
                        }
                    }),
                    s if !s.starts_with("--") && machine.is_none() => {
                        machine = Some(arg.clone());
                        Ok(())
                    }
                    s if !s.starts_with("--") => {
                        words.push(arg.clone());
                        Ok(())
                    }
                    s => Err(format!("unknown argument {s}")),
                };
                if let Err(why) = outcome {
                    return usage(&why);
                }
            }
            let Some(machine) = machine else { return usage("panel DIR [--once | --raw | --window | --png FILE]") };
            if views.len() > 1 {
                return usage("panel: one of --once, --raw, --window and --png");
            }
            if !words.is_empty() {
                // a request of the control panel's, asked of the running machine
                const FORMS: &str = "panel DIR keylock M|N | ipl-type A|B|C|D | ipl [A|B|C|D] [--keyswitch M|N] | power on|off|fail | cpfunction 0..255 | key select-up|select-down|enter|delayed-off | switches LR[M] | auto-impl on|off | load";
                if !views.is_empty() || words.len() > 2 {
                    return usage(FORMS);
                }
                let arg = words.get(1).map(|t| t.trim().to_string());
                let Ok(keylock) = keyswitch.as_deref().map(str::parse::<Keylock>).transpose() else { return usage(FORMS) };
                let req = match (words[0].as_str(), arg.as_deref()) {
                    ("cpfunction", Some(f)) if keylock.is_none() => match f.parse::<crate::media::PanelFunction>() {
                        Ok(f) => Some(PanelRequest::CpFunction(f)),
                        Err(why) => return usage(why),
                    },
                    ("ipl", None) => Some(PanelRequest::StartIpl { ipl_type: None, keylock }),
                    ("ipl", Some(t)) => t.parse::<IplType>().ok().map(|t| PanelRequest::StartIpl { ipl_type: Some(t), keylock }),
                    ("ipl-type", Some(t)) if keylock.is_none() => t.parse::<IplType>().ok().map(PanelRequest::IplType),
                    ("power", Some("on")) if keylock.is_none() => Some(PanelRequest::PowerOn),
                    ("power", Some("off")) if keylock.is_none() => Some(PanelRequest::PowerOff),
                    ("power", Some("fail")) if keylock.is_none() => Some(PanelRequest::PowerFail),
                    ("auto-impl", Some(state @ ("on" | "off"))) if keylock.is_none() => Some(PanelRequest::AutoImpl(state == "on")),
                    ("keylock", Some(k)) if keylock.is_none() => k.parse::<Keylock>().ok().map(PanelRequest::Keylock),
                    // the System/38's operator/service panel: its switches as --ipl names them, Load
                    ("switches", Some(r)) if keylock.is_none() => {
                        r.parse::<RotarySwitches>().ok().map(|r| PanelRequest::Switches { left: Some(r.left), right: Some(r.right), maintenance: Some(r.maintenance) })
                    }
                    ("load", None) if keylock.is_none() => Some(PanelRequest::Load),
                    ("key", Some(k)) if keylock.is_none() => k.parse::<crate::media::PanelKey>().ok().map(PanelRequest::Key),
                    _ => None,
                };
                return req.map_or_else(|| usage(FORMS), |req| crate::media::cmd_panel_request(&machine, req));
            }
            if keyswitch.is_some() {
                return usage("panel: --keyswitch goes with ipl");
            }
            cmd_panel(&machine, &views.pop().unwrap_or(PanelView::Terminal))
        }
        "media" => {
            let (mut machine, mut tape, mut diskette, mut action, mut path, mut location) = (None, false, false, None, None, None);
            while let Some(arg) = a.next() {
                let outcome = match arg.as_str() {
                    "--session" => Err(named_first(&prog, &cmd)),
                    "--tape" => {
                        tape = true;
                        Ok(())
                    }
                    "--diskette" => {
                        diskette = true;
                        Ok(())
                    }
                    s if s.starts_with("--") => Err(format!("unknown argument {s}")),
                    _ if machine.is_none() => {
                        machine = Some(arg.clone());
                        Ok(())
                    }
                    _ if action.is_none() => {
                        action = Some(arg.clone());
                        Ok(())
                    }
                    // a System/38's diskette magazine drive: the place, then what goes in it
                    _ if diskette && location.is_none() && action.as_deref() != Some("status") => {
                        location = Some(arg.clone());
                        Ok(())
                    }
                    _ if path.is_none() => {
                        path = Some(arg.clone());
                        Ok(())
                    }
                    _ => Err(MEDIA_FORMS.to_string()),
                };
                if let Err(why) = outcome {
                    return usage(&why);
                }
            }
            // `media mk-s38-aipl-floppy TAPE OUT`: no machine, a diskette made from a tape
            if machine.as_deref() == Some("mk-s38-aipl-floppy") {
                let (Some(tape_path), Some(out)) = (action, path) else { return usage("media mk-s38-aipl-floppy TAPE.tap|TAPE.aws OUT.imd") };
                if tape || diskette {
                    return usage("media mk-s38-aipl-floppy TAPE.tap|TAPE.aws OUT.imd (no --tape or --diskette: the tape is named)");
                }
                return cmd_media_mk_s38_aipl_floppy(&tape_path, &out);
            }
            // `media mk-blank-diskette FORMAT OUT`: no machine, a blank diskette
            if machine.as_deref() == Some("mk-blank-diskette") {
                let (Some(format), Some(out)) = (action, path) else { return usage("media mk-blank-diskette FORMAT OUT.imd (FORMAT 1, 2d-256, 2d-512 or 2d-1k)") };
                if tape || diskette {
                    return usage("media mk-blank-diskette FORMAT OUT.imd (no --tape or --diskette)");
                }
                return cmd_media_mk_blank_diskette(&format, &out);
            }
            // `media mk-text-tape OUT`: no machine, a composed reel
            if machine.as_deref() == Some("mk-text-tape") {
                let (Some(out), None) = (action, path) else { return usage("media mk-text-tape OUT.tap|OUT.aws") };
                if tape || diskette {
                    return usage("media mk-text-tape OUT.tap|OUT.aws (no --tape or --diskette: the reel is named)");
                }
                return cmd_media_mk_text_tape(&out);
            }
            let (Some(machine), Some(action)) = (machine, action) else { return usage(MEDIA_FORMS) };
            if tape && diskette {
                return usage("media: --tape or --diskette, not both");
            }
            if diskette {
                if action == "status" {
                    return cmd_media(&machine, false, &action, None);
                }
                let Some(location) = location else { return usage("media DIR --diskette load M1|M2|M1.1-M2.10|S1|S2|S3 PATH | eject PLACE") };
                return crate::media::cmd_media_diskette(&machine, &action, &location, path.as_deref());
            }
            cmd_media(&machine, tape, &action, path.as_deref())
        }
        "report" => {
            // `solstice report DIR [tasks]`: a running machine's report, into its trace and here
            let Some(machine) = a.next() else { return usage("report DIR [tasks] | report PACKAGE [tasks | COMMAND ...]") };
            // a CISC or System/38 snapshot's package, read offline: the census, or a debugger inspect command
            // (the rest of the line is the command's)
            if std::path::Path::new(&machine).is_file() {
                let words: Vec<String> = std::iter::from_fn(|| a.next()).collect();
                return crate::cisc::report_offline(std::path::Path::new(&machine), crate::cisc::Offline::of(&words));
            }
            let what = a.next().unwrap_or_else(|| "tasks".to_string());
            let what: crate::control::Report = match what.parse() {
                Ok(r) => r,
                Err(e) => return usage(&e),
            };
            let dir = solstice_media::medium::absolute(&machine);
            crate::control::report("report", crate::control::ask_once(&dir, &crate::control::Ask::Report { what }, std::time::Duration::from_secs(30)))
        }
        "lan" => {
            // `solstice lan DIR down|up`: the running machine's LAN cable pulled or plugged back
            let (Some(machine), Some(state)) = (a.next(), a.next()) else { return usage("lan DIR down | up") };
            let down = match state.as_str() {
                "down" => true,
                "up" => false,
                _ => return usage("lan DIR down | up"),
            };
            let dir = solstice_media::medium::absolute(&machine);
            crate::control::report("lan", crate::control::ask_once(&dir, &crate::control::Ask::Link { down }, std::time::Duration::from_secs(30)))
        }
        "panic" | "snapshot" => {
            let (mut machine, mut stop, mut reason, mut delete) = (None, false, Vec::new(), None);
            while let Some(arg) = a.next() {
                let outcome = match arg.as_str() {
                    "--session" => Err(named_first(&prog, &cmd)),
                    "--stop" if cmd == "snapshot" => {
                        stop = true;
                        Ok(())
                    }
                    "--delete" if cmd == "snapshot" => a.value(&arg).map(|v| delete = Some(v)),
                    s if s.starts_with("--") => Err(format!("unknown argument {s}")),
                    _ if machine.is_none() => {
                        machine = Some(arg.clone());
                        Ok(())
                    }
                    _ => {
                        reason.push(arg.clone());
                        Ok(())
                    }
                };
                if let Err(why) = outcome {
                    return usage(&why);
                }
            }
            let Some(machine) = machine else {
                return usage(&if cmd == "snapshot" { "snapshot DIR [--stop] [reason...] | snapshot DIR --delete NAME".to_string() } else { format!("{cmd} DIR [reason...]") });
            };
            if let Some(which) = delete {
                if stop || !reason.is_empty() {
                    return usage("snapshot DIR --delete NAME takes no --stop and no reason");
                }
                return crate::snapshot::cmd_snapshot_delete(&machine, &which);
            }
            if cmd == "panic" {
                crate::snapshot::cmd_panic(&machine, &reason.join(" "))
            } else {
                crate::snapshot::cmd_snapshot(&machine, stop, &reason.join(" "))
            }
        }
        "debug" => crate::debug::native::cli::main(&prog, &std::iter::from_fn(|| a.next()).collect::<Vec<_>>()),
        "s38tn" => crate::s38tn::cmd_s38tn(&std::iter::from_fn(|| a.next()).collect::<Vec<_>>()),
        "dis" => {
            let (mut words, mut file, mut offset, mut count, mut address, mut architected, mut isa) = (Vec::new(), None, 0u64, 0u64, 0u64, false, Isa::Ppc);
            while let Some(arg) = a.next() {
                let outcome = match arg.as_str() {
                    "--file" => a.value(&arg).map(|v| {
                        file = Some(v);
                    }),
                    "--offset" | "--count" | "--address" => {
                        let flag = arg.clone();
                        a.value(&arg).and_then(|v| unsigned(&v).ok_or_else(|| format!("{flag} takes a number"))).map(|n| match flag.as_str() {
                            "--offset" => offset = n,
                            "--count" => count = n,
                            _ => address = n,
                        })
                    }
                    "--architected" => {
                        architected = true;
                        Ok(())
                    }
                    "--impi" => {
                        isa = Isa::Impi;
                        Ok(())
                    }
                    "--x86" => {
                        isa = Isa::X86;
                        Ok(())
                    }
                    s if s.starts_with("--") => Err(format!("unknown argument {s}")),
                    _ => {
                        words.push(arg.clone());
                        Ok(())
                    }
                };
                if let Err(why) = outcome {
                    return usage(&why);
                }
            }
            cmd_dis(&words, file.as_deref(), offset, count, address, architected, isa)
        }
        "twinax-station" => {
            let (mut station, mut address, mut listen, mut control) = ("3179-2".to_string(), 0u8, "127.0.0.1:5250".to_string(), None);
            let (mut keymap, mut script, mut key_bar) = ("mac".to_string(), None, false);
            while let Some(arg) = a.next() {
                let outcome = match arg.as_str() {
                    "--station" => a.value(&arg).map(|v| station = v),
                    "--address" => a.value(&arg).and_then(|v| v.parse::<u8>().ok().filter(|n| *n <= 6).ok_or_else(|| "--address takes 0..6".to_string())).map(|n| address = n),
                    "--listen" => a.value(&arg).map(|v| listen = if v.contains(':') { v } else { format!("127.0.0.1:{v}") }),
                    "--control" => a.value(&arg).map(|v| control = Some(if v.contains(':') { v } else { format!("127.0.0.1:{v}") })),
                    "--keymap" => a.value(&arg).map(|v| keymap = v),
                    "--script" => a.value(&arg).map(|v| script = Some(v)),
                    "--key-bar" => {
                        key_bar = true;
                        Ok(())
                    }
                    s => Err(format!("unknown argument {s}")),
                };
                if let Err(why) = outcome {
                    return usage(&why);
                }
            }
            cmd_twinax_station(&station, address, listen, control, &keymap, script.as_deref(), key_bar)
        }
        "config" => {
            const FORMS: &str = "config [--md] | config --config FILE | config DIR [EDITS...]";
            let (mut dir, mut file, mut md, mut edits) = (None, None, false, Edits::default());
            while let Some(arg) = a.next() {
                if let Some(outcome) = edit_flag(&arg, &mut a, &mut edits) {
                    if let Err(why) = outcome {
                        return usage(&why);
                    }
                    continue;
                }
                let outcome = match arg.as_str() {
                    "--config" => a.value(&arg).map(|v| { file = Some(v); }),
                    "--md" => {
                        md = true;
                        Ok(())
                    }
                    s if s.starts_with("--") => Err(format!("unknown argument {s}")),
                    _ if dir.is_none() => {
                        dir = Some(arg.clone());
                        Ok(())
                    }
                    _ => Err(FORMS.to_string()),
                };
                if let Err(why) = outcome {
                    return usage(&why);
                }
            }
            match dir {
                None if edits != Edits::default() => usage("config DIR EDITS...: the machine is named first"),
                None => cmd_config(file.as_deref(), md),
                Some(_) if file.is_some() || md => usage(FORMS),
                Some(dir) => cmd_configure(&dir, &edits),
            }
        }
        "-V" | "--version" | "version" => {
            println!("{}", crate::version::line());
            0
        }
        "-h" | "--help" | "help" => {
            println!("{}", usage_text(&prog, &extra));
            0
        }
        other => return usage(&format!("unknown command {other}")),
    };
    code
}

/// `twinax-station`: one twinax station on a raw terminal, a frame script in front of it
/// ([`crate::rawterm`]).
fn cmd_twinax_station(station: &str, address: u8, listen: String, control: Option<String>, keymap: &str, script: Option<&str>, key_bar: bool) -> i32 {
    let run = || -> Result<(), String> {
        let (devtype, model) = station.split_once('-').ok_or_else(|| format!("--station {station}: TYPE-MODEL, as 3196-A1"))?;
        let model = solstice_devices::twinax_station::lookup(devtype, model).ok_or_else(|| {
            let known: Vec<String> = solstice_devices::TWINAX_STATIONS.iter().map(|t| t.name()).collect();
            format!("no twinax station {station}: there are {}", known.join(", "))
        })?;
        let text = match script {
            Some(path) => std::fs::read_to_string(path).map_err(|e| format!("the script {path}: {e}"))?,
            None => crate::rawterm::DEMO.to_string(),
        };
        crate::rawterm::serve(crate::rawterm::Serve {
            station: solstice_devices::TwinaxStation::new(model, address),
            listen,
            control,
            keymap: crate::rawterm::Keymap::named(keymap)?,
            script: crate::rawterm::parse_script(&text)?,
            key_bar,
        })
    };
    match run() {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("solstice twinax-station: {e}");
            1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A machine directory with the reference machine (and a station), and a file standing in
    /// for a disc and a tape.
    fn machine(name: &str) -> (std::path::PathBuf, String, String) {
        let dir = std::env::temp_dir().join(format!("solstice-boot-flags-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let req = InitRequest { edits: crate::assets::Edits { stations: vec![Given::station("0.0=3477-FC:2419")], ..crate::assets::Edits::default() }, ..InitRequest::default() };
        assets::init(&dir.display().to_string(), &req).unwrap();
        let (disc, tape) = (dir.join("disc.iso"), dir.join("cart.tap"));
        std::fs::write(&disc, b"disc").unwrap();
        std::fs::write(&tape, b"tape").unwrap();
        (dir, disc.display().to_string(), tape.display().to_string())
    }

    /// `dis --address` takes the whole unsigned 64 bits -- the kernel's effective addresses
    /// (0xffffffff...) are above i64's range -- and `--offset`, `--count` and `--address` take
    /// no negative number.
    #[test]
    fn dis_takes_an_address_above_i64() {
        assert_eq!(unsigned("0xffffffffc61d8f70"), Some(0xffff_ffff_c61d_8f70));
        assert_eq!(unsigned("18446744073709551615"), Some(u64::MAX));
        assert_eq!((unsigned("0x1_0000"), unsigned("0b101"), unsigned("0o17")), (Some(0x10000), Some(5), Some(15)));
        assert_eq!((unsigned("-1"), unsigned("0x1_0000_0000_0000_0000"), unsigned("x")), (None, None, None));
        let dir = std::env::temp_dir().join(format!("solstice-dis-address-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let code = dir.join("code.bin");
        std::fs::write(&code, [0x3c, 0x40, 0xf1, 0x11]).unwrap();
        let run = |args: &[&str]| main(["solstice", "dis"].iter().chain(args).map(|a| a.to_string()).collect(), &mut NoExtension);
        let file = code.display().to_string();
        assert_eq!(run(&["--file", &file, "--address", "0xffffffffc61d8f70", "--count", "1"]), 0);
        assert_eq!(run(&["--file", &file, "--count", "18446744073709551615"]), 0, "a count past the file reads to its end");
        for flag in ["--address", "--offset", "--count"] {
            assert_eq!(run(&["--file", &file, flag, "-4"]), 2, "{flag} -4");
        }
        crate::remove_test_dir(&dir);
    }

    #[test]
    fn init_takes_the_identity_flags() {
        let dir = std::env::temp_dir().join(format!("solstice-init-identity-flags-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let run = |args: &[&str]| main(["solstice", "init"].iter().chain(args).map(|a| a.to_string()).collect(), &mut NoExtension);
        let store = |m: &str| crate::chassis::read_nv(&assets::nv_store(&dir.join(m))).unwrap();
        let (a, b, c) = (dir.join("a").display().to_string(), dir.join("b").display().to_string(), dir.join("c").display().to_string());
        assert_eq!(run(&[&a, "--factory-blank"]), 0);
        assert!(!store("a").contains_key(&solstice_environment::placement::NV_SYSTEM), "no system record: factory blank");
        assert_ne!(run(&[&b, "--unique-id", "0123456789AB"]), 0);
        assert!(!dir.join("b").exists());
        assert_eq!(run(&[&b, "--unique-id", "0123456789AB", "--any-unique-id"]), 0);
        assert_eq!(crate::chassis::unique_id_of(&store("b")), Some([0x01, 0x23, 0x45, 0x67, 0x89, 0xab]));
        assert_eq!(run(&[&c, "--serial", "10-5E7A5"]), 0);
        assert!(crate::chassis::unique_id_accepted(&crate::chassis::unique_id_of(&store("c")).unwrap()));
        crate::remove_test_dir(&dir);
    }

    /// `--hardware-model` is an edit flag: `init` declares it beside the VPD's model and feature,
    /// and `config --hardware-model ""` takes it back.
    #[test]
    fn init_and_config_take_the_hardware_model() {
        let dir = std::env::temp_dir().join(format!("solstice-hardware-model-flag-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let run = |cmd: &str, args: &[&str]| main(["solstice", cmd].iter().chain(args).map(|a| a.to_string()).collect(), &mut NoExtension);
        let m = dir.join("m").display().to_string();
        assert_eq!(run("init", &[&m, "--model", "820", "--feature", "2395", "--hardware-model", "150"]), 0);
        let c = assets::load_chassis(&m).unwrap().machine;
        assert_eq!((c.model.as_str(), c.feature.as_str(), c.hardware_model.as_deref()), ("820", "2395", Some("150")));
        assert_eq!(run("config", &[&m, "--hardware-model", ""]), 0);
        assert_eq!(assets::load_chassis(&m).unwrap().machine.hardware_model, None);
        assert_eq!(run("config", &[&m, "--hardware-model", "15000"]), 2, "four characters at most");
        let sim = dir.join("sim").display().to_string();
        assert_eq!(run("init", &[&sim, "--environment", "simulator", "--hardware-model", "150"]), 2, "the hardware environment's key");
        assert!(!dir.join("sim").exists());
        // a simulator machine to the hardware environment and its key in one edit
        let file = dir.join("file").display().to_string();
        assert_eq!(run("init", &[&file, "--environment", "simulator"]), 0);
        assert_eq!(run("config", &[&file, "--environment", "hardware", "--hardware-model", "150"]), 0);
        let c = assets::load_chassis(&file).unwrap().machine;
        assert_eq!((c.environment, c.hardware_model.as_deref()), (config::MachineEnvironment::Hardware, Some("150")));
        crate::remove_test_dir(&dir);
    }

    /// A B10 on its own code: its cable printer taken out and declared again by flags, a
    /// display named without a port refused, and a printer named with one.
    #[test]
    fn a_cable_printer_is_declared_and_removed_by_flags() {
        let dir = std::env::temp_dir().join(format!("solstice-cable-printer-flags-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let run = |cmd: &str, args: &[&str]| main(["solstice", cmd].iter().chain(args).map(|a| a.to_string()).collect(), &mut NoExtension);
        let m = dir.join("m").display().to_string();
        let printers = |m: &str| assets::load_chassis(m).unwrap().twinax_stations.iter().filter(|s| s.printer().is_some()).map(|s| (s.name(), s.device())).collect::<Vec<_>>();
        assert_eq!(run("init", &[&m, "--model", "B10", "--own-code"]), 0);
        assert_eq!(printers(&m), [("2.0.1".to_string(), "5225-1".to_string())]);
        assert_eq!(run("config", &[&m, "--remove-printer", "2.0.1"]), 0);
        assert!(printers(&m).is_empty());
        assert_eq!(run("config", &[&m, "--printer", "2.0.1=5225-1"]), 0);
        assert_eq!(printers(&m), [("2.0.1".to_string(), "5225-1".to_string())]);
        assert_eq!(run("config", &[&m, "--remove-station", "2.0.1"]), 0);
        assert_eq!(run("config", &[&m, "--station", "2.0.1=5225-1"]), 0, "a printer has no port");
        assert_eq!(printers(&m).len(), 1);
        assert_eq!(run("config", &[&m, "--station", "2.0.2=5225-1:2400"]), 2, "a printer with a port");
        assert_eq!(run("config", &[&m, "--station", "2.0.2=3179-2"]), 2, "a display without one");
        assert_eq!(run("config", &[&m, "--printer", "2.0.2=3179-2"]), 2, "a display as a printer");
        crate::remove_test_dir(&dir);
    }

    /// `config DIR` with the flags `init` takes edits the machine; the edit flags are one set,
    /// and the old spellings of the removals are refused, naming the new ones.
    #[test]
    fn config_takes_inits_edit_flags_and_the_old_spellings_are_refused() {
        let dir = std::env::temp_dir().join(format!("solstice-config-flags-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let run = |cmd: &str, args: &[&str]| main(["solstice", cmd].iter().chain(args).map(|a| a.to_string()).collect(), &mut NoExtension);
        let m = dir.join("m").display().to_string();
        assert_eq!(run("init", &[&m, "--no-tape"]), 2, "--no-tape is --remove-tape");
        assert_eq!(run("init", &[&m, "--no-printer"]), 2, "--no-printer is --remove-printer 3.0");
        assert!(!dir.join("m").exists());
        assert_eq!(run("init", &[&m, "--remove-tape", "--remove-printer", "3.0"]), 0);
        let c = assets::load_chassis(&m).unwrap();
        assert!(c.tape.is_none() && c.sorted_stations().iter().all(|s| !s.printer()));
        assert_eq!(run("config", &[&m, "--printer", "3.0", "--station", "1.0=3477-FC:2324", "--listen", "0.0.0.0"]), 0);
        let c = assets::load_chassis(&m).unwrap();
        assert_eq!(c.sorted_stations().iter().map(|s| s.name()).collect::<Vec<_>>(), ["0.0", "1.0", "3.0"]);
        assert_eq!(c.listen.addresses, [std::net::IpAddr::from([0, 0, 0, 0])]);
        assert_eq!(run("config", &[&m]), 0, "the declaration as it reads");
        assert_eq!(run("config", &["--station", "1.0=3477-FC:2324"]), 2, "the machine is named first");
        assert_eq!(run("config", &[&m, "--md"]), 2);
        assert_eq!(run("config", &[&m, "--serial", "10-12345"]), 2, "identity is init's");
        assert_eq!(run("config", &[&m, "--remove-station", "5.0"]), 2);
        crate::remove_test_dir(&dir);
    }

    /// `init --model F02` declares the CISC machine: the F02's chassis, a blank sparse 6607-030 image,
    /// the image kind written; its rules refuse what an F02 has not, naming the key.
    #[test]
    fn init_model_f02_declares_the_cisc_machine() {
        let dir = std::env::temp_dir().join(format!("solstice-init-f02-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let run = |args: &[&str]| main(["solstice", "init"].iter().chain(args).map(|a| a.to_string()).collect(), &mut NoExtension);
        let m = dir.join("f02").display().to_string();
        assert_eq!(run(&[&m, "--model", "F02"]), 0);
        let text = std::fs::read_to_string(dir.join("f02").join("chassis.toml")).unwrap();
        assert!(text.contains("image = \"cisc-v3r2-tape\"") && text.contains("type = \"6607-030\"") && text.contains("type = \"6335-001\""), "{text}");
        let c = crate::assets::load_chassis(&m).unwrap();
        assert_eq!((c.machine.model.as_str(), c.machine.feature.as_str(), c.machine.main_store), ("F02", "2584", 32));
        assert!(c.machine.image.is_cisc() && c.optical.is_none());
        assert_eq!(c.stations, [crate::config::default_console()], "the system console at 0.0");
        assert!(text.contains("[station.\"0.0\"]") && text.contains("device = \"3179-2\"\nport = 2323"), "{text}");
        let img = dir.join("f02").join("storage").join("dasd0.qcow2");
        assert_eq!(crate::dasd::describe(&img.display().to_string()).unwrap().size, crate::dasd::cisc_geometry("6607-030").unwrap().size(), "a blank 6607-030");
        let mut unit = solstice_devices::dasd::Store::open(&img, false).unwrap();
        assert_eq!(unit.data_extents().unwrap(), vec![], "all holes: no RISC page in it");
        // the factory disk takes the install tape: one that is not refuses before anything is
        // written, and a RISC machine takes none
        let bogus = dir.join("not-a-tape.tap");
        std::fs::write(&bogus, [0u8; 64]).unwrap();
        let t = dir.join("f02t").display().to_string();
        assert_eq!(run(&[&t, "--model", "F02", "--factory-from", &bogus.display().to_string()]), 2);
        assert!(!dir.join("f02t").exists(), "refused before anything is written");
        assert_eq!(run(&[&dir.join("rt").display().to_string(), "--factory-from", &bogus.display().to_string()]), 2);
        assert!(!dir.join("rt").exists());
        // the F02's store is a 9402's
        let nv = std::fs::read_to_string(dir.join("f02").join("storage").join("sp-nvram.json")).unwrap();
        assert!(nv.contains("\"type\": \"9402\""), "{nv}");
        // a RISC machine's file says nothing of the image
        let r = dir.join("risc").display().to_string();
        assert_eq!(run(&[&r]), 0);
        let risc = std::fs::read_to_string(dir.join("risc").join("chassis.toml")).unwrap();
        assert!(!risc.contains("risc-i-base") && !risc.contains("cisc-v3r2-tape"), "{risc}");
        // the F02's rules
        let refused = |edit: &dyn Fn(&mut ChassisConfig)| {
            let mut c = crate::config::f02_chassis();
            edit(&mut c);
            crate::config::validate(&c).unwrap_err().0
        };
        assert_eq!(refused(&|c| c.machine.main_store = 4096), "[machine] main_store = 4096 MB: the F02 takes at most 2040 MB of main store");
        assert!(refused(&|c| c.machine.main_store = 37).ends_with("the nearest sizes are 36 or 38 MB"));
        // the B10 takes any whole MB from 4 to 255, the most OS/400 V1R1 runs at, sizes no
        // main-storage cards present included (37, 255)
        let b10 = |mb: i64| {
            let mut c = crate::config::cisc_chassis(crate::config::CiscModel::B10);
            c.machine.main_store = mb;
            crate::config::validate(&c).map_err(|e| e.0)
        };
        for mb in [4, 16, 17, 37, 255] {
            assert!(b10(mb).is_ok(), "the B10 at {mb} MB: {:?}", b10(mb));
        }
        assert_eq!(b10(256).unwrap_err(), "[machine] main_store = 256 MB: the B10 takes at most 255 MB of main store");
        assert!(b10(3).is_err());
        assert!(refused(&|c| c.machine.model = "150".into()).contains("the 9402 A02, F02, F04 and D02"));
        assert!(refused(&|c| c.optical = Some(crate::config::Part::new("6320", "002", ""))).starts_with("[optical]"));
        assert!(refused(&|c| c.machine.environment = crate::config::MachineEnvironment::Simulator).contains("bus unit 0"));
        // the console: one display at 0.0 declares the MFIOP's workstation function; nothing else
        use crate::twinax::{Address, Station};
        let mut c = crate::config::f02_chassis();
        assert!(crate::config::validate(&c).is_ok(), "the console the F02 declares");
        assert!(refused(&|c| c.stations.push(Station::display(Address::CONSOLE, "3477", "0FC", 2324))).contains("0.0"), "one console at 0.0");
        c.stations.clear();
        assert!(crate::config::validate(&c).is_ok(), "an F02 with no console");
        let at = |port, switch| Address::new(port, switch).unwrap();
        assert!(refused(&|c| c.stations.push(Station::display(at(0, 1), "3179", "002", 2324))).starts_with("[station.\"0.1\"]"));
        assert!(refused(&|c| c.stations.push(Station::printer_at(Address::CONSOLE, "3812", "001", "print"))).starts_with("[printer.\"0.0\"]"));
        crate::remove_test_dir(&dir);
    }

    /// `init --model S38` declares the System/38 that IMPLs from its media: 8 MB, image s38,
    /// the console at 0.0 on 2323 and the 3430, an empty storage/diskettes/ and no service
    /// processor's store; its boot names the rotary switches.  A toy is declared by its file.
    #[test]
    fn init_model_s38_declares_the_system_38() {
        let dir = std::env::temp_dir().join(format!("solstice-init-s38-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let m = dir.join("s38").display().to_string();
        assert_eq!(main(["solstice", "init", m.as_str(), "--model", "S38"].map(String::from).to_vec(), &mut NoExtension), 0);
        let text = std::fs::read_to_string(dir.join("s38").join("chassis.toml")).unwrap();
        assert!(text.contains("image = \"s38\"") && text.contains("[tape]\ntype = \"3430\"\n") && !text.contains("image_file") && !text.contains("disk_unit") && !text.contains("serial"), "{text}");
        let storage = dir.join("s38").join("storage");
        assert!(storage.join("diskettes").is_dir() && !storage.join("sp-nvram.json").exists());
        for drive in ["62PC1.img", "62PC2.img"] {
            assert_eq!(std::fs::metadata(storage.join(drive)).map(|m| m.len()).ok(), Some(0), "{drive}: new, empty");
        }
        let c = crate::assets::load_chassis(&m).unwrap();
        assert_eq!(c.machine.image, solstice_environment::cisc::ImageKind::S38);
        assert_eq!((c.machine.model.as_str(), c.machine.main_store), ("S38", 8));
        assert_eq!(c.stations, [crate::config::default_console()], "the system console at 0.0, its listener on 2323");
        assert_eq!(c.tape.as_ref().map(crate::config::Part::type_text).as_deref(), Some("3430"));
        assert_eq!(c.work_station_controllers, [crate::work_station::DEFAULT_CONTROLLER], "a WSCE at OU 30");
        assert_eq!(c.work_stations, crate::work_station::WorkStation::s38_defaults(), "four 3179-2s at 30-00..30-03, on 2324..2327");
        assert_eq!(c.work_stations.iter().map(|w| (w.name(), w.port)).collect::<Vec<_>>(), [("30-00".to_string(), 2324), ("30-01".to_string(), 2325), ("30-02".to_string(), 2326), ("30-03".to_string(), 2327)]);
        // config edits its display stations: an OU-UU names one, a P.S a twinax device
        assert_eq!(main(["solstice", "config", m.as_str(), "--station", "30-05=5251-11:2335", "--remove-station", "30-00"].map(String::from).to_vec(), &mut NoExtension), 0);
        let edited = crate::assets::load_chassis(&m).unwrap();
        assert_eq!(edited.work_stations.iter().map(|w| (w.name(), w.port)).collect::<Vec<_>>(), [("30-01".to_string(), 2325), ("30-02".to_string(), 2326), ("30-03".to_string(), 2327), ("30-05".to_string(), 2335)]);
        assert_eq!(main(["solstice", "config", m.as_str(), "--remove-work-station-controller", "30"].map(String::from).to_vec(), &mut NoExtension), 0);
        let bare = crate::assets::load_chassis(&m).unwrap();
        assert!(bare.work_station_controllers.is_empty() && bare.work_stations.is_empty());
        assert_eq!(main(["solstice", "config", m.as_str(), "--station", "30-00=3179-2:2324"].map(String::from).to_vec(), &mut NoExtension), 0);
        assert_eq!(crate::assets::load_chassis(&m).unwrap().work_station_controllers, [crate::work_station::DEFAULT_CONTROLLER], "the WSCE declared again");
        let info = crate::assets::describe_lines(&m).unwrap();
        for want in ["a System/38, 5381 system unit (image s38), main store 8 MB", "62PC1.img: empty -- a new drive at OU 11", "62PC2.img: empty -- a new drive at OU 51", "diskettes.json: the drive is empty", "tape unit  3430"] {
            assert!(info.iter().any(|l| l.contains(want)), "{want}: {info:?}");
        }
        assert!(!info.iter().any(|l| l.starts_with("identity") || l.starts_with("DASD") || l.starts_with("LAN")), "{info:?}");
        let flags = |ipl: &str| BootFlags { machine: Some(m.clone()), ipl: Some(ipl.to_string()), power_up: PowerUp::Ipl, at_power_off: AtPowerOff::Unplug, ..BootFlags::default() };
        let run = |a: &BootFlags| ipl_from_flags(&mut assets::load_chassis(&m).unwrap(), &m, a);
        let (ipl, named) = run(&flags("20M")).unwrap();
        assert_eq!((ipl.rotary.map(|r| r.digits()), named.tape, named.cdrom), (Some("20M".to_string()), None, None));
        assert!(ipl.notes["ipl_from"].contains("the alternate IMPL"));
        assert!(run(&flags("D")).unwrap_err().0.contains("rotary switches"));
        // plugin stands by with the switches at 0 Normal, set at the panel; it names none
        let plugin = |ipl: Option<&str>| BootFlags { machine: Some(m.clone()), ipl: ipl.map(String::from), power_up: PowerUp::Standby, at_power_off: AtPowerOff::Standby, ..BootFlags::default() };
        let (ipl, _) = run(&plugin(None)).unwrap();
        assert_eq!(ipl.rotary, None);
        assert!(ipl.notes["ipl_from"].contains("when Power On is pressed"), "{:?}", ipl.notes);
        assert!(run(&plugin(Some("20M"))).unwrap_err().0.contains("panel DIR switches"));
        // the System/38 has no service processor to keep an identity
        let other = dir.join("s38b").display().to_string();
        assert_eq!(main(["solstice", "init", other.as_str(), "--model", "S38", "--serial", "1000001"].map(String::from).to_vec(), &mut NoExtension), 2, "refused");
        assert!(!dir.join("s38b").exists());
        // a model S38 with no image key is the s38 machine; a toy names its image and its file
        let doc = solstice_formats::toml::parse(&text.replace("image = \"s38\"", "")).unwrap();
        assert_eq!(crate::config::from_table(&doc, None, None).unwrap().machine.image, solstice_environment::cisc::ImageKind::S38);
        let toy = crate::config::s38_toy_chassis();
        assert!(toy.machine.image == solstice_environment::cisc::ImageKind::S38Toy && toy.machine.image_file.as_deref() == Some("s38-toy.img") && toy.tape.is_none());
        // the key is the S/38 toy's alone; the S/38 has no disk
        let mut risc = crate::config::default_chassis();
        risc.machine.image_file = Some("x.img".into());
        assert!(crate::config::validate(&risc).unwrap_err().0.starts_with("[machine] image_file"));
        let mut toy = crate::config::s38_toy_chassis();
        toy.machine.image_file = None;
        assert!(crate::config::validate(&toy).unwrap_err().0.contains("image_file"));
        let mut s38 = crate::config::s38_chassis();
        s38.machine.main_store = 64;
        assert!(crate::config::validate(&s38).unwrap_err().0.contains("V=R window"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// `init --model A02` declares a CISC machine: processor feature 25A0, the F02's units.
    #[test]
    fn init_model_a02_declares_a_cisc_machine() {
        let dir = std::env::temp_dir().join(format!("solstice-init-a02-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let m = dir.join("a02").display().to_string();
        assert_eq!(main(["solstice", "init", m.as_str(), "--model", "A02", "--main-store", "16"].map(String::from).to_vec(), &mut NoExtension), 0);
        let text = std::fs::read_to_string(dir.join("a02").join("chassis.toml")).unwrap();
        assert!(text.contains("image = \"cisc-v3r2-tape\"") && text.contains("type = \"6607-030\"") && text.contains("type = \"6335-001\""), "{text}");
        let c = crate::assets::load_chassis(&m).unwrap();
        assert_eq!((c.machine.model.as_str(), c.machine.feature.as_str(), c.machine.main_store), ("A02", "25A0", 16));
        assert!(c.machine.image.is_cisc() && c.optical.is_none());
        assert_eq!(c.stations, [crate::config::default_console()], "the system console at 0.0");
        let img = dir.join("a02").join("storage").join("dasd0.qcow2");
        assert_eq!(crate::dasd::describe(&img.display().to_string()).unwrap().size, crate::dasd::cisc_geometry("6607-030").unwrap().size(), "a blank 6607-030");
        // the A02 is the CISC default: the chassis the code falls back to
        assert_eq!(crate::config::CiscModel::DEFAULT.name(), "A02");
        let d = crate::config::a02_chassis();
        assert_eq!((d.machine.model.as_str(), d.machine.feature.as_str(), d.machine.main_store), ("A02", "25A0", 32));
        // --factory-from (the factory disk) on a machine that is not a CISC one names both routes
        let bogus = dir.join("not-a-tape.tap");
        std::fs::write(&bogus, [0u8; 64]).unwrap();
        let r = dir.join("rt").display().to_string();
        let req = crate::assets::InitRequest { factory_from: Some(bogus.display().to_string()), ..Default::default() };
        let e = crate::assets::init(&r, &req).err().map(|e| e.0).unwrap_or_default();
        assert!(e.contains("--model F02 --factory-from TAP") && e.contains("--model A02"), "{e}");
        crate::remove_test_dir(&dir);
    }

    #[test]
    fn init_selects_portable_models_and_f04_feature() {
        let dir = std::env::temp_dir().join(format!("solstice-init-portable-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        for (model, feature, typ) in [("P02", "2583", "9401"), ("P03", "2031", "9401"), ("F04", "2534", "9402")] {
            let m = dir.join(model).display().to_string();
            assert_eq!(main(["solstice", "init", &m, "--model", model, "--feature", feature].map(String::from).to_vec(), &mut NoExtension), 0);
            let c = crate::assets::load_chassis(&m).unwrap();
            assert!(c.machine.image.is_cisc());
            assert_eq!((c.machine.model.as_str(), c.machine.feature.as_str()), (model, feature));
            let info = crate::assets::describe_lines(&m).unwrap();
            assert!(info[1].contains(&format!("{typ}-{model}, processor feature {feature}")), "{info:?}");
        }
        crate::remove_test_dir(&dir);
    }

    /// `init --model 200` declares the 9404-200 CISC machine (feature 2030, 16 MB default main
    /// store, 917B MFIOP, blank 6606-030 load source, 6378-001 tape at position 07, twinax
    /// console at 0.0), `config` enforces its #2030 bounds and multi-disk/collision rules, and
    /// `info` reports 9404, 200, 2030, and configured storage accurately.
    #[test]
    fn init_model_200_declares_configures_and_describes_the_9404_200() {
        let dir = std::env::temp_dir().join(format!("solstice-init-200-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let run = |cmd: &str, args: &[&str]| main(["solstice", cmd].iter().chain(args).map(|a| a.to_string()).collect(), &mut NoExtension);

        let m = dir.join("m200").display().to_string();
        assert_eq!(run("init", &[&m, "--model", "200"]), 0);

        let text = std::fs::read_to_string(dir.join("m200").join("chassis.toml")).unwrap();
        assert!(text.contains("image = \"cisc-v3r2-tape\""), "{text}");
        assert!(text.contains("model = \"200\""), "{text}");
        assert!(text.contains("feature = \"2030\""), "{text}");
        assert!(text.contains("main_store = 16"), "{text}");
        assert!(text.contains("type = \"6606-030\""), "{text}");
        assert!(text.contains("type = \"6378-001\""), "{text}");
        assert!(text.contains("[station.\"0.0\"]") && text.contains("device = \"3179-2\"\nport = 2323"), "{text}");

        let c = crate::assets::load_chassis(&m).unwrap();
        assert_eq!((c.machine.model.as_str(), c.machine.feature.as_str(), c.machine.main_store), ("200", "2030", 16));
        assert!(c.machine.image.is_cisc() && c.optical.is_none() && c.lan.is_none());
        assert_eq!(c.stations, [crate::config::default_console()]);
        assert_eq!(c.disk_units.len(), 1);
        assert_eq!((c.disk_units[0].number, c.disk_units[0].unit().as_str(), c.disk_units[0].load_source), (1, "6606-030", true));
        assert_eq!(c.tape.as_ref().map(crate::config::Part::type_text).as_deref(), Some("6378-001"));

        // Blank sparse 6606-030 load-source image (all holes, exact CISC 6606-030 geometry).
        let img = dir.join("m200").join("storage").join("dasd0.qcow2");
        assert_eq!(crate::dasd::describe(&img.display().to_string()).unwrap().size, crate::dasd::cisc_geometry("6606-030").unwrap().size());
        let mut unit = solstice_devices::dasd::Store::open(&img, false).unwrap();
        assert_eq!(unit.data_extents().unwrap(), vec![]);

        // Service-processor NVRAM records machine type 9404, model 200, feature 2030.
        let nv = std::fs::read_to_string(dir.join("m200").join("storage").join("sp-nvram.json")).unwrap();
        assert!(nv.contains("\"type\": \"9404\"") && nv.contains("\"model\": \"200\"") && nv.contains("\"feature\": \"2030\""), "{nv}");

        // `solstice info DIR` and `--json` report 9404, 200, 2030, disks, and tape accurately.
        let info = crate::assets::describe_lines(&m).unwrap();
        assert!(info[1].contains("9404-200, processor feature 2030, main store 16 MB (1 x 16 MB cards); disk unit 6606-030"), "{}", info[1]);
        assert!(info.iter().any(|l| l.contains("type 9404") && l.contains("model 200") && l.contains("feature 2030")), "{info:?}");
        assert!(info.iter().any(|l| l.contains("tape unit  6378-001:")), "{info:?}");
        assert!(info.iter().any(|l| l.contains("station    0.0 3179-2") && l.ends_with("(the console)")), "{info:?}");
        assert_eq!(run("info", &[&m]), 0);
        assert_eq!(run("info", &[&m, "--json"]), 0);
        let info_json = solstice_formats::json::Value::from(crate::assets::describe_json(&m).unwrap()).dump();
        assert!(info_json.contains("\"type\": \"9404\"") && info_json.contains("\"model\": \"200\"") && info_json.contains("\"feature\": \"2030\"") && info_json.contains("\"tape\": \"6378-001\""), "{info_json}");

        // `solstice config DIR` validates valid #2030 memory sizes and multi-disk configurations.
        assert_eq!(run("config", &[&m]), 0);
        assert_eq!(run("config", &[&m, "--main-store", "8"]), 0);
        assert_eq!(run("config", &[&m, "--main-store", "24"]), 0);
        assert_eq!(run("config", &[&m, "--main-store", "16", "--disk-unit", "2=6602-030", "--disk-unit", "3=6606-030", "--disk-unit", "4=6607-030"]), 0);
        let multi = crate::assets::load_chassis(&m).unwrap();
        assert_eq!(
            multi.disk_units.iter().map(|u| (u.number, u.unit())).collect::<Vec<_>>(),
            vec![(1, "6606-030".into()), (2, "6602-030".into()), (3, "6606-030".into()), (4, "6607-030".into())]
        );
        let multi_info = crate::assets::describe_lines(&m).unwrap();
        assert!(multi_info[1].contains("disk units 6606-030, 6602-030, 6606-030, 6607-030"), "{}", multi_info[1]);

        // `solstice config DIR` refuses out-of-spec memory, mismatched feature, position-07 tape
        // collision, and unsupported disk types, leaving the declaration intact.
        for bad in [
            &["--main-store", "4"][..],
            &["--main-store", "12"][..],
            &["--main-store", "32"][..],
            &["--feature", "2584"][..],
            &["--disk-unit", "7=6606-030"][..],
            &["--disk-unit", "5=6718-050"][..],
        ] {
            let mut args = vec![m.as_str()];
            args.extend_from_slice(bad);
            assert_eq!(run("config", &args), 2, "expected refusal for {bad:?}");
        }
        assert_eq!(crate::assets::load_chassis(&m).unwrap().disk_units.len(), 4);

        // `--own-code` remains B10-only and is refused on model 200 before creating a directory.
        let own = dir.join("m200-own").display().to_string();
        assert_eq!(run("init", &[&own, "--model", "200", "--own-code"]), 2);
        assert!(!dir.join("m200-own").exists());

        crate::remove_test_dir(&dir);
    }

    #[test]
    fn init_takes_the_environment() {
        let dir = std::env::temp_dir().join(format!("solstice-init-environment-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let run = |args: &[&str]| main(["solstice", "init"].iter().chain(args).map(|a| a.to_string()).collect(), &mut NoExtension);
        let chassis = |m: &str| std::fs::read_to_string(dir.join(m).join("chassis.toml")).unwrap();
        let (a, b, c) = (dir.join("a").display().to_string(), dir.join("b").display().to_string(), dir.join("c").display().to_string());
        // init declares the hardware environment, and says so in the file
        assert_eq!(run(&[&a]), 0);
        assert!(chassis("a").contains("environment = \"hardware\""), "{}", chassis("a"));
        assert_eq!(crate::assets::load_chassis(&a).unwrap().machine.environment, crate::config::MachineEnvironment::Hardware);
        // --environment simulator declares the simulator's, the key's default, which is not written
        assert_eq!(run(&[&b, "--environment", "simulator"]), 0);
        assert!(!chassis("b").contains("environment"), "the default is not written: {}", chassis("b"));
        assert_eq!(crate::assets::load_chassis(&b).unwrap().machine.environment, crate::config::MachineEnvironment::Simulator);
        // one spelling: the chassis file's word, no case, no number
        assert_ne!(run(&[&c, "--environment", "Hardware"]), 0);
        assert!(!dir.join("c").exists());
        assert_ne!(run(&[&c, "--environment", "1"]), 0);
        crate::remove_test_dir(&dir);
    }

    /// `boot` and `plugin` take the same flags and differ in the two power policies: a boot IPLs
    /// and ends at a power-off; plugin stands by at both.  `pluginpanel` is plugin with the panel
    /// in the terminal; with `--boot` it IPLs at power-on and still stands by at a power-off.
    /// plugin --resume stands by too: its first power-on resumes.
    #[test]
    fn plugin_is_boot_standing_by() {
        struct Policies(Option<(PowerUp, AtPowerOff, bool)>);
        impl Extension for Policies {
            #[allow(clippy::type_complexity)]
            fn observers(&mut self, req: &BootRequest) -> Result<(Vec<Box<dyn Observer>>, Vec<Box<dyn ContextNamer>>), String> {
                self.0 = Some((req.power_up, req.at_power_off, req.terminal_panel));
                Err("the policies are read; nothing runs".to_string())
            }
        }
        let (dir, disc, _) = machine("plugin");
        let machine = dir.display().to_string();
        // `cmd` with the machine directory where it says DIR
        let policies = |cmd: &[&str]| {
            let mut ext = Policies(None);
            // plugin names no panel: it begins with the store's
            let mut args: Vec<String> =
                ["solstice"].iter().chain(cmd).map(|a| if *a == "DIR" { machine.clone() } else { a.to_string() }).collect();
            if cmd.contains(&"boot") || cmd.contains(&"--boot") {
                args.extend(["--ipl", "D", "--keyswitch", "M"].map(String::from));
            }
            args.extend(["--cdrom", disc.as_str(), "--no-panel"].map(String::from));
            assert_eq!(main(args, &mut ext), 2);
            ext.0
        };
        assert_eq!(policies(&["boot", "DIR"]), Some((PowerUp::Ipl, AtPowerOff::Unplug, false)));
        assert_eq!(policies(&["plugin", "DIR"]), Some((PowerUp::Standby, AtPowerOff::Standby, false)));
        assert_eq!(policies(&["pluginpanel", "DIR"]), Some((PowerUp::Standby, AtPowerOff::Standby, true)));
        assert_eq!(policies(&["pluginpanel", "--boot", "DIR"]), Some((PowerUp::Ipl, AtPowerOff::Standby, true)));
        assert_eq!(policies(&["pluginpanel", "DIR", "--boot"]), Some((PowerUp::Ipl, AtPowerOff::Standby, true)));
        assert_eq!(main(["solstice", "plugin", "--boot", machine.as_str()].map(String::from).to_vec(), &mut NoExtension), 2, "--boot is pluginpanel's");
        assert_eq!(main(["solstice", "boot", machine.as_str(), machine.as_str()].map(String::from).to_vec(), &mut NoExtension), 2, "one machine");
        let mut c = assets::load_chassis(&machine).unwrap();
        let a = BootFlags { resume: true, power_up: PowerUp::Standby, at_power_off: AtPowerOff::Standby, ..BootFlags::default() };
        assert!(resume_ipl(&mut c, &machine, &a).unwrap_err().contains("holds no snapshot"), "plugin --resume is taken");
        crate::remove_test_dir(&dir);
    }

    /// The CISC machine takes the same two policies: `boot` IPLs and ends at a power-off,
    /// `plugin` and `pluginpanel` stand by at both, `pluginpanel --boot` IPLs and stands by.
    #[test]
    fn plugin_on_the_cisc_machine_is_boot_standing_by() {
        struct Policies(Option<(PowerUp, AtPowerOff, bool)>);
        impl Extension for Policies {
            #[allow(clippy::type_complexity)]
            fn observers(&mut self, req: &BootRequest) -> Result<(Vec<Box<dyn Observer>>, Vec<Box<dyn ContextNamer>>), String> {
                assert!(req.chassis.machine.image.is_cisc());
                self.0 = Some((req.power_up, req.at_power_off, req.terminal_panel));
                Err("the policies are read; nothing runs".to_string())
            }
        }
        let dir = std::env::temp_dir().join(format!("solstice-plugin-f02-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let machine = dir.join("f02").display().to_string();
        assert_eq!(main(["solstice", "init", machine.as_str(), "--model", "F02"].map(String::from).to_vec(), &mut NoExtension), 0);
        let policies = |cmd: &[&str]| {
            let mut ext = Policies(None);
            let mut args: Vec<String> = ["solstice"].iter().chain(cmd).map(|a| if *a == "DIR" { machine.clone() } else { a.to_string() }).collect();
            if cmd.contains(&"boot") || cmd.contains(&"--boot") {
                args.extend(["--ipl", "A", "--keyswitch", "N"].map(String::from));
            }
            args.push("--no-panel".to_string());
            assert_eq!(main(args, &mut ext), 2);
            ext.0
        };
        assert_eq!(policies(&["boot", "DIR"]), Some((PowerUp::Ipl, AtPowerOff::Unplug, false)));
        assert_eq!(policies(&["plugin", "DIR"]), Some((PowerUp::Standby, AtPowerOff::Standby, false)));
        assert_eq!(policies(&["pluginpanel", "DIR"]), Some((PowerUp::Standby, AtPowerOff::Standby, true)));
        assert_eq!(policies(&["pluginpanel", "--boot", "DIR"]), Some((PowerUp::Ipl, AtPowerOff::Standby, true)));
        crate::remove_test_dir(&dir);
    }

    /// Every command that names a machine names it first; `--session`, its old spelling, is a
    /// usage error that gives the new one, and no command takes it.
    #[test]
    fn the_machine_is_named_first_and_session_is_refused() {
        assert_eq!(named_first("solstice", "boot"), "--session: the machine is named first: solstice boot DIR ...");
        let dir = std::env::temp_dir().join(format!("solstice-named-first-{}", std::process::id()));
        let d = dir.display().to_string();
        for cmd in ["boot", "plugin", "pluginpanel", "panel", "media", "snapshot", "panic"] {
            let args = ["solstice", cmd, "--session", d.as_str(), "status"].map(String::from).to_vec();
            assert_eq!(main(args, &mut NoExtension), 2, "{cmd} --session");
        }
        // no DIR: a usage error naming it
        for cmd in ["panel", "media", "snapshot", "panic"] {
            assert_eq!(main(["solstice", cmd].map(String::from).to_vec(), &mut NoExtension), 2, "{cmd} with no DIR");
        }
        assert_eq!(main(["solstice", "media", d.as_str()].map(String::from).to_vec(), &mut NoExtension), 2, "media DIR with no action");
        // `media mk-s38-aipl-floppy` names the tape and the diskette to write, and no machine
        assert_eq!(main(["solstice", "media", "mk-s38-aipl-floppy"].map(String::from).to_vec(), &mut NoExtension), 2, "mk-s38-aipl-floppy with nothing named");
        assert_eq!(main(["solstice", "media", "mk-s38-aipl-floppy", "tape.tap"].map(String::from).to_vec(), &mut NoExtension), 2, "mk-s38-aipl-floppy with no output");
        assert_eq!(main(["solstice", "media", "--tape", "mk-s38-aipl-floppy", "tape.tap", "out.img"].map(String::from).to_vec(), &mut NoExtension), 2, "mk-s38-aipl-floppy takes no --tape");
        // a System/38's diskette magazine drive: a place, then what goes in it
        let media = |args: &[&str]| main(["solstice", "media"].iter().chain(args).map(|a| a.to_string()).collect(), &mut NoExtension);
        let here = std::env::temp_dir().display().to_string();
        assert_eq!(media(&[&here, "--diskette", "load"]), 2, "no place");
        assert_eq!(media(&[&here, "--diskette", "load", "M3", "x"]), 2, "no such place");
        assert_eq!(media(&[&here, "--diskette", "eject", "S1", "x"]), 2, "an eject names no image");
        assert_eq!(media(&[&here, "--diskette", "--tape", "eject", "S1"]), 2, "one drive");
    }

    /// `media DIR --diskette load|eject` on a stopped System/38 changes `storage/diskettes.json`,
    /// what its next boot finds in the drive: each place (M1.1-M1.10, M2.1-M2.10, S1-S3) and the
    /// ImageDisk file there, named where it is (no copy: the system writes to that file); `eject`
    /// takes a place's diskettes out, a load that cannot be made changes nothing, and a raw image
    /// is no diskette.
    #[test]
    fn a_stopped_system_38_has_its_diskettes_named_in_its_drive_file() {
        use solstice_formats::imd;
        let dir = std::env::temp_dir().join(format!("solstice-s38-stopped-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let m = dir.join("s38").display().to_string();
        let run = |args: &[&str]| main(["solstice"].iter().chain(args).map(|a| a.to_string()).collect(), &mut NoExtension);
        assert_eq!(run(&["init", &m, "--model", "S38"]), 0);
        // an ImageDisk file whose VOL1 label names `vol`
        let labeled = |vol: &str| {
            let mut img = imd::blank(imd::Format::One, "IMD 1.18: 01/01/2026 00:00:00\r\n");
            let mut s7 = vec![0x40u8; 128];
            s7[..10].copy_from_slice(&solstice_formats::ebcdic::cp037_encode(&format!("VOL1{vol:<6}")).unwrap());
            img.write_sector(0, 0, 7, &s7).unwrap();
            img.encode()
        };
        let mag = dir.join("M1");
        std::fs::create_dir_all(&mag).unwrap();
        std::fs::write(mag.join("01-SLV1A.imd"), labeled("SLV1A")).unwrap();
        std::fs::write(mag.join("10-SLV1R.imd"), labeled("SLV1R")).unwrap();
        std::fs::write(dir.join("install.imd"), labeled("SAV")).unwrap();
        let storage = dir.join("s38").join("storage");
        let held = || solstice_media::s38_diskette::held(&storage).unwrap().into_iter().map(|h| (solstice_media::s38_diskette::place(h.position), h.path)).collect::<Vec<_>>();
        let (magazine, slot) = (mag.display().to_string(), dir.join("install.imd").display().to_string());
        assert_eq!(run(&["media", &m, "--diskette", "load", "M1", &magazine]), 0);
        assert_eq!(run(&["media", &m, "--diskette", "load", "M2", &magazine]), 0);
        assert_eq!(run(&["media", &m, "--diskette", "load", "S3", &slot]), 0);
        assert_eq!(run(&["media", &m, "--diskette", "load", "M1.5", &slot]), 0);
        let place = |p: &str, f: std::path::PathBuf| (p.to_string(), f);
        assert_eq!(
            held(),
            [place("M1.1", mag.join("01-SLV1A.imd")), place("M1.5", dir.join("install.imd")), place("M1.10", mag.join("10-SLV1R.imd")), place("M2.1", mag.join("01-SLV1A.imd")), place("M2.10", mag.join("10-SLV1R.imd")), place("S3", dir.join("install.imd"))]
        );
        assert_eq!(std::fs::read_dir(storage.join("diskettes")).unwrap().count(), 0, "no copies: the files are named where they are");
        // a load replaces what the magazine held; an eject empties it; the others stay
        std::fs::remove_file(mag.join("10-SLV1R.imd")).unwrap();
        assert_eq!(run(&["media", &m, "--diskette", "load", "M2", &magazine]), 0);
        assert_eq!(held().iter().map(|(p, _)| p.as_str()).collect::<Vec<_>>(), ["M1.1", "M1.5", "M1.10", "M2.1", "S3"]);
        assert_eq!(run(&["media", &m, "--diskette", "eject", "M1"]), 0);
        assert_eq!(held().iter().map(|(p, _)| p.as_str()).collect::<Vec<_>>(), ["M2.1", "S3"]);
        // `info` and `status` read the drive file
        let info = crate::assets::describe_lines(&m).unwrap();
        for want in ["diskettes.json: 2 diskette(s)", "  M2", "M2.1   SLV1A", "S3     SAV"] {
            assert!(info.iter().any(|l| l.contains(want)), "{want}: {info:?}");
        }
        assert_eq!(run(&["media", &m, "--diskette", "status"]), 0);
        // nothing to load, a file that does not read, or a raw image: refused, nothing changed
        assert_eq!(run(&["media", &m, "--diskette", "load", "M1", &dir.join("none").display().to_string()]), 1);
        std::fs::write(mag.join("02-BAD.imd"), b"IMD 1.18: not one").unwrap();
        assert_eq!(run(&["media", &m, "--diskette", "load", "M2", &magazine]), 1);
        std::fs::write(dir.join("raw.img"), vec![0u8; 512_512]).unwrap();
        assert_eq!(run(&["media", &m, "--diskette", "load", "S1", &dir.join("raw.img").display().to_string()]), 1);
        assert_eq!(held().len(), 2);
        // a machine with no diskette drive is refused
        let as400 = dir.join("a02").display().to_string();
        assert_eq!(run(&["init", &as400]), 0);
        assert_eq!(run(&["media", &as400, "--diskette", "load", "S1", &slot]), 1);
        crate::remove_test_dir(&dir);
    }

    /// `session DIR` finds the session `sessions/current` names; a machine with no session, a
    /// directory with no machine and a command line that names no single DIR are refused.
    #[test]
    fn session_names_the_current_session() {
        let (dir, _, _) = machine("session");
        let d = dir.display().to_string();
        let run = |args: &[&str]| main(["solstice", "session"].iter().chain(args).map(|a| a.to_string()).collect(), &mut NoExtension);
        assert_eq!(session_dir(&d), Err(format!("{d} has no session yet")));
        assert_eq!(run(&[&d]), 2, "no session yet");
        let stamp = "2026-10-10T18-10-22";
        std::fs::create_dir_all(dir.join(crate::session::SESSIONS).join(stamp)).unwrap();
        crate::session::point_current(&dir, stamp).unwrap();
        assert_eq!(session_dir(&d), Ok(dir.join(crate::session::SESSIONS).join(stamp)));
        assert_eq!(run(&[&d]), 0);
        let elsewhere = dir.join("storage").display().to_string();
        assert_eq!(session_dir(&elsewhere), Err(format!("{elsewhere}: no machine here")));
        assert_eq!(run(&[&elsewhere]), 2, "no machine");
        assert_eq!(run(&[]), 2, "no DIR");
        assert_eq!(run(&[&d, &d]), 2, "two DIRs");
        assert_eq!(run(&["--json"]), 2, "a flag for DIR");
        crate::remove_test_dir(&dir);
    }

    /// `plugin` begins with the control panel as the service processor's store keeps it -- as
    /// `init` left it, type D in manual, or as a new machine's stands when the store keeps none
    /// -- and refuses `--ipl` and `--keyswitch`: the panel changes it.  `boot` names both,
    /// whatever the store keeps.
    #[test]
    fn plugin_takes_the_panel_the_store_keeps_and_boot_names_its_own() {
        use crate::chassis::{read_panel, write_panel, PanelSelection};
        let (dir, disc, _) = machine("panel-kept");
        let machine = dir.display().to_string();
        let store = assets::nv_store(&dir);
        assert_eq!(read_panel(&store).unwrap(), Some(PanelSelection::FACTORY), "init keeps a new machine's panel");
        let plugin = |ipl: Option<&str>, key: Option<&str>| BootFlags {
            machine: Some(machine.clone()),
            ipl: ipl.map(str::to_string),
            keyswitch: key.map(str::to_string),
            cdrom: Some(disc.clone()),
            power_up: PowerUp::Standby,
            at_power_off: AtPowerOff::Standby,
            ..BootFlags::default()
        };
        let run = |a: &BootFlags| ipl_from_flags(&mut assets::load_chassis(&machine).unwrap(), &machine, a);
        let (ipl, _) = run(&plugin(None, None)).unwrap();
        assert_eq!((ipl.ipl_type, ipl.keylock, ipl.notes["keylock"].as_str()), (IplType::D, Keylock::Manual, "the control panel, as the service processor's store keeps it"));
        for (a, flag) in [(plugin(Some("B"), None), "--ipl"), (plugin(None, Some("N")), "--keyswitch")] {
            assert!(run(&a).unwrap_err().0.starts_with(&format!("{flag}: plugin begins with the control panel as the service processor's store keeps it")));
        }
        write_panel(&store, PanelSelection { keylock: Keylock::Normal, ipl_type: IplType::B }).unwrap();
        let (ipl, _) = run(&plugin(None, None)).unwrap();
        assert_eq!((ipl.ipl_type, ipl.keylock), (IplType::B, Keylock::Normal));
        // a store from before the panel was kept: as a new machine's
        std::fs::write(&store, "{}").unwrap();
        let (ipl, _) = run(&plugin(None, None)).unwrap();
        assert_eq!((ipl.ipl_type, ipl.keylock, ipl.notes["ipl_type"].as_str()), (IplType::D, Keylock::Manual, "the control panel as a new machine's stands (the store keeps none)"));
        let boot = BootFlags { power_up: PowerUp::Ipl, at_power_off: AtPowerOff::Unplug, ..plugin(None, Some("M")) };
        assert!(run(&boot).unwrap_err().0.starts_with("--ipl A|B|C|D: every boot names its IPL type"), "boot keeps its rule");
        // the factory panel, type D, with the drives empty: plugin stands by (each power-on
        // looks at the drives); a boot of type D names its media
        let (ipl, named) = run(&BootFlags { cdrom: None, ..plugin(None, None) }).unwrap();
        assert_eq!((ipl.ipl_type, named.cdrom), (IplType::D, None));
        let boot_d = BootFlags { cdrom: None, power_up: PowerUp::Ipl, at_power_off: AtPowerOff::Unplug, ..plugin(Some("D"), Some("M")) };
        assert!(run(&boot_d).unwrap_err().0.starts_with("--ipl D: an IPL type D reads"));
        crate::remove_test_dir(&dir);
    }

    #[test]
    fn a_boot_names_its_ipl_type_and_keylock_and_a_refusal_names_its_flag() {
        let (dir, disc, tape) = machine("refusals");
        let machine = dir.display().to_string();
        let flags = |ipl: Option<&str>, key: Option<&str>| BootFlags {
            machine: Some(machine.clone()),
            ipl: ipl.map(str::to_string),
            keyswitch: key.map(str::to_string),
            cdrom: Some(disc.clone()),
            ..BootFlags::default()
        };
        let refused = |a: &BootFlags| ipl_from_flags(&mut assets::load_chassis(&machine).unwrap(), &machine, a).unwrap_err().0;
        assert!(refused(&flags(None, Some("M"))).starts_with("--ipl A|B|C|D: every boot names its IPL type"));
        assert!(refused(&flags(Some("D"), None)).starts_with("--keyswitch M|N: every boot names the keylock position"));
        assert_eq!(refused(&flags(Some("E"), Some("M"))), "--ipl E: want A, B, C or D");
        assert_eq!(refused(&flags(Some("D"), Some("X"))), "--keyswitch X: the positions are M (manual), N (normal)");
        assert!(refused(&BootFlags { cdrom: None, ..flags(Some("D"), Some("M")) }).starts_with("--ipl D: an IPL type D reads"));
        assert_eq!(refused(&BootFlags { lan_trace: Some("loud".into()), ..flags(Some("D"), Some("M")) }), "--lan-trace loud: want one of silent, quiet, verbose");
        assert_eq!(refused(&BootFlags { log_level: Some("loud".into()), ..flags(Some("D"), Some("M")) }), "--log-level loud: want one of quiet, verbose");
        // the IPL's device: the tape when a cartridge is loaded, the optical drive else -- the
        // machine's own search order, which nothing overrides
        let ok = |a: &BootFlags| {
            let mut c = assets::load_chassis(&machine).unwrap();
            let (ipl, named) = ipl_from_flags(&mut c, &machine, a).unwrap();
            let reads = ipl.ipl_type.load_source(named.tape.as_ref());
            (ipl, reads, c)
        };
        let (ipl, reads, _) = ok(&flags(Some("d"), Some("m")));
        assert_eq!((ipl.ipl_type, ipl.keylock, reads), (IplType::D, Keylock::Manual, UnitKind::Optical));
        let with_tape = BootFlags { tape: Some(tape.clone()), ..flags(Some("D"), Some("M")) };
        assert_eq!(ok(&with_tape).1, UnitKind::Tape);
        let (ipl, reads, _) = ok(&flags(Some("B"), Some("N")));
        assert_eq!((reads, ipl.keylock), (UnitKind::Disk, Keylock::Normal));
        // C reads the load-source disk unit, as A and B do
        let (ipl, reads, _) = ok(&flags(Some("c"), Some("M")));
        assert_eq!((ipl.ipl_type, reads, ipl.keylock), (IplType::C, UnitKind::Disk, Keylock::Manual));
        // a [log] flag applies to this boot, noted as the command line's
        let (_, _, c) = ok(&BootFlags { trace: Some(true), bus_trace: Some(true), wall_clock: Some(false), ..flags(Some("B"), Some("N")) });
        assert!(c.log.bus_trace && !c.log.wall_clock);
        assert!(c.log.trace);
        assert_eq!(c.notes.get("log.trace").map(String::as_str), Some("--trace on the command line"));
        assert_eq!(c.notes.get("log.bus_trace").map(String::as_str), Some("--bus-trace on the command line"));
        assert!(config::banner_lines(&c, "").iter().any(|l| l.starts_with("[log] bus_trace = true") && l.ends_with("(--bus-trace on the command line)")));
        // --debug-on-fatal: [debug] on_fatal = "debugger" for this boot, noted as the command line's
        let (_, _, c) = ok(&BootFlags { debug_on_fatal: true, ..flags(Some("B"), Some("N")) });
        assert_eq!(c.debug.on_fatal, "debugger");
        assert_eq!(c.notes.get("debug.on_fatal").map(String::as_str), Some("--debug-on-fatal on the command line"));
        // a missing DASD image is named by its unit
        std::fs::remove_file(dir.join("storage/dasd0.qcow2")).unwrap();
        assert!(refused(&flags(Some("B"), Some("N"))).starts_with("[disk_unit.1] image "));
        crate::remove_test_dir(&dir);
    }

    #[test]
    fn every_ipl_type_needs_its_dasd_image_whole_and_the_keylock_takes_each_position() {
        let (dir, disc, _) = machine("dasd-image");
        let machine = dir.display().to_string();
        let flags = |ipl: &str, key: &str| BootFlags {
            ipl: Some(ipl.into()),
            keyswitch: Some(key.into()),
            cdrom: Some(disc.clone()),
            ..BootFlags::default()
        };
        let boot = |a: &BootFlags| ipl_from_flags(&mut assets::load_chassis(&machine).unwrap(), &machine, a);
        // every keylock position, by letter or by name and in either case
        for (key, position) in [("M", Keylock::Manual), ("n", Keylock::Normal), ("normal", Keylock::Normal), ("Manual", Keylock::Manual)] {
            let (ipl, _) = boot(&flags("D", key)).unwrap();
            assert_eq!(ipl.keylock, position, "{key}");
            assert_eq!(ipl.notes.get("keylock").map(String::as_str), Some(format!("--keyswitch {key}").as_str()));
        }
        // auto and secure are not positions an operator selects
        for key in ["Q", "A", "S", "auto", "secure"] {
            assert!(boot(&flags("D", key)).unwrap_err().0.contains("M (manual)"), "{key}");
        }
        // a file that is not a DASD image of the unit's geometry is named, with the command that reads it
        let image = dir.join("storage").join("dasd0.qcow2");
        let whole = crate::dasd::describe(&image.display().to_string()).unwrap().size;
        std::fs::write(&image, vec![b'x'; 520]).unwrap();
        for ipl in ["A", "B", "C", "D"] {
            let e = boot(&flags(ipl, "M")).unwrap_err().0;
            assert_eq!(
                e,
                format!(
                    "[disk_unit.1] image {}: 520 bytes is not a 6607-050 DASD image ({whole} bytes) -- `{PROGRAM} info {}` reads it",
                    image.display(),
                    image.display()
                ),
                "--ipl {ipl}"
            );
        }
        // and a missing one, with the command that makes it, whatever the IPL type
        std::fs::remove_file(&image).unwrap();
        for ipl in ["A", "B", "C", "D"] {
            let e = boot(&flags(ipl, "M")).unwrap_err().0;
            assert!(
                e.contains("dasd0.qcow2: no such DASD image") && e.contains(&format!("`{PROGRAM} init {machine} --blank-image 1` makes a blank 6607-050 there")),
                "--ipl {ipl}: {e}"
            );
        }
        crate::remove_test_dir(&dir);
    }

    /// A machine of `units` disk units (`init --disk-unit N=TYPE`, unit N the N-th), unit 1 the
    /// load source.
    fn machine_of(name: &str, units: &[&str]) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("solstice-boot-units-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let req = InitRequest {
            edits: crate::assets::Edits { disk_units: units.iter().enumerate().map(|(n, u)| Given::disk_unit(&format!("{}={u}", n + 1))).collect(), load_source: Some(Given::load_source("1")), ..crate::assets::Edits::default() },
            ..InitRequest::default()
        };
        assets::init(&dir.display().to_string(), &req).unwrap();
        dir
    }

    /// An s38 machine's `--ipl`: the two rotary switch positions in hex and `M` for the
    /// maintenance mode switch; a left position that does no IMPL is refused, as is anything
    /// else; an AS/400 takes no `M`.
    #[test]
    fn an_s38_boot_names_its_rotary_switches_and_the_maintenance_mode_switch() {
        let s38 = crate::config::s38_chassis();
        let dir = std::env::temp_dir().join(format!("solstice-boot-s38-{}", std::process::id())).display().to_string();
        let boot = |c: &mut ChassisConfig, ipl: &str| ipl_from_flags(c, &dir, &BootFlags { ipl: Some(ipl.into()), ..BootFlags::default() });
        for (ipl, maintenance) in [("20", false), ("20M", true), ("52", false), ("40", false)] {
            let r = boot(&mut s38.clone(), ipl).unwrap().0.rotary.unwrap();
            assert_eq!((r.digits(), r.maintenance), (ipl.to_string(), maintenance));
        }
        assert!(boot(&mut s38.clone(), "60").unwrap_err().0.contains("left switch 6 does no IMPL"));
        for bad in ["20X", "20MM", "A"] {
            assert!(boot(&mut s38.clone(), bad).unwrap_err().0.contains("maintenance mode switch"), "{bad}");
        }
        // the System/38 has no keylock: --keyswitch is refused, on the toy too
        let keyswitch = |c: &mut ChassisConfig, ipl: &str| ipl_from_flags(c, &dir, &BootFlags { ipl: Some(ipl.into()), keyswitch: Some("M".into()), ..BootFlags::default() });
        assert!(keyswitch(&mut s38.clone(), "20M").unwrap_err().0.starts_with("--keyswitch: the System/38 has no keylock"));
        assert!(keyswitch(&mut crate::config::s38_toy_chassis(), "D").unwrap_err().0.starts_with("--keyswitch: the System/38 has no keylock"));
        let mut cisc = crate::config::a02_chassis();
        assert!(keyswitch(&mut cisc, "20M").unwrap_err().0.contains("want A, B, C or D"));
    }

    fn boot_b(machine: &str) -> Result<IplSelection, ConfigError> {
        let a = BootFlags { ipl: Some("B".into()), keyswitch: Some("N".into()), ..BootFlags::default() };
        ipl_from_flags(&mut assets::load_chassis(machine).unwrap(), machine, &a).map(|(ipl, _)| ipl)
    }

    #[test]
    fn a_boot_checks_every_disk_units_image_and_names_a_further_units_wrong_or_missing_one() {
        let dir = machine_of("further", &["6607", "6606"]);
        let machine = dir.display().to_string();
        boot_b(&machine).unwrap();
        let one = dir.join("storage").join("dasd1.qcow2");
        let whole = crate::dasd::describe(&one.display().to_string()).unwrap().size;
        let blank = std::fs::read(&one).unwrap();
        // a qcow2 image left mid-update is named with the choices it leaves, and one this engine
        // cannot use with why
        let mut dirty = blank.clone();
        dirty[72 + 7] |= 1;
        std::fs::write(&one, &dirty).unwrap();
        let e = boot_b(&machine).unwrap_err().0;
        assert!(e.starts_with(&format!("[disk_unit.2] image {}: ", one.display())) && e.contains("mid-update"), "{e}");
        for choice in ["solstice dasd repair", "qemu-img check -r all", "solstice init DIR --from PACKAGE"] {
            assert!(e.contains(choice), "{choice}: {e}");
        }
        dirty[72 + 7] = 2;
        std::fs::write(&one, &dirty).unwrap();
        let e = boot_b(&machine).unwrap_err().0;
        assert!(e.starts_with(&format!("[disk_unit.2] image {}: ", one.display())) && e.contains("cannot be used") && e.contains("corrupt"), "{e}");
        std::fs::write(&one, vec![b'x'; 520]).unwrap();
        let e = boot_b(&machine).unwrap_err().0;
        assert_eq!(
            e,
            format!("[disk_unit.2] image {}: 520 bytes is not a 6606-050 DASD image ({whole} bytes) -- `{PROGRAM} info {}` reads it", one.display(), one.display())
        );
        std::fs::remove_file(&one).unwrap();
        let e = boot_b(&machine).unwrap_err().0;
        assert!(e.starts_with(&format!("[disk_unit.2] image {}: no such DASD image", one.display())), "{e}");
        // an image a unit names elsewhere that is not there is named by its unit too
        let mut c = assets::load_chassis(&machine).unwrap();
        let gone = dir.join("typo.img").display().to_string();
        c.disk_units[1].image = gone.clone();
        let a = BootFlags { ipl: Some("B".into()), keyswitch: Some("N".into()), ..BootFlags::default() };
        let e = ipl_from_flags(&mut c, &machine, &a).unwrap_err().0;
        assert!(e.starts_with(&format!("[disk_unit.2] image {gone}: no such DASD image")), "{e}");
        crate::remove_test_dir(&dir);
    }

    #[test]
    fn the_way_to_a_further_units_blank_image_that_the_refusal_names_makes_one_that_boots() {
        let dir = machine_of("remedy", &["6607", "6606"]);
        let machine = dir.display().to_string();
        let one = dir.join("storage").join("dasd1.qcow2");
        std::fs::remove_file(&one).unwrap();
        let e = boot_b(&machine).unwrap_err().0;
        let remedy = format!("`{PROGRAM} init {machine} --blank-image 2` makes a blank 6606-050 there");
        assert!(e.contains(&remedy), "{e}");
        // the remedy, as the refusal spells it: only that image is made, and the boot passes
        let installed = std::fs::read(dir.join("chassis.toml")).unwrap();
        let x = assets::blank_image(&machine, 2).unwrap();
        assert_eq!(x.image, one.display().to_string());
        assert_eq!(std::fs::read(dir.join("chassis.toml")).unwrap(), installed, "the declaration is untouched");
        assert_eq!(crate::dasd::describe(&x.image).unwrap().size, crate::dasd::unit_geometry("6606-050").unwrap().size());
        boot_b(&machine).unwrap();
        // an image that exists is never replaced, and a unit the machine lacks is named
        let e = assets::blank_image(&machine, 2).unwrap_err().0;
        assert!(e.starts_with(&format!("--blank-image 2: {} exists -- refused", one.display())), "{e}");
        let e = assets::blank_image(&machine, 3).unwrap_err().0;
        assert!(e.contains("declares no [disk_unit.3] (its units: 1, 2)"), "{e}");
        crate::remove_test_dir(&dir);
    }

    #[test]
    fn the_show_hidden_input_flag_sets_the_declaration_for_this_boot() {
        let (dir, disc, _) = machine("hidden-input");
        let machine = dir.display().to_string();
        for flag in [None, Some(true), Some(false)] {
            let mut c = assets::load_chassis(&machine).unwrap();
            assert!(!c.log.show_hidden_input, "the declaration masks by default");
            let a = BootFlags {
                ipl: Some("A".into()),
                keyswitch: Some("M".into()),
                cdrom: Some(disc.clone()),
                show_hidden_input: flag,
                ..BootFlags::default()
            };
            ipl_from_flags(&mut c, &machine, &a).unwrap();
            assert_eq!(c.log.show_hidden_input, flag == Some(true));
            let note = c.notes.get("log.show_hidden_input").cloned().unwrap_or_default();
            assert_eq!(note.ends_with(ON_THE_COMMAND_LINE), flag.is_some(), "{note:?}");
        }
        crate::remove_test_dir(&dir);
    }

    #[test]
    fn a_tape_needs_a_tape_unit() {
        let (dir, disc, tape) = machine("tape");
        let machine = dir.display().to_string();
        let mut c = assets::load_chassis(&machine).unwrap();
        c.tape = None;
        c.tape_controller = None;
        let a = BootFlags { ipl: Some("D".into()), keyswitch: Some("M".into()), cdrom: Some(disc), tape: Some(tape.clone()), ..BootFlags::default() };
        assert_eq!(ipl_from_flags(&mut c, &machine, &a).unwrap_err().0, format!("--tape {tape}: the chassis declares no tape unit to hold it"));
        crate::remove_test_dir(&dir);
    }

    /// `dasd repair IMAGE [--dry-run]`: the flag either side of the image; anything else is a
    /// usage error (2), a refused repair a runtime one (1), and a repair done 0.
    #[test]
    fn dasd_takes_repair_an_image_and_dry_run() {
        let dir = std::env::temp_dir().join(format!("solstice-cli-dasd-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let run = |args: &[&str]| main(["solstice", "dasd"].iter().chain(args).map(|a| a.to_string()).collect(), &mut NoExtension);
        let image = dir.join("d.qcow2").display().to_string();
        dasd::create(&image, "6602-050", false).unwrap();
        let raw = dir.join("d.img");
        drop(solstice_devices::dasd::Store::create(&raw, 1 << 20, solstice_devices::dasd::Format::Raw).unwrap());
        let raw = raw.display().to_string();
        for args in [&[][..], &["repair"], &["repair", "--dry-run"], &["repair", &image, &image], &["check", &image], &["repair", "--force", &image]] {
            assert_eq!(run(args), 2, "{args:?}");
        }
        assert_eq!(run(&["repair", &raw]), 1);
        assert_eq!(run(&["repair", &dir.join("none.qcow2").display().to_string()]), 1);
        assert_eq!(run(&["repair", &image]), 0);
        assert_eq!(run(&["repair", &image, "--dry-run"]), 0);
        assert_eq!(run(&["repair", "--dry-run", &image]), 0);
        crate::remove_test_dir(&dir);
    }
}


//! The System/38 toy machine's boot (`[machine] image = "s38-toy"`, `solstice init --model S38`):
//! the flat image `[machine] image_file` names, placed at real 0 of the declared main store
//! (`solstice_environment::s38`), on the IMPI processor run as `Arch::S38` over the S/38
//! channel (`solstice_machine_impi::s38`: the SCA panel on OU 01, the console on OU 02).
//!
//! **What runs.**  The chassis the CISC machine powers up -- the session and its logs, the
//! front panel and its control port, the console's TN5250 listener at its declared port -- and
//! one IPL: the processor started on the image's prime TDQ, laps of the machine until the step
//! cap, a halt or the operator's stop.  The operator/service panel's lights (`s38_panel`) are
//! read at every look: a change is a `PANEL|` trace line, a new indicator code on the
//! condition indicators (a Terminate Immediately's, at the check stop) an `INDICATOR` event,
//! and the front panel's wire carries them all; what the OU tasks say is in the operator log
//! and, under `--log-level verbose`, the trace (`IMPI|`).
//!
//! **The console.**  OU 02's commands run against one console device
//! (`solstice_machine_impi::s38_console::ConsoleDevice`: the S/38 console's 16 x 64 buffer);
//! the run shows that buffer to the console's TN5250 client (`[station."0.0"]`):
//! rows 1-16 at screen rows [`TOP`].. and columns [`LEFT`].. of the 24 x 80 screen, rewritten
//! whole after each change; the client's AID key (with its cursor taken back into the buffer)
//! ends the program's pending Read Modified (`SysImpi::channel_event`).  Each picture is also
//! written to the trace (`S38 CONSOLE|`), 16 lines of text.  A client announcing
//! `S38-CONSOLE` on the same port is sent the console's own records instead
//! (`s38_console::native`): the device's records go to it at each look, a whole screen after an
//! operator's key, and its replies and System Request reach the device as a TN5250 client's do.
//!
//! **Snapshots.**  `solstice snapshot DIR` and `boot --snapshot-at` save the machine between two
//! laps, and `init DIR2 --from PACKAGE` then `boot DIR2 --resume` runs on from one
//! ([`snapshot`]).
//!
//! **Not here.**  The debugger.

use solstice_environment::s38::S38Placement;
use solstice_machine::error::MachineResult;
use solstice_machine::machine::Callouts;
use std::sync::{Arc, Mutex};

mod snapshot;
pub(crate) use snapshot::{init_from, S38_STATE_VERSION};

use solstice_machine_impi::s38::{Console, Disk, S38Channel};
use solstice_machine_impi::s38_wsc::{StationKey, Stations, WorkStationControllers};

/// What an S/38 run adds to the machine's own observers: nothing.
type Added = ();

/// The S/38 processor and machine of a run.
type S38Processor = solstice_machine_impi::s38::S38Processor<Added>;
type S38Machine = solstice_machine_impi::s38::S38Machine<Added>;
use solstice_machine_impi::s38_console::{native, ConsoleDevice, DisplayScreen, Key, Typed, COLS, ROWS};
use solstice_machine_impi::ImpiModel;

use crate::boot::{BootRequest, FirstIpl, Ran};
use crate::config::LogLevel;
use crate::media::Media;
use crate::panel::ScreenText;
use crate::run::Step;
use crate::session::{Session, StopLine};
use crate::stops::{self, Class};
use crate::system::{Asked, Ends, Refused, StopInfo};
use crate::s38_panel::{Lights, S38Panel};
use crate::vm::{Chassis, Ended};

/// Where the console's 16 x 64 buffer sits on the 24 x 80 screen: rows 5-20, columns 9-72
/// (one-based; centred, a choice).
pub const TOP: u8 = 5;
pub const LEFT: u8 = 9;

/// The System/38's system unit, as `info --json` gives its type (SC21-7735-03: the IBM 5381
/// System Unit).
pub const SYSTEM_UNIT: &str = "5381";

/// The ImageDisk files (`.imd`) in `dir`, in name order, each with the slot its name begins with
/// in decimal (`01-SLV1A.imd`: 1), `None` when it begins with none.
pub(crate) fn diskette_files(dir: &std::path::Path) -> Vec<(Option<u8>, std::path::PathBuf)> {
    let mut images: Vec<std::path::PathBuf> = std::fs::read_dir(dir)
        .map(|d| d.filter_map(|e| e.ok().map(|e| e.path())).filter(|p| p.extension().is_some_and(|x| x == "imd")).collect())
        .unwrap_or_default();
    images.sort();
    images
        .into_iter()
        .map(|p| {
            let name = p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
            (name.split_once('-').and_then(|(n, _)| n.parse::<u8>().ok()), p)
        })
        .collect()
}

/// What to say of a diskette after its name: a file read-only on the host stops the run at its
/// first write.
const READ_ONLY_NOTE: &str = " (read-only on the host: a write to it stops the run)";

/// A diskette `storage/diskettes.json` names: its position, its file, and its volume read from
/// the file (with what to say of it) or why not.
type Named = (u8, std::path::PathBuf, Result<(String, &'static str), String>);

/// The diskettes `storage/diskettes.json` names, each file read (not opened for the drive: no
/// lock is taken, so a running machine's own files read too).
fn stored_diskettes(storage: &std::path::Path) -> Result<Vec<Named>, String> {
    use solstice_media::s38_diskette::{access, read, Access};
    let what = |p: &std::path::Path| -> Result<(String, &'static str), String> {
        let d = read(p)?;
        let how = if access(p) == Ok(Access::ReadOnly) { READ_ONLY_NOTE } else { "" };
        Ok((d.volume, how))
    };
    Ok(solstice_media::s38_diskette::held(storage)?.into_iter().map(|h| (h.position, h.path.clone(), what(&h.path))).collect())
}

/// What the drive holds, for media.current: each diskette's position, volume and file.
fn held(diskettes: &[solstice_machine_impi::s38::Diskette]) -> Vec<crate::media::HeldDiskette> {
    diskettes
        .iter()
        .map(|d| crate::media::HeldDiskette { position: d.position, volume: d.volume.clone(), path: d.path().map(|p| p.display().to_string()) })
        .collect()
}

/// The diskettes as one line: place and volume, in position order.
fn held_text(diskettes: &[solstice_machine_impi::s38::Diskette]) -> String {
    volumes_text(&diskettes.iter().map(|d| (d.position, d.volume.clone())).collect::<Vec<_>>())
}

/// Diskettes (position, volume) as a short line: each place and volume, or for more than three
/// the first and the last and how many (`M1.1 SLV1A ... M1.10 SLV1R (10 diskettes)`).
pub(crate) fn volumes_text(list: &[(u8, String)]) -> String {
    let one = |(p, v): &(u8, String)| format!("{} {}", solstice_media::s38_diskette::place(*p), if v.is_empty() { "unlabeled" } else { v });
    match list {
        [] => "empty".to_string(),
        [first, .., last] if list.len() > 3 => format!("{} ... {} ({} diskettes)", one(first), one(last), list.len()),
        _ => list.iter().map(one).collect::<Vec<_>>().join(", "),
    }
}

/// `info`'s head for a System/38: the chassis, the 62PC drives and the diskette magazine drive
/// as the machine directory holds them (a toy: its image file).
pub(crate) fn describe_lines(c: &crate::config::ChassisConfig, d: &std::path::Path) -> Vec<String> {
    let m = &c.machine;
    let shown = |p: &std::path::Path| p.display().to_string();
    let mut out = vec![
        format!("machine    {}", shown(d)),
        format!(
            "chassis    {}: a System/38, {SYSTEM_UNIT} system unit (image {}), main store {} MB; clock {}",
            crate::assets::CHASSIS_FILE,
            m.image.name(),
            m.main_store,
            c.clock.source
        ),
        format!("format     {}", crate::config::MACHINE_FORMAT),
    ];
    if m.image != solstice_environment::cisc::ImageKind::S38 {
        let image = m.image_file.as_deref().unwrap_or("");
        out.push(format!("image      {image}: the toy's flat image, an IMP program with its CAT at 0{}", if c.base(d).join(image).is_file() { "" } else { " -- missing" }));
        return out;
    }
    let storage = crate::assets::storage(d);
    for (i, &ou) in Disk::OUS.iter().enumerate() {
        let n = i + 1;
        let p = storage.join(Disk::file(n));
        out.push(match std::fs::metadata(&p) {
            Ok(meta) if meta.len() == 0 => format!("62PC {n}     {}: empty -- a new drive at OU {ou:02X}, made whole at the next boot", shown(&p)),
            Ok(meta) => format!("62PC {n}     {}: {} MiB, OU {ou:02X}{}", shown(&p), meta.len() >> 20, if n == 1 { ", the load source" } else { "" }),
            Err(_) if n == 1 => format!("62PC 1     {}: missing -- the next boot makes it, unformatted", shown(&p)),
            Err(_) if n == 2 => format!("62PC 2     {}: none -- an empty file declares drive 2 (and 62PC3.img-62PC6.img drives 3-6)", shown(&p)),
            Err(_) => continue,
        });
    }
    out.extend(diskette_lines(&storage));
    out
}

/// What `storage/diskettes.json` (in `storage`) names, as `info` and `media --diskette status`
/// on a stopped machine say it: the count, then each magazine and I/O slot's places, volumes
/// and files.
pub(crate) fn diskette_lines(storage: &std::path::Path) -> Vec<String> {
    use solstice_machine_impi::s38::Location;
    let file = storage.join(solstice_media::s38_diskette::DRIVE_FILE);
    let held = match stored_diskettes(storage) {
        Ok(h) => h,
        Err(e) => return vec![format!("diskettes  {e}")],
    };
    let mut out = vec![format!("diskettes  {}: {}", file.display(), if held.is_empty() { "the drive is empty".to_string() } else { format!("{} diskette(s)", held.len()) })];
    for location in Location::ALL {
        let here: Vec<String> = held
            .iter()
            .filter(|(p, ..)| location.holds(*p))
            .map(|(p, f, d)| {
                let what = match d {
                    Ok((volume, how)) => format!("{}{how}", if volume.is_empty() { "unlabeled" } else { volume }),
                    Err(e) => format!("unreadable: {e}"),
                };
                format!("    {:<6} {what}  {}", solstice_media::s38_diskette::place(*p), f.display())
            })
            .collect();
        if !here.is_empty() {
            out.push(format!("  {location}"));
            out.extend(here);
        }
    }
    out
}

/// The bit of the first byte of the SCA's read of the switches (command 12) that marks the IMPL
/// as the Auto-IMPL after a power loss (MISR +08 X'10', MATMATR's status bit 1).
const AUTO_IMPL: u8 = 0x10;

/// The machine's laps: at most this many steps before the system looks.
const LAP: u64 = 1 << 20;
/// The time-of-day clock's rate (SC21-9037-03 p.9-4: bit 51 = 1 µs).
const TOD_PER_SECOND: u64 = 4_096_000_000;

/// Power applied to the S/38's chassis: no drive takes a medium; the front panel, its control
/// port and the console's TN5250 listener come up.
pub(crate) fn power_up(req: &BootRequest, s: Session, media: Media) -> Result<Chassis, Ended> {
    if media.disc.is_some() {
        return Err(Ended::refused(s, Refused("--cdrom: the System/38 has no optical drive".to_string())));
    }
    if media.cartridge.is_some() && req.chassis.machine.image != solstice_environment::cisc::ImageKind::S38 {
        return Err(Ended::refused(s, Refused("--tape: the System/38 toy machine has no drive; its image is [machine] image_file".to_string())));
    }
    let look = match ScreenText::from_profile(solstice_media::profile::default()) {
        Ok(look) => look,
        Err(e) => return Err(Ended::refused(s, Refused(e.0))),
    };
    let mut chassis = Chassis::new(req.chassis.clone(), s, &req.origin, look);
    chassis.directory = req.machine.clone();
    // the operator/service panel, its switches as the boot names them (both 0 Normal unless
    // --ipl names them)
    let switches = req.ipl.rotary.unwrap_or(crate::config::RotarySwitches { left: 0, right: 0, maintenance: false });
    let panel = S38Panel::new(switches);
    chassis.feed.publish(&panel.fact(), false);
    chassis.s38 = Some(panel);
    if let Err(why) = chassis.start_cisc(&req.ipl, media, req.panel) {
        return Err(chassis.refused(why));
    }
    // the console's own protocol for a client announcing it, beside the TN5250 picture: set
    // before the listener opens, so a client that announces it at once is served
    chassis.native_console = Some(native::TERMINAL_TYPE);
    if let Err(why) = crate::cisc::start_console(&mut chassis) {
        return Err(chassis.refused(why));
    }
    // the diskette magazine drive as the machine directory holds it, for media.current
    if req.chassis.machine.image == solstice_environment::cisc::ImageKind::S38 {
        chassis.drive.diskettes = Some(stored(&chassis));
        let tape = chassis.config.tape.is_some();
        chassis.show_drives(0, Step(0), tape);
    }
    start_work_stations(&mut chassis);
    Ok(chassis)
}

/// What `storage/diskettes.json` names, as the drive's held diskettes: each at its position, by
/// its volume, its file taking the system's writes.
fn stored(chassis: &Chassis) -> Vec<crate::media::HeldDiskette> {
    let storage = crate::assets::storage(std::path::Path::new(&chassis.session.machine));
    stored_diskettes(&storage)
        .unwrap_or_default()
        .into_iter()
        .filter_map(|(position, path, d)| {
            let (volume, _) = d.ok()?;
            Some(crate::media::HeldDiskette { position, volume, path: Some(path.display().to_string()) })
        })
        .collect()
}

/// The operator changes a place's diskettes with the system's power off: the change goes into
/// `storage/diskettes.json` as on a stopped machine (`crate::media::place_diskettes`), and,
/// after an IPL of this run, into the magazines that IPL left, which the next IPL takes.  The
/// operator's line, or why not.
pub(crate) fn standby_diskettes(chassis: &mut Chassis, location: solstice_machine_impi::s38::Location, files: &[(u8, std::path::PathBuf)]) -> Result<String, String> {
    let storage = crate::assets::storage(std::path::Path::new(&chassis.session.machine));
    // the magazines the last IPL left, the change made in them first (it may be refused)
    if let Some(held) = chassis.s38_magazine.as_mut() {
        let mut m = solstice_machine_impi::s38::Magazine { diskettes: std::mem::take(held), ..Default::default() };
        let made = m.load(location, files);
        *held = m.diskettes;
        made?;
    }
    let line = crate::media::place_diskettes(&storage, location, files)?;
    chassis.drive.diskettes = Some(match &chassis.s38_magazine {
        Some(held_now) => held(held_now),
        None => stored(chassis),
    });
    let tape = chassis.config.tape.is_some();
    chassis.show_drives(0, Step(0), tape);
    Ok(format!("{line}; the system's power is off: the next IPL finds the drive so"))
}

/// The consoles' map key of the `n`th declared work station: past every twinax LU (0..55), so a
/// work station's link is one of the chassis' displays (told when the system is not available,
/// closed at the run's end) without standing at a twinax address.
fn work_station_lu(n: usize) -> crate::twinax::Lu {
    crate::twinax::Lu::from(100 + n as u8)
}

/// Each declared display work station's TN5250 listener, among the chassis' displays.  A printer
/// station has no listener (it takes SCS into a folder, not a client).
fn start_work_stations(chassis: &mut Chassis) {
    let addresses = chassis.config.listen.addresses.clone();
    for (n, w) in chassis.config.work_stations.clone().iter().enumerate() {
        if w.printer() {
            chassis.session.say(&format!("S38 WSC| work station {w}: a printer, its jobs into {}", w.output.as_deref().unwrap_or("?")));
            continue;
        }
        let model = w.presented();
        let mut con = crate::console::Console::new(&w.name(), Some(w.endpoint(&addresses)), None, chassis.shared.clone());
        match con.start(model) {
            Ok(_) => chassis.session.say(&format!("S38 WSC| work station {w}: TN5250 listener on port {}", con.listen.as_ref().map_or(w.port, |l| l.port))),
            Err(why) => chassis.session.say(&format!("S38 WSC| work station {w}: the TN5250 listener did not start: {why}")),
        }
        chassis.consoles.insert(work_station_lu(n), con);
    }
}

/// The S/38 processor the run powers on.
pub(crate) fn processor() -> impl crate::boot::Processor {
    S38
}

struct S38;

impl crate::boot::Processor for S38 {
    fn ipl(&mut self, chassis: &mut Chassis, req: &BootRequest, who: Asked, first: &mut Option<FirstIpl>) -> Ran {
        if !matches!(who, Asked::Boot | Asked::PowerOn | Asked::Load) {
            return Ran::Refused(Refused(format!("{who}: the System/38 IPLs at the boot, at Power On and at Load")));
        }
        let rotary = switches_for(chassis, who);
        let first = first.take();
        let (stop, after) = ipl(chassis, req, rotary, first.as_ref());
        match after {
            After::Load => {
                chassis.session.say(&format!("IML| the IPL ended: {}", stop.stopped_by.as_deref().unwrap_or("")));
                chassis.ipl_unpowered(Ends::Ipl);
                Ran::Reipl(Asked::Load)
            }
            After::AutoImpl => {
                chassis.session.say(&format!("IML| the IPL ended: {}", stop.stopped_by.as_deref().unwrap_or("")));
                chassis.session.say("IML| the utility power is back: the Auto-IMPL");
                if let Some(p) = chassis.s38.as_mut() {
                    p.dark();
                    let fact = p.fact();
                    chassis.feed.publish(&fact, false);
                }
                chassis.ipl_unpowered(Ends::Ipl);
                Ran::Reipl(Asked::PowerOn)
            }
            After::PowerOff if req.at_power_off == crate::config::AtPowerOff::Standby => {
                chassis.session.say(&format!("IML| the IPL ended: {}", stop.stopped_by.as_deref().unwrap_or("")));
                if let Some(p) = chassis.s38.as_mut() {
                    p.dark();
                    let fact = p.fact();
                    chassis.feed.publish(&fact, false);
                }
                chassis.ipl_unpowered(Ends::Ipl);
                Ran::PowerOff
            }
            _ => {
                chassis.ipl_unpowered(Ends::Chassis);
                Ran::Stopped(stop)
            }
        }
    }
}

/// How an IPL's run ended, beside its stop: the operator's Load (another IPL follows) or power
/// off, or anything else (the run ends).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum After {
    Stop,
    Load,
    PowerOff,
    /// The utility power interrupted, with the Auto-IMPL switch on and the function enabled:
    /// the power returns and the system IMPLs by itself.
    AutoImpl,
}

/// The rotary switches an `s38` machine's IPL takes (`None`: an `s38-toy` machine's, whose
/// image is its file): the panel's as they stand; at Power On a setting Load alone activates
/// is a normal IMPL ("If both switches are normal when you power on, an IMPL is initiated";
/// the Load-only settings at Power On "perform the normal IMPL sequence or the IMPL-with-AIPL
/// sequence": SC21-7735-03 p.1-8, p.1-17).
fn switches_for(chassis: &Chassis, who: Asked) -> Option<crate::config::RotarySwitches> {
    use solstice_machine_impi::s38_impl::ImplSource;
    if chassis.config.machine.image != solstice_environment::cisc::ImageKind::S38 {
        return None;
    }
    let mut s = chassis.s38.as_ref()?.switches;
    if who == Asked::PowerOn && ImplSource::of_left_switch(s.left).is_none() {
        s.left = 5;
    }
    Some(s)
}

/// The image file the chassis names, relative to the machine directory.
fn image_path(chassis: &Chassis) -> Option<std::path::PathBuf> {
    let f = chassis.config.machine.image_file.as_deref()?;
    let p = std::path::Path::new(f);
    Some(if p.is_absolute() { p.to_path_buf() } else { std::path::Path::new(&chassis.session.machine).join(p) })
}

/// Main store at the hand-over: an `s38-toy` machine's image file, or for an `s38` machine what
/// the IMPL its left rotary switch selects loads from the media (`solstice_machine_impi::s38_impl`).
fn image(chassis: &Chassis, rotary: Option<crate::config::RotarySwitches>, channel: &S38Channel, main_store: u64) -> Result<S38Placement, String> {
    use solstice_machine_impi::s38_impl::{alternate_impl, disk_impl, ImplSource};
    let Some(rotary) = rotary else {
        let path = image_path(chassis).ok_or("the S/38 image: [machine] image_file is not declared")?;
        return S38Placement::from_file(&path, main_store).map_err(|e| e.0);
    };
    let load = match ImplSource::of_left_switch(rotary.left) {
        Some(ImplSource::Magazine) => {
            let slv1a = channel.magazine.diskettes.iter().find(|d| d.position == 1).ok_or("the alternate IMPL: no diskette in magazine position 1 (declare storage/diskettes/01-SLV1A.img)")?;
            alternate_impl(slv1a, main_store)?
        }
        Some(ImplSource::Disk) => {
            let drive = channel.disk.load_source().ok_or("the IMPL: no load-source 62PC (declare storage/62PC1.img)")?;
            disk_impl(drive, main_store)?
        }
        None => return Err(format!("--ipl {}: left switch {:X} does no IMPL", rotary.digits(), rotary.left)),
    };
    let mut p = S38Placement::from_image(load.image, main_store, &format!("left in main store by the IMPL (rotary switches {})", rotary.digits())).map_err(|e| e.0)?;
    let mut lines = load.lines;
    let [a, b] = channel.sca.switches;
    let mode = if rotary.maintenance { ", maintenance mode on" } else { "" };
    lines.push(format!("IML| the rotary switches {}{mode}: SCA command 12 reads {a:02X}{b:02X}", rotary.digits()));
    if crate::s38_panel::asks_address_regeneration(&rotary) {
        lines.push("IML| the right switch at C asks for the address regeneration: the VMC runs it when more than four fifths of the permanent addresses are used; when it runs, the IPL takes longer".to_string());
    }
    lines.append(&mut p.lines);
    p.lines = lines;
    Ok(p)
}

/// The tape unit `[tape]` declares, the one a reel goes on, and its name for the log: the 3410
/// on its 3411 (OU X'15') for type "3410", else the 3430 (OU X'52').  The channel has both, as
/// the machine configuration record names both.
fn declared_tape<'a>(channel: &'a mut S38Channel, config: &crate::config::ChassisConfig) -> (&'a mut solstice_devices::tape::Tape6382, &'static str) {
    if config.tape.as_ref().is_some_and(|t| t.type_text() == crate::config::S38_TAPE_3410) {
        (&mut channel.tape3410.medium, "3410 (OU 15)")
    } else {
        (&mut channel.tape.medium, "3430 (OU 52)")
    }
}

/// The IPL: the image placed, the processor started, the machine run to its stop.
fn ipl(chassis: &mut Chassis, req: &BootRequest, rotary: Option<crate::config::RotarySwitches>, first: Option<&FirstIpl>) -> (StopInfo, After) {
    let main_store = (chassis.config.machine.main_store as u64) << 20;
    // whether this IPL is the Auto-IMPL, taken before anything below can refuse the IPL
    let auto_impl = chassis.s38.as_mut().is_some_and(S38Panel::ipl_begins);
    // a resume (`boot --resume`): the state read whole, and the media its drives held put back,
    // before anything is built; a state that does not parse, or is not a System/38's, refuses
    let resume = first.and_then(|f| f.resume.as_ref());
    let snapshot_at = first.and_then(|f| f.snapshot_at).filter(|_| resume.is_none());
    let parsed = match resume.map(|r| solstice_formats::state::Parsed::parse(&r.state)) {
        None => None,
        Some(Ok(p)) => Some(p),
        Some(Err(e)) => return (StopInfo::of(Class::Emulator, &format!("solstice: the snapshot cannot be resumed: machine.state: {e}")), After::Stop),
    };
    if let Some(p) = &parsed {
        if let Err(e) = snapshot::check_sections(p).and_then(|()| snapshot::restore_media(chassis, p)) {
            return (StopInfo::of(Class::Emulator, &format!("solstice: the snapshot cannot be resumed: {e}")), After::Stop);
        }
    }
    let device = ConsoleDevice::shared();
    let native_link = chassis.consoles.values().find(|c| c.primary).and_then(|c| c.link.clone());
    if let Some(link) = &native_link {
        // the new IPL's console, blank, for a native client that attaches before its first write
        let mut d = device.lock().unwrap_or_else(|e| e.into_inner());
        d.keep_native();
        let screen = d.native_screen();
        link.send_native(std::slice::from_ref(&screen), screen.clone());
    }
    let mut channel = S38Channel { console: Console { screen: Box::new(DisplayScreen { device: device.clone() }) }, ..Default::default() };
    channel.unit0.console = Some(device.clone());
    // the work station controllers the declared work stations name, and their stations
    let stations = Stations::shared();
    let controllers: Vec<u8> = chassis.config.work_station_controllers.iter().map(|c| c.ou).collect();
    for w in &chassis.config.work_stations {
        stations.lock().unwrap_or_else(|e| e.into_inner()).declare(w.key());
    }
    for c in &chassis.config.work_station_controllers {
        chassis.session.say(&format!("IML| work station controller {c} (receive OU {:02X})", c.ou + 1));
    }
    channel.wsc = WorkStationControllers::new(controllers, stations.clone());
    // the communications IOC's lines
    channel.comm = solstice_machine_impi::s38_comm::CommunicationsIoc::new(chassis.config.communications_lines.iter().map(|l| l.ou).collect());
    let (mut to_meridian, banner) = match crate::meridian::attach(chassis) {
        Ok(m) => m,
        Err(e) => return (StopInfo::of(Class::Emulator, &format!("solstice: {e}")), After::Stop),
    };
    crate::meridian::say_banner(chassis, &banner);
    for l in &chassis.config.communications_lines {
        let receive = l.ou | solstice_machine_impi::s38_comm::RECEIVE;
        match l.far {
            None => chassis.session.say(&format!("IML| {l} (receive OU {receive:02X}), no station on it")),
            Some(crate::config::LineEnd::Meridian) => {
                let Some(end) = to_meridian.remove(&l.name()) else {
                    return (StopInfo::of(Class::Emulator, &format!("solstice: [communications_line.\"{}\"] line = \"meridian\": Meridian has no line for it", l.name())), After::Stop);
                };
                channel.comm.connect(l.ou, end);
                chassis.session.say(&format!("IML| {l} (receive OU {receive:02X}), to Meridian in this run ([communications_line.\"{}\"] line, [meridian])", l.name()));
            }
            Some(crate::config::LineEnd::Udp(far)) => {
                let d = match solstice_host::net::pseudowire::Datagrams::bind(far.local, far.peer) {
                    Ok(d) => d,
                    Err(e) => return (StopInfo::of(Class::Emulator, &format!("solstice: [communications_line.\"{}\"] line = \"{}\": {e}", l.name(), far.spelled())), After::Stop),
                };
                channel.comm.connect(l.ou, Box::new(d));
                let to = far.peer.map_or("whichever far end sends first".to_string(), |p| format!("its far end at {p}"));
                chassis.session.say(&format!("IML| {l} (receive OU {receive:02X}), carried on the serial pseudowire over UDP from {} to {to} ([communications_line.\"{}\"] line)", far.local, l.name()));
            }
        }
    }
    // the 62PCs: drive 1 (OU X'11', the load source) the machine directory's storage/62PC1.img,
    // made when missing on an s38 machine (a toy has a drive only when its file exists); drives
    // 2-6 (OU X'51', X'91', X'D1', X'10', X'50') declared by their files, storage/62PC2.img to
    // 62PC6.img: an empty one is a new drive, grown to the 62PC's size (all zero, as
    // DiskImage::open makes drive 1)
    let storage = crate::assets::storage(std::path::Path::new(&chassis.session.machine));
    if chassis.config.machine.image == solstice_environment::cisc::ImageKind::S38 || storage.join(Disk::file(1)).exists() {
        for (i, &ou) in Disk::OUS.iter().enumerate() {
            let n = i + 1;
            let p = storage.join(Disk::file(n));
            if n > 1 && !p.exists() {
                continue;
            }
            match solstice_machine_impi::s38::DiskImage::open(&p) {
                Ok(img) => {
                    chassis.session.say(&format!("IML| 62PC drive {n} (OU {ou:02X}): {} ({} bytes)", p.display(), img.bytes.len()));
                    if let Some(note) = img.held.as_ref().and_then(|h| h.note.as_deref()) {
                        chassis.session.say(&format!("IML| 62PC drive {n}: {note}"));
                    }
                    channel.disk.drives[i] = Some(img);
                }
                // another run has the drive's file: two machines would write one disk (#444)
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    return (StopInfo::of(Class::Emulator, &format!("solstice: 62PC drive {n}: {e}")), After::Stop);
                }
                Err(e) => chassis.session.say(&format!("IML| 62PC drive {n}: {}: {e}", p.display())),
            }
        }
    }
    // the 9332 models 400 or the 9335 models B01 (the IOP at X'96', the actuators on strings 1
    // and 2 at OU X'C0'-X'CF'; with any on strings 3 and 4, X'E0'-X'EF', the IOP at X'97' too),
    // declared by their files: storage/9332-C0.img to 9332-EF.img, or 9335-C0.img to
    // 9335-EF.img, a unit's two actuators at an even OU and the next, either file making the
    // other (an empty or missing file is a new actuator, all zero, sparse).  The two kinds are
    // the same units: the first found is the machine's.
    {
        use solstice_machine_impi::s38_9332::{BlockImage, Dfc, Disk};
        for disk in Disk::ALL {
            let units: Vec<[u8; 2]> = Dfc::ACTUATORS.chunks(2).map(|p| [p[0], p[1]]).filter(|p| p.iter().any(|&ou| storage.join(disk.file(ou)).exists())).collect();
            if units.is_empty() {
                continue;
            }
            let ous: Vec<u8> = units.concat();
            let named = ous.iter().map(|ou| format!("{ou:02X}")).collect::<Vec<_>>().join(" ");
            if let Some(held) = &channel.dfc {
                chassis.session.say(&format!("IML| {}: not attached: the subsystem is the {}'s (the files for OU {named} set aside)", disk.name(), held.disk.name()));
                continue;
            }
            let opened: Result<Vec<(u8, BlockImage)>, (std::io::ErrorKind, String)> = ous.iter()
                .map(|&ou| {
                    let p = storage.join(disk.file(ou));
                    BlockImage::open(&p, disk).map(|img| (ou, img)).map_err(|e| (e.kind(), if e.kind() == std::io::ErrorKind::WouldBlock { e.to_string() } else { format!("{}: {e}", p.display()) }))
                })
                .collect();
            // another run has an actuator's file: two machines would write one disk (#444)
            let opened = match opened {
                Err((std::io::ErrorKind::WouldBlock, e)) => return (StopInfo::of(Class::Emulator, &format!("solstice: {} actuator: {e}", disk.name())), After::Stop),
                other => other.map_err(|(_, e)| e),
            };
            match opened.and_then(|actuators| Dfc::new(disk, actuators)) {
                Ok(dfc) => {
                    chassis.session.say(&format!("IML| {} model {} (IOP OU 96{}): {} unit(s), actuators at OU {named}", disk.name(), disk.model(), if ous.iter().any(|&ou| ou >= 0xE0) { " and 97" } else { "" }, units.len()));
                    for a in &dfc.actuators {
                        chassis.session.say(&format!("IML|   OU {:02X} {} ({} blocks written)", a.ou, storage.join(disk.file(a.ou)).display(), a.image.blocks.len()));
                        if let Some(note) = a.image.held.as_ref().and_then(|h| h.note.as_deref()) {
                            chassis.session.say(&format!("IML|   OU {:02X}: {note}", a.ou));
                        }
                    }
                    dfc.attach(&mut channel.sca);
                    channel.dfc = Some(dfc);
                }
                Err(e) => chassis.session.say(&format!("IML| {}: {e}", disk.name())),
            }
        }
    }
    // the 3370s on strings 1 and 2 of the file processor attachment, OU X'C0'-X'CF', each drive
    // declared by its actuators' files: storage/3370-C0.img and 3370-C1.img are a model 1 as the
    // first drive on string 1, 3370-2-C0.img and 3370-2-C1.img a model 2, either file making the
    // other (an empty or missing file is a new actuator, all zero, sparse)
    {
        use solstice_machine_impi::s38_3370::{Actuator, Nfp};
        let mut nfp = Nfp::default();
        let held = |ou: u8| channel.dfc.as_ref().filter(|d| d.has(ou)).map(|d| d.disk.name().to_string());
        for (a, drive) in solstice_machine_impi::s38_3370::declared(|f| storage.join(f).exists(), held) {
            let model = match drive {
                Ok(m) => m,
                Err(why) => {
                    chassis.session.say(&format!("IML| 3370: not attached at OU {a:02X} {:02X}: {why}", a + 1));
                    continue;
                }
            };
            // both actuators or neither: a file refused sets the whole drive aside
            match Actuator::open_drive(&storage, a, model) {
                Ok(drive) => {
                    for actuator in drive {
                        let p = storage.join(Actuator::file(model, actuator.ou));
                        chassis.session.say(&format!("IML| 3370 model {} actuator OU {:02X}: {} ({} blocks written)", model.number(), actuator.ou, p.display(), actuator.image.blocks.len()));
                        if let Some(note) = actuator.image.held.as_ref().and_then(|h| h.note.as_deref()) {
                            chassis.session.say(&format!("IML|   OU {:02X}: {note}", actuator.ou));
                        }
                        nfp.actuators.push(actuator);
                    }
                }
                // another run has an actuator's file: two machines would write one disk (#444)
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    return (StopInfo::of(Class::Emulator, &format!("solstice: 3370 actuator: {e}")), After::Stop);
                }
                Err(why) => chassis.session.say(&format!("IML| 3370: not attached at OU {a:02X} {:02X}: {why} (both set aside)", a + 1)),
            }
        }
        if !nfp.actuators.is_empty() {
            channel.nfp = Some(nfp);
        }
    }
    // the declared tape unit ([tape] type: the 3430 at OU X'52' or the 3410 at X'15'): the reel
    // it holds now -- the boot's --tape, or what the operator mounted since, in standby or in an
    // earlier IPL of the run
    if let Some(c) = chassis.drive.media.cartridge.clone().as_ref() {
        let (tape, unit) = declared_tape(&mut channel, &chassis.config);
        match solstice_devices::traits::TapeUnit::mount(tape, Some(&c.file)) {
            Ok(()) => chassis.session.say(&format!(
                "IML| {unit} tape: {} ({} records, {:?} framing, volume {})",
                c.file.display(),
                solstice_devices::traits::TapeUnit::records(tape),
                tape.framing(),
                solstice_devices::traits::TapeUnit::volume(tape).unwrap_or("unlabeled")
            )),
            Err(e) => return (StopInfo::of(Class::Emulator, &format!("solstice: the {unit} tape {}: {e}", c.file.display())), After::Stop),
        }
    }
    // the rotary switches as the boot set them (an s38 machine's --ipl); the IMPL enables the
    // Auto-IMPL function, and when it is the Auto-IMPL the SCA's read of the switches says so in
    // the first byte's X'10', which the VMC keeps in the MISR (MATMATR's "auto-IMPL after power
    // loss"; docs/s38.md#the-auto-impl)
    if let Some(r) = rotary {
        channel.sca.switches = r.reply();
        if let Some(p) = chassis.s38.as_mut() {
            p.impl_starts();
        }
        if auto_impl {
            channel.sca.switches[0] |= AUTO_IMPL;
            chassis.session.say(&format!("IML| the Auto-IMPL: SCA command 12 reads {:02X}{:02X} (X'10' in the first byte)", channel.sca.switches[0], channel.sca.switches[1]));
        }
    }
    // the diskette magazines (OU 12): at the run's first IPL what the machine directory's
    // storage/diskettes.json names, each place (M1.1-M1.10, M2.1-M2.10, S1-S3: the drive's
    // positions 1-23 as the link loader numbers them, command 74 selecting one) and the ImageDisk
    // file its diskette is; at a later IPL of the run, what the drive held at the end of the last
    // (an IMPL leaves the magazines where they are)
    if parsed.is_some() {
        // a resume: the magazines hold what the state names (`S38C`)
    } else if let Some(held) = chassis.s38_magazine.take() {
        chassis.session.say(&format!("IML| the diskette magazine drive as the last IPL left it: {}", held_text(&held)));
        channel.magazine.diskettes = held;
    } else {
        match solstice_media::s38_diskette::held(&storage) {
            Ok(list) => {
                for h in list {
                    let place = solstice_media::s38_diskette::place(h.position);
                    let Some(location) = solstice_machine_impi::s38::Location::at(h.position) else { continue };
                    match channel.magazine.load(location, &[(h.position, h.path.clone())]) {
                        Ok(_) => {
                            let d = channel.magazine.diskettes.iter().find(|d| d.position == h.position).expect("the diskette just loaded");
                            let how = if d.read_only() { READ_ONLY_NOTE } else { "" };
                            chassis.session.say(&format!("IML| diskette {} in {place}: {}{how}", if d.volume.is_empty() { "unlabeled" } else { &d.volume }, h.path.display()));
                        }
                        Err(e) => chassis.session.say(&format!("IML| diskette {place}: {e}; the place is empty")),
                    }
                }
            }
            Err(e) => chassis.session.say(&format!("IML| the diskette magazine drive: {e}")),
        }
    }
    chassis.drive.diskettes = Some(held(&channel.magazine.diskettes));
    let tape = chassis.config.tape.is_some();
    let mut cpu: S38Processor = if let Some(p) = &parsed {
        // the resume: the state read over a processor and channel built as the IPL builds them,
        // in place of the IMPL and the hand-over
        let mut cpu = solstice_machine_impi::s38::processor_to_resume(main_store, channel, solstice_machine_impi::observers(()));
        if let Err(e) = snapshot::restore(&mut cpu, p) {
            return (StopInfo::of(Class::Emulator, &format!("solstice: the snapshot cannot be resumed: {e}")), After::Stop);
        }
        if let Some(c) = cpu.bus() {
            chassis.drive.diskettes = Some(held(&c.magazine.diskettes));
        }
        chassis.show_drives(0, Step(cpu.cpu.steps), tape);
        cpu
    } else {
        chassis.show_drives(0, Step(0), tape);
        // the image: a toy's flat file, or what the IMPL the rotary switches select leaves in main store
        let placement = match image(chassis, rotary, &channel, main_store) {
            Ok(p) => p,
            Err(why) => return (StopInfo::of(Class::Emulator, &format!("solstice: {why}")), After::Stop),
        };
        for l in &placement.lines {
            chassis.session.say(l);
        }
        match solstice_machine_impi::s38::processor(&placement.image, main_store, channel, solstice_machine_impi::observers(())) {
            Ok(cpu) => cpu,
            Err(h) => return (StopInfo::of(Class::Emulator, &format!("solstice: the S/38 hand-over: {h}")), After::Stop),
        }
    };
    let trace = chassis.config.log.level == LogLevel::Verbose;
    if trace {
        cpu.trace_on(Box::new(()));
    }
    cpu.keep_ring(chassis.config.log.ring as usize);
    // the delegated forms routed to their implicit SVL: only those `[debug] implicit_svl`
    // declares (the default list is the AS/400's)
    if chassis.config.declared.contains("debug.implicit_svl") {
        cpu.route_implicit_svl(solstice_cpu_impi::system::DelegatedForms::of(&chassis.config.debug.implicit_svl));
    }
    chassis.ipl_powered();
    if let Some(p) = chassis.s38.as_mut() {
        p.power = true;
        p.cpu_stop = false;
        p.reset = false;
    }
    if parsed.is_none() {
        chassis.session.say(&format!(
            "IML| the hand-over: {} KB main store; the HMC dispatches the prime TDQ's first task at {:012X} (System/38)",
            main_store >> 10,
            cpu.pc()
        ));
    }
    // the clock as the CISC machine's: under [clock] source = host the time of day follows the
    // host and the wait state naps (an operator at the console is waited for in real time)
    let host = chassis.config.clock.source == crate::config::ClockSource::Host;
    if host {
        cpu.cpu.clock.follow(solstice_machine_impi::WALL_LEAD);
    }
    let mut m: S38Machine = solstice_machine::Machine::assemble(cpu, ImpiModel::default(), std::rc::Rc::new(std::cell::Cell::new(false)));
    m.share(&chassis.shared);
    let clock = &chassis.config.clock;
    let jump_max = clock.idle_jump_max.map_or(TOD_PER_SECOND / 10, |seconds| (seconds * TOD_PER_SECOND as f64) as u64);
    m.declare_clock_policy(solstice_machine::ClockPolicy {
        rate: TOD_PER_SECOND,
        host_clock: host,
        idle_skip: clock.idle_advance,
        idle_skip_max: jump_max,
        idle_wait: host,
        idle_wait_max: clock.idle_wait_max,
        ..Default::default()
    });
    m.declare_schedule(1 << 16, 0, 1 << 27, None, 0, Vec::new(), false);
    if host {
        m.declare_idle_service(Some(std::time::Duration::from_millis(50)));
    }
    let cap = req.stop.map_or(u64::MAX, |s| s.0);
    let work: Vec<WorkLink> = run_links(chassis);
    let printers: Vec<PrintLink> = print_links(chassis);
    let binds: Vec<BindCheck> = chassis.config.work_stations.iter().map(BindCheck::of).collect();
    let mut run = Run { chassis, trace, end: None, device, bound: false, halt: None, after: After::Stop, stations, work, printers, binds, save: None };
    if let Some(p) = &parsed {
        if let Err(e) = run.load_run(p) {
            return (StopInfo::of(Class::Emulator, &format!("solstice: the snapshot cannot be resumed: {e}")), After::Stop);
        }
        run.stations_as_restored();
        let start = m.processor().cpu.steps;
        let pc = m.processor().pc();
        let text = format!(
            "Resumed from {}: IPL {} stands at step {start}, pc {pc:012X}, task {}; it runs on from there.",
            resume.map_or("", |r| r.from.as_str()),
            run.chassis.ipl_number,
            m.processor_mut().tname()
        );
        run.chassis.session.event(Step(start), "RUN", &text, None, "machine");
    }
    let mut snapshot_at = snapshot_at.map(|s| s.0);
    while run.end.is_none() {
        let steps = m.processor().cpu.steps;
        if steps >= cap {
            run.end = Some((Class::Cap, stops::cap_reached(cap)));
            break;
        }
        if snapshot_at.is_some_and(|at| steps >= at) {
            let at = snapshot_at.take().unwrap_or(0);
            run.save = Some(crate::snapshot::Request::snapshot_at(Step(at)));
        }
        if let Some(save) = run.save.take() {
            run.take_snapshot(&mut m, save);
            continue;
        }
        // the panel holds the processor (CPU Stop, or the reset Eject Diskette left): it waits
        // here, between two laps, so a snapshot asked for meanwhile is taken (#439)
        if run.chassis.s38.as_ref().is_some_and(|p| p.held()) {
            run.held(&mut m);
            continue;
        }
        let pc = m.processor().pc();
        let lap = (cap - steps).min(LAP).min(snapshot_at.map_or(u64::MAX, |at| at.saturating_sub(steps).max(1)));
        match m.run(pc, lap, &mut run) {
            Ok(out) => {
                if let Some(rec) = out.trap {
                    let text = stop_text(&rec);
                    run.end = Some((stops::classify(&text), text));
                    run.halt = Some(rec.halt);
                }
            }
            Err(e) => run.end = Some((Class::Emulator, format!("solstice: the machine: {e}"))),
        }
        run.drain(&mut m);
    }
    run.drain(&mut m);
    // a printer job still open at the run's end (no session end reached it) is closed now, so it
    // is finished on disk
    for p in &mut run.printers {
        let mut log = PrinterLines(Vec::new());
        if let Err(e) = p.printer.close("the run ended", &mut log) {
            log.0.push(format!("S38 WSC| printer {}: close failed: {e}", p.name));
        }
        for l in log.0 {
            run.chassis.session.say(&l);
        }
    }
    // the magazines stay in the drive for the run's next IPL
    run.chassis.s38_magazine = m.processor().bus().map(|c| c.magazine.diskettes.clone());
    let (class, text) = run.end.clone().unwrap_or((Class::Unclassified, "(no stop)".into()));
    let halt = run.halt.clone();
    run.chassis.session.mark("dump");
    let census = {
        let cpu = m.processor();
        solstice_machine_impi::census(cpu.observer()).report(&cpu.cpu, &solstice_machine_impi::module_at)
    };
    for l in solstice_machine_impi::stop_dump(m.processor_mut(), 12, census) {
        run.chassis.session.say(&l);
    }
    let cpu = m.processor_mut();
    let steps = cpu.cpu.steps;
    let task = cpu.tname();
    let mut lines = vec![
        StopLine { label: "task", text: format!("{task} at {:012X} (cc {}, dispatch {})", cpu.pc(), cpu.cpu.cc, if cpu.cpu.disp_enabled { "on" } else { "OFF" }) },
        StopLine { label: "lights", text: run.chassis.s38.as_ref().map_or_else(|| "(no panel)".to_string(), lights_text) },
    ];
    if let Some(h) = &halt {
        lines.push(StopLine { label: "halt", text: format!("{h}") });
    }
    (StopInfo { stopped_by: Some(text), class, steps: Step(steps), lines }, run.after)
}

/// A stop's one line as the S/38 says it: a Terminate Immediately's names the code the
/// condition indicators show.
fn stop_text(rec: &solstice_machine_impi::ImpiRecord) -> String {
    let text = rec.stop_text();
    match rec.halt {
        solstice_cpu_impi::system::Halt::Terminate { code, .. } => text.replace("the panel keeps its SRC", &format!("the condition indicators show {code:04X}")),
        _ => text,
    }
}

/// The panel's lights for the stop block: the code and the lights lit.
fn lights_text(p: &S38Panel) -> String {
    let l = p.shown();
    let lit = crate::s38_panel::lit_names(&l, true);
    format!("{:04X} [{}]  {}", l.indicator, crate::s38_panel::numbered_text(l.indicator), lit.join(", "))
}

/// The IPL's run as the machine calls it out: its logs, the panel, the operator's signal.
struct Run<'a> {
    chassis: &'a mut Chassis,
    /// The halt the processor stopped at: the check stop the panel shows.
    halt: Option<solstice_cpu_impi::system::Halt>,
    /// What follows the IPL: the operator's Load or power off ends it for another IPL or standby.
    after: After,
    trace: bool,
    end: Option<(Class, String)>,
    /// The console device OU 02 runs against, shown to the console's TN5250 client.
    device: Arc<Mutex<ConsoleDevice>>,
    /// The station's session is bound (the "System not available" prompt retired).
    bound: bool,
    /// The work stations' controllers' side, and each station's link.
    stations: Arc<Mutex<Stations>>,
    work: Vec<WorkLink>,
    /// The printer stations: no client, their SCS to their renderers.
    printers: Vec<PrintLink>,
    /// Every declared station's bind, against what the declaration says it is.
    binds: Vec<BindCheck>,
    /// The snapshot the control port asked for, taken between laps.
    save: Option<crate::snapshot::Request>,
}

/// A work station as the run serves it: its key on the controllers, its link among the chassis'
/// consoles, the picture a client attaching later is sent, and the station's display.
struct WorkLink {
    key: StationKey,
    lu: crate::twinax::Lu,
    name: String,
    /// The display the station is, as CPF has written it: what its system request line opens
    /// over and is restored from (SA21-9247-06 2-127), as the AS/400's twinax stations do
    /// (`solstice_iop::workstation`).  The 5250 data stream still goes to the client as CPF
    /// wrote it.
    display: Box<dyn solstice_devices::display::Display>,
    /// What the system wrote since its last Clear Unit: a late client's repaint.
    image: Vec<u8>,
    bound: bool,
    /// A client was connected at the last look: the station is switched on.
    on: bool,
}

/// A declared station's LU-LU bind, against the declaration.  The bind's device code is the type
/// CPF's device description gives the station (`s38_wsc::DEVICE_CODES`), which a real
/// controller learns from the station itself; here the declaration says what the station is, so a
/// bind that names another type -- a 5252's device description over a station declared a 3179, a
/// 1920-character display's over a 5251-1 -- is the two disagreeing, and the session says so once
/// a bind.  The station takes the bind and CPF's writes as it is: what a real controller answers
/// a bind it cannot honour is not known.
struct BindCheck {
    key: StationKey,
    name: String,
    device: String,
    /// The code the declared type binds as; `None` for a station the table has no row for.
    expect: Option<u8>,
    /// The bind last looked at.
    seen: Option<u8>,
}

impl BindCheck {
    fn of(w: &crate::work_station::WorkStation) -> BindCheck {
        BindCheck { key: w.key(), name: w.name(), device: w.device(), expect: solstice_machine_impi::s38_wsc::device_code(&w.ccin, &w.model), seen: None }
    }

    /// The bind now on the station, `bound_as`: a line for the session when it is new and names
    /// another type than the declaration's.
    fn look(&mut self, bound_as: Option<u8>, steps: u64) -> Option<String> {
        if bound_as == self.seen {
            return None;
        }
        self.seen = bound_as;
        let (code, expect) = (bound_as?, self.expect?);
        (code != expect).then(|| {
            format!(
                "S38 WSC| step {steps} work station {} {}: CPF bound it as {} (device code {code:02X}), the declaration a {} ({expect:02X}) -- its device description and the declaration disagree",
                self.name,
                self.device,
                solstice_machine_impi::s38_wsc::device_code_name(code),
                self.device
            )
        })
    }
}

/// A printer station as the run serves it: its key on the controllers and its job renderer.  It
/// has no client and no display: CPF's SCS writes to it go to the renderer, which writes each
/// job to the station's folder.
struct PrintLink {
    key: StationKey,
    name: String,
    printer: crate::printer::Printer,
    /// CPF holds the device: its LU-LU session is bound (a write, or the BIND, says so).
    bound: bool,
}

/// An operator's record while the station is in the system request state (SA21-9247-06
/// 2-127, as the AS/400's 2746 takes it): Enter sends the line's text -- no cursor address or
/// aid, nulls blank, trailing nulls stripped -- to CPF on the MSCP-LU session; any other key
/// ends the state and sends nothing.  The error line is restored either way.  What happened,
/// for the session log.
fn system_request_input(w: &mut WorkLink, rec: &[u8], stations: &Arc<Mutex<Stations>>) -> String {
    use solstice_devices::display::{aid, field_data_at, system_request_text};
    let line = w.display.error_line();
    w.display.end_system_request();
    if rec[2] != aid::ENTER {
        return format!("AID {:02X} in the system request state: the state is ended and nothing is sent", rec[2]);
    }
    let text = system_request_text(&field_data_at(&rec[3..], line, 2).unwrap_or_default());
    let shown = solstice_formats::ebcdic::cp037_decode(&text);
    let n = text.len();
    if lock(stations).system_request(w.key, text) {
        format!("system request message {shown:?} ({n} byte(s)) to CPF (MSCP-LU)")
    } else {
        "system request message not sent: the LU is no longer active".to_string()
    }
}

/// The stations, locked (a poisoned lock is still the stations).
fn lock(s: &Arc<Mutex<Stations>>) -> std::sync::MutexGuard<'_, Stations> {
    s.lock().unwrap_or_else(|e| e.into_inner())
}

/// A printer's log, gathered while it renders and said to the session afterwards (the printer
/// borrows the work link; the session is free once it is done).
struct PrinterLines(Vec<String>);

impl crate::printer::PrinterLog for PrinterLines {
    fn event(&mut self, kind: &str, text: &str) {
        self.0.push(format!("{kind}| {text}"));
    }
    fn say(&mut self, line: &str) {
        self.0.push(line.to_string());
    }
}

/// One controller write to a printer as the renderer takes it: a PIU with an empty TH, RH X'00'
/// (middle of chain), then the SCS.  The IOM hands the controller a printer's RUs one per write,
/// with no SNA chains: the printer's session is the job, so its writes are one open chain to the
/// renderer, which the session's end closes.
fn printer_frame(scs: &[u8]) -> Vec<u8> {
    let mut frame = vec![0x00, 0x00, 0x00, 0x00, 0x00];
    frame.extend_from_slice(scs);
    frame
}

/// The reason a display's "System not available" names once CPF has released it (an UNBIND or
/// a DACTLU): not one of the link's session ends, which clear the screen and lock it with no
/// prompt, so a client attaching later sees why it has no screen.
const UNBOUND: &str = "not held by a subsystem";

/// The longest repaint kept for a work station; past it, the last write alone.
const IMAGE_MAX: usize = 32 * 1024;
/// The 5250 data stream's Clear Unit command, ESC X'40'.
const CLEAR_UNIT: [u8; 2] = [0x04, 0x40];

fn run_links(chassis: &Chassis) -> Vec<WorkLink> {
    chassis
        .config
        .work_stations
        .iter()
        .enumerate()
        .filter(|(_, w)| !w.printer())
        .map(|(n, w)| {
            let model = w.presented().expect("the declaration's rules took only a display the stations table knows, or a 960-character one");
            let display: Box<dyn solstice_devices::display::Display> = Box::new(solstice_devices::display5250::Display5250::new(model));
            WorkLink { key: w.key(), lu: work_station_lu(n), name: w.name(), display, image: Vec::new(), bound: false, on: false }
        })
        .collect()
}

/// The printer stations, each with its renderer writing into its output folder (relative to the
/// chassis file).
fn print_links(chassis: &Chassis) -> Vec<PrintLink> {
    let base = chassis.config.base(&chassis.session.machine);
    chassis
        .config
        .work_stations
        .iter()
        .filter_map(|w| {
            let output = w.output.as_ref()?;
            Some(PrintLink { key: w.key(), name: w.name(), printer: crate::printer::Printer::new(&w.name(), &w.device(), &crate::config::resolve(output, &base)), bound: false })
        })
        .collect()
}

impl Run<'_> {
    /// What the processor, its OU tasks and the SCA said since the last look, into the logs.
    fn drain(&mut self, m: &mut S38Machine) {
        let cpu = m.processor_mut();
        let lines = if self.trace { cpu.take_trace_lines() } else { Vec::new() };
        let steps = cpu.cpu.steps;
        self.lights(cpu, steps);
        for note in cpu.take_operator_notes() {
            self.chassis.session.event(Step(steps), "IMPI", &note, None, "machine");
        }
        for note in solstice_cpu_impi::system::observe::Observer::notes(cpu.observer_mut()) {
            self.chassis.session.say(&note);
        }
        for l in lines {
            self.chassis.session.say(&format!("IMPI| {l}"));
        }
        self.console(m, steps);
        self.work_stations(m, steps);
        // the operator's keystroke is let go once every console's records are taken, as the
        // CISC and RISC runs do: kept, the idle service skips every nap for good
        if self.chassis.consoles.values().all(crate::console::Console::idle) && self.chassis.shared.keystroke() {
            self.chassis.shared.set_keystroke(false);
        }
        if m.processor_mut().bus_mut().is_some_and(|b| b.take_power_off()) && self.end.is_none() {
            // the system's own power off (PWRDWNSYS): the IPL ends, and the run stands by when
            // it was plugged in (`plugin`), else ends
            self.chassis.session.say(&format!("-- POWER OFF: the SCA's power-controller overlay powered the system off at step {steps}"));
            self.chassis.session.event(Step(steps), "RUN", "The system asked the SCA for its power off.", None, "machine");
            self.end = Some((Class::Guest, "GUEST POWERED OFF THE MACHINE (the SCA's power-controller overlay, command 34 cmd/resp 08 00 23) -- power removed".to_string()));
            self.after = After::PowerOff;
            // a power down by PWRDWNSYS RESTART(*NO) (this machine has no auxiliary power, so no
            // other) disables the Auto-IMPL
            if let Some(p) = self.chassis.s38.as_mut() {
                p.auto_impl_enabled = false;
            }
            m.request_stop();
        }
    }

    /// The work stations: each client's records to its station on the controllers, what CPF
    /// wrote to each station onto its client, and the processor told when a station has input
    /// for a pending read.
    fn work_stations(&mut self, m: &mut S38Machine, steps: u64) {
        if self.work.is_empty() && self.printers.is_empty() {
            return;
        }
        // printer-station log lines, gathered here and said at the end (the printers borrow the
        // work links while they render, the session is free after)
        let mut printer_log: Vec<String> = Vec::new();
        // a printer whose LU-LU session has ended since the last look (CPF released the device)
        // closes its job: the file is finished on disk
        for p in &mut self.printers {
            let session_bound = lock(&self.stations).by_key.get(&p.key).is_some_and(|s| s.bound);
            if p.bound && !session_bound {
                let mut log = PrinterLines(Vec::new());
                if let Err(e) = p.printer.close("the printer's session ended", &mut log) {
                    printer_log.push(format!("S38 WSC| step {steps} printer {}: close failed: {e}", p.name));
                }
                printer_log.extend(log.0);
                p.bound = false;
            }
        }
        // a client connecting is the station switched on, its last client leaving the station
        // switched off: the controller reports either to CPF
        for w in &mut self.work {
            let on = self.chassis.consoles.get(&w.lu).and_then(|c| c.link.as_ref()).is_some_and(|l| l.clients() > 0);
            if on != w.on {
                w.on = on;
                let reported = lock(&self.stations).power(w.key, on);
                self.chassis.session.say(&format!(
                    "S38 WSC| step {steps} work station {} switched {}: {}",
                    w.name,
                    if on { "on" } else { "off" },
                    if reported { "reported to CPF (Logical Unit Status on the MSCP-LU session)" } else { "not reported (its LU-LU session is not bound)" }
                ));
            }
        }
        // a display whose LU-LU session has ended since the last look (an UNBIND, the LU
        // deactivated): CPF holds it no more, so its clients are shown "System not available"
        // with the keyboard locked, and a client attaching later is too, until CPF binds it again
        for w in &mut self.work {
            let session_bound = lock(&self.stations).by_key.get(&w.key).is_some_and(|s| s.bound);
            if w.bound && !session_bound {
                w.bound = false;
                w.image.clear();
                if let Some(link) = self.chassis.consoles.get(&w.lu).and_then(|c| c.link.as_ref()) {
                    link.station_unbound(Some(UNBOUND));
                }
                self.chassis.session.say(&format!("S38 WSC| step {steps} work station {}: its LU-LU session ended (CPF released the device): System not available shown", w.name));
            }
        }
        for w in &mut self.work {
            let Some(con) = self.chassis.consoles.get(&w.lu) else { continue };
            let said: Vec<String> = con.take_deferred().into_iter().filter_map(|d| if let crate::console::Deferred::Say(l) = d { Some(l) } else { None }).collect();
            let records = con.take();
            for l in said {
                self.chassis.session.say(&l);
            }
            for r in records {
                match r.kind {
                    crate::console::Kind::Aid if r.rec.len() >= 3 && w.display.in_system_request() => {
                        let line = system_request_input(w, &r.rec, &self.stations);
                        self.chassis.session.say(&format!("S38 WSC| step {steps} work station {} {line}", w.name));
                        if let Some(link) = con.link.as_ref() {
                            link.send_panel(&w.display.screen_datastream(), None);
                        }
                    }
                    crate::console::Kind::Aid if r.rec.len() >= 3 => {
                        let (aid, row, col, n) = (r.rec[2], r.rec[0], r.rec[1], r.rec.len());
                        let taken = lock(&self.stations).key(w.key, r.rec);
                        self.chassis.session.say(&format!(
                            "S38 WSC| step {steps} work station {} AID {aid:02X}, cursor row {row} col {col}, {n} bytes{}",
                            w.name,
                            if taken { "" } else { ": not taken (its LU-LU session is not bound)" }
                        ));
                    }
                    crate::console::Kind::Attn => {
                        let queued = lock(&self.stations).attention(w.key);
                        self.chassis.session.say(&format!(
                            "S38 WSC| step {steps} work station {} Attn: {}",
                            w.name,
                            if queued { "SIGNAL to CPF" } else { "not taken (its LU-LU session is not bound)" }
                        ));
                    }
                    crate::console::Kind::SysReq => {
                        // SA21-9247-06 2-127: the station's system request line opens on its
                        // error line, for the operator's message
                        let why = if !lock(&self.stations).active(w.key) {
                            Some("not taken (the LU is not active: there is no MSCP-LU session to send a system request on)")
                        } else if !w.display.begin_system_request() {
                            Some("not taken (the station is already in the system request state)")
                        } else {
                            None
                        };
                        let line = w.display.error_line();
                        self.chassis.session.say(&format!(
                            "S38 WSC| step {steps} work station {} Sys Req: {}",
                            w.name,
                            why.map_or_else(|| format!("the system request line (row {line}) is open for a message; Enter sends it to CPF (MSCP-LU), any other key cancels"), str::to_string)
                        ));
                        if why.is_none() {
                            if let Some(link) = con.link.as_ref() {
                                link.send_panel(&w.display.screen_datastream(), None);
                            }
                        }
                    }
                    kind => self.chassis.session.say(&format!("S38 WSC| step {steps} work station {}: operator {} not taken", w.name, kind.name())),
                }
            }
        }
        let lines: Vec<String> = {
            let stations = lock(&self.stations);
            self.binds.iter_mut().filter_map(|b| b.look(stations.by_key.get(&b.key).and_then(|s| s.bound_as), steps)).collect()
        };
        for l in lines {
            self.chassis.session.say(&l);
        }
        let written = lock(&self.stations).take_output();
        for (key, ds) in written {
            if let Some(p) = self.printers.iter_mut().find(|p| p.key == key) {
                // the renderer gathers the pages and writes the job to its folder
                p.bound = true;
                let mut log = PrinterLines(Vec::new());
                if let Err(e) = p.printer.write(&printer_frame(&ds), &mut log) {
                    printer_log.push(format!("S38 WSC| step {steps} printer {}: write failed: {e}", p.name));
                }
                if self.trace {
                    printer_log.push(format!("S38 WSC| step {steps} printer {}: {} bytes of SCS taken", p.name, ds.len()));
                }
                printer_log.extend(log.0);
                continue;
            }
            let Some(w) = self.work.iter_mut().find(|w| w.key == key) else { continue };
            if ds.starts_with(&CLEAR_UNIT) || w.image.len() + ds.len() > IMAGE_MAX {
                w.image.clear();
            }
            w.image.extend_from_slice(&ds);
            // the station takes CPF's write: a system request line still open is gone (the
            // AS/400's 2746 ends the state the same way)
            if w.display.in_system_request() {
                w.display.end_system_request();
                self.chassis.session.say(&format!("S38 WSC| step {steps} work station {}: CPF wrote in the system request state -- the state is ended, the operator's line gone", w.name));
            }
            let StationWrite { took, saved, sent, note } = station_write(w.display.as_mut(), &ds);
            if let Err(why) = &took {
                if self.trace {
                    self.chassis.session.say(&format!("S38 WSC| step {steps} work station {}: the station's display did not take the write ({why:?}); the client is sent it as it is", w.name));
                }
            }
            if let Some(image) = saved {
                if self.trace {
                    self.chassis.session.say(&format!("S38 WSC| step {steps} work station {}: Save Screen answered by the station, {} bytes", w.name, image.len()));
                }
                lock(&self.stations).key(w.key, image);
            }
            let Some(link) = self.chassis.consoles.get(&w.lu).and_then(|c| c.link.as_ref()) else { continue };
            link.set_screen_image(&w.image);
            if !w.bound {
                link.station_bound();
                w.bound = true;
            }
            let how = match sent {
                Some(s) => link.send_panel(&s, None),
                None => "nothing".to_string(),
            };
            if self.trace {
                let note = note.map_or(String::new(), |n| format!(" ({n})"));
                self.chassis.session.say(&format!("S38 WSC| step {steps} work station {}: {} bytes written, to the client: {how}{note}", w.name, ds.len()));
            }
        }
        for l in printer_log {
            self.chassis.session.say(&l);
        }
        if lock(&self.stations).take_event() {
            if let Err(h) = m.processor_mut().channel_event() {
                self.end = Some((Class::Emulator, format!("NOT MODELLED: the channel's I/O event: {h}")));
                m.request_stop();
            }
        }
    }

    /// The panel's lights as the processor stands at `steps`: a change into the trace, a new
    /// indicator code an event, the panel's fact onto the front panel's wire.
    fn lights(&mut self, cpu: &mut S38Processor, steps: u64) {
        let Some(panel) = self.chassis.s38.as_mut() else { return };
        let lights = Lights::of(cpu, self.halt.as_ref(), panel.held());
        let looked = panel.look(steps, lights);
        let fact = panel.fact();
        if let Some(line) = looked.line {
            self.chassis.session.say(&line);
        }
        if let Some(code) = looked.indicator {
            self.chassis.session.event(Step(steps), "INDICATOR", &format!("{code:04X}  [operator/service panel]"), None, "machine");
        }
        self.chassis.feed.publish(&fact, false);
    }

    /// The system console: the operator's keys into the device (and a pending read told to
    /// the processor), the device's buffer onto the station when it changed.
    fn console(&mut self, m: &mut S38Machine, steps: u64) {
        let Some(con) = self.chassis.consoles.values().find(|c| c.primary) else { return };
        for d in con.take_deferred() {
            if let crate::console::Deferred::Say(l) = d {
                self.chassis.session.say(&l);
            }
        }
        let Some(con) = self.chassis.consoles.values().find(|c| c.primary) else { return };
        let records = con.take();
        let now = m.processor().cpu.clock.time;
        let mut dev = self.device.lock().unwrap_or_else(|e| e.into_inner());
        // an operator's key changed the buffer (its fields, the keyboard) other than by a write:
        // native clients are sent the whole screen after the records
        let mut resync = false;
        for r in records {
            match (r.kind, key_of(&r.rec)) {
                (crate::console::Kind::Aid, Some((key, fields))) => {
                    resync = true;
                    let refused = console_key(&mut dev, key, &fields).err();
                    self.chassis.session.say(&format!("S38 CONSOLE| step {steps} the operator's AID {:02X}, cursor row {} col {} (the buffer's), {} field(s){}", key.aid, key.row, key.col, fields.len(), not_taken(refused)));
                    if let Some(why) = refused {
                        // before the client is shown the buffer again: the QA runner types the
                        // key again when its screen is back
                        self.chassis.session.event(Step(steps), "CONSOLE", &key_not_taken(key, fields.len(), why), None, "machine");
                    }
                }
                (crate::console::Kind::SysReq, _) => {
                    resync = true;
                    self.chassis.session.say(&format!("S38 CONSOLE| step {steps} the operator's System Request: an attention of OU 02 for the channel"));
                    dev.sys_req();
                }
                (crate::console::Kind::Native, _) => {
                    // a record taken changes the buffer, and the clients are sent it again; one not
                    // taken changes nothing
                    match native::parse(&r.rec) {
                        Ok(native::Input::Key(key, fields)) => {
                            resync = true;
                            let taken = dev.key(key, &fields);
                            self.chassis.session.say(&format!("S38 CONSOLE| step {steps} the native client's AID {:02X}, cursor row {} col {}, {} field(s){}", key.aid, key.row, key.col, fields.len(), not_taken((!taken).then_some(LOCKED))));
                        }
                        Ok(native::Input::SysReq) => {
                            resync = true;
                            self.chassis.session.say(&format!("S38 CONSOLE| step {steps} the native client's System Request: an attention of OU 02 for the channel"));
                            dev.sys_req();
                        }
                        Err(why) => self.chassis.session.say(&format!("S38 CONSOLE| step {steps} a native client's record not taken: {why}")),
                    }
                }
                (kind, _) => self.chassis.session.say(&format!("S38 CONSOLE| step {steps} operator {} not taken (the S/38 console takes AID keys and System Request)", kind.name())),
            }
        }
        if dev.read_pending && !dev.keyboard_locked && m.processor().ou_work_behind(solstice_machine_impi::s38::CONSOLE_OU) && dev.give_way() && self.trace {
            self.chassis.session.say(&format!("S38 CONSOLE| step {steps} the operator's read gives way: work waits behind it on the console's queues (its device end)"));
        }
        if let Some(out) = dev.due(now) {
            if self.trace {
                self.chassis.session.say(&format!("S38 CONSOLE| step {steps} the System Request read's device end, out {:.3} guest s", out as f64 / TOD_PER_SECOND as f64));
            }
        }
        let mut sent = dev.take_native();
        if resync {
            sent.push(dev.native_screen());
        }
        let native_image = (!sent.is_empty()).then(|| dev.native_screen());
        let event = dev.take_event();
        let shown = dev.changed.then(|| {
            dev.changed = false;
            (dev.to_5250(TOP, LEFT), dev.text(), dev.read_pending && !dev.keyboard_locked)
        });
        drop(dev);
        if let (Some(image), Some(link)) = (native_image, self.chassis.consoles.values().find(|c| c.primary).and_then(|c| c.link.as_ref())) {
            let n = link.send_native(&sent, image);
            if self.trace && n > 0 {
                self.chassis.session.say(&format!("S38 CONSOLE| step {steps} {} native record(s) to {n} native client(s)", sent.len()));
            }
        }
        // a communications line's read to be looked at again: its line reset, or its poll's idle time out
        let comm = m.processor_mut().bus_mut().is_some_and(|b| b.comm.due(now));
        let notes = m.processor_mut().bus_mut().map(|b| b.comm.take_notes()).unwrap_or_default();
        for n in notes.into_iter().filter(|n| self.trace || n.contains("far end")) {
            self.chassis.session.say(&format!("S38 COMM| step {steps} {n}"));
        }
        let event = event || comm || m.processor_mut().bus_mut().is_some_and(|b| b.take_wake());
        if event {
            if let Err(h) = m.processor_mut().channel_event() {
                self.end = Some((Class::Emulator, format!("NOT MODELLED: the channel's I/O event: {h}")));
                m.request_stop();
            }
        }
        if let Some((ds, text, open)) = shown {
            self.chassis.session.say(&format!("S38 CONSOLE| step {steps} the console's buffer{}:", if open { " (a read outstanding, the keyboard open)" } else { "" }));
            for (r, l) in text.iter().enumerate() {
                self.chassis.session.say(&format!("S38 CONSOLE| {r:2} |{l}|"));
            }
            // the picture as an event with its instruction count, as the AS/400's panels are
            // recorded: what a reader of the events (the QA runner) dates a screen by
            let title = text.iter().map(|l| l.trim()).find(|l| !l.is_empty()).unwrap_or("(blank)");
            self.chassis.session.event(Step(steps), "CONSOLE", &format!("Panel: {title}{}", if open { "" } else { " (no read outstanding)" }), None, "machine");
            let Some(con) = self.chassis.consoles.values().find(|c| c.primary) else { return };
            if let Some(link) = &con.link {
                let how = show(link, &ds, &mut self.bound, steps);
                self.chassis.session.say(&format!("S38 CONSOLE| step {steps} the picture to the console's client: {how}"));
            }
        }
    }
}

/// Why the console takes no key: the keyboard is locked.
const LOCKED: &str = "the console's keyboard is locked";

/// The console's TN5250 client sent `key` with `fields`: into the device, or why not.  The
/// client may have typed them before it was shown what the system did meanwhile: a read
/// cancelled ([`ConsoleDevice::key`]), or another display and its read, which the record's
/// fields then do not fit.
fn console_key(dev: &mut ConsoleDevice, key: Key, fields: &[Typed]) -> Result<(), &'static str> {
    if !dev.keyboard_locked && !dev.typed_here(fields) {
        dev.changed = true;
        return Err("its fields are not this display's input fields");
    }
    if dev.key(key, fields) {
        Ok(())
    } else {
        Err(LOCKED)
    }
}

/// The event of a key the console did not take.  The QA runner reads it
/// (`solstice_qa::machine::Event::key_not_taken`).
fn key_not_taken(key: Key, fields: usize, why: &str) -> String {
    format!("Key not taken: AID {:02X}, {fields} field(s): {why}", key.aid)
}

/// What the console's notes add to a key the console did not take.
fn not_taken(why: Option<&str>) -> String {
    why.map_or_else(String::new, |why| format!(": NOT TAKEN, {why} (the client is shown the buffer again)"))
}

/// What a work station's display made of CPF's write: [`station_write`].
struct StationWrite {
    /// What the display said.
    took: Result<(), solstice_devices::display::Rejection>,
    /// The Save Screen image the station answers CPF with.
    saved: Option<Vec<u8>>,
    /// What the station's TN5250 client is sent, `None` for nothing.
    sent: Option<Vec<u8>>,
    /// Why that is not CPF's write.
    note: Option<&'static str>,
}

/// A work station's display takes CPF's write `ds`.
///
/// A Save Screen is the station's to answer, not the client's: a TN5250 client takes `04 02`
/// inside a Put/Get as nothing and sends nothing back, so CPF would wait on the display for
/// ever, the old screen up and the keyboard locked.  The image is the display's own Restore
/// datastream, which CPF writes back verbatim to restore; the client is then sent the
/// display's screen, not the `04 12` order.
fn station_write(
    display: &mut dyn solstice_devices::display::Display,
    ds: &[u8],
) -> StationWrite {
    let took = display.write(ds);
    let saved = (took.is_ok() && display.pending_read() == Some(solstice_devices::display::ReadKind::SaveScreen)).then(|| display.save_image());
    let screen = display.screen_datastream();
    let (sent, _, note) = crate::link::client_form(ds, Some(&screen));
    StationWrite { took, saved, sent, note }
}

/// The console's picture `ds` on the station's link: kept as the station's screen image (what
/// a client that attaches or reconnects later is sent), the session bound at the first picture
/// (the "System not available" prompt retired), and sent to the clients attached now (`step`:
/// the write it shows).  What `send_panel` says.
fn show(link: &crate::link::ConsoleLink, ds: &[u8], bound: &mut bool, step: u64) -> String {
    link.set_screen_image(ds);
    if !*bound {
        link.station_bound();
        *bound = true;
    }
    link.send_panel(ds, Some(step))
}

/// A 5250 inbound record (cursor row and column, one-based, then the AID, then `11 rr cc` and
/// data per modified field) as the console's key: positions taken back into the 16 x 64
/// buffer (a cursor outside it as the buffer's nearest edge; a field outside it dropped).
fn key_of(rec: &[u8]) -> Option<(Key, Vec<Typed>)> {
    let [row, col, aid, rest @ ..] = rec else { return None };
    let inside = |r: u8, c: u8| -> Option<(u8, u8)> {
        let (r, c) = ((r as i32) - TOP as i32, (c as i32) - LEFT as i32);
        ((0..ROWS as i32).contains(&r) && (0..COLS as i32).contains(&c)).then_some((r as u8, c as u8))
    };
    let clamp = |v: u8, from: u8, n: usize| ((v as i32 - from as i32).clamp(0, n as i32 - 1)) as u8;
    let key = Key { aid: *aid, row: clamp(*row, TOP, ROWS), col: clamp(*col, LEFT, COLS) };
    let mut fields = Vec::new();
    let mut i = 0;
    while i + 2 < rest.len() && rest[i] == 0x11 {
        let (r, c) = (rest[i + 1], rest[i + 2]);
        let end = rest[i + 3..].iter().position(|&b| b == 0x11).map_or(rest.len(), |p| i + 3 + p);
        if let Some((r, c)) = inside(r, c) {
            fields.push((r as usize * COLS + c as usize, rest[i + 3..end].to_vec()));
        }
        i = end;
    }
    Some((key, fields))
}


/// The control port's commands for the running S/38: the operator presses Load (CPU Stop, CPU
/// Start, an IMPL of the switches' kind, Force Pwr Off) or removes the power, changes the tape unit's reel
/// (`solstice media DIR --tape load|eject`) or the diskette magazine drive's magazines and
/// I/O-slot diskettes (`--diskette load|eject`), or ends the run.  Setting the switches and
/// Power On are the panel's own (`vm::operator`).
struct S38Operator<'a, 'b> {
    run: &'a mut Run<'b>,
    m: &'a mut S38Machine,
}

impl S38Operator<'_, '_> {
    /// The operator changes a place's diskettes in the 72MD
    /// (`solstice_machine_impi::s38::Magazine::load`): every file opened first, so a change that
    /// cannot be made changes nothing.
    fn diskettes(&mut self, location: solstice_machine_impi::s38::Location, files: &[(u8, std::path::PathBuf)]) -> Result<String, crate::vm::PanelRefusal> {
        let refused = |why: String| crate::vm::PanelRefusal::Machine(format!("diskette {location}: {why}"));
        let channel = self.m.processor_mut().bus_mut().ok_or(crate::vm::PanelRefusal::NoBus)?;
        let at_window = channel.magazine.at_window().filter(|p| location.holds(*p));
        let out = channel.magazine.load(location, files).map_err(refused)?;
        let kept: Vec<&str> = if channel.magazine.diskettes.iter().any(|d| location.holds(d.position) && d.read_only()) { vec![READ_ONLY_NOTE] } else { Vec::new() };
        let now = held(&channel.magazine.diskettes);
        let mut line = if location.magazine() { format!("diskette: magazine {location}") } else { format!("diskette: {location}") };
        let new: Vec<_> = channel.magazine.diskettes.iter().filter(|d| location.holds(d.position)).cloned().collect();
        if new.is_empty() {
            line.push_str(" unloaded from the 72MD (OU 12)");
        } else {
            let from = match files {
                [(_, one)] if !location.magazine() => one.display().to_string(),
                _ => files.first().and_then(|(_, p)| p.parent()).map_or_else(String::new, |d| d.display().to_string()),
            };
            line.push_str(&format!(" loaded in the 72MD (OU 12): {} from {from}", held_text(&new)));
            for how in kept {
                line.push_str(how);
            }
        }
        line.push_str(&format!("; out: {}", if out.is_empty() { "nothing".to_string() } else { held_text(&out) }));
        if let Some(p) = at_window {
            line.push_str(&format!("; released from the interlock, the carriage left at position {p}"));
        }
        line.push_str("; the drive is ready");
        // the drive keeps what the operator put in it: the next boot finds it so
        let storage = crate::assets::storage(std::path::Path::new(&self.run.chassis.session.machine));
        if let Err(e) = solstice_media::s38_diskette::change(&storage, location.positions(), files) {
            line.push_str(&format!("; NOT kept for the next boot: {e}"));
        }
        let steps = self.m.processor().cpu.steps;
        let chassis = &mut *self.run.chassis;
        chassis.drive.diskettes = Some(now);
        let tape = chassis.config.tape.is_some();
        chassis.show_drives(0, Step(steps), tape);
        Ok(line)
    }
}

impl crate::vm::PanelMachine for S38Operator<'_, '_> {
    fn chassis(&mut self) -> &mut Chassis {
        self.run.chassis
    }

    fn step(&self) -> Option<Step> {
        Some(Step(self.m.processor().cpu.steps))
    }

    fn event(&mut self, kind: &str, text: &str) {
        let steps = self.m.processor().cpu.steps;
        self.run.chassis.session.event(Step(steps), kind, text, None, "machine");
    }

    fn function(&mut self, f: crate::media::PanelFunction) -> Result<String, crate::vm::PanelRefusal> {
        Err(crate::vm::PanelRefusal::Machine(format!("control panel function {f}: the System/38's panel functions are not modelled")))
    }

    fn start_ipl(&mut self) -> Result<String, crate::vm::PanelRefusal> {
        Err(crate::vm::PanelRefusal::Machine("start IPL from the control port: not modelled on the System/38 (end the run and boot again)".to_string()))
    }

    /// The system's power removed where it stands (no shutdown): the IPL ends, and the run
    /// stands by when it was plugged in (`plugin`), else ends.
    /// The Auto-IMPL function is disabled with it: the operator powered the system off.
    fn power_off(&mut self) -> Result<String, crate::vm::PanelRefusal> {
        if let Some(p) = self.run.chassis.s38.as_mut() {
            p.auto_impl_enabled = false;
        }
        self.run.end = Some((Class::Operator, "OPERATOR: power off on the control port: the system's power removed where it stands".to_string()));
        self.run.after = After::PowerOff;
        self.m.request_stop();
        Ok("power off: the system's power is removed where it stands (no shutdown)".to_string())
    }

    /// The utility power interrupted and back: the system's power goes where it stands (no
    /// shutdown; this machine has no UPS or power warning feature).  With the Auto-IMPL switch
    /// on and the function enabled, the system IMPLs by itself, the IMPL Power On would start,
    /// marked as the Auto-IMPL (SC21-7735-03 p.1-6, p.8-16); otherwise it is as a power off.
    fn power_fail(&mut self) -> Result<String, crate::vm::PanelRefusal> {
        let auto = self.run.chassis.s38.as_mut().is_some_and(S38Panel::interrupted);
        self.m.request_stop();
        if auto {
            self.run.end = Some((Class::Operator, "OPERATOR: power fail on the control port: the utility power interrupted, the Auto-IMPL follows".to_string()));
            self.run.after = After::AutoImpl;
            return Ok("power fail: the system's power goes where it stands (no shutdown); it returns and the system IMPLs by itself (the Auto-IMPL)".to_string());
        }
        let why = match self.run.chassis.s38.as_ref() {
            Some(p) if p.auto_impl => "the machine has disabled the Auto-IMPL since its last IMPL",
            _ => "the Auto-IMPL switch is off",
        };
        self.run.end = Some((Class::Operator, "OPERATOR: power fail on the control port: the utility power interrupted, no Auto-IMPL".to_string()));
        self.run.after = After::PowerOff;
        Ok(format!("power fail: the system's power goes where it stands (no shutdown); it returns, and {why}: Power On starts the system"))
    }

    /// Load: the left rotary switch's function.  CPU Stop: processing stops at an interruptible
    /// point (here, the machine's next look), Manual on; CPU Start: it resumes (SC21-7735-03
    /// p.1-17).  An IMPL position (1 Alt IMPL Abbr, 2 Alt IMPL, 4 IMPL Abbr, 5 IMPL): the
    /// processor stops where it stands (no shutdown) and that IMPL starts.  8 Save/Restore with
    /// the right switch at 0 Normal is Eject Diskette (p.1-18, p.3-17): "the system is reset
    /// and a command is sent to the diskette magazine drive that returns the diskette being
    /// used to its normal position in a slot or magazine where you can remove it"; "main
    /// storage is cleared and you must do an IMPL to resume system operations".  Here the
    /// processor stops where it stands (no shutdown) and runs no further in this IPL, main
    /// storage is zeroed, and the drive's station is left empty; the power stays on, and Load
    /// at an IMPL position is the IMPL.  Chosen, the guide not saying: Manual lights and Run
    /// goes out, as at CPU Stop; the console keeps its last screen; a right switch off 0
    /// Normal is not this setting.  3 Enable with the right switch at 4 Force Pwr Off: the
    /// system's power is removed where it stands, as the power switch's off does (p.1-18).
    /// An IMPL position with the right switch at C: the IMPL, asking the machine for the
    /// address regeneration (PDG SC21-7876 p.1-67).  Any other is not modelled.
    fn load(&mut self) -> Result<String, crate::vm::PanelRefusal> {
        use crate::s38_panel::Load;
        let refused = |why: String| Err(crate::vm::PanelRefusal::Machine(why));
        let Some(panel) = self.run.chassis.s38.as_mut() else { return refused("Load: no operator/service panel".to_string()) };
        let named = panel.left_text();
        let digits = panel.switches.digits();
        match panel.load() {
            Err(why) => refused(why),
            Ok(Load::Said(said)) => Ok(said),
            Ok(Load::PowerOff) => {
                // a power down by the rotary switches disables the Auto-IMPL
                panel.auto_impl_enabled = false;
                let right = format!("right {:X} ({})", panel.switches.right, crate::s38_panel::position_name(&crate::s38_panel::RIGHT, panel.switches.right));
                self.run.end = Some((Class::Operator, format!("OPERATOR: Load with the rotary switches {digits}, Force Pwr Off: the system's power removed where it stands")));
                self.run.after = After::PowerOff;
                self.m.request_stop();
                Ok(format!("Load, {named}, {right}: the system's power is removed where it stands (no shutdown)"))
            }
            Ok(Load::Impl) => {
                let s = panel.switches;
                let regeneration = crate::s38_panel::asks_address_regeneration(&s);
                let asked = if regeneration { ", the address regeneration asked for" } else { "" };
                self.run.end = Some((Class::Operator, format!("OPERATOR: Load with the rotary switches {digits}: the processor stopped where it stands for the IMPL{asked}")));
                self.run.after = After::Load;
                self.m.request_stop();
                if regeneration {
                    return Ok(format!(
                        "Load, {named}, right {:X} (address regeneration): the processor stops where it stands (no shutdown) and the IMPL starts, asking the machine for the address regeneration",
                        s.right
                    ));
                }
                Ok(format!("Load, {named}: the processor stops where it stands (no shutdown) and the IMPL starts"))
            }
            Ok(Load::EjectDiskette) => {
                let processor = self.m.processor_mut();
                processor.clear_main_storage();
                let returned = processor.bus_mut().and_then(|channel| channel.magazine.return_diskette());
                let drive = match returned.and_then(solstice_machine_impi::s38::Location::at) {
                    Some(place) => format!("the diskette in the drive station is returned to {place}"),
                    None => "no diskette was in the drive station".to_string(),
                };
                Ok(format!("Load, {named}: Eject Diskette: the system is reset where it stands (no shutdown), main storage cleared; {drive}; Load at an IMPL position starts the system again"))
            }
        }
    }

    /// The operator mounts a reel on the declared tape unit (the 3430 or the 3410) and readies
    /// it, or unloads it: the IOM finds the drive ready or not at its next command (no attention
    /// is raised for the change, a choice: neither unit's not-ready-to-ready status is decoded
    /// yet).
    fn media(&mut self, req: &crate::media::MediaRequest) -> Result<String, crate::vm::PanelRefusal> {
        use crate::media::{MediaRequest, Unit};
        if let MediaRequest::Diskettes { location, files } = req {
            return self.diskettes(*location, files);
        }
        let path = match req {
            MediaRequest::LoadCartridge(c) => Some(c.file.clone()),
            MediaRequest::Eject(Unit::Tape) => None,
            _ => return Err(crate::vm::PanelRefusal::Machine("the System/38 has no optical drive".to_string())),
        };
        let channel = self.m.processor_mut().bus_mut().ok_or(crate::vm::PanelRefusal::NoBus)?;
        let (tape, unit) = declared_tape(channel, &self.run.chassis.config);
        solstice_devices::traits::TapeUnit::mount(tape, path.as_deref()).map_err(|e| crate::vm::PanelRefusal::Machine(format!("the {unit}: {e}")))?;
        let line = match &path {
            Some(p) => format!(
                "tape: {} mounted on the {unit} and readied ({} records, volume {})",
                p.display(),
                solstice_devices::traits::TapeUnit::records(tape),
                solstice_devices::traits::TapeUnit::volume(tape).unwrap_or("unlabeled")
            ),
            None => format!("tape: the reel is unloaded from the {unit}"),
        };
        let steps = self.m.processor().cpu.steps;
        let chassis = &mut *self.run.chassis;
        chassis.drive.media.cartridge = match req {
            MediaRequest::LoadCartridge(c) => Some(c.clone()),
            _ => None,
        };
        chassis.show_drives(0, Step(steps), true);
        Ok(line)
    }

    fn save(&mut self, req: crate::snapshot::Request, answer: crate::control::Answer) {
        if self.run.save.is_some() {
            answer.refused("a snapshot is being taken; one at a time");
        } else if req.kind != crate::snapshot::Kind::Snapshot {
            answer.refused("the System/38 machine writes snapshots; a problem package is not modelled on it yet");
        } else {
            // taken between laps: the lap ends at the next instruction
            self.run.save = Some(crate::snapshot::Request { answer: Some(answer), ..req });
            self.m.request_stop();
        }
    }

    /// The wait census (the stop dump's), from the running machine: into the trace and the
    /// answer; the run goes on.
    fn report(&mut self, what: crate::control::Report, answer: crate::control::Answer) {
        let crate::control::Report::Tasks = what;
        let cpu = self.m.processor();
        let mut lines = vec![format!("-- WAIT CENSUS at step {} (asked on the control port; the run goes on)", cpu.cpu.steps)];
        lines.extend(solstice_machine_impi::census(cpu.observer()).report(&cpu.cpu, &solstice_machine_impi::module_at));
        for l in &lines {
            self.run.chassis.session.say(l);
        }
        answer.done(&lines, solstice_formats::json::Object::new());
    }

    fn stop(&mut self) -> String {
        self.run.end = Some((Class::Operator, crate::control::STOPPED.to_string()));
        self.m.request_stop();
        "the machine stops cleanly and writes its STOP block".to_string()
    }
}

impl Run<'_> {
    /// The panel holds the processor: a moment of the hold, the console and the panel served.
    /// CPU Stop holds it until CPU Start or the run's end; the reset Eject Diskette leaves holds
    /// it until the IMPL that ends this IPL or the power's removal.  The run calls it between
    /// two laps, so a snapshot asked for during the hold is taken (#439).
    fn held(&mut self, m: &mut S38Machine) {
        std::thread::sleep(std::time::Duration::from_millis(20));
        self.drain(m);
        crate::vm::Chassis::serve(&mut S38Operator { run: self, m });
        self.signalled(m);
    }

    /// A signal to the run (SIGINT): the machine stops.
    fn signalled(&mut self, m: &mut S38Machine) -> bool {
        let Some(signal) = crate::sys::take_signal() else { return false };
        let text = self.chassis.session.took_signal(signal);
        self.end = Some((Class::Operator, text));
        m.request_stop();
        true
    }
}

impl Callouts<S38Processor, ImpiModel> for Run<'_> {
    fn callout(&mut self, m: &mut S38Machine, ea: u64, real: u64, _reason: &str, _retired: u64) -> MachineResult<()> {
        m.service(ea, real, self).map(|_| ())
    }

    fn work(&mut self, m: &mut S38Machine, _mask: u32, _ea: u64, _real: u64, _redirected: bool) -> MachineResult<()> {
        self.drain(m);
        crate::vm::Chassis::serve(&mut S38Operator { run: self, m });
        // CPU Stop holds the processor, and so does the reset Eject Diskette leaves: it stops
        // before its next instruction, and the run holds it between two laps ([`Run::held`])
        if self.chassis.s38.as_ref().is_some_and(|p| p.held()) {
            m.request_stop();
        }
        self.signalled(m);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::link::tests::{wait_for, Client};
    use crate::link::{ConsoleLink, Handlers};

    /// A bind that names another type than the declaration's is said once, the matching one not
    /// at all, a station of no table row never; a new bind is looked at again.
    #[test]
    fn a_bind_against_the_declaration() {
        let st = |ccin: &str, model: &str| crate::work_station::WorkStation { ou: 0x30, unit: 4, ccin: ccin.into(), model: model.into(), port: 2404, output: None };
        let mut b = BindCheck::of(&st("5252", "1"));
        assert_eq!(b.look(Some(0x41), 7), None, "a 5252 bound as one");
        let mut b = BindCheck::of(&st("3179", "2"));
        let line = b.look(Some(0x41), 7).expect("a 3179 bound as a 5252");
        assert!(line.contains("step 7 work station 30-04 3179-2: CPF bound it as 5252-1 (device code 41), the declaration a 3179-2 (C2)"), "{line}");
        assert_eq!(b.look(Some(0x41), 8), None, "said once");
        assert_eq!(b.look(None, 9), None, "the unbind");
        assert!(b.look(Some(0x81), 10).is_some(), "bound again, as a 5251-1");
        let mut b = BindCheck::of(&st("3477", "FC"));
        assert_eq!(b.look(Some(0x41), 7), None, "no table row: nothing to hold the bind against");
    }

    /// A printer's writes, each framed as the run frames it, render as the page: the set-up write
    /// (Set Vertical Format, Set Horizontal Format, Set Line Density) is held for the job the
    /// text begins, positioning and new lines lay the text out, the form feed ends the page; the
    /// raw SCS is the writes' bytes in order.
    #[test]
    fn a_printers_writes_render_as_the_page() {
        let e = |t: &str| solstice_formats::ebcdic::cp037_encode(t).unwrap();
        let setup = [0x2B, 0xC2, 0x02, 0x42, 0x2B, 0xC1, 0x02, 0x84, 0x0D, 0x34, 0xC4, 0x01, 0x00, 0x2B, 0xC8, 0x03, 0x40, 0x03].to_vec();
        let text = [&[0x34, 0xC0, 0x03][..], &e("A TEST PAGE"), &[0x15, 0x15, 0x34, 0xC0, 0x05], &e("ITS SECOND LINE"), &[0x15]].concat();
        let end = vec![0x15, 0x0C];
        let folder = std::env::temp_dir().join(format!("solstice-s38-printer-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        let mut p = crate::printer::Printer::new("30-31", "5256-1", &folder);
        let mut log = PrinterLines(Vec::new());
        for w in [&setup, &text, &end] {
            p.write(&printer_frame(w), &mut log).unwrap();
        }
        let out = p.close("the printer's session ended", &mut log).unwrap().expect("a job");
        assert_eq!(std::fs::read_to_string(&out).unwrap(), "  A TEST PAGE\n\n    ITS SECOND LINE\n", "the trailing new line before the form feed is the page's end");
        assert_eq!(std::fs::read(folder.join("000001.scs")).unwrap(), [setup, text, end].concat());
        std::fs::remove_dir_all(folder).unwrap();
    }

    /// The toy's first write and its read outstanding, as the device holds them.
    fn device_after_the_first_write() -> ConsoleDevice {
        let mut d = ConsoleDevice::default();
        let mut s = vec![0x11, 0x00, 0x00];
        let mut rows = vec![0x40u8; ROWS * COLS];
        rows[..4].copy_from_slice(&[0xE2, 0xF3, 0xF8, 0x40]); // "S38 "
        rows[ROWS * COLS - 1] = 0x24;
        s.extend_from_slice(&rows);
        s.extend_from_slice(&[0x11, 0x0F, 0x00, 0x13]);
        d.write(0, &s);
        d.read_pending = true;
        d.keyboard(0x10);
        d
    }

    /// A client that attaches after the program's first write (and one that reconnects) is sent
    /// the console's buffer with the keyboard the pending read opens, not the "System not
    /// available" prompt; its Enter reaches the system as the record the device takes.
    #[test]
    fn a_client_attaching_after_the_write_gets_the_buffer_and_its_key_is_taken() {
        let inputs: Arc<Mutex<Vec<Vec<u8>>>> = Arc::default();
        let got = inputs.clone();
        let handlers = Handlers { on_input: Some(Arc::new(move |rec, _len| got.lock().unwrap().push(rec.to_vec()))), log: Arc::new(|_| {}), ..Default::default() };
        let link = ConsoleLink::new(0, &[std::net::IpAddr::from([127, 0, 0, 1])], Some("IBM-3179-2"), "console", handlers, false);
        link.start().unwrap();
        link.enable_placeholder("starting");
        let ds = device_after_the_first_write().to_5250(TOP, LEFT);
        assert!(ds.ends_with(&[0x04, 0x52, 0x00, 0x00]), "the read armed");
        let mut bound = false;
        assert_eq!(show(&link, &ds, &mut bound, 13), "no client", "written before any client attached");
        let first = Client::new(link.port(), &["IBM-3179-2"], false);
        assert!(wait_for(|| first.records().contains(&ds)), "the late client is sent the buffer: {:?}", first.records().len());
        drop(first);
        let mut again = Client::new(link.port(), &["IBM-3179-2"], false);
        assert!(wait_for(|| again.records().contains(&ds)), "and so is a reconnect");
        // Enter at the cursor (row 20, column 9): a GDS record, flags 0
        // length, 12A0, 0000, header length 04, flags 0000, opcode 00 (SA21-9247 / RFC 1205)
        let mut rec = vec![0x00, 0x00, 0x12, 0xA0, 0x00, 0x00, 0x04, 0x00, 0x00, 0x00, 0x14, 0x09, 0xF1];
        rec[1] = rec.len() as u8;
        rec.extend_from_slice(&[0xFF, 0xEF]);
        again.send(&rec);
        assert!(wait_for(|| !inputs.lock().unwrap().is_empty()));
        let r = inputs.lock().unwrap()[0].clone();
        let (k, f) = key_of(&r).unwrap();
        assert_eq!((k.aid, k.row, k.col, f.len()), (0xF1, 15, 0, 0), "record {r:02X?}");
        link.close();
    }

    /// CPF's Save Screen at a work station (CF3 at the Programmer Menu) is answered by the
    /// station with the screen's Restore image and never reaches the client; CPF's Restore
    /// of that image reaches the client as the display's screen.
    #[test]
    fn a_save_screen_is_answered_by_the_station_and_its_restore_repaints_the_client() {
        let model = solstice_devices::stations::lookup("5251", "11").unwrap();
        let mut d = solstice_devices::display5250::Display5250::new(model);
        // Clear Unit, a Write To Display: "MENU" at row 1, column 2, then a Read MDT
        let menu = [0x04, 0x40, 0x04, 0x11, 0x00, 0x18, 0x11, 0x01, 0x02, 0xD4, 0xC5, 0xD5, 0xE4, 0x04, 0x52, 0x00, 0x00];
        let StationWrite { took, saved, sent, .. } = station_write(&mut d, &menu);
        assert!(took.is_ok() && saved.is_none());
        assert_eq!(sent.as_deref(), Some(&menu[..]), "an ordinary write is relayed as CPF wrote it");
        let StationWrite { took, saved, sent, .. } = station_write(&mut d, &[0x04, 0x02]);
        assert!(took.is_ok());
        let image = saved.expect("the station answers the Save Screen");
        assert!(image.starts_with(&[0x04, 0x12]), "the image is a Restore Screen: {image:02X?}");
        assert!(image.windows(4).any(|w| w == [0xD4, 0xC5, 0xD5, 0xE4]), "and it holds the menu");
        assert_eq!(sent, None, "the client is sent nothing for a Save Screen alone");
        // command entry over it, then CPF writes the saved image back
        station_write(&mut d, &[0x04, 0x40, 0x04, 0x11, 0x00, 0x18, 0x11, 0x01, 0x02, 0xC3, 0xD4, 0xC4]);
        let StationWrite { took, saved, sent, .. } = station_write(&mut d, &image);
        assert!(took.is_ok() && saved.is_none());
        let sent = sent.expect("the restore repaints the client");
        assert!(!sent.starts_with(&[0x04, 0x12]), "the client is not sent the Restore order");
        assert!(sent.windows(4).any(|w| w == [0xD4, 0xC5, 0xD5, 0xE4]), "it is sent the menu again");
    }

    /// A record that crossed the system's next display on its way is refused, whether that
    /// display's read is out yet or not, and changes nothing but that the client is shown the
    /// console again.
    #[test]
    fn a_key_typed_on_the_display_before_is_refused() {
        let mut dev = ConsoleDevice::default();
        let enter = Key { aid: 0xF1, row: 1, col: 5 };
        let typed = [(COLS + 3, vec![0xC1])];
        dev.write(0x04, &[0x11, 0x01, 0x02, 0x30, 0x40, 0x40, 0x24]);
        assert_eq!(console_key(&mut dev, enter, &typed), Err(LOCKED));
        // the next display: its input field is elsewhere, the keyboard open
        dev.write(0x04, &[0x11, 0x00, 0x00, 0x24, 0xD4, 0x11, 0x03, 0x02, 0x30, 0x40, 0x40, 0x24]);
        dev.keyboard(0x10);
        dev.changed = false;
        let before = dev.text();
        let why = console_key(&mut dev, enter, &typed).unwrap_err();
        assert!(dev.changed && !dev.keyboard_locked && dev.text() == before);
        assert_eq!(key_not_taken(enter, 1, why), "Key not taken: AID F1, 1 field(s): its fields are not this display's input fields");
        assert_eq!(console_key(&mut dev, enter, &[(3 * COLS + 3, vec![0xC1])]), Ok(()));
    }

    #[test]
    fn an_inbound_record_becomes_the_buffers_key() {
        let (k, f) = key_of(&[TOP + 15, LEFT, 0xF1]).unwrap();
        assert_eq!((k.aid, k.row, k.col, f.len()), (0xF1, 15, 0, 0));
        let (k, f) = key_of(&[1, 1, 0xF3, 0x11, TOP + 1, LEFT + 10, 0xC1, 0xC2, 0x11, 1, 1, 0xC3]).unwrap();
        assert_eq!((k.row, k.col), (0, 0), "a cursor outside the buffer: its nearest edge");
        assert_eq!(f, vec![(COLS + 10, vec![0xC1, 0xC2])], "a field outside the buffer dropped");
    }
}

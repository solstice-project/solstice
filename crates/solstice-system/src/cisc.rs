//! The CISC machine's boot (`[machine] image = "cisc-v3r2-tape"`): a 9402 (an A02 or F02) D-IPLed from the
//! OS/400 V3R2 install tape, on the IMPI system processor -- or (`--ipl A|B`) IPLed from the
//! licensed internal code Restore LIC wrote on its load-source disk, the IML loads read from the
//! disk's IPL directory (`CiscPlacement::from_disk`; which loads HLIC takes is deduced, not documented).
//!
//! **What runs.**  The same chassis as the RISC machine's -- the session and its logs, the run's
//! one service processor with its control panel (the keylock, the IPL type), the control port and
//! the front panel's feed, the drives -- and an IPL of its own: the IML hand-over the environment
//! takes from the cartridge (`solstice_environment::cisc`), the IMPI system processor
//! (`solstice_cpu_impi::system::SysImpi`) over the bus bridge (`solstice_machine_impi::CiscBus`: the
//! service processor as bus unit 0, the MFIOP as bus unit 1 with the tape unit holding the
//! cartridge and the load-source disk over its DASD image), all as one
//! `solstice_machine::Machine` with the IMPI model (its wait state the machine's idle service).
//!
//! **What it shows.**  Every SRC VLIC hands the service processor (its function 0x4A) reaches the
//! front panel as on the RISC machine: an `SRC LIC` event in `events.jsonl` at the step it was
//! shown, the `PANEL|` line in the trace.  The operator answers the panel with `solstice panel DIR
//! cpfunction N` (select function N, press Enter).
//! The bus's own narration (`SP|`, `IOP|`, `IPCF|`, `BUS|`) is in the trace; with `--log-level
//! verbose` the processor's (`IMPI|`: dispatches, waits, messages, SRCs built) too.
//!
//! A cartridge is changed while running through the control port (`solstice media DIR --tape
//! ...`); the console's twinax workstation function is
//! declared by `[station."0.0"]`.  **The re-IPL**: when the system asks the
//! service processor for an IPL (Restore LIC's end: 0x84C, then 0x14E), the IPL ends and the
//! machine IPLs again -- type A or B from the load-source disk, with the steps counted on: after a
//! directed programmed IPL request the IPL parameters the system staged at SP 0x0E00 are taken as
//! the SP's 0x0A80, after any other the IPL is of the type the control panel holds.
//!
//! **Power.**  The run is operated as every machine's is (`crate::boot::operate`): `boot` IPLs as
//! power is applied and ends the run at the system's power-off (SP function 0x4D, a GUEST stop);
//! `plugin` and `pluginpanel` stand by with no IPL, the control panel's power on starts each IPL
//! (a fresh processor and bus, of the IPL type the panel holds, the tape unit holding what it
//! holds then), and the system's power-off returns the machine to standby.
//!
//! **Snapshots** (`solstice snapshot DIR [--stop]`, `boot --snapshot-at N`): between two laps
//! the run writes `machine.state` -- `IMPI` the processor whole with main store
//! (`solstice_machine_impi::snapshot`), `CBUS` the bus (the SP unit, the MFIOP with its
//! controllers and units, the workstation function with the console's session), `SP__` the
//! run's service processor, `CRUN` the run's own (the IPL's number, the panel, the console's
//! narration, the printers, the drives), `MODS` the VLIC module map -- in a package under
//! `DIR/storage/snapshots/`, and copies each DASD image beside it (`<package>.dasd/`): the run
//! goes on writing its own.  `solstice report PACKAGE` reads a package offline (the
//! wait census); `init DIR2 --from PACKAGE`
//! then `boot DIR2 --resume` runs on from it, the machine rebuilt as for a re-IPL at the
//! snapshot's step and every section read over it.

mod added;
mod card_2507;

use std::path::{Path, PathBuf};

use crate::control::Report;
use std::sync::{Arc, Mutex};

use solstice_environment::cisc::CiscPlacement;
use solstice_cpu_impi::system::Posted;
use solstice_machine_impi::sp::{SpField, SpStorage};
use solstice_machine_impi::{CiscBus, ImpiModel, MfiopDeclaration, BusEvent, Takes};
use solstice_machine::error::MachineResult;
use solstice_machine::machine::{Callouts, Shared};

use crate::boot::{BootRequest, FirstIpl, Ran};
use crate::config::{self, AtPowerOff, IplType, LogLevel, PowerUp};
use crate::media::Media;
use crate::panel::{ConsolePanels, ScreenText};
use crate::run::Step;
use crate::session::{Session, StopLine};
use crate::stops::{self, Class};
use crate::system::{Asked, Ends, Refused, StopInfo};
use crate::vm::stations::{self, Counted, Parts, StationCalls, Stations};
use crate::vm::{Chassis, Ended, IplPanel, PanelRefusal, RunLog};
use crate::console::Console;
use crate::panel::PanelLog;
use crate::printer::PrinterLog;
use crate::twinax::Lu;

/// The machine's laps: at most this many steps before the system looks.
const LAP: u64 = 1 << 22;
/// The scheduler's service tick (the control port, the bus's narration, the signals).
const SERVICE_EVERY: u64 = 1 << 16;
/// The heartbeat's period, steps.
const HEARTBEAT: u64 = 1 << 27;
/// The time-of-day clock's rate: 4096 units per microsecond (bit 51 = 1 us, SC21-9037-03 p.9-4), the
/// clock the IMPI processor's time is in.
const TOD_PER_SECOND: u64 = 4_096_000_000;

/// The trace prefix of the processor's own lines.
const IMPI: &str = "IMPI| ";

/// The machine's store, when the chassis keeps one.
fn store_path(chassis: &Chassis) -> Option<std::path::PathBuf> {
    if chassis.nv.decl.persist_nv { chassis.nv.nv_path() } else { None }
}

/// The operator's records the console queued, taken for its station, and the keystroke they
/// raised let go once none is left: the idle service skips its nap while a keystroke is
/// outstanding, so a keystroke kept would hold the wait state from napping for good (the RISC
/// run lets it go the same way).
fn take_operator(console: Option<&Console>, shared: &Shared) -> Vec<crate::console::Record> {
    let records = console.map(Console::take).unwrap_or_default();
    if console.map_or(true, Console::idle) && shared.keystroke() {
        shared.set_keystroke(false);
    }
    records
}

/// The system serial an area carries, as DST shows it (`PP-SSSSSSS`), or "none".
fn serial_text(area: &[u8]) -> String {
    use solstice_machine_impi::sp::{SYSTEM_SERIAL, SYSTEM_VPD};
    let at = SYSTEM_SERIAL.at - SYSTEM_VPD.at;
    let Some(s) = area.get(at..at + SYSTEM_SERIAL.len) else { return "none".into() };
    if s.iter().all(|b| *b == 0) {
        "none".into()
    } else {
        format!("{:02X}-{:07X}", s[3], u32::from_be_bytes([s[4], s[5], s[6], s[7]]) & 0x0FFF_FFFF)
    }
}

/// The SP's system VPD at power-on: what the store keeps, else the serial `init` declared when it
/// is a packed one (`PP-SSSSSSS`, hex digits), else nothing (DST asks for the serial).
fn seed_system_vpd(chassis: &mut Chassis, bus: &mut CiscBus) {
    seed_area(chassis, bus);
    seed_type_model(chassis, bus);
}

/// The machine type and model the chassis declares, at SP 0x0A31/0x0A35 at every IPL: the SP's
/// own VPD (`sp::SYSTEM_TYPE`); a kept area that differs (VLIC's own 9401 written back over an
/// empty record) is corrected.
fn seed_type_model(chassis: &mut Chassis, bus: &mut CiscBus) {
    use solstice_machine_impi::sp::{SYSTEM_MODEL, SYSTEM_TYPE};
    let machine_type = config::cisc_machine_type(&chassis.config.machine.model);
    let sp_model = config::cisc_sp_model(&chassis.config.machine.model);
    let want: Vec<u8> = solstice_machine_impi::handover::ebcdic(machine_type, SYSTEM_TYPE.len)
        .into_iter()
        .chain(solstice_machine_impi::handover::ebcdic(sp_model, SYSTEM_MODEL.len))
        .collect();
    let had = [bus.service.storage_field(SYSTEM_TYPE), bus.service.storage_field(SYSTEM_MODEL)].concat();
    bus.service.set_storage_field(SYSTEM_TYPE, &want[..SYSTEM_TYPE.len]);
    bus.service.set_storage_field(SYSTEM_MODEL, &want[SYSTEM_TYPE.len..]);
    let text = |b: &[u8]| if b.iter().all(|x| *x == 0) { "empty".to_string() } else { b.iter().map(|x| format!("{x:02X}")).collect() };
    chassis.session.say(&format!(
        "SP| the system type/model {} / {} at SP {:#06x}/{:#06x} (the chassis's){}",
        machine_type,
        sp_model.trim(),
        SYSTEM_TYPE.at,
        SYSTEM_MODEL.at,
        if had == want { String::new() } else { format!("; the area held {}", text(&had)) }
    ));
}

fn seed_area(chassis: &mut Chassis, bus: &mut CiscBus) {
    use solstice_machine_impi::sp::{packed_system_serial, SYSTEM_SERIAL, SYSTEM_VPD};
    let Some(path) = store_path(chassis) else { return };
    let kept = crate::chassis::read_system_vpd(&path, SYSTEM_VPD.len).unwrap_or_else(|e| {
        chassis.session.say(&format!("SP| the store's system VPD is not served: {e}"));
        None
    });
    if let Some(area) = kept {
        bus.service.set_storage_field(SYSTEM_VPD, &area);
        chassis.session.say(&format!(
            "SP| the store keeps the system VPD (SP {:#06x}..{:#06x}, system serial {}): served at this IPL",
            SYSTEM_VPD.at,
            SYSTEM_VPD.end(),
            serial_text(&area)
        ));
        return;
    }
    let declared = crate::chassis::read_serial(&path).unwrap_or_else(|e| {
        chassis.session.say(&format!("SP| the store's serial is not read: {e}"));
        None
    });
    match declared.as_deref().map(|s| (s, packed_system_serial(s))) {
        Some((s, Some(packed))) => {
            bus.service.set_storage_field(SYSTEM_SERIAL, &packed);
            chassis.session.say(&format!("SP| the system serial {s} (init's) is the SP's system VPD at SP {:#06x}: the system takes it at this IPL", SYSTEM_SERIAL.at));
        }
        Some((s, None)) => chassis.session.say(&format!(
            "SP| the store's serial {s} is not a packed CISC serial (PP-SSSSSSS, hex digits): the SP holds no system serial and DST asks for it"
        )),
        None => chassis.session.say("SP| the store holds no system serial: the SP holds none and DST asks for it"),
    }
}

/// What the operator asked of the running processor at the control panel.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PanelAsked {
    /// Function 03: a new IPL of the type the panel holds, the service processor's storage kept.
    Restart,
    /// The power button, off: the processor's power removed, and the run stands by.
    PowerOff,
}

/// The run's side of the machine's crossings.
/// Why this IPL ends, once decided.  A stop outranks the system's requests, and they outrank the
/// operator's at the control panel; of two of one rank the first stands.
#[derive(Clone, Debug, PartialEq, Eq)]
enum IplEnd {
    /// The run stops.
    Stop(Class, String),
    /// The system asked the service processor for an IPL (the step, the CE message's type).
    SystemIpl { step: u64, function: u32 },
    /// The system asked for the processor's power off, and the run stands by.
    SystemPowerOff { step: u64, function: u32 },
    /// The operator asked at the control panel, with the keylock in manual, for function 03 or
    /// the power off.  The processor stops where it stands, no shutdown.
    Panel { step: u64, asked: PanelAsked },
}

impl IplEnd {
    fn rank(&self) -> u8 {
        match self {
            IplEnd::Stop(..) => 2,
            IplEnd::SystemIpl { .. } | IplEnd::SystemPowerOff { .. } => 1,
            IplEnd::Panel { .. } => 0,
        }
    }
}

struct Run<'a> {
    chassis: &'a mut Chassis,
    /// The front panel's SRC display, this IPL's.
    panel: IplPanel,
    /// Why this IPL ends, once decided.
    end: Option<IplEnd>,
    /// The processor's trace goes to the log.
    trace: bool,
    t0: std::time::Instant,
    next_heartbeat: u64,
    /// Operator panel functions pressed (through the control port).
    pressed: u64,
    /// The system's periodic work done, and the control-port commands taken.
    works: u64,
    commands: u64,
    /// What the system's power-off does: ends the IPL and stands by (`plugin`), or ends the run.
    at_power_off: AtPowerOff,
    /// The cartridge in the tape unit now (the operator's changes followed).
    cartridge: Option<std::path::PathBuf>,
    /// The console's system-available indicator as last said in the operator log.
    available: Option<bool>,
    /// One per twinax printer station, by LU: a printer's jobs are the IPL's own (as RISC's).
    printers: std::collections::BTreeMap<crate::twinax::Lu, crate::printer::Printer>,
    /// The printers on the twinax controller's cable, by port and address.
    cable_printers: std::collections::BTreeMap<(u8, u8), crate::cable_printer::CablePrinter>,
    /// A snapshot asked for, taken between laps.
    save: Option<crate::snapshot::Request>,
    /// Where the console's display is on the workstation function: (port, LU) of its writes.
    console_at: (u16, u8),
    /// The run's battery clock, which the service processor's unit asks at each time-of-day
    /// message.
    battery: Arc<Mutex<crate::service_processor::Battery>>,
    /// The 2617's lines as the RISC port's are taken: `[log] lan_trace`, the LAN events.
    lan_events: crate::bus::BusEvents,
    /// `[log] twinax_trace` over the twinax card's per-poll line lines.
    twinax_lines: crate::bus::TwinaxVolume,
    /// The 2617's chassis fact (the panel's `lan` line); `None` without one.
    lan_fact: Option<crate::bus::LanFact>,
}

type M = added::Machine;

impl Run<'_> {
    /// `e` as how this IPL ends, unless an end of its rank or higher is already decided;
    /// whether it was taken.
    fn offer(&mut self, e: IplEnd) -> bool {
        let take = self.end.as_ref().map_or(true, |now| e.rank() > now.rank());
        if take {
            self.end = Some(e);
        }
        take
    }

    /// The run stops for `class`, `text` (unless a stop is already decided).
    fn stop(&mut self, class: Class, text: String) {
        self.offer(IplEnd::Stop(class, text));
    }

    /// Whether this IPL's end is decided.
    fn ending(&self) -> bool {
        self.end.is_some()
    }

    /// What the bus and the processor said since the last look, into the logs.
    fn drain(&mut self, m: &mut M) {
        let cpu = m.processor_mut();
        let lines = if self.trace { cpu.take_trace_lines() } else { Vec::new() };
        let events = cpu.bus_mut().map(CiscBus::take_events).unwrap_or_default();
        let written = cpu.bus_mut().map(CiscBus::take_written).unwrap_or_default();
        let printed = cpu.bus_mut().map(CiscBus::take_printed).unwrap_or_default();
        let steps = cpu.cpu.steps;
        let now_ns = u64::try_from(u128::from(cpu.cpu.clock.time) * 1_000_000_000 / u128::from(solstice_cpu_impi::system::TOD_HZ)).unwrap_or(u64::MAX);
        // the system's writes for a cable printer say only whether a writer holds it: the
        // paper is what the cable brings
        for (port, address, what) in written {
            use solstice_machine_impi::twinax_card::PrinterWrite;
            if let Some(p) = self.cable_printers.get_mut(&(port, address)) {
                match what {
                    PrinterWrite::Data { .. } => {
                        p.bound = true;
                        p.tally.writes += 1;
                    }
                    PrinterWrite::Cancel => crate::printer::PrinterLog::say(&mut RunLog::at(&mut self.chassis.session, Step(steps)), &format!("PRINTER {}| the system cancels the chain under way", p.name)),
                    PrinterWrite::SessionEnd => p.bound = false,
                }
            }
        }
        for sent in printed {
            if let Some(p) = self.cable_printers.get_mut(&(sent.port, sent.address)) {
                if let Err(e) = p.take(&sent.data, &sent.lost, &mut RunLog::at(&mut self.chassis.session, Step(steps))) {
                    self.chassis.session.say(&format!("PRINTER {}| its paper: {e}", p.name));
                }
            }
        }
        for p in self.cable_printers.values_mut() {
            if let Err(e) = p.tick(now_ns, &mut RunLog::at(&mut self.chassis.session, Step(steps))) {
                self.chassis.session.say(&format!("PRINTER {}| its paper: {e}", p.name));
            }
        }
        // the cable's printers on the front panel: their jobs and pages (sent when they change)
        for p in self.cable_printers.values() {
            self.chassis.feed.printer(&p.name, &p.device, p.bound, p.tally.jobs, p.tally.pages, &p.folder.display().to_string());
        }
        for note in cpu.take_operator_notes() {
            self.chassis.session.event(Step(steps), "IMPI", &note, None, "machine");
        }
        for note in added::notes(cpu) {
            self.chassis.session.say(&format!("IMPI| debugger: {note}"));
        }
        for note in solstice_cpu_impi::system::observe::Observer::notes(cpu.observer_mut()) {
            self.chassis.session.say(&note);
        }
        for l in lines {
            self.chassis.session.say(&format!("{IMPI}{l}"));
        }
        for e in events {
            match e {
                BusEvent::Panel { step, words } => {
                    let line = self.panel.show(&mut RunLog::at(&mut self.chassis.session, Step(step)), Step(step), &words);
                    self.chassis.src_shown(&line, words.first().copied());
                }
                BusEvent::Clear { step } => {
                    let line = self.panel.clear(&mut RunLog::at(&mut self.chassis.session, Step(step)), Step(step));
                    self.chassis.src_shown(&line, None);
                }
                BusEvent::Line(l) => match solstice_machine_impi::bridge::lan_line(&l) {
                    // the LAN IOP's lines: told as the RISC port's are, and their volume governed
                    Some(text) => {
                        self.lan_event(steps, text);
                        if self.lan_events.log.admit(text) {
                            self.chassis.session.say(&l);
                        }
                    }
                    // a twinax card's word for the operator: an event of the run
                    None => match l.strip_prefix("TWINAX| ") {
                        Some(text) => {
                            self.chassis.session.notice(Step(steps), "TWINAX", text);
                        }
                        None => {
                            if self.twinax_lines.admit(&l) {
                                self.chassis.session.say(&l);
                            }
                        }
                    },
                },
                BusEvent::SystemVpd { step, function, area } => {
                    // the SP keeps what the system wrote: the store, for the next IPL
                    if let Some(path) = store_path(self.chassis) {
                        let line = match crate::chassis::write_system_vpd(&path, &area, step, function) {
                            Ok(()) => format!("SP| step {step} the system VPD (system serial {}) kept in {}", serial_text(&area), path.display()),
                            Err(why) => format!("SP| step {step} the system VPD NOT kept in {}: {why}", path.display()),
                        };
                        self.chassis.session.say(&line);
                    }
                }
                BusEvent::Pressed { step, function } => {
                    let line = format!("control panel function {function:02} selected, Enter (the scripted operator): the service processor tells the system (message 0x5D)");
                    self.operator(step, &line);
                }
                BusEvent::Takes { step, what: Takes::Ipl, function } => {
                    // the SP re-IPLs the system: the run ends this IPL and starts the next
                    // from the load-source disk, of the type `ReiplParameters` says (`ipl`)
                    if self.offer(IplEnd::SystemIpl { step, function }) {
                        let name = crate::system::IplMessage::of(function);
                        let panel = self.chassis.panel_selections().1;
                        let next = m.processor().bus().and_then(|b| b.service.storage_kept()).map_or(panel, |s| reipl_type(name, &s, panel));
                        self.chassis.session.say(&format!(
                            "SP| step {step} the system asks the service processor for an IPL: {} (message {function:#x}); {}",
                            solstice_sp::type_name(function).unwrap_or("IPL request"),
                            ReiplParameters::of(name).says()
                        ));
                        let text = format!("The system asked the service processor for an IPL ({name}): type {next}.");
                        self.chassis.session.event(Step(step), "RUN", &text, None, "machine");
                    }
                    m.request_stop();
                }
                BusEvent::Takes { step, what: Takes::PowerOff, function } if self.at_power_off == AtPowerOff::Standby => {
                    // the processor's power goes off: the run ends this IPL and stands by
                    if self.offer(IplEnd::SystemPowerOff { step, function }) {
                        self.chassis.session.say(&format!("-- POWER OFF: the service processor took message {function:#x} at step {step}"));
                        let text = format!("The system asked the service processor for the processor's power off (message {function:#x}): the machine returns to standby.");
                        self.chassis.session.event(Step(step), "RUN", &text, None, "machine");
                    }
                    m.request_stop();
                }
                BusEvent::Takes { step, what: Takes::PowerOff, function } => {
                    // the run ends with the processor's power, as the RISC machine's does
                    self.chassis.session.say(&format!("-- POWER OFF: the service processor took message {function:#x} at step {step}"));
                    self.stop(Class::Guest, format!("GUEST POWERED OFF THE MACHINE (the service processor's power-off message {function:#x}) -- power removed"));
                    m.request_stop();
                }
            }
        }
        self.battery_said(steps);
        // the front panel's fact echoes, said after what changed them
        self.chassis.say_echoes();
    }

    /// What the battery clock did since the last look, said (a write of the system's is a
    /// CLOCK event at `steps`: the SP unit ends the lap at a time-of-day write, so that is the
    /// write's own step, whatever lap the run is in), and the guest's clock shown on the panel.
    fn battery_said(&mut self, steps: u64) {
        let battery = self.battery.clone();
        let heard = self.chassis.battery_heard(&battery);
        for &fields in &heard.set {
            let text = self.chassis.clock_set(&heard, fields);
            self.chassis.session.event(Step(steps), "CLOCK", &text, None, "machine");
        }
        let offset = crate::service_processor::hold(&battery).guest_minus_host(0);
        if let Some(offset) = offset {
            self.chassis.show_clock(offset);
        }
    }

    /// The control port's commands, taken and answered.
    fn poll_control(&mut self, m: &mut M) {
        let served = Chassis::serve(&mut Cisc { run: self, m });
        self.commands += served.taken;
    }

    /// The console's TN5250 listener: what the links' threads left is said, the operator's
    /// records go to the console's station (the workstation function's answers leave as the
    /// unit's inbound requests), and the 5250 writes and transitions the workstation
    /// function's controller took are routed to the client, the panels and the printers.
    fn console_pump(&mut self, m: &mut M) {
        let steps = m.processor().cpu.steps;
        stations::flush_deferred(&mut Stationed { run: self, step: Step(steps) });
        let records = take_operator(self.chassis.consoles.get(&Lu::CONSOLE), &self.chassis.shared);
        let tag = self.chassis.consoles.get(&Lu::CONSOLE).map_or_else(|| "CONSOLE| ".to_string(), Console::tag);
        let cpu = m.processor_mut();
        let Some(mut bus) = cpu.take_bus() else { return };
        if let Some(w) = bus.wsc.as_mut() {
            for r in records {
                match r.kind {
                    crate::console::Kind::Aid => {
                        let how = w.console_input(&r.rec);
                        self.chassis.session.say(&format!("{tag}operator record {} -> the station: {how}", crate::link::hex(&r.rec)));
                    }
                    // Sys Req and Attn: header-only records of the client's, keys to the station
                    kind @ (crate::console::Kind::SysReq | crate::console::Kind::Attn) => {
                        let how = w.console_key(kind.name());
                        self.chassis.session.say(&format!("{tag}operator key {} -> the controller: {how}", kind.name().to_uppercase()));
                        if how.starts_with("refused") && kind == crate::console::Kind::SysReq {
                            if let Some(c) = self.chassis.consoles.get(&Lu::CONSOLE) {
                                c.sysreq_open.store(false, std::sync::atomic::Ordering::Relaxed);
                            }
                        }
                    }
                    _ => {}
                }
            }
            for e in w.take_console_events() {
                if let solstice_bus::ioa::ConsoleEvent::Write { port, lu, .. } = &e {
                    if !self.printers.contains_key(&Lu::from(*lu)) {
                        self.console_at = (*port, *lu);
                    }
                }
                stations::route(&mut Stationed { run: self, step: Step(e.step()) }, w, &e);
            }
        }
        bus.deliver_outbox(cpu);
        cpu.put_bus(bus);
    }

    /// Each printer's job closed, `why` on its last page: the printers end with the IPL.
    fn close_printers(&mut self, why: &str, steps: u64) {
        for p in self.cable_printers.values_mut() {
            if let Err(e) = p.close(why, &mut RunLog::at(&mut self.chassis.session, Step(steps))) {
                self.chassis.session.say(&format!("PRINTER {}| its paper: {e}", p.name));
            }
        }
        stations::close_printers(&mut Stationed { run: self, step: Step(steps) }, why)
    }

    /// A 2617 line the operator is told as it happens, as the RISC run's `lan_event`: a `LAN`
    /// event through the rate limit, and the chassis's `lan` fact after its change.
    fn lan_event(&mut self, steps: u64, text: &str) {
        let Some(told) = self.lan_events.lan_line(text, crate::sys::now()) else { return };
        if let (Some(change), Some(f)) = (told.change, self.lan_fact.as_mut()) {
            change(f);
            f.publish(&self.chassis.feed);
        }
        if let Some(event) = told.event {
            self.chassis.session.event(Step(steps), "LAN", &event, None, "machine");
        }
    }

    fn operator(&mut self, steps: u64, text: &str) {
        self.chassis.session.event(Step(steps), "OPERATOR", &format!("Operator: {text}  (step {steps})"), None, "machine");
    }

    /// The counters the panel's sampler and the stop summary read: what the MFIOP's disk and
    /// tape served (the RISC run publishes its bus's the same way, `System::publish_counters`),
    /// and what the printers took and printed.
    fn publish_counters(&mut self, m: &mut M) {
        let cable: crate::printer::Tally = self.cable_printers.values().map(|p| p.tally).sum();
        let printed = stations::printed(&mut Stationed { run: self, step: Step(m.processor().cpu.steps) }) + cable;
        let executed = m.processor().cpu.executed;
        // the wait state: no task is dispatched
        let waiting = m.processor().cpu.cur.is_none();
        let Some(bus) = m.processor_mut().bus() else { return };
        let (st, (tape_bytes, tape_ops), units) = bus.service.storage_activity();
        if let Ok(mut c) = self.chassis.counters.try_lock() {
            c.waiting = Some(waiting);
            c.executed = Some(executed);
            c.printer = printed;
            c.bus.dasd_bytes = st.dasd_bytes;
            c.bus.dasd_ops = st.dasd_ops;
            c.bus.sectors_written = st.sectors_written;
            c.bus.tape_bytes = tape_bytes;
            c.bus.tape_ops = tape_ops;
            c.dasd_units.clear();
            c.dasd_units.extend_from_slice(units);
            // the card on its own code counts its own frames; else the port that stands in
            let frames = bus.lan_card.as_ref().map(|c| c.frames).or_else(|| bus.lan.as_ref().and_then(|l| l.lan_frames()));
            c.lan_io = frames.map(|(received, sent)| crate::bus::LanFrames { received, sent });
        }
    }

    fn heartbeat(&mut self, m: &mut M) {
        let steps = m.processor().cpu.steps;
        if steps < self.next_heartbeat {
            return;
        }
        self.next_heartbeat = steps + HEARTBEAT;
        let secs = self.t0.elapsed().as_secs_f64();
        let cpu = m.processor_mut();
        let task = cpu.tname();
        let src = self.panel.last_src.as_ref().map_or("none".to_string(), |(_, w)| format!("{:08X}", w[0]));
        let more = format!(
            "  panel {src}  bus events pending {}  idles served {}  TOD {:016X} ({:.6} s)",
            cpu.pending().len(),
            m.hint_spin_service().asked,
            m.processor().cpu.clock.tod(),
            m.processor().cpu.clock.tod() as f64 / TOD_PER_SECOND as f64
        );
        let line = crate::session::heartbeat_line(Step(steps), secs, steps as f64 / secs.max(1e-9), &format!("task {task}"), &more);
        self.chassis.session.say(&line);
    }
}

impl Callouts<added::Processor, ImpiModel> for Run<'_> {
    fn callout(&mut self, m: &mut M, ea: u64, real: u64, _reason: &str, _retired: u64) -> MachineResult<()> {
        m.service(ea, real, self).map(|_| ())
    }

    fn work(&mut self, m: &mut M, _mask: u32, _ea: u64, _real: u64, _redirected: bool) -> MachineResult<()> {
        self.works += 1;
        self.drain(m);
        self.publish_counters(m);
        self.console_pump(m);
        // the 2507 on its own code: the control panel is the card's, and the IPL type is the one
        // it holds (the system writes it there, and reads it from there)
        if let Some(held) = m.processor().bus().and_then(|b| b.service.own_panel_type()) {
            if self.chassis.service_processor().ipl_type() != Some(held) {
                self.chassis.service_processor().select_ipl_type(held);
            }
        }
        // what the card's panel shows is one of the front panel's facts (`status`: `panel_display`)
        if let Some(shown) = m.processor().bus().and_then(|b| b.service.own_panel_display()) {
            self.chassis.feed.lcd(&shown);
        }
        // the panel's battery-backed bytes, kept with the machine as they change
        if let Some(mem) = m.processor().bus().and_then(|b| b.service.own_panel_memory()) {
            if self.chassis.panel_2507_memory != Some(mem) {
                self.chassis.panel_2507_memory = Some(mem);
                if store_path(self.chassis).is_some() {
                    let path = crate::assets::panel_memory(&self.chassis.session.machine);
                    if let Err(e) = std::fs::write(&path, mem) {
                        self.chassis.session.say(&format!("MFIOP| the panel's battery-backed storage was not kept in {}: {e}", path.display()));
                    }
                }
            }
        }
        // an IPL type the system wrote to the service processor shows on the panel
        self.chassis.show_panel();
        self.poll_control(m);
        self.heartbeat(m);
        if let Some(signal) = crate::sys::take_signal() {
            let text = self.chassis.session.took_signal(signal);
            self.stop(Class::Operator, text);
            m.request_stop();
        }
        Ok(())
    }
}

/// The IPL's run as the stations' routing writes to it: its events at `step`, the step the
/// event came at.
struct Stationed<'s, 'a> {
    run: &'s mut Run<'a>,
    step: Step,
}

impl Stationed<'_, '_> {
    fn log(&mut self) -> RunLog<'_> {
        RunLog::at(&mut self.run.chassis.session, self.step)
    }
}

impl PanelLog for Stationed<'_, '_> {
    fn event(&mut self, kind: &str, text: &str) {
        PanelLog::event(&mut self.log(), kind, text)
    }

    fn say(&mut self, line: &str) {
        self.run.chassis.session.say(line)
    }

    fn note_panel(&mut self, text: &str) {
        PanelLog::note_panel(&mut self.log(), text)
    }
}

impl PrinterLog for Stationed<'_, '_> {
    fn event(&mut self, kind: &str, text: &str) {
        PanelLog::event(self, kind, text)
    }

    fn say(&mut self, line: &str) {
        self.run.chassis.session.say(line)
    }
}

impl Stations for Stationed<'_, '_> {
    fn parts(&mut self) -> Parts<'_> {
        Parts { chassis: &mut *self.run.chassis, printers: &mut self.run.printers }
    }

    /// The console's own panels (`power_up` gives it them); a station with none has nothing
    /// to write through.
    fn with_panels(&mut self, lu: Lu, f: &mut dyn FnMut(&mut ConsolePanels, &mut dyn PanelLog)) {
        let Some(mut p) = self.run.chassis.consoles.get_mut(&lu).and_then(|c| c.panels.take()) else { return };
        f(&mut p, self);
        if let Some(c) = self.run.chassis.consoles.get_mut(&lu) {
            c.panels = Some(p);
        }
    }

    /// The run keeps the console's indicator (its state holds it); the workstation function
    /// has no other display station.
    fn available(&self, lu: Lu) -> Option<bool> {
        if lu == Lu::CONSOLE {
            self.run.available
        } else {
            None
        }
    }

    fn set_available(&mut self, lu: Lu, on: bool) {
        if lu == Lu::CONSOLE {
            self.run.available = Some(on);
        }
    }

    /// The run's reports carry no station counts.
    fn count(&mut self, _: Counted) {}

    /// The run's laps have no console-read policy.
    fn console_read(&mut self, _: bool) {}
}

/// The workstation function (the console's RISC controller on the MFIOP card) answers the
/// station calls for its one display; it takes no negative responses.
impl StationCalls for solstice_machine_impi::Mfiop {
    fn console_input(&mut self, _: crate::twinax::StationPort, rec: &[u8], _: Lu) -> String {
        solstice_machine_impi::Mfiop::console_input(self, rec)
    }
    fn console_key(&mut self, _: crate::twinax::StationPort, key: &str, _: Lu) -> String {
        solstice_machine_impi::Mfiop::console_key(self, key)
    }
    fn console_negative(&mut self, _: crate::twinax::StationPort, _: &[u8], _: Option<u64>, _: Lu) -> String {
        "refused: the workstation function takes no negative response".into()
    }
    fn console_screen(&self, port: crate::twinax::StationPort, lu: Lu) -> Option<solstice_devices::Rendered> {
        self.display_render(port.into(), lu.into())
    }
    fn console_image(&self, port: crate::twinax::StationPort, lu: Lu) -> Option<Vec<u8>> {
        self.display_datastream(port.into(), lu.into())
    }
    /// The display's indicator is not read: the transition's state stands.
    fn console_system_available(&self, _: crate::twinax::StationPort, _: Lu) -> Option<bool> {
        None
    }
}

/// The IMPI machine behind the control panel, while the processor has power: the IPL's run and
/// its machine, borrowed for one look at the control port.
struct Cisc<'s, 'a> {
    run: &'s mut Run<'a>,
    m: &'s mut M,
}

impl Cisc<'_, '_> {
    fn steps(&self) -> u64 {
        self.m.processor().cpu.steps
    }
}

impl crate::vm::PanelMachine for Cisc<'_, '_> {
    fn chassis(&mut self) -> &mut Chassis {
        self.run.chassis
    }

    fn step(&self) -> Option<Step> {
        Some(Step(self.steps()))
    }

    fn event(&mut self, kind: &str, text: &str) {
        let steps = self.steps();
        self.run.chassis.session.event(Step(steps), kind, text, None, "machine");
    }

    /// Selected on the service processor's panel, Enter: its 0x5D message posted to VLIC.
    fn function(&mut self, f: crate::media::PanelFunction) -> Result<String, PanelRefusal> {
        let steps = self.steps();
        let bus = self.m.processor_mut().bus_mut().ok_or(PanelRefusal::NoBus)?;
        let what = bus.press(f.number())?;
        self.run.pressed += 1;
        match what {
            Some(what) => {
                self.m.processor_mut().post(Posted { due: solstice_cpu_impi::address::Step(steps), what });
                Ok(format!("control panel function {f} selected, Enter: the service processor tells the system (message 0x5D)"))
            }
            None => Ok(format!("control panel function {f}: the operator selects it at the 2507's panel by keys and presses Enter; the card's code tells the system")),
        }
    }

    /// The keylock or the IPL type at the 2507's own panel, when the card runs its own code.
    fn own_panel_selection(&mut self, req: crate::media::PanelRequest) -> Result<Option<String>, PanelRefusal> {
        use crate::media::PanelRequest;
        let (keylock, ipl_type) = match req {
            PanelRequest::Keylock(k) => (Some(k == crate::config::Keylock::Manual), None),
            PanelRequest::IplType(t) => (None, Some(t as u8)),
            _ => return Ok(None),
        };
        let Some(bus) = self.m.processor_mut().bus_mut() else { return Ok(None) };
        bus.service.own_panel_selection(keylock, ipl_type).transpose().map_err(PanelRefusal::Machine)
    }

    /// One key of the 2507's own panel, pressed once: what the panel does with it is its
    /// firmware's (and the card's code's) affair.
    fn key(&mut self, key: crate::media::PanelKey) -> Result<String, PanelRefusal> {
        use crate::media::PanelKey;
        use solstice_machine_impi::mfiop_2507::Key;
        let bus = self.m.processor_mut().bus_mut().ok_or(PanelRefusal::NoBus)?;
        let pressed = match key {
            PanelKey::SelectUp => Key::SelectUp,
            PanelKey::SelectDown => Key::SelectDown,
            PanelKey::Enter => Key::Enter,
            PanelKey::DelayedOff => Key::DelayedOff,
        };
        let shown = bus.press_key(pressed)?;
        Ok(format!("control panel key {}: pressed once at the 2507's panel, which showed |{shown}|", key.name()))
    }

    /// The processor stops where it stands -- no shutdown -- and the service processor starts
    /// an IPL of the type the panel holds, over its storage as this IPL leaves it.
    fn start_ipl(&mut self) -> Result<String, PanelRefusal> {
        let steps = self.steps();
        let (keylock, ipl_type) = self.run.chassis.panel_selections();
        self.run.offer(IplEnd::Panel { step: steps, asked: PanelAsked::Restart });
        self.m.request_stop();
        Ok(format!("control panel function 03, start IPL: type {ipl_type}, keylock {keylock}; no shutdown is performed"))
    }

    /// The processor's power is removed where it stands -- no shutdown: the run stands by
    /// (`plugin`), or ends (`boot`).
    fn power_off(&mut self) -> Result<String, PanelRefusal> {
        let steps = self.steps();
        if self.run.at_power_off == AtPowerOff::Standby {
            self.run.offer(IplEnd::Panel { step: steps, asked: PanelAsked::PowerOff });
        } else {
            self.run.stop(Class::Operator, "the control panel's power off: the processor's power is removed".to_string());
        }
        self.m.request_stop();
        Ok("control panel power off: the processor's power is removed; no shutdown is performed".to_string())
    }

    /// The operator changes the cartridge in the MFIOP's tape unit (when the system asks for
    /// the next tape); the system finds out at its next Report Status, as a real 6335's host
    /// does.
    fn media(&mut self, req: &crate::media::MediaRequest) -> Result<String, PanelRefusal> {
        use crate::media::{MediaRequest, Unit};
        let steps = self.steps();
        let path = match req {
            MediaRequest::LoadCartridge(c) => Some(c.file.clone()),
            MediaRequest::Eject(Unit::Tape) => None,
            MediaRequest::Diskettes { .. } => return Err(PanelRefusal::Machine("this machine has no diskette magazine drive (a System/38's)".to_string())),
            _ => return Err(PanelRefusal::NoOpticalDrive),
        };
        let bus = self.m.processor_mut().bus_mut().ok_or(PanelRefusal::NoBus)?;
        bus.service.mount_tape(path.as_deref()).map_err(PanelRefusal::Machine)?;
        self.run.cartridge = path.clone();
        let line = match path {
            Some(p) => format!("tape: cartridge {} loaded into the MFIOP's tape unit ({})", p.display(), bus.service.tape_state().unwrap_or_default()),
            None => "tape: the cartridge is unloaded from the MFIOP's tape unit".to_string(),
        };
        // what the unit holds, in the session's media.current (as the RISC machine writes it on
        // every change): `solstice media status` and an operator waiting for the load read it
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
            answer.refused("the CISC machine writes snapshots; a problem package is not modelled on it yet");
        } else {
            // taken between laps: the lap ends at the next instruction
            self.run.save = Some(crate::snapshot::Request { answer: Some(answer), ..req });
            self.m.request_stop();
        }
    }

    /// The wait census (the stop dump's), from the running machine: into the trace and the
    /// answer; the run goes on.
    fn report(&mut self, what: Report, answer: crate::control::Answer) {
        let Report::Tasks = what;
        let steps = self.steps();
        let mut lines = vec![format!("-- WAIT CENSUS at step {steps} (asked on the control port; the run goes on)")];
        let cpu = self.m.processor();
        lines.extend(solstice_machine_impi::census(cpu.observer()).report(&cpu.cpu, &solstice_machine_impi::module_at));
        for l in &lines {
            self.run.chassis.session.say(l);
        }
        answer.done(&lines, solstice_formats::json::Object::new());
    }

    /// The 2617's cable to its wire, pulled out or plugged back in: the port finds the change at
    /// once and tells the system what it tells it of a link that went down or came back.
    fn link(&mut self, down: bool) -> Result<String, PanelRefusal> {
        let steps = self.steps();
        let cpu = self.m.processor_mut();
        let mut bus = cpu.take_bus().ok_or(PanelRefusal::NoBus)?;
        let outcome = match bus.lan.as_mut().map(|l| (l.plug.clone(), l)) {
            None => Err(PanelRefusal::Machine("this machine has no LAN IOP".to_string())),
            Some((None, _)) => Err(PanelRefusal::Machine("the 2617 has no wire ([lan] tap names none): there is no cable to pull".to_string())),
            Some((Some(plug), l)) => {
                let changed = if down { plug.pull("the cable is pulled (the operator)") } else { plug.plug_in() };
                l.watch_link(steps);
                Ok(match (down, changed) {
                    (true, true) => "the 2617's cable is pulled out of its wire: the link is down",
                    (true, false) => "the 2617's cable is out already",
                    (false, true) => "the 2617's cable is plugged back in: the link is up as the wire says",
                    (false, false) => "the 2617's cable is in already",
                }
                .to_string())
            }
        };
        bus.deliver_up(cpu, 0);
        cpu.put_bus(bus);
        outcome
    }

    fn stop(&mut self) -> String {
        self.run.stop(Class::Operator, crate::control::STOPPED.to_string());
        self.m.request_stop();
        "the machine stops cleanly and writes its STOP block".to_string()
    }
}

/// The run of the CISC machine `req` declares, in the open session `s`, the drives holding
/// `media`: power applied to its chassis (the control panel, the front panel and its port, the
/// drives, the console's listener), then the machine operated as every machine is
/// ([`crate::boot::operate`]), each IPL on the IMPI processor ([`Impi`]).  A boot's IPL type
/// is checked before power is applied; `plugin`'s at each power-on.
/// Power applied to the CISC machine's chassis: the boot's IPL type and media admitted, the
/// front panel, the battery clock, the drives and the console's TN5250 listener up.
pub(crate) fn power_up(req: &BootRequest, s: Session, media: Media) -> Result<Chassis, Ended> {
    let refuse = |s: Session, why: String| Err(Ended::refused(s, Refused(why)));
    if req.power_up == PowerUp::Ipl {
        if let Err(why) = performs(req.ipl.ipl_type, &media) {
            return refuse(s, why.at_boot());
        }
    }
    if media.disc.is_some() {
        return refuse(s, "--cdrom: the CISC machine has no optical drive".to_string());
    }
    let look = match ScreenText::from_profile(solstice_media::profile::default()) {
        Ok(look) => look,
        Err(e) => return refuse(s, e.0),
    };
    let mut chassis = Chassis::new(req.chassis.clone(), s, &req.origin, look);
    chassis.directory = req.machine.clone();
    // the processor meter counts the instructions executed from the start, none yet: the steps a
    // resumed machine restores are not what it counts, so it never reads them first
    chassis.counters.lock().unwrap_or_else(|e| e.into_inner()).executed = Some(0);
    chassis.service_processor().declare_panel(Some(req.ipl.keylock.code()), Some(req.ipl.ipl_type.code()));
    chassis.keep_panel();
    if let Err(why) = chassis.start_cisc(&req.ipl, media, req.panel) {
        return Err(chassis.refused(why));
    }
    if let Err(why) = start_console(&mut chassis) {
        return Err(chassis.refused(why));
    }
    if let Err(why) = start_twinax_terminals(&mut chassis) {
        return Err(chassis.refused(Refused(why)));
    }
    Ok(chassis)
}

/// The declaration of the twinax controller that runs its own code, with its displays' tables.
fn twinax_card_declaration(chassis: &Chassis) -> Option<(solstice_machine_impi::twinax_card::TwinaxCardDeclaration, Vec<crate::twinax_controller::Station>)> {
    use solstice_machine_impi::twinax_card::{StationDeclaration, TwinaxCardDeclaration};
    let t = chassis.config.twinax_controllers.first()?;
    let on_cable = || chassis.config.twinax_stations.iter().filter(|s| s.position == t.position);
    let on_card: Vec<crate::twinax_controller::Station> = on_cable().filter(|s| s.display().is_some()).cloned().collect();
    let printers = on_cable().filter_map(|s| s.printer().map(|model| solstice_machine_impi::twinax_card::PrinterDeclaration { port: s.port, address: s.address, model })).collect();
    let kind = config::CiscModel::of(&chassis.config.machine.model).and_then(config::CiscModel::twinax_card).unwrap_or(solstice_machine_impi::twinax_card::CardKind::C2661);
    // a display that is another program's (TWX1): its cable end listens on the station's port, on
    // each [listen] address, as a terminal listener does
    let link_at = |s: &crate::twinax_controller::Station| s.link.then(|| chassis.config.listen.addresses.iter().map(|a| std::net::SocketAddr::new(*a, s.listen_port)).collect());
    let stations = on_card.iter().filter_map(|s| s.display().map(|model| StationDeclaration { port: s.port, address: s.address, model, link: link_at(s) })).collect();
    Some((TwinaxCardDeclaration { kind, position: t.position, stations, printers }, on_card))
}

/// The terminals of the displays on a twinax controller that runs its own code: each display's
/// plain terminal.  They listen from the time
/// the machine is plugged in, as a display has power of its own: a terminal connected before
/// the power-on shows a display the controller has not yet polled.  Once per display per
/// process: an IPL calls this again and finds them served.
pub(crate) fn start_twinax_terminals(chassis: &mut Chassis) -> Result<(), String> {
    let Some((card, on_card)) = twinax_card_declaration(chassis) else { return Ok(()) };
    let t = chassis.config.twinax_controllers.first().expect("declared: the card's declaration came from it").clone();
    let keymap = match &t.keymap {
        crate::twinax_controller::Keymap::File(f) => {
            let base = chassis.config.path.as_deref().map(std::path::Path::new).and_then(std::path::Path::parent).unwrap_or(std::path::Path::new("."));
            crate::rawterm::Keymap::named(&base.join(f).to_string_lossy())
        }
        k => crate::rawterm::Keymap::named(k.name()),
    }
    .map_err(|e| format!("[twinax_controller.\"{}\"]: {e}", t.name()))?;
    for (s, d) in on_card.iter().zip(&card.stations) {
        if s.link {
            chassis.session.say(&format!("TWINAX| twinax display {}: another program's, at the cable (TWX1) on port {}", s.name(), s.listen_port));
            continue;
        }
        let listen: Vec<String> = s.endpoint(&chassis.config.listen.addresses).addresses.iter().map(|a| std::net::SocketAddr::new(*a, s.listen_port).to_string()).collect();
        let what = format!("twinax display {} ({}{})", s.name(), s.device(), if s.console() { ", the system console" } else { "" });
        // the front panel's fact: the console is this display's terminal, with its clients as
        // they come and go
        let console = s.console().then(|| {
            let (feed, port, device, addresses) = (chassis.feed.clone(), s.listen_port, s.device(), s.endpoint(&chassis.config.listen.addresses).addresses);
            let tell: crate::rawterm::ClientCount = std::sync::Arc::new(move |n| {
                feed.console_terminal(port, n, Some(&device), &addresses);
            });
            tell
        });
        let lines = crate::rawterm::serve_glass_once(d.glass_key(t.position), &what, &listen, &keymap, solstice_wsc::glass::shared(d.glass_key(t.position)), console)?;
        lines.iter().for_each(|l| chassis.session.say(&format!("TWINAX| {l}")));
    }
    Ok(())
}

/// The IMPI processor the run powers on, before its first IPL.
pub(crate) fn impi() -> impl crate::boot::Processor {
    Impi { reipl: None, snapshot_at: None, sp_storage: None, debugger: None, session: None }
}

/// The IMPI system processor as the run powers it on.  A power-on builds a fresh machine -- a
/// new processor and bus, the main store and the service processor's storage as the IML
/// hand-over places them -- of the IPL type the control panel holds, the tape unit holding
/// what the drive holds then; a re-IPL the system asked for builds its next IPL over what the
/// last one handed on.
struct Impi {
    /// What the IPL that asked the service processor for the next one hands on to it.
    reipl: Option<Reipl>,
    /// The step to take a snapshot at: the first power-on's, for it and its re-IPLs.
    snapshot_at: Option<Step>,
    /// The service processor's storage as the last power-off left it: the service processor
    /// stays up in standby, so the next power-on's IML writes over it, as on the RISC machine.
    sp_storage: Option<SpStorage>,
    /// The debugger, when attached: it outlives the processor (its listener, breakpoints and
    /// client stay across the IPLs of the run).
    debugger: Option<Box<solstice_machine_impi::Debugger>>,
    /// The session the debugger's `console.port` is named in, withdrawn when the run ends.
    session: Option<std::path::PathBuf>,
}

impl Drop for Impi {
    fn drop(&mut self) {
        if let Some(dir) = &self.session {
            added::withdraw(dir);
        }
    }
}

impl crate::boot::Processor for Impi {
    fn ipl(&mut self, chassis: &mut Chassis, req: &BootRequest, who: Asked, first: &mut Option<FirstIpl>) -> Ran {
        let media = chassis.drive.media.clone();
        self.session.get_or_insert_with(|| chassis.session.dir.clone());
        // what the IPL takes: the panel's selections (at the boot, the boot's own, with its notes)
        let selection = chassis.selection(who);
        let reipl = match (who, self.reipl.take()) {
            (Asked::System(_), Some(r)) => Some(r),
            _ => None,
        };
        // the IPL announced before it is built (a resume's is the state's): a re-IPL's type is
        // the one its parameters give
        if reipl.is_some() || !first.as_ref().is_some_and(|f| f.resume.is_some()) {
            let mut announced = selection.clone();
            if let Some(r) = &reipl {
                announced.ipl_type = next_type(chassis, r, selection.ipl_type);
                // the type the 2507's panel holds (the system wrote it there) is the control
                // panel's selection from here on: the front panel shows it, and the next
                // power-on takes it
                if chassis.card_2507.as_ref().is_some_and(|c| c.reset_pending()) && announced.ipl_type != selection.ipl_type {
                    chassis.service_processor().select_ipl_type(announced.ipl_type.code());
                    chassis.show_panel();
                }
            }
            chassis.announce_ipl(&announced, who);
        }
        let next = match reipl {
            Some(r) => Next::Reipl(r),
            None => {
                if who != Asked::Boot {
                    if let Err(why) = performs(selection.ipl_type, &media) {
                        return Ran::Refused(why.at_power_on());
                    }
                }
                let taken = first.take();
                // the panel's and the drives' standby guards end with the first power-on
                chassis.resume_pending = None;
                self.snapshot_at = taken.as_ref().and_then(|f| f.snapshot_at);
                match taken.and_then(|f| f.resume) {
                    Some(r) => Next::Resume(r),
                    None => Next::Boot { cartridge: media.cartridge.as_ref().map(|c| c.path().into()), sp_storage: self.sp_storage.take() },
                }
            }
        };
        let how = Laps { who, selection: &selection, at_power_off: req.at_power_off, snapshot_at: self.snapshot_at };
        let ipled = ipl(chassis, req, &media, next, how, &mut self.debugger);
        // the processor's power is gone: the panel's selections kept, the stations told, the
        // disk units' facts as the IPL let them go
        let ends = match &ipled {
            Ipled::Refused(_) => None,
            Ipled::Stop(_) => Some(Ends::Chassis),
            Ipled::Again(_) | Ipled::PowerOff { .. } | Ipled::Restart { .. } => Some(Ends::Ipl),
        };
        if let Some(ends) = ends {
            chassis.ipl_unpowered(ends);
            chassis.show_disks(&chassis.declared_disks());
        }
        match ipled {
            Ipled::Again(again) => {
                let asked = Asked::System(again.message);
                self.reipl = Some(again);
                Ran::Reipl(asked)
            }
            Ipled::PowerOff { sp_storage } => {
                self.snapshot_at = None;
                self.sp_storage = Some(sp_storage);
                Ran::PowerOff
            }
            Ipled::Restart { sp_storage } => {
                self.snapshot_at = None;
                self.sp_storage = Some(sp_storage);
                Ran::Reipl(Asked::Function03)
            }
            Ipled::Refused(why) => Ran::Refused(why),
            Ipled::Stop(stop) => Ran::Stopped(stop),
        }
    }
}

/// Why the CISC machine cannot perform an IPL of a type with what the drives hold.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum NotPerformed {
    /// It performs types D (the install tape), A and B (the load-source disk) only.
    Type(IplType),
    /// A type D reads the install tape, and the tape unit is empty.
    NoTape,
}

/// Whether the CISC machine performs an IPL of `ipl_type` with what the drives hold: a type D
/// reads the install tape, an A or a B the load-source disk.
fn performs(ipl_type: IplType, media: &Media) -> Result<(), NotPerformed> {
    match ipl_type {
        IplType::A | IplType::B => Ok(()),
        IplType::D if media.cartridge.is_some() => Ok(()),
        IplType::D => Err(NotPerformed::NoTape),
        t => Err(NotPerformed::Type(t)),
    }
}

impl NotPerformed {
    /// The refusal of the boot's `--ipl`.
    fn at_boot(self) -> String {
        match self {
            NotPerformed::Type(t) => format!(
                "--ipl {}: the CISC machine performs a type D IPL from its install tape, or an A or B IPL from the licensed internal code Restore LIC wrote on its load-source disk",
                t.letter()
            ),
            NotPerformed::NoTape => "--ipl D: the CISC machine's D IPL reads the V3R2 install tape -- name it with --tape TAP (a SIMH .tap of the tape's files)".to_string(),
        }
    }

    /// The refusal of the control panel's power on.
    fn at_power_on(self) -> Refused {
        Refused(match self {
            NotPerformed::Type(t) => format!(
                "an IPL type {}: the CISC machine performs a type D IPL from its install tape, or an A or B IPL from its load-source disk -- select one of them.",
                t.letter()
            ),
            NotPerformed::NoTape => "an IPL type D of the CISC machine reads its install tape, and the tape unit is empty -- load a cartridge \
             (`solstice media DIR --tape load PATH`) or select another IPL type."
                .to_string(),
        })
    }
}

/// How an IPL is run: who asked for it, the choices it takes, what a power-off of the system's
/// does (`at_power_off`), and the step to take a snapshot at.
struct Laps<'a> {
    who: Asked,
    selection: &'a crate::config::IplSelection,
    at_power_off: AtPowerOff,
    snapshot_at: Option<Step>,
}

/// The display stations' TN5250 listeners (`Chassis::listen`, the RISC machine's), each
/// station the model the chassis declares: the console's, the workstation function's one
/// display, gets the panels the operator log names.  A port this host cannot bind is refused
/// by name, as the RISC machine's is: a run with no console listener reaches Sign On
/// that no client can reach, and cannot be powered down from it.
pub(crate) fn start_console(chassis: &mut Chassis) -> Result<(), Refused> {
    let models: std::collections::BTreeMap<Lu, &'static solstice_devices::stations::StationModel> = chassis
        .config
        .sorted_stations()
        .into_iter()
        .filter(|st| st.output.is_none())
        .map(|st| (st.lu(), solstice_devices::stations::lookup(&st.ccin, &st.model).unwrap_or(solstice_devices::stations::DEFAULT)))
        .collect();
    chassis.listen(&models)?;
    for con in chassis.consoles.values_mut() {
        match (&con.link, con.listen.as_ref().map(|l| l.port)) {
            (Some(_), Some(port)) => chassis.session.say(&format!("CONSOLE| TN5250 listener for {} on port {port}", con.name)),
            _ => chassis.session.say(&format!("CONSOLE| no TN5250 listener declared for {}", con.name)),
        }
        if con.primary {
            // the panels the operator log names (RISC's console's): the console's own, unnamed
            con.panels = ScreenText::from_profile(solstice_media::profile::default())
                .ok()
                .map(|look| ConsolePanels::new(look, chassis.session.t0, None, chassis.config.log.show_hidden_input));
        }
    }
    Ok(())
}

/// Which IPL the machine performs next.
enum Next {
    /// The boot's, or the control panel's power on: its type, keylock and cartridge, and the
    /// service processor's storage as the last power-off left it (none at the first power-on).
    Boot { cartridge: Option<std::path::PathBuf>, sp_storage: Option<SpStorage> },
    /// The one the system asked the service processor for.
    Reipl(Reipl),
    /// None: the machine a snapshot saved runs on (`boot --resume`), rebuilt as this IPL's.
    Resume(crate::snapshot::Resume),
}

/// What a re-IPL takes over from the IPL that asked for it.
struct Reipl {
    /// The step the request came at, the steps retired by then.
    step: u64,
    /// The message the system asked with.
    message: crate::system::IplMessage,
    /// The service processor's storage as the system left it (0x0E00 the staged IPL parameters).
    sp_storage: SpStorage,
    /// The cartridge in the tape unit.
    cartridge: Option<std::path::PathBuf>,
}

/// How an IPL ended: the run stops, the system asked for the next IPL, the system removed the
/// processor's power and the run stands by (the service processor keeps its storage), or the IPL
/// could not be built and the run stands by.
enum Ipled {
    Stop(StopInfo),
    Again(Reipl),
    PowerOff { sp_storage: SpStorage },
    /// The control panel's function 03: the next IPL is of the panel's type, over the service
    /// processor's storage as this one left it.
    Restart { sp_storage: SpStorage },
    Refused(Refused),
}

/// Where the service processor takes a re-IPL's parameters from, by the message the system
/// asked with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ReiplParameters {
    /// The directed programmed IPL (0x14e, the end of Restore LIC): the block the system staged
    /// at SP 0x0E00 becomes the IPL parameters at 0x0A80, and its side the IPL's type.
    Staged,
    /// Any other request (a programmed IPL, PWRDWNSYS RESTART(*YES)): the system stages nothing,
    /// so the next IPL is of the type the control panel holds (the system's last IPL type write),
    /// the service processor's storage as the system left it with this IPL's IML fields over
    /// it, as at the control panel's function 03.
    Panel,
}

impl ReiplParameters {
    fn of(message: crate::system::IplMessage) -> ReiplParameters {
        match message {
            crate::system::IplMessage::Directed => ReiplParameters::Staged,
            _ => ReiplParameters::Panel,
        }
    }

    /// The trace's words for where the next IPL's parameters come from.
    fn says(self) -> &'static str {
        match self {
            ReiplParameters::Staged => "the IPL parameters it staged at SP 0x0E00 become the next IPL's (0x0A80)",
            ReiplParameters::Panel => "the next IPL is of the type the control panel holds, the service processor's IPL parameters its own",
        }
    }
}

/// The type of the re-IPL `r`: when the 2507 on its own code reset the processor, the type its
/// panel holds (the system set it there before it asked; the card performs that IPL), else
/// [`reipl_type`]'s.
fn next_type(chassis: &Chassis, r: &Reipl, panel: IplType) -> IplType {
    match chassis.card_2507.as_ref().filter(|c| c.reset_pending()) {
        Some(c) => IplType::from_code(c.held_ipl_type()),
        None => reipl_type(r.message, &r.sp_storage, panel),
    }
}

/// The type of a re-IPL the system asked for with `message`: the side of the block it staged in
/// the service processor's storage `sp`, or the control panel's `panel`.
fn reipl_type(message: crate::system::IplMessage, sp: &SpStorage, panel: IplType) -> IplType {
    match ReiplParameters::of(message) {
        ReiplParameters::Staged => staged_type(sp),
        ReiplParameters::Panel => panel,
    }
}

/// The copy of the licensed internal code an IPL of type `t` loads from the disk: B's is the
/// B side, every other type's the A side.
fn disk_side(t: IplType) -> solstice_environment::cisc::Side {
    if t == IplType::B {
        solstice_environment::cisc::Side::B
    } else {
        solstice_environment::cisc::Side::A
    }
}

/// The IPL parameters of a directed re-IPL of type `t`: the block the system staged at SP
/// 0x0E00 becomes the one at 0x0A80, and the service processor's own statement of the type
/// goes over its +16 (the system stages a side, at +0A; the type of the IPL is the service
/// processor's to say, as at every other IPL).  The staged block, for the trace.
fn take_staged_parameters(sp: &mut SpStorage, t: IplType) -> Vec<u8> {
    let staged = sp.field(STAGED_IPL_PARAMETERS).to_vec();
    sp.set(IPL_PARAMETERS, &staged);
    sp.set(IPL_TYPE_PARAMETER, &[t.code()]);
    staged
}

/// The type of the re-IPL the system staged in the service processor's storage `sp`: 0x0A8A bit
/// 15 = side B (the SAU stages side A); always from the disk.
fn staged_type(sp: &SpStorage) -> IplType {
    if sp.field(STAGED_IPL_PARAMETERS)[0x0A] & 0x80 != 0 {
        IplType::B
    } else {
        IplType::A
    }
}

/// Where VLIC stages the next IPL's parameters (the licensed internal code's SP I/O: bus command 03
/// to SP 0x0E00, 0x40 bytes in the SP 0x0A80 layout) and where the SP keeps the current ones.
pub const STAGED_IPL_PARAMETERS: SpField = SpField::new(0x0E00, 0x40);
pub const IPL_PARAMETERS: SpField = SpField::new(0x0A80, 0x40);
/// IPL parameters +16: the type of this IPL, 0 A, 1 B, 2 C, 3 D (`solstice_environment::cisc::IPL_TYPE_PARAMETER`).
pub const IPL_TYPE_PARAMETER: SpField = SpField::new(solstice_environment::cisc::IPL_TYPE_PARAMETER as usize, 1);
/// IPL parameters +20: the load-source IOP's card type.
pub const LOAD_SOURCE_CARD_TYPE: SpField = SpField::new(0x0AA0, 2);
/// IPL parameters +24: the system-package byte read by V3R2 `#BMKERNR` (`96.045`, classifier
/// `+0x147A`, helper `+0x1780`) for `9152`/`9153`/`917A..917E` MFIOPs (`0x70` for 9404-200).
pub const IPL_SYSTEM_PACKAGE: SpField = SpField::new(0x0AA4, 1);

/// Seed the SP IPL parameters the MFIOP card type and chassis model declare:
/// - `SP 0x0AA0` (`LOAD_SOURCE_CARD_TYPE`): the MFIOP's 16-bit card type (`2642`, `9146`, `917B`, ...).
/// - `SP 0x0AA4` (`IPL_SYSTEM_PACKAGE`): the model's system-package byte where required by
///   V3R2 `#BMKERNR` (`96.045`, helper `+0x1780`: high nibble `0x70`/`0xB0` ORs bit `0x01` into
///   `#RTVCA+0x164` for `917B` on the 9404-200, letting Restore LIC recognize feature `2030`
///   without requesting a model-unique LIC tape).
/// - `SP 0x0AC0` (`SP_AREA_DIRECTORY`): published on initial boot for 91xx/2615 MFIOPs so
///   multi-word SRCs land at `0x0E80` rather than `0x0000`.
fn seed_ipl_parameters(chassis: &mut Chassis, bus: &mut CiscBus, iop_ccin: &str, publish_directory: bool) {
    if let Ok(t) = u16::from_str_radix(iop_ccin, 16) {
        bus.service.set_storage_field(LOAD_SOURCE_CARD_TYPE, &t.to_be_bytes());
        chassis.session.say(&format!("SP| IPL parameters +20 (SP 0x0AA0) = {t:04X}: the MFIOP's card type (the {}'s)", chassis.config.machine.model));
        if let Some(pkg) = config::CiscModel::of(&chassis.config.machine.model).and_then(config::CiscModel::sp_ipl_system_package) {
            bus.service.set_storage_field(IPL_SYSTEM_PACKAGE, &[pkg]);
            chassis.session.say(&format!("SP| IPL parameters +24 (SP 0x0AA4) = {pkg:02X}: the system package (the {}'s)", chassis.config.machine.model));
        }
        if publish_directory {
            if let Some(d) = solstice_machine_impi::sp::sp_area_directory(t) {
                bus.service.set_storage_field(solstice_machine_impi::sp::SP_AREA_DIRECTORY, &d);
                chassis.session.say(&format!("SP| SP area directory (SP 0x0AC0) published for card type {t:04X}: SRC words at 0x0E80, IPL request area at 0x1100"));
            }
        }
    }
}

/// The run's configuration banner line naming the CISC machine type and model.
fn banner_machine_line(model: &str) -> String {
    format!(
        "machine: CISC -- a {} {} on the IMPI system processor (solstice-cpu-impi), its bus the CISC bridge (solstice-machine-impi)",
        config::cisc_machine_type(model),
        model.trim()
    )
}

/// The run's configuration banner, the IML hand-over's lines, the bridge's.
fn banner(chassis: &mut Chassis, selection: &crate::config::IplSelection, media: &Media, placement: &CiscPlacement, mfiop: Option<&str>) {
    let machine = banner_machine_line(&chassis.config.machine.model);
    let boot = selection.banner_lines(media, solstice_devices::UnitKind::Tape, "boot:    ");
    let mut rest: Vec<String> = mfiop.map(str::to_string).into_iter().collect();
    rest.extend(placement.lines.iter().cloned());
    rest.extend(solstice_machine_impi::not_risc().iter().map(|(what, why)| format!("BRIDGE| not RISC: {what} -- {why}")));
    chassis.banner(vec![machine], boot, rest);
}

/// Which system record the machine keeps names a machine type but no model (four zero bytes),
/// `None` when neither does: the 2507's (bank 2 of its nonvolatile storage, a B10 on the card's
/// own code), else the service processor's (the system VPD at SP 0x0A18 its store keeps).  The
/// licensed internal code writes that record with the model it finds at system VPD +1EC, and
/// records the same model with the disk configuration; a system installed before the hand-over
/// wrote the model there recorded zeros in both.  A record never written (a new machine) names
/// no machine type either, so it is not taken for one.
fn record_without_model(chassis: &Chassis) -> Option<&'static str> {
    store_path(chassis)?;
    if let Ok(copy) = std::fs::read(crate::assets::mfiop_nvram(&chassis.session.machine)) {
        let (machine_type, model) = solstice_machine_impi::mfiop_2507::kept_type_and_model(&copy)?;
        return names_type_but_no_model(&machine_type, &model).then_some("the 2507's system record");
    }
    let area = crate::chassis::read_system_vpd(&store_path(chassis)?, solstice_machine_impi::sp::SYSTEM_VPD.len).ok()??;
    kept_vpd_names_no_model(&area).then_some("the service processor's kept system VPD")
}

/// Whether the system VPD area the SP keeps (SP 0x0A18..) names the machine type at SP 0x0A31
/// but no model at SP 0x0A35.
fn kept_vpd_names_no_model(area: &[u8]) -> bool {
    use solstice_machine_impi::sp::{SYSTEM_MODEL, SYSTEM_TYPE, SYSTEM_VPD};
    let field = |f: solstice_machine_impi::sp::SpField| area.get(f.at - SYSTEM_VPD.at..f.at - SYSTEM_VPD.at + f.len);
    matches!((field(SYSTEM_TYPE), field(SYSTEM_MODEL)), (Some(t), Some(m)) if names_type_but_no_model(t, m))
}

fn names_type_but_no_model(machine_type: &[u8], model: &[u8]) -> bool {
    machine_type.iter().any(|b| *b != 0) && model.iter().all(|b| *b == 0)
}

/// The system VPD the hand-over leaves for the chassis: the chassis's model and processor feature
/// (the MULIC piece is probably the feature: the model table's row), its control-store load
/// id (`818000E1` by default, or the model's declared load id such as `81740110` on B10 or
/// `84800030` on 9404-200), and any distinct lookup/processor pseudomodel (`"00B"` + extended
/// `818002F1` model-feature table on 9404-200).
pub(crate) fn system_vpd(c: &config::ChassisConfig) -> solstice_machine_impi::SystemVpd {
    let mut v = solstice_machine_impi::SystemVpd::new(c.machine.model.trim(), &c.machine.feature);
    // what the model declares otherwise than the VPD's own values (`CiscModel`)
    if let Some(model) = config::CiscModel::of(&c.machine.model) {
        v.processor_model = model.model_in_processor_entry();
        if let Some(lid) = model.control_store_load() {
            v = v.with_cs_lid(lid);
        }
        if let Some(pseudo) = model.pseudomodel() {
            v = v.with_pseudomodel(pseudo).with_processor_pseudomodel(pseudo).with_extended_model_table(true);
        }
    }
    v
}

/// A unit's serial at this IPL: every unit its own, traced to the machine's
/// (`mfiop::unit_serial`: A0 the card, C0 the console, Dn disk unit n, E0 the tape), derived
/// from the serial the store keeps; a unit the chassis declares a serial of other than the
/// built-in one keeps it, and so does every unit of a machine with no serial of that form.
fn unit_serial_at_ipl(system_serial: Option<&str>, declared: &str, builtin: &str, code: &str) -> String {
    match system_serial {
        Some(s) if declared == builtin => solstice_machine_impi::mfiop::unit_serial(s, code).unwrap_or_else(|| declared.to_string()),
        _ => declared.to_string(),
    }
}

/// The MFIOP's tape unit from the chassis declaration, at the model's MFIOP tape bus position
/// ([`config::cisc_tape_position`]), with a unit serial left at the built-in default derived from
/// `system_serial` (role E0).
fn mfiop_tape(c: &config::ChassisConfig, cartridge: Option<PathBuf>, system_serial: Option<&str>) -> Option<solstice_machine_impi::mfiop::TapeUnit> {
    use solstice_machine_impi::mfiop::{Part, TapeUnit};
    let builtin_serial = config::CiscModel::of(&c.machine.model).map_or(config::CISC_TAPE.2, |m| m.tape().2);
    c.tape.as_ref().map(|t| TapeUnit {
        part: Part::new(&t.ccin.to_string(), &t.model),
        serial: unit_serial_at_ipl(system_serial, &t.serial, builtin_serial, "E0"),
        cartridge,
        position: config::cisc_tape_position(&c.machine.model),
    })
}

/// The MFIOP's disk units, every `[disk_unit.N]` the chassis declares, each over its image
/// (`images`, the chassis's in declaration order) at its position N (the key `NN 000000`), the
/// declared load source flagged.  A unit serial left at the built-in default is made from the
/// machine's (`system_serial`, role Dn).
fn mfiop_disks(c: &config::ChassisConfig, images: &crate::assets::DiskSet<crate::assets::DiskImage>, system_serial: Option<&str>) -> Vec<solstice_machine_impi::mfiop::DiskUnit> {
    use solstice_machine_impi::mfiop::{DiskUnit, Part, DISK_POSITION};
    c.disk_units
        .iter()
        .enumerate()
        .map(|(n, d)| DiskUnit {
            part: Part::new(&d.part.ccin.to_string(), &d.part.model),
            serial: unit_serial_at_ipl(system_serial, &d.part.serial, config::CISC_DISK.2, &format!("D{:X}", d.number.min(15))),
            image: images.units.iter().find(|i| i.index == n).map(|i| i.image.clone().into()),
            sectors: crate::dasd::cisc_geometry(&d.unit()).map_or(0, |g| g.sectors),
            // its position: the chassis's [disk_unit.N]
            position: Some(d.number).filter(|n| (1..=0x7E).contains(n)).map_or(DISK_POSITION, |n| n as u8),
            load_source: d.load_source,
        })
        .collect()
}

/// The load source's licensed internal code level: the halfword at +0x1CE of its DASD unit
/// descriptor (sector 0x20, after the sector's 8-byte header), read through `Store`, since a
/// qcow2 image's file bytes are not the disk's.  V2R1 is 0443, V2R2 0665, V2R3 0766, V3R2 0A69.
fn lic_level(image: &Path) -> std::io::Result<u16> {
    let mut b = [0u8; 520];
    solstice_devices::dasd::Store::open_read_only(image)?.read_at(0x20 * 520, &mut b)?;
    Ok(u16::from_be_bytes([b[8 + 0x1CE], b[8 + 0x1CF]]))
}

/// Whether the licensed internal code being loaded is OS/400 V1's, whose forms the processor
/// must be told before it runs: frame words that are primary-directory offsets
/// (`FrameWord::DirectoryOffset`), HWA's I/O form asked with bit 0x80 alone (`HwaIo::Bit80`,
/// which also makes HWA 32 store word 2), EPDE freeing a valid V=R entry, the synchronous bus
/// operation enabling task dispatching, the System/38's holds, CAT+0x4A naming the current TDE
/// by its enqueued address, a TI's code at machine check log +0x22 and FRAT entries 10 bytes
/// apart; and the bus must be
/// told that command 82 is a message and that request messages are contiguous in real
/// storage.  The year its nucleus modules were built says so: V1R1's are built 88; 87 and 89
/// (V1R2's) are taken as V1 too, not measured.  V2R1's are built 91.  A
/// nucleus built 90 (V1R3's, by its date) takes neither V1's forms nor V2R1's: no such nucleus
/// has been read, so nothing says which it should take, and the IPL's log line gives the year.
/// A nucleus with no stamp is not V1's.
fn v1_forms(built: Option<u8>) -> bool {
    matches!(built, Some(87..=89))
}

/// Whether the licensed internal code on the load source is V2R1's or V2R2's, whose forms the
/// processor must be told before it runs: holds counted in the halfword at TDE+96
/// (`HoldLayout::V2R1`; the hold-record area cannot tell it from V2R3's word at TDE+B8) and
/// FRAT entries 10 bytes apart (`FratEntry::Ten`, SC21-9037-03 p.10-222/223).  The LIC level
/// says so (0443, 0665); the first IPL of a fresh install reads level 0, since that IPL writes
/// the unit descriptor later, and the year its nucleus modules were built decides instead (91
/// V2R1, 92 V2R2; V2R3's are 93, V3R2's 96).  Never with V1's forms: a V1 nucleus is being
/// loaded whatever level the load source holds (an install over an older system reads the
/// level that system left), so its build year decides before the level does.
fn v2r1_forms(level: Option<u16>, built: Option<u8>) -> bool {
    !v1_forms(built) && (matches!(level, Some(0x0443 | 0x0665)) || matches!(built, Some(91 | 92)))
}

/// The IPL: the hand-over placed, the machine built and run to its stop, to the system's
/// request for the next IPL, or (standing by at the power-off) to the system's power-off.
/// The LAN IOP's port the chassis declares (`[lan] type = "2617-001"`, or OS/400 V2's
/// "2625-001"): the card, its station address and its LAP media byte; `None` when the chassis
/// declares no `[lan]`.
fn lan_port(chassis: &mut Chassis) -> Result<Option<solstice_machine_impi::mfiop::LanPort>, String> {
    let Some(l) = chassis.config.lan.clone() else { return Ok(None) };
    let unique_id = store_path(chassis).and_then(|p| crate::chassis::read_nv(&p).ok()).and_then(|r| crate::chassis::unique_id_of(&r));
    let (mac, how) = crate::ethernet::adapter_mac(l.mac.as_ref(), unique_id).map_err(|e| e.0)?;
    let card = l.lan_iop().unwrap_or_default();
    chassis.session.say(&format!("LAN| the {} LAN IOP at card {}: MAC {mac} ({how}), LAP media byte {:#04x} (declared)", card.name(), solstice_machine_impi::mfiop::LAN_CARD, solstice_machine_impi::mfiop::LAN_MEDIA_BYTE.value()));
    // the processor's instructions a guest second: 1 µs each, unless `[clock] rate` sets the
    // instruction clock's
    let steps_per_second = if chassis.config.clock.source != crate::config::ClockSource::Host && chassis.config.declared.contains("clock.rate") {
        chassis.config.clock.rate as u64
    } else {
        solstice_cpu_impi::system::InsnClock::DEFAULT_RATE
    };
    // `[lan] code = "own"`: the card runs its own code, from the ROM `init --lan-code-from` put
    // in the machine's storage
    let rom = match l.code {
        crate::config::LanCode::StandIn => None,
        crate::config::LanCode::Own => {
            let path = crate::assets::lan_rom(&chassis.session.machine);
            let rom = std::fs::read(&path).map_err(|e| match e.kind() {
                std::io::ErrorKind::NotFound => format!(
                    "[lan] code = \"own\": the 2617's ROM is not in the machine's storage ({}): `{} init DIR --lan-code-from TAP --force` takes it from the V3R2 install tape, or set code = \"stand-in\"",
                    path.display(),
                    crate::config::PROGRAM
                ),
                _ => format!("{}: {e}", path.display()),
            })?;
            chassis.session.say(&format!("LAN| the 2617 runs its own code ([lan] code = \"own\"): its ROM is {} ({} bytes)", path.display(), rom.len()));
            Some(rom)
        }
    };
    Ok(Some(solstice_machine_impi::mfiop::LanPort { mac: mac.0, media: solstice_machine_impi::mfiop::LAN_MEDIA_BYTE.value(), steps_per_second, card, rom }))
}

fn ipl(chassis: &mut Chassis, req: &BootRequest, media: &Media, next: Next, how: Laps<'_>, debugger: &mut Option<Box<solstice_machine_impi::Debugger>>) -> Ipled {
    // how the model presents its main store (validated when the chassis was read)
    let m = &chassis.config.machine;
    let Some(cards) = crate::config::CiscModel::of(&m.model).and_then(|k| k.main_store_cards(m.main_store)) else {
        return Ipled::Stop(StopInfo::of(Class::Emulator, &format!("solstice: [machine] main_store = {} MB: the {} cannot present it", m.main_store, m.model)));
    };
    let main_store = cards.bytes();
    let disks = crate::assets::dasd_image_paths(&chassis.config, &chassis.session.machine);
    let (cartridge, reipl, resume, kept_sp) = match next {
        Next::Boot { cartridge, sp_storage } => (cartridge, None, None, sp_storage),
        Next::Reipl(r) => (r.cartridge.clone(), Some(r), None, None),
        Next::Resume(r) => (media.cartridge.as_ref().map(|c| c.path().into()), None, Some(r), None),
    };
    // a resume: the state read whole before anything is built (a state that does not parse
    // is refused before the machine is)
    let parsed = match resume.as_ref().map(|r| solstice_formats::state::Parsed::parse(&r.state)) {
        Some(Ok(p)) => Some(p),
        Some(Err(e)) => return Ipled::Stop(StopInfo::of(Class::Emulator, &format!("solstice: the snapshot's state: {e}"))),
        None => None,
    };
    // the IPL's type: the boot's or the control panel's; a directed re-IPL's from the
    // parameters VLIC staged (0x0A8A bit 15 = side B; the SAU stages side A) -- always from the
    // disk
    let ipl_type = match &reipl {
        None => how.selection.ipl_type,
        Some(r) => next_type(chassis, r, how.selection.ipl_type),
    };
    // a B10's 2507: its own code, or the stand-ins (`[mfiop] code`); its own code performs a
    // power-on's IPL of the panel's default type only
    let (card_images, mfiop_line) = match card_2507::code(chassis) {
        Ok(Some((images, line))) => (images, Some(line)),
        Ok(None) => (None, None),
        Err(e) => return Ipled::Stop(StopInfo::of(Class::Emulator, &format!("solstice: {e}"))),
    };
    if card_images.is_some() {
        let card_reset = chassis.card_2507.as_ref().is_some_and(|c| c.reset_pending());
        let refused = if resume.is_some() || (reipl.is_some() && !card_reset) {
            Err("not yet on the card's own code: an IPL the system asked for that the card did not start, or a resumed state -- [mfiop] code = \"stand-in\"".to_string())
        } else {
            card_2507::performs(ipl_type, how.selection.keylock)
        };
        if let Err(e) = refused {
            return Ipled::Stop(StopInfo::of(Class::Emulator, &format!("solstice: the 2507: {e}")));
        }
    }
    // D: the IML loads from the cartridge's QFILEIML; A/B: from the load-source disk's IPL
    // directory (the disk Restore LIC wrote; the placement deduced: CiscPlacement::from_disk)
    let mut vpd = system_vpd(&chassis.config);
    if let Some(record) = record_without_model(chassis) {
        vpd = vpd.without_model_at_1ec();
        if reipl.is_none() {
            chassis.session.say(&format!(
                "SP| {record} names the machine type but no model: the system was installed while the hand-over wrote no model at system VPD +1EC, so +1EC stays as the IML left it (the disk configuration recorded it so; a model there would stop the IPL at A600 5090)"
            ));
        }
    }
    let placed = match (ipl_type, cartridge.as_deref(), disks.load_source_unit()) {
        (IplType::D, Some(c), _) => CiscPlacement::from_cartridge(c, cards, &vpd).map_err(|e| e.to_string()),
        (t, _, Some(d)) => CiscPlacement::from_disk(Path::new(&d.image), cards, &vpd, disk_side(t), t.code()).map_err(|e| e.to_string()),
        _ => Err("the machine declares no load-source disk to IPL from".to_string()),
    };
    let placement = match placed {
        Ok(p) => p,
        // a run that stands by refuses the IPL and stays up; a boot ends
        Err(e) if how.at_power_off == AtPowerOff::Standby => return Ipled::Refused(Refused(format!("the IML hand-over: {e}"))),
        Err(e) => return Ipled::Stop(StopInfo::of(Class::Emulator, &format!("solstice: the IML hand-over: {e}"))),
    };
    if reipl.is_none() {
        banner(chassis, how.selection, media, &placement, mfiop_line.as_deref());
        if let Some(d) = disks.load_source_unit() {
            match solstice_media::cisc_factory::describe(Path::new(&d.image)) {
                Ok(Some(lines)) => lines.iter().for_each(|l| chassis.session.say(&format!("FACTORY| the load source's {l}"))),
                Ok(None) => chassis.session.say("FACTORY| the load source carries no DASD unit descriptor at sector 0x20: Restore LIC takes it for a blank disk"),
                Err(e) => chassis.session.say(&format!("FACTORY| the load source could not be read: {e}")),
            }
        }
    } else {
        for l in &placement.lines {
            chassis.session.say(l);
        }
    }
    let system_serial = store_path(chassis).and_then(|p| crate::chassis::read_serial(&p).ok().flatten());
    use solstice_machine_impi::mfiop::{Function, LoadSource, Part, Printer};
    let model = config::CiscModel::of(&chassis.config.machine.model).unwrap_or(config::CiscModel::DEFAULT);
    let decl = MfiopDeclaration {
        function: Function::Mfiop,
        // the MFIOP's own card type, the model's: the system builds no resource block for an
        // IOP without one
        iop: Part::new(model.mfiop().0, model.mfiop().1),
        tape: mfiop_tape(&chassis.config, cartridge.clone(), system_serial.as_deref()),
        disks: mfiop_disks(&chassis.config, &disks, system_serial.as_deref()),
        console: chassis.config.stations.iter().find(|s| s.console() && !s.printer()).map(|s| Part::new(&s.ccin, &s.model)),
        // the workstation function's own type: the model's
        workstation: Part::new(model.workstation().0, model.workstation().1),
        // the twinax printers, each at its port and switch setting
        printers: chassis
            .config
            .sorted_stations()
            .into_iter()
            .filter(|s| s.printer())
            .map(|s| Printer { port: s.address.port(), switch: s.address.switch(), part: Part::new(&s.ccin, &s.model) })
            .collect(),
        load_source: if ipl_type == IplType::D { LoadSource::Tape } else { LoadSource::Disk },
        // the card's and the console's serials from the machine's (init's, in the store)
        card_serial: system_serial.as_deref().and_then(|s| solstice_machine_impi::mfiop::unit_serial(s, "A0")),
        console_serial: system_serial.as_deref().and_then(|s| solstice_machine_impi::mfiop::unit_serial(s, "C0")),
        // the 2617 LAN IOP: its station address `[lan] mac`, else the system unique ID's, else
        // the default (as the RISC port's)
        lan: match lan_port(chassis) {
            Ok(p) => p,
            Err(e) => return Ipled::Stop(StopInfo::of(Class::Emulator, &format!("solstice: the 2617 LAN IOP: {e}"))),
        },
    };
    // The SP's battery clock: resource management's initialization reads it with SP function
    // 0x40 and converts it to the time of day; without one the read is
    // declined and VLIC's date conversion never ends.  `[clock] tod_start` as for the RISC
    // machines (default: the host's clock): with `service_processor_ticks`, each read and
    // write (0x41) asks the run's battery clock, which tracks the host's clock plus the offset
    // the system's last write set, kept across IPLs and runs; under a pinned tod_start it
    // answers the pin plus this IPL's own writes.
    let tracks_wall = chassis.config.clock.tod_start == crate::config::TodStart::Host;
    let (battery, battery_fields) = match crate::clock::tod_start(chassis.config.clock.tod_start.text(), crate::clock::host_now()) {
        Ok((units, why)) => {
            let offset = if tracks_wall { chassis.battery_offset } else { 0 };
            let f = crate::service_processor::fields(crate::clock::tod_moment(units as i128 + offset));
            chassis.sp.lock().unwrap_or_else(|e| e.into_inner()).set_clock(Some(f));
            if reipl.is_none() {
                chassis.session.say(&format!(
                    "SP| the battery clock reads {:04}-{:02}-{:02} {:02}:{:02}:{:02} ({why})",
                    f.year, f.month, f.day, f.hour, f.minute, f.second
                ));
            }
            (chassis.battery(units, 0), f)
        }
        Err(e) => return Ipled::Stop(StopInfo::of(Class::Emulator, &format!("solstice: the clock's start: {e}"))),
    };
    // the 2507 on its own code holds the disk images and the cartridge: the stand-in it
    // replaces is built without them
    let mut card = None;
    let mut decl = decl;
    if let Some(images) = &card_images {
        let parked = chassis.panel_2507.take();
        let built = match chassis.card_2507.take() {
            Some(c) => Ok((c, Vec::new(), Vec::new())),
            None => {
                // the card's nonvolatile storage beside the disks (when the machine keeps its
                // store), its records from the machine's serial and model; its clock the
                // battery clock's
                let nvram = store_path(chassis).map(|_| crate::assets::mfiop_nvram(&chassis.session.machine));
                let serial = system_serial.as_deref().and_then(solstice_machine_impi::sp::packed_system_serial);
                let panel_memory = store_path(chassis).map(|_| crate::assets::panel_memory(&chassis.session.machine));
                let kept = card_2507::Kept { nvram: nvram.as_deref(), serial, model: &chassis.config.machine.model, clock: battery_fields, panel_memory: panel_memory.as_deref() };
                let (speed, far) = (card_2507::line_speed(chassis), card_2507::line(chassis));
                card_2507::card(images, &decl.disks, cartridge.as_deref(), &kept, parked.as_deref()).and_then(|(mut c, mut l)| {
                    let (mut ends, banner) = crate::meridian::attach(chassis)?;
                    l.push(card_2507::fit_line(&mut c, speed, far, ends.remove("mfiop"))?);
                    Ok((Box::new(c), l, banner))
                })
            }
        };
        match built {
            Ok((c, lines, banner)) => {
                lines.iter().for_each(|l| chassis.session.say(l));
                crate::meridian::say_banner(chassis, &banner);
                card = Some(c);
            }
            Err(e) => return Ipled::Stop(StopInfo::of(Class::Emulator, &format!("solstice: the 2507: {e}"))),
        }
        decl.disks = card_2507::without_images(&decl.disks);
        if let Some(t) = decl.tape.as_mut() {
            t.cartridge = None;
        }
    }
    let sp: Arc<Mutex<solstice_sp::ServiceProcessor>> = chassis.sp.clone();
    let pokes = placement.sp_storage();
    let mut bus = match CiscBus::new(sp, pokes, &decl, chassis.config.log.sp_trace) {
        Ok(b) => b,
        Err(e) => return Ipled::Stop(StopInfo::of(Class::Emulator, &format!("solstice: the MFIOP's units: {e}"))),
    };
    bus.service.attach_battery(crate::service_processor::handle(&battery));
    // the 2617's wire: the host's, chosen as for the RISC port (`EthernetConfig::open_wire`):
    // a TAP interface (Linux; Windows' mode interfaces), vmnet in the declared mode (macOS), or
    // none; its frames read on the reader's thread and taken when the bus looks.  The port
    // holds the TAP interface's descriptor; the interface itself names the wire in the fact.
    let ethernet = chassis.config.lan.as_ref().map(|l| crate::bus::EthernetConfig::of(Some(l), chassis.session.machine.clone()));
    let mut lan_fact = None;
    if let (Some(l), Some(e)) = (bus.lan.as_mut(), ethernet.as_ref()) {
        let mac = l.acme.as_ref().map(|p| p.adapter_mac).unwrap_or_default();
        let address = format!("MAC {}", crate::ethernet::Mac(mac));
        let mut host = match e.open_wire(&address, Arc::new(|| {})) {
            Ok(h) => h,
            Err(why) => return Ipled::Stop(StopInfo::of(Class::Emulator, &format!("solstice: the 2617's wire: {why}"))),
        };
        for n in &host.notes {
            if let Some(w) = n.strip_prefix("WARNING: ") {
                chassis.session.event(Step(0), "WARNING", &format!("the 2617: {w}"), None, "machine");
            }
            chassis.session.say(&format!("LAN| the 2617: {n}"));
        }
        if let Some(p) = host.port.take() {
            l.attach_wire(p);
        }
        let held_tap = host.tap.take();
        // the 2617's chassis fact, as the RISC bus seeds its port's: its wire, its address, the
        // link as the host reports it
        lan_fact = Some(crate::bus::LanFact {
            tap: host.label(e, held_tap.as_ref()),
            mac: crate::ethernet::Mac(mac),
            link: if host.up(e, held_tap.as_ref()) { crate::bus::Link::Up } else { crate::bus::Link::Down },
            adapter: crate::bus::Adapter::Working,
            wire: crate::bus::WireReader::Reading,
        });
    }
    if let Some(f) = &lan_fact {
        f.publish(&chassis.feed);
    }
    let lan_trace = chassis.config.log.lan_trace;
    let twinax_trace = chassis.config.log.twinax_trace;
    // a twinax controller that runs its own code, in its card position, its displays each on a
    // terminal of its own
    if let Some((card, _)) = twinax_card_declaration(chassis) {
        if let Err(e) = start_twinax_terminals(chassis) {
            return Ipled::Stop(StopInfo::of(Class::Emulator, &format!("solstice: {e}")));
        }
        bus = bus.with_twinax_card(&card);
    }
    if let (Some(kept), None) = (kept_sp, &card) {
        // a power-on after the system's power-off: the service processor was up in standby, so
        // its storage is as the system left it, and this IML writes its parts over it
        bus.service.resume_storage(kept);
        if let Err(e) = bus.service.poke_storage(pokes) {
            return Ipled::Stop(StopInfo::of(Class::Emulator, &format!("solstice: the IML's SP fields: {e}")));
        }
        let after = if how.who == Asked::Function03 { "function 03: the service processor's storage as the last IPL left it" } else { "the power-on: the service processor's storage as the power-off left it" };
        chassis.session.say(&format!("SP| {after}, this IPL's IML over it"));
    }
    // IPL parameters +20 (SP 0x0AA0): the load-source IOP's card type is the MFIOP's own (the
    // A02's and the F02's 2642, the D02's 9146, the F04's 9143).  An MFIOP of the 91xx family
    // publishes the directory of its SP storage at 0x0AC0, which VLIC's bus manager kernel reads
    // for the SRC words' address among others (`sp_area_directory`); a 2642's does not.
    // the 2507 on its own code fills its storage itself: nothing of the stand-in's is put there
    if reipl.is_none() && card.is_none() {
        seed_ipl_parameters(chassis, &mut bus, &decl.iop.ccin, true);
    }
    let start_step = match &reipl {
        None if parsed.is_some() || card.is_some() => 0,
        None => {
            // the boot, or the control panel's power on or function 03
            seed_system_vpd(chassis, &mut bus);
            0
        }
        // the 2507 on its own code keeps its storage itself
        Some(r) if card.is_some() => r.step,
        Some(r) => {
            // the SP's storage is the SP's: it stays as the system left it
            let mut kept = r.sp_storage.clone();
            match ReiplParameters::of(r.message) {
                ReiplParameters::Staged => {
                    // the parameters staged at 0x0E00 become the IPL parameters at 0x0A80
                    // (probably: the SP takes the block VLIC wrote in the 0x0A80 layout as its
                    // next IPL's)
                    let staged = take_staged_parameters(&mut kept, ipl_type);
                    bus.service.resume_storage(kept);
                    chassis.session.say(&format!(
                        "SP| step {} the re-IPL: SP 0x0E00 -> 0x0A80 (the IPL parameters VLIC staged for the next IPL): {}; type {ipl_type}, side {}, from the load-source disk",
                        r.step,
                        staged.iter().map(|b| format!("{b:02X}")).collect::<String>(),
                        if ipl_type == IplType::B { "B" } else { "A" }
                    ));
                }
                ReiplParameters::Panel => {
                    // nothing staged for this request (0x0E00 holds whatever an earlier
                    // directed IPL left, or nothing): this IML's fields over the SP's storage,
                    // as at a power-on
                    bus.service.resume_storage(kept);
                    if let Err(e) = bus.service.poke_storage(pokes) {
                        return Ipled::Stop(StopInfo::of(Class::Emulator, &format!("solstice: the IML's SP fields: {e}")));
                    }
                    // the IML's fields carry the hand-over's card type (2642): the MFIOP's own
                    // over it again, as at the boot (the SP area directory is not among the
                    // IML's fields and stays as the boot published it)
                    seed_ipl_parameters(chassis, &mut bus, &decl.iop.ccin, false);
                    chassis.session.say(&format!(
                        "SP| step {} the re-IPL ({}): type {ipl_type}, the control panel's; the service processor's storage as the system left it, this IPL's IML over it",
                        r.step, r.message
                    ));
                }
            }
            r.step
        }
    };
    // nothing more refuses the IPL (a resume's count is the state's)
    chassis.ipl_powered();
    chassis.show_panel();
    // the disk units and the drives are this IPL's
    chassis.show_disks(&chassis.declared_disks());
    chassis.show_drives(0, Step(start_step), chassis.tape_declared);
    let built = match card {
        // the 2507's own code performs the IPL with the processor's stand-in, which leaves
        // main storage for the engine; the card is then bus unit 0
        Some(mut c) => {
            let cs_id = config::CiscModel::B10.control_store_load().unwrap_or(0);
            let from = match (ipl_type, cartridge.as_deref(), disks.load_source_unit()) {
                (IplType::D, Some(c), _) => Ok(card_2507::LoadSource::Tape(c)),
                (IplType::D, None, _) => Err("an IPL of type D with no cartridge in the tape unit".to_string()),
                (_, _, Some(d)) => Ok(card_2507::LoadSource::Disk(Path::new(&d.image))),
                _ => Err("the machine declares no load-source disk".to_string()),
            };
            let wanted = match from.and_then(|f| card_2507::loads(&placement, f, disk_side(ipl_type).lid_bit())) {
                Ok(w) => w,
                Err(e) => return Ipled::Stop(StopInfo::of(Class::Emulator, &format!("solstice: the 2507: {e}"))),
            };
            let (image, lines) = card_2507::ipl(&mut c, ipl_type, how.selection.keylock, cs_id, wanted, &placement);
            lines.iter().for_each(|l| chassis.session.say(l));
            // the IPL exchange ran on the card's time alone; from here the card is on the
            // machine's, at its rate
            c.set_rate(card_2507::rate(chassis));
            match image {
                Ok(ms) => Ok(solstice_cpu_impi::system::SysImpi::from_image_observed(ms, placement.contract.hlic, bus.with_service(solstice_machine_impi::ServiceSide::Own(c)), added::observers(&placement.bundle))),
                Err(e) => return Ipled::Stop(StopInfo::of(Class::Emulator, &format!("solstice: {e}"))),
            }
        }
        None => placement.contract.processor(&placement.bundle, bus, added::observers(&placement.bundle)),
    };
    let mut cpu = match built {
        Ok(cpu) => cpu,
        Err(e) => return Ipled::Stop(StopInfo::of(Class::Emulator, &format!("solstice: the IML loads: {e}"))),
    };
    cpu.cpu.steps = start_step;
    let trace = chassis.config.log.level == LogLevel::Verbose;
    if trace {
        cpu.trace_on(Box::new(solstice_machine_impi::Modules::from_bundle(&placement.bundle.vlic)));
    }
    // the stop dump's window of instructions retired (`[log] ring`)
    cpu.keep_ring(chassis.config.log.ring as usize);
    // the year the nucleus modules were built: read once, for V1's forms and V2R1's
    let built = solstice_machine_impi::Modules::build_year(&placement.bundle.vlic);
    // OS/400 V1: its forms, declared from the nucleus's build year before the first
    // instruction of every IPL, a resume's too (the processor's state does not carry them)
    if v1_forms(built) {
        cpu.cpu.declare_v1();
        if let Some(bus) = cpu.bus_mut() {
            bus.declare_v1();
        }
        chassis.session.say("IMPI| nucleus modules built 1987-89: OS/400 V1, frame words are primary-directory offsets (frame x 32), HWA 80 the I/O form, EPDE frees a valid V=R entry, HWA 32 stores word 2, the synchronous bus operation enables dispatching, the System/38's holds, CAT+4A the TDE's enqueued address, a TI's code at log +22, FRAT entries 10 bytes, bus command 82 a message, BCU register A answers no card, request messages contiguous, the workstation function at bus unit 2, a display station's VPD record its key and keyboard identification");
    }
    // V2R1 and V2R2: the hold layout and the FRAT entry form, declared before the first
    // instruction from the load source; never together with V1's forms (`v2r1_forms`)
    if let Some(d) = disks.load_source_unit() {
        let level = lic_level(Path::new(&d.image));
        let read = format!(
            "the load source's LIC level {}, its nucleus modules built {}",
            level.as_ref().map_or_else(|e| format!("unread ({e})"), |l| format!("{l:04X}")),
            built.map_or("(no stamp)".to_string(), |y| y.to_string())
        );
        if v2r1_forms(level.ok(), built) {
            cpu.cpu.hold_layout = solstice_cpu_impi::system::HoldLayout::V2R1;
            cpu.cpu.frat_entry = solstice_cpu_impi::system::FratEntry::Ten;
            chassis.session.say(&format!("IMPI| {read}: V2R1/V2R2, holds counted in the halfword at TDE+96, FRAT entries 10 bytes"));
        } else if v1_forms(built) {
            // V1's holds and its other forms are declared above: this line must not say the
            // hold layout is still to be decided
            chassis.session.say(&format!("IMPI| {read}: OS/400 V1, its forms as declared above"));
        } else {
            chassis.session.say(&format!("IMPI| {read}: the hold layout is decided at the first hold, FRAT entries 8 bytes"));
        }
    }
    // the delegated forms routed to their implicit SVL (`[debug] implicit_svl`)
    cpu.route_implicit_svl(solstice_cpu_impi::system::DelegatedForms::of(&chassis.config.debug.implicit_svl));
    // the debugger, when `[debug] console_listen` asks for one: the last IPL's, or a new one
    if let Err(why) = added::attach(&mut cpu, chassis, &placement.bundle, debugger.take()) {
        return Ipled::Refused(why);
    }
    let modules = solstice_machine_impi::Modules::from_bundle(&placement.bundle.vlic).entries().to_vec();
    if let Some(p) = &parsed {
        // the resume: every section read over the machine just built, in place of the hand-over
        if let (Some(r), Some(bus)) = (resume.as_ref(), cpu.bus_mut()) {
            bus.service.for_each_disk(&mut |u| u.resume_on(&r.made));
        }
        if let Err(e) = restore(&mut cpu, chassis, p) {
            return Ipled::Stop(StopInfo::of(Class::Emulator, &format!("solstice: the snapshot cannot be resumed: {e}")));
        }
    } else {
        if let Err(h) = cpu.start() {
            return Ipled::Stop(StopInfo::of(Class::Emulator, &format!("solstice: the HLIC hand-over: {h}")));
        }
        chassis.session.say(&format!(
            "IML| the hand-over: {} MB main store; HLIC dispatches the prime TDQ's first task at {:012X}",
            main_store >> 20,
            cpu.pc()
        ));
    }
    let start_step = cpu.cpu.steps;
    // under [clock] source = host the time of day follows the host's time as the machine
    // reports it (`ProcessorClock::host_time`, at its service tick and after each nap): each
    // instruction adds 1 µs while the TOD is within its lead of the report, and never below it
    if chassis.config.clock.source == crate::config::ClockSource::Host {
        // A resume follows anew from the restored time of day: the machine takes its host
        // clock's origin afresh in each process, from the processor's time then -- already on
        // the guest's epoch -- so the epoch offset the state carries (the IPL's SETTODs) would
        // be counted twice, the reference would fall far below the time of day, and the
        // instructions would stop advancing it
        cpu.cpu.clock.follow(solstice_machine_impi::WALL_LEAD);
    } else if chassis.config.declared.contains("clock.rate") && parsed.is_none() {
        // [clock] rate on the instruction clock: instructions per guest second, as the RISC
        // step clock's one time-base tick an instruction makes it.  Undeclared, the IMPI
        // processor keeps its own 1 M/s (1 µs an instruction), not the RISC default.
        let rate = chassis.config.clock.rate as u64;
        cpu.cpu.clock.insn = solstice_cpu_impi::system::InsnClock::at_rate(rate);
        chassis.session.say(&format!(
            "CLOCK| the instruction clock: {rate} instructions a guest second, {:.3} µs an instruction",
            1e6 / rate as f64
        ));
    }
    let mut m = solstice_machine::Machine::assemble(cpu, ImpiModel::default(), std::rc::Rc::new(std::cell::Cell::new(false)));
    m.share(&chassis.shared);
    // [clock] source = instructions: the step clock, an idle wait jumping the time base to the
    // next deadline.  Uncapped, a system left waiting for the operator leaps months or years
    // (VLIC check-stops, or the installed system powers itself down), so a jump stops at
    // [clock] idle_jump_max
    // guest seconds (unset, 0.1 s) and the wait is served again: timed waits still fast-forward,
    // an operator's pause costs the guest tenths of a second per service rather than years.
    // source = host (the default) paces the time base to the wall and naps through idle waits
    // instead, so the console kept at a human pace keeps real time.
    let clock = &chassis.config.clock;
    let host = clock.source == crate::config::ClockSource::Host;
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
    m.declare_schedule(SERVICE_EVERY, 0, HEARTBEAT, None, 0, Vec::new(), false);
    // under the wall clock VLIC's timer waits run no instructions for seconds (the bus
    // manager's recovery delays), so the step-scheduled service (Ctrl-C, the console, the
    // control port) is also run by wall time while the processor idles
    if host {
        m.declare_idle_service(Some(std::time::Duration::from_millis(50)));
    }
    let cap = req.stop.map_or(u64::MAX, |s| s.0);
    // keyed by the LU OS/400 activates each printer on, 7 x port + switch setting (the MFIOP
    // names each printer's station by its address, `mfiop::station_key`)
    let printers = chassis.printers();
    // the printers on a twinax controller's cable, by card position, port and address: their
    // jobs into printers/C.P.A
    let cable_printers = {
        let base = chassis.config.base(&chassis.session.machine);
        chassis.config.twinax_stations.iter().filter(|s| s.printer().is_some()).map(|s| ((s.port, s.address), crate::cable_printer::CablePrinter::new(&s.name(), &s.device(), &base.join(crate::assets::PRINTERS).join(s.name())))).collect()
    };
    let mut run = Run {
        chassis,
        panel: IplPanel::new(),
        end: None,
        trace,
        t0: std::time::Instant::now(),
        next_heartbeat: start_step + HEARTBEAT,
        pressed: 0,
        works: 0,
        commands: 0,
        at_power_off: how.at_power_off,
        cartridge: cartridge.clone(),
        available: None,
        printers,
        cable_printers,
        save: None,
        console_at: (0, 0),
        battery,
        lan_events: crate::bus::BusEvents::new(false, lan_trace),
        twinax_lines: crate::bus::TwinaxVolume::new(twinax_trace),
        lan_fact,
    };
    if let Some(p) = &parsed {
        if let Err(e) = run.load_run(p) {
            return Ipled::Stop(StopInfo::of(Class::Emulator, &format!("solstice: the snapshot cannot be resumed: {e}")));
        }
        run.console_as_restored(&mut m);
        let pc = m.processor().pc();
        let text = format!(
            "Resumed from {}: IPL {} (type {ipl_type}) stands at step {start_step}, pc {pc:012X}, task {}; it runs on from there.",
            resume.as_ref().map_or("", |r| r.from.as_str()),
            run.chassis.ipl_number,
            m.processor_mut().tname()
        );
        run.chassis.session.event(Step(start_step), "RUN", &text, None, "machine");
    }
    let mut snapshot_at = how.snapshot_at.map(|s| s.0).filter(|_| parsed.is_none());
    let mut record = None;
    loop {
        let steps = m.processor().cpu.steps;
        if steps >= cap {
            run.stop(Class::Cap, stops::cap_reached(cap));
        }
        if run.ending() {
            break;
        }
        if snapshot_at.is_some_and(|at| steps >= at) {
            let at = snapshot_at.take().unwrap_or(0);
            run.save = Some(crate::snapshot::Request::snapshot_at(Step(at)));
        }
        if let Some(save) = run.save.take() {
            run.take_snapshot(&mut m, save, ipl_type, &modules);
            continue;
        }
        let pc = m.processor().pc();
        let lap = (cap - steps).min(LAP).min(snapshot_at.map_or(u64::MAX, |at| at.saturating_sub(steps).max(1)));
        match m.run(pc, lap, &mut run) {
            Ok(out) => {
                if let Some(rec) = out.trap {
                    let text = rec.stop_text();
                    run.stop(stops::classify(&text), text);
                    record = Some(rec);
                }
            }
            Err(e) => {
                // a halt met outside the processor's lap (a bus or IOP callout's error): the
                // debugger's last look holds it as it holds the processor's own
                let text = format!("solstice: the machine: {e}");
                m.processor_mut().last_look(&solstice_cpu_impi::system::Halt::Check(text.clone()));
                run.stop(Class::Emulator, text);
            }
        }
        run.drain(&mut m);
    }
    run.drain(&mut m);
    run.console_pump(&mut m);
    let steps = m.processor().cpu.steps;
    let why = match &run.end {
        Some(IplEnd::SystemIpl { .. }) => "the IPL ended (the system IPLs again)",
        Some(IplEnd::SystemPowerOff { .. }) => "the system powered off",
        Some(IplEnd::Panel { asked: PanelAsked::Restart, .. }) => "the IPL ended (function 03 starts the next)",
        Some(IplEnd::Panel { asked: PanelAsked::PowerOff, .. }) => "the control panel's power off",
        Some(IplEnd::Stop(..)) | None => "the run ended",
    };
    run.close_printers(why, steps);
    // an IPL that ends with the run going on: the observers report, the SP keeps its storage
    // and the drives their media; the processor, its main store and the bus go
    // the 2507 on its own code outlives an IPL the system asked for: it goes on with the next
    let card_on = if matches!(run.end, Some(IplEnd::SystemIpl { .. })) { m.processor_mut().bus_mut().and_then(|b| b.service.take_card()) } else { None };
    // the system's power goes: the card's panel stays on its standby power, for the next power-on
    if matches!(run.end, Some(IplEnd::SystemPowerOff { .. } | IplEnd::Panel { asked: PanelAsked::PowerOff, .. })) {
        if let Some(c) = m.processor_mut().bus_mut().and_then(|b| b.service.card()) {
            match c.park_panel() {
                Ok(state) => {
                    run.chassis.panel_2507 = Some(state);
                    run.chassis.session.say("MFIOP| the 2507's control panel stays on its standby power (the system's power is off)");
                }
                Err(e) => run.chassis.session.say(&format!("MFIOP| the 2507's control panel is not kept over the standby ({e}): it starts cold at the next power-on")),
            }
        }
    }
    let mut ipl_ends = |run: &mut Run<'_>, line: String| -> SpStorage {
        let cpu = m.processor_mut();
        *debugger = added::detach(cpu);
        for l in solstice_cpu_impi::system::observe::Observer::report(cpu.observer(), &cpu.view()) {
            run.chassis.session.say(&l);
        }
        let bus = cpu.bus_mut().expect("the bus");
        // a card that is the service processor keeps its own storage, beyond the IPL
        let sp_storage = bus.service.storage_kept().unwrap_or_default();
        let _ = bus.service.detach();
        run.chassis.session.say(&line);
        sp_storage
    };
    let ipl = run.chassis.ipl_number;
    match run.end.clone() {
        Some(IplEnd::SystemPowerOff { step, function }) => {
            let line = format!("IML| IPL {ipl} ends at step {steps} (the request at {step}): the service processor removes the processor's power (function {function:#x})");
            return Ipled::PowerOff { sp_storage: ipl_ends(&mut run, line) };
        }
        Some(IplEnd::SystemIpl { step, function }) => {
            let card = card_on;
            let own = card.is_some();
            let line = if own {
                format!("IML| IPL {ipl} ends at step {steps} (the request at {step}): the 2507's code has reset the processor and IPLs again")
            } else {
                format!("IML| IPL {ipl} ends at step {steps} (the request at {step}): the service processor resets the processor and IPLs again")
            };
            let mut sp_storage = ipl_ends(&mut run, line);
            if let Some(c) = card {
                // the card's storage where the system staged the next IPL's parameters
                if let Ok(b) = c.read_storage(0, solstice_machine_impi::sp::SP_STORAGE) {
                    if let Some(kept) = SpStorage::of(b) {
                        sp_storage = kept;
                    }
                }
                run.chassis.card_2507 = Some(c);
            }
            return Ipled::Again(Reipl { step, message: crate::system::IplMessage::of(function), sp_storage, cartridge: run.cartridge.clone() });
        }
        Some(IplEnd::Panel { step, asked }) => {
            let (what, then) = match asked {
                PanelAsked::Restart => ("function 03", "the service processor starts an IPL of the type the panel holds"),
                PanelAsked::PowerOff => ("power off", "the service processor removes the processor's power"),
            };
            let sp_storage = ipl_ends(&mut run, format!("IML| IPL {ipl} ends at step {steps} (the control panel's {what} at {step}): {then}"));
            return match asked {
                PanelAsked::Restart => Ipled::Restart { sp_storage },
                PanelAsked::PowerOff => Ipled::PowerOff { sp_storage },
            };
        }
        Some(IplEnd::Stop(..)) | None => {}
    }
    let (class, text) = match run.end.clone() {
        Some(IplEnd::Stop(class, text)) => (class, text),
        _ => (Class::Unclassified, "(no stop)".into()),
    };
    // the 2617's end-of-run account, as the RISC port's: what `[log] lan_trace` held back, and
    // its counters
    let held = run.lan_events.log.report_lines(24);
    if !held.is_empty() {
        run.chassis.session.say(&format!("\n{}", held.join("\n")));
    }
    let held = run.twinax_lines.report_lines(24);
    if !held.is_empty() {
        run.chassis.session.say(&format!("\n{}", held.join("\n")));
    }
    if let Some((counters, wire)) = m.processor().bus().and_then(|b| b.lan.as_ref()).and_then(|l| l.lan_report()) {
        let r = solstice_machine_ppcas::machine::LanReport { counters, wire, wire_arrivals: 0, naps_cut: 0 };
        run.chassis.session.say(&format!("\n{}", crate::system::lan_port_lines(&r).join("\n")));
    }
    // the stop dump, marked for the STOP block
    run.chassis.session.mark("dump");
    let census = {
        let cpu = m.processor();
        solstice_machine_impi::census(cpu.observer()).report(&cpu.cpu, &solstice_machine_impi::module_at)
    };
    let dump = solstice_machine_impi::stop_dump(m.processor_mut(), 12, census);
    for l in dump {
        run.chassis.session.say(&l);
    }
    let cpu = m.processor_mut();
    let steps = cpu.cpu.steps;
    let task = cpu.tname();
    let where_ = format!("{task} at {:012X} (cc {}, dispatch {})", cpu.pc(), cpu.cpu.cc, if cpu.cpu.disp_enabled { "on" } else { "OFF" });
    let bus = cpu.bus_mut().expect("the bus");
    let mut lines = vec![
        StopLine { label: "task", text: where_ },
        StopLine {
            label: "src",
            text: run.panel.last_src.as_ref().map_or("none shown".to_string(), |(s, w)| {
                format!("{} @ {:.3} M", w.iter().map(|x| format!("{x:08X}")).collect::<Vec<_>>().join(" "), *s as f64 / 1e6)
            }),
        },
        StopLine {
            label: "bus",
            text: format!(
                "{} operations ({}); IPCF requests {}; panel functions enabled {:?}, pressed {} ({} through the control port)",
                bus.ops.values().sum::<u64>(),
                bus.ops.iter().map(|(c, n)| format!("{c:02X}:{n}")).collect::<Vec<_>>().join(" "),
                bus.service.served().values().sum::<u64>(),
                bus.service.panel_enabled(),
                bus.service.pressed(),
                run.pressed
            ),
        },
        StopLine {
            label: "cisc",
            text: if bus.service.translated().is_empty() {
                "no answer given otherwise than the RISC IOP's".to_string()
            } else {
                format!(
                    "answers given otherwise than the RISC IOP's, counted: {}",
                    bus.service.translated().iter().map(|(t, n)| format!("{t:?}:{n}")).collect::<Vec<_>>().join(" ")
                )
            },
        },
        StopLine { label: "tape", text: bus.service.tape_state().unwrap_or_else(|| "no unit".into()) },
    ];
    if let Some(rec) = &record {
        lines.push(StopLine { label: "halt", text: format!("{}", rec.halt) });
    }
    let _ = bus.service.detach();
    let idle = m.hint_spin_service().clone();
    lines.push(StopLine { label: "idle", text: format!("{} waits served by the machine's idle service (jumps to the next timer)", idle.asked) });
    lines.push(StopLine { label: "system", text: format!("{} service ticks, {} control-port commands taken", run.works, run.commands) });
    Ipled::Stop(StopInfo { stopped_by: Some(text), class, steps: Step(steps), lines })
}

// -- snapshots ------------------------------------------------------------------------------------

/// The version of each section the CISC machine's state carries (6: the processor's state
/// holds the tasks waiting for a synchronous bus operation and the FRAT entry form; 7: a 5250
/// display's state holds its Text Assist screen and tables; 8: each task waiting for a
/// synchronous bus operation whether the licensed internal code has taken it off the TDQ since;
/// 9: the IOPs' state carries the 2617's port, a line varied on or not; 10: the LAN IOP's state
/// carries its card, the 2617 or the 2625; 11: an IOP's state carries the VPD records the
/// system wrote to it; 12: the processor's clock carries what the SETTODs have moved the time of
/// day by; 13: the processor's state no longer carries a TDE halfword per SVL CRE; 14: the
/// processor's HLIC layout carries the frame-word unit the hand-over set).
const CISC_STATE_VERSION: u16 = 15;

/// The sections a CISC snapshot carries, in order; a resume reads every one.  `CENS` is the
/// wait census (`solstice_machine_impi::Census`), the machine's record of the processor's run.
const CISC_SECTIONS: [&str; 6] = ["IMPI", "CBUS", "SP__", "CRUN", "MODS", "CENS"];

/// Read a snapshot's machine over the processor `cpu` just built (its bus with it) and the run's
/// service processor, or why it does not fit.
fn restore(cpu: &mut added::Processor, chassis: &mut Chassis, p: &solstice_formats::state::Parsed) -> Result<(), String> {
    for tag in CISC_SECTIONS {
        p.require(tag).map_err(|e| format!("not a CISC machine's state: {e}"))?;
    }
    if let Some(x) = p.sections.iter().find(|s| !CISC_SECTIONS.contains(&s.tag.as_str())) {
        return Err(format!("the state carries a section {} the CISC machine does not (a RISC machine's state?)", x.tag));
    }
    let sec = |tag: &str| -> Result<solstice_formats::state::Reader<'_>, String> { p.require(tag).and_then(|s| s.reader(&[CISC_STATE_VERSION])).map_err(|e| e.to_string()) };
    solstice_machine_impi::snapshot::load(cpu, &mut sec("IMPI")?).map_err(|e| format!("IMPI: {e}"))?;
    solstice_machine_impi::census(cpu.observer()).load(&mut sec("CENS")?).map_err(|e| format!("CENS: {e}"))?;
    let mut r = sec("CBUS")?;
    cpu.bus_mut().ok_or("the bus is not there")?.load_state(&mut r).map_err(|e| format!("CBUS: {e}"))?;
    r.finish().map_err(|e| format!("CBUS: {e}"))?;
    let mut r = sec("SP__")?;
    let sp: solstice_sp::ServiceProcessor = r.get().map_err(|e| format!("SP__: {e}"))?;
    *chassis.sp.lock().unwrap_or_else(|e| e.into_inner()) = sp;
    r.finish().map_err(|e| format!("SP__: {e}"))?;
    Ok(())
}

impl Run<'_> {
    /// The run's own state (`CRUN`): the IPL, the panel, the console's narration and session,
    /// the printers, the drives.
    fn save_run(&self, w: &mut solstice_formats::state::Writer) {
        w.u32(self.chassis.ipl_number);
        w.put(&self.panel.last_src);
        w.put(&self.panel.front);
        w.put(&self.available);
        w.put(&self.cartridge);
        w.u64(self.pressed);
        w.u64(self.works);
        w.u64(self.commands);
        w.put(&self.console_at);
        w.count(self.chassis.consoles.len());
        for (lu, c) in &self.chassis.consoles {
            w.put(lu);
            w.bool(c.panels.is_some());
            if let Some(p) = &c.panels {
                p.save_state(w);
            }
        }
        w.count(self.printers.len());
        for (lu, p) in &self.printers {
            w.put(lu);
            p.save_state(w);
        }
        self.chassis.drive.save_state(w);
        w.put(&self.chassis.session.last_panel);
    }

    /// The state [`Run::save_run`] wrote.
    fn load_run(&mut self, p: &solstice_formats::state::Parsed) -> Result<(), String> {
        let mut r = p.require("CRUN").and_then(|s| s.reader(&[CISC_STATE_VERSION])).map_err(|e| e.to_string())?;
        let e = |e: solstice_formats::state::StateError| format!("CRUN: {e}");
        self.chassis.ipl_number = r.u32().map_err(e)?;
        self.panel.last_src = r.get().map_err(e)?;
        self.panel.front = r.get().map_err(e)?;
        self.available = r.get().map_err(e)?;
        self.cartridge = r.get().map_err(e)?;
        self.pressed = r.u64().map_err(e)?;
        self.works = r.u64().map_err(e)?;
        self.commands = r.u64().map_err(e)?;
        self.console_at = r.get().map_err(e)?;
        let n = r.count().map_err(e)?;
        if n != self.chassis.consoles.len() {
            return Err(format!("CRUN: {n} console(s) in the state, {} here", self.chassis.consoles.len()));
        }
        for (lu, c) in self.chassis.consoles.iter_mut() {
            let got: crate::twinax::Lu = r.get().map_err(e)?;
            let has = r.bool().map_err(e)?;
            if got != *lu || has != c.panels.is_some() {
                return Err(format!("CRUN: console LU {got} in the state does not match LU {lu} here"));
            }
            if let Some(p) = c.panels.as_mut() {
                p.load_state(&mut r).map_err(e)?;
            }
        }
        let n = r.count().map_err(e)?;
        if n != self.printers.len() {
            return Err(format!("CRUN: {n} printer(s) in the state, {} here", self.printers.len()));
        }
        for (lu, p) in self.printers.iter_mut() {
            let got: crate::twinax::Lu = r.get().map_err(e)?;
            if got != *lu {
                return Err(format!("CRUN: printer LU {got} in the state, LU {lu} here"));
            }
            p.load_state(&mut r).map_err(e)?;
        }
        self.chassis.drive.load_state(&mut r).map_err(e)?;
        self.chassis.session.last_panel = r.get().map_err(e)?;
        r.finish().map_err(e)
    }

    /// After a resume: the console's link is told what the run last told it -- a bound session
    /// with the display's screen, or none.
    fn console_as_restored(&mut self, m: &mut M) {
        let Some(con) = self.chassis.consoles.get(&crate::twinax::Lu::CONSOLE) else { return };
        let (Some(link), Some(bound)) = (con.link.clone(), self.available) else { return };
        if bound {
            let (port, lu) = self.console_at;
            if let Some(image) = m.processor().bus().and_then(|b| b.wsc.as_ref()).and_then(|w| w.display_datastream(port, lu)) {
                link.set_screen_image(&image);
            }
            link.station_bound();
        } else {
            link.station_unbound(Some(""));
        }
    }

    /// The machine's state as the snapshot's sections.
    fn state_file(&self, m: &M, modules: &[(u64, u64, String)]) -> Result<solstice_formats::state::File, solstice_formats::state::StateError> {
        use solstice_formats::state::{File, StateError, Writer};
        let cpu = m.processor();
        let mut f = File::new();
        f.section("IMPI", CISC_STATE_VERSION, |w| solstice_machine_impi::snapshot::save(cpu, w))?;
        let mut w = Writer::new();
        cpu.bus().ok_or_else(|| StateError::new("the bus is not there"))?.save_state(&mut w)?;
        f.add("CBUS", CISC_STATE_VERSION, w.into_bytes())?;
        f.section("SP__", CISC_STATE_VERSION, |w| w.put(&*self.chassis.sp.lock().unwrap_or_else(|e| e.into_inner())))?;
        f.section("CRUN", CISC_STATE_VERSION, |w| self.save_run(w))?;
        f.section("MODS", CISC_STATE_VERSION, |w| w.put(&modules.to_vec()))?;
        f.section("CENS", CISC_STATE_VERSION, |w| solstice_machine_impi::census(cpu.observer()).save(w))?;
        Ok(f)
    }

    /// Take the snapshot `req` asks for, here between laps: the package written, the DASD
    /// images copied beside it, the request answered; the run goes on unless it asked to stop.
    fn take_snapshot(&mut self, m: &mut M, req: crate::snapshot::Request, ipl_type: IplType, modules: &[(u64, u64, String)]) {
        use crate::snapshot::{self as snap, Member};
        use solstice_formats::json::{Object, Value};
        // what the bus and the console said first: the state holds no event not yet taken
        self.drain(m);
        self.console_pump(m);
        let steps = m.processor().cpu.steps;
        let began = std::time::Instant::now();
        let reason = if req.reason.is_empty() { String::new() } else { format!(" ({})", req.reason) };
        let fail = |run: &mut Run, req: &snap::Request, why: String| {
            let text = format!("SNAPSHOT at step {steps} not written: {why}");
            run.chassis.session.event(Step(steps), "RUN", &text, None, "machine");
            snap::told(req, None, Some(&text));
        };
        let file = match self.state_file(m, modules) {
            Ok(f) => f,
            Err(e) => return fail(self, &req, format!("the state cannot be saved: {e}")),
        };
        let folder = crate::assets::storage(&self.chassis.session.machine).join(snap::SNAPSHOTS);
        let base = snap::package_base(&folder, snap::Kind::Snapshot, Step(steps));
        let disks = match snapshot_disks(self.chassis, &base, &mut |f| {
            if let Some(bus) = m.processor_mut().bus_mut() {
                bus.service.for_each_disk(f);
            }
        }) {
            Ok(d) => d,
            Err(e) => return fail(self, &req, e),
        };
        let copied = disks.iter().any(|d| d.snapshot.is_none());
        let kept = disks.iter().any(|d| d.snapshot.is_some());
        let task = m.processor_mut().tname();
        let cpu = m.processor();
        let mut o = snap::manifest_head(self.chassis, snap::PACKAGE_FORMAT, "snapshot", &req.reason, Step(steps), cpu.pc());
        o.set("machine_kind", crate::snapshot::MachineKind::Cisc.name());
        o.set("task", task);
        o.set("ipl_number", self.chassis.ipl_number as i64);
        o.set("disks_carried", copied);
        let keylock = self.chassis.panel_selections().0;
        o.set(
            "boot",
            Object::new()
                .with("ipl_type", ipl_type.letter())
                .with("keylock", keylock.name())
                .with("device", "")
                .with("cdrom", "")
                .with("tape", self.chassis.drive.media.cartridge.as_ref().map_or(String::new(), |c| c.named.to_string())),
        );
        o.set("disks", Value::Array(disks.iter().map(snap::DiskRef::to_json).collect()));
        snap::manifest_tail(&mut o, self.chassis, &file);
        let mut members: Vec<(String, Member)> = vec![
            ("manifest.json".to_string(), Member::Bytes(Value::from(o).dump_pretty(1).into_bytes())),
            ("machine.state".to_string(), Member::State(&file)),
        ];
        members.extend(snap::config_members(&self.chassis.session.machine, Some(&self.chassis.session.dir), false));
        let names: Vec<String> = members.iter().map(|(n, _)| n.clone()).collect();
        let mut readme = snap::readme(snap::Kind::Snapshot, &req.reason, Some(Step(steps)), &names);
        if copied {
            readme.push_str(&format!(
                "\nThe CISC machine's raw DASD images are copied BESIDE this file, in {}.dasd/ (not inside it):\nthey hold everything on the system's disk.  `solstice init DIR --from` this file copies them\nagain, so the snapshot resumes as often as it is made a machine.\n",
                base.file_name().map_or_else(String::new, |n| n.to_string_lossy().to_string())
            ));
        }
        if kept {
            readme.push_str(
                "\nThe CISC machine's qcow2 DASD images keep the disk in their own snapshot tables (named in\nmanifest.json): `solstice init DIR --from` this file writes each as a new image, so the snapshot\nresumes as often as it is made a machine, while the image keeps the snapshot.\n",
            );
        }
        members.insert(0, ("README.txt".to_string(), Member::Bytes(readme.into_bytes())));
        let mut each_disk = |f: &mut dyn FnMut(&mut dyn solstice_devices::DiskUnit)| {
            if let Some(bus) = m.processor_mut().bus_mut() {
                bus.service.for_each_disk(f);
            }
        };
        match snap::write_package(&base, &members, false) {
            Ok((path, size)) => {
                let tidied = snap::tidy_snapshots(&mut each_disk, &folder, self.chassis.config.snapshots.keep, &path);
                let pins = snap::pinned_words(snap::pinned(&mut each_disk));
                let (names, bytes) = snap::unpackaged(&mut each_disk, &folder);
                let warn = snap::unpackaged_words(&self.chassis.session.machine, names.len(), bytes);
                let stops = if req.stop { "; the machine stops" } else { "; the run goes on" };
                let where_ = disks_where(copied, kept, &base);
                let text = format!(
                    "SNAPSHOT at step {steps}{reason}: {} ({size} bytes; machine.state {} bytes), {where_}{pins}{warn} ({:.1} s){stops}",
                    path.display(),
                    file.len(),
                    began.elapsed().as_secs_f64()
                );
                self.chassis.session.event(Step(steps), "RUN", &text, None, "machine");
                for line in tidied {
                    self.chassis.session.event(Step(steps), "RUN", &format!("SNAPSHOT: {line}"), None, "machine");
                }
                snap::told(&req, Some(&path), None);
            }
            Err(e) => {
                let kept: Vec<(std::path::PathBuf, String)> = disks.iter().filter_map(|d| Some((std::path::PathBuf::from(&d.image), d.snapshot.clone()?))).collect();
                let why = undo(&mut each_disk, &base, &kept, format!("the package: {e}"));
                return fail(self, &req, why);
            }
        }
        if req.stop {
            self.stop(Class::Operator, format!("OPERATOR: snapshot at step {steps}{reason} -- stopped cleanly"));
        }
    }
}

/// Where a snapshot's disks are, as its event says: `copied` beside the package `base` (raw
/// images), `kept` in their images' snapshot tables (qcow2 ones), both, or neither (no disk).
pub(crate) fn disks_where(copied: bool, kept: bool, base: &Path) -> String {
    match (copied, kept) {
        (true, false) => format!("the DASD images copied to {}.dasd/", base.display()),
        (true, true) => format!("the qcow2 DASD images kept in their snapshot tables, the raw ones copied to {}.dasd/", base.display()),
        (false, true) => "the DASD images kept in their snapshot tables".to_string(),
        (false, false) => "no DASD image".to_string(),
    }
}

/// The disks of the snapshot whose package is `base`, for its manifest: a qcow2 image keeps the
/// disk in its snapshot table, a raw one is copied beside the package ([`copy_disks`]).  The
/// next write to any image then starts a new generation: the manifest names the current one.
/// `for_each` runs its argument on each of the machine's disk units.
pub(crate) fn snapshot_disks(
    chassis: &Chassis,
    base: &Path,
    for_each: &mut crate::snapshot::EachDisk,
) -> Result<Vec<crate::snapshot::DiskRef>, String> {
    let kept = crate::snapshot::keep_disks(for_each, base)?;
    let mut disks = match copy_disks(chassis, base, &kept) {
        Ok(d) => d,
        Err(e) => return Err(undo(for_each, base, &kept, e)),
    };
    let images: Vec<String> = crate::assets::dasd_image_paths(&chassis.config, &chassis.session.machine).units.into_iter().map(|d| d.image).collect();
    crate::snapshot::name_states(for_each, &images, &mut disks);
    for_each(&mut |u| u.snapshot_epoch());
    Ok(disks)
}

/// A snapshot that failed, `e`, after its disks were kept: each image's snapshot `kept` names
/// dropped again and the disks copied beside the package `base` removed -- all or none.  The
/// refusal, with what could not be undone.
pub(crate) fn undo(for_each: &mut crate::snapshot::EachDisk, base: &Path, kept: &[(std::path::PathBuf, String)], e: String) -> String {
    let mut failed = crate::snapshot::drop_kept(for_each, kept);
    let copies = std::path::PathBuf::from(format!("{}.dasd", base.display()));
    if copies.is_dir() {
        if let Err(x) = solstice_host::fs::remove_tree(&copies) {
            failed.push(format!("{}: {x}", copies.display()));
        }
    }
    if failed.is_empty() {
        e
    } else {
        format!("{e}; undoing it: {}", failed.join("; "))
    }
}

/// Each DASD image `kept` does not name (it keeps no snapshot: a raw one) copied (sparse) beside
/// the package `base`, as `<base>.dasd/dasd<N-1>.<the image's extension>`: the snapshot's own disks, which the run
/// goes on without.  The images are written through (no cache), so between laps a copy is the
/// disk as the state saw it.  A kept one is named as it stands, with its snapshot.
fn copy_disks(chassis: &Chassis, base: &Path, kept: &[(std::path::PathBuf, String)]) -> Result<Vec<crate::snapshot::DiskRef>, String> {
    let dir = std::path::PathBuf::from(format!("{}.dasd", base.display()));
    let mut out = Vec::new();
    for d in crate::assets::dasd_image_paths(&chassis.config, &chassis.session.machine).units {
        let number = chassis.config.disk_units[d.index].number;
        let mut own = crate::snapshot::refs_kept(std::iter::once((d.unit.as_str(), d.image.as_str())), kept)?;
        if own[0].snapshot.is_some() {
            out.push(own.remove(0));
            continue;
        }
        std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        let src = Path::new(&d.image);
        // the unit's own name: two units' images may share theirs
        let ext = src.extension().map_or_else(|| "img".to_string(), |e| e.to_string_lossy().into_owned());
        let dst = dir.join(format!("dasd{}.{ext}", number - 1));
        copy_sparse(src, &dst)?;
        out.push(crate::snapshot::DiskRef::of(&d.unit, &dst.display().to_string())?);
    }
    Ok(out)
}

/// `src` copied to `dst`, its holes kept.
pub(crate) fn copy_sparse(src: &Path, dst: &Path) -> Result<(), String> {
    // synced: what names the copy (a package, a resume's manifest) is written after it, and must
    // not reach the disk before the copy does
    crate::sys::copy_sparse(src, dst)
        // opened to write: Windows syncs (FlushFileBuffers) only through a handle that can write
        .and_then(|_| std::fs::OpenOptions::new().write(true).open(dst)?.sync_all())
        .map_err(|e| format!("copying {} to {}: {e}", src.display(), dst.display()))
}

/// What `solstice report PACKAGE` reads off a CISC snapshot.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Offline {
    /// A report a running machine answers too (the wait census).
    Report(Report),
    /// One of the debugger's inspect commands (`i`, `bt`, `x`, `dis`, `tde`, `tasks`, `pd`,
    /// `where`, `find`, ...; `help` lists them), as its command line takes it.
    Inspect(String),
}

impl Offline {
    /// The words after `report PACKAGE`: a report's name alone (`tasks`, and nothing, which is
    /// `tasks`) is that report; anything else is the debugger's command line.
    pub fn of(words: &[String]) -> Offline {
        match words {
            [] => Offline::Report(Report::Tasks),
            [one] if one.parse::<Report>().is_ok() => Offline::Report(one.parse().expect("parsed")),
            _ => Offline::Inspect(words.join(" ")),
        }
    }
}

/// `solstice report PACKAGE [tasks | COMMAND ...]`: a CISC or System/38 snapshot read offline -- the wait
/// census, or what the debugger's inspect command answers over the snapshot's machine.
pub fn report_offline(package: &Path, what: Offline) -> i32 {
    match report_lines(package, what) {
        Ok(lines) => {
            // (a reader that closes the pipe early, `| head`, is not an error)
            use std::io::Write as _;
            let _ = writeln!(std::io::stdout(), "{lines}");
            0
        }
        Err(e) => {
            eprintln!("report: {e}");
            1
        }
    }
}

fn report_lines(package: &Path, what: Offline) -> Result<String, String> {
    let members = crate::snapshot::read_package(package, &|n| matches!(n, "manifest.json" | "machine.state")).map_err(|e| format!("{}: {e}", package.display()))?;
    let get = |name: &str| members.iter().find(|(n, _)| n == name).and_then(|(_, d)| d.clone());
    let manifest = get("manifest.json").ok_or_else(|| format!("{}: no manifest.json -- not a solstice package", package.display()))?;
    let v = solstice_formats::json::parse(&String::from_utf8_lossy(&manifest)).map_err(|e| format!("manifest.json: {e}"))?;
    // the System/38's state carries the same processor and census sections, at its own version
    let version = match crate::snapshot::Manifest::of(&v)?.machine_kind {
        crate::snapshot::MachineKind::Cisc => CISC_STATE_VERSION,
        crate::snapshot::MachineKind::S38 => crate::s38::S38_STATE_VERSION,
        crate::snapshot::MachineKind::Risc => return Err(format!("{}: not a CISC machine's or a System/38's snapshot (the offline reader reads those)", package.display())),
    };
    let state = get("machine.state").ok_or_else(|| format!("{}: no machine.state", package.display()))?;
    let p = solstice_formats::state::Parsed::parse(&state).map_err(|e| format!("machine.state: {e}"))?;
    let sec = |tag: &str| p.require(tag).and_then(|s| s.reader(&[version])).map_err(|e| format!("{tag}: {e}"));
    let cpu = solstice_machine_impi::snapshot::offline(&mut sec("IMPI")?).map_err(|e| format!("IMPI: {e}"))?;
    let census = solstice_machine_impi::Census::default();
    census.load(&mut sec("CENS")?).map_err(|e| format!("CENS: {e}"))?;
    let s = |k: &str| v.get(k).and_then(|x| x.as_str()).unwrap_or("").to_string();
    let n = |k: &str| v.get(k).and_then(|x| x.as_i64()).unwrap_or(0);
    let mut out = vec![format!(
        "-- {} (snapshot of IPL {} at step {}, {}, task {}{})",
        package.display(),
        n("ipl_number"),
        n("step"),
        s("taken"),
        s("task"),
        if s("reason").is_empty() { String::new() } else { format!("; {}", s("reason")) }
    )];
    match what {
        Offline::Report(Report::Tasks) => {
            out.push(format!("-- WAIT CENSUS at step {} (from the snapshot)", cpu.cpu.steps));
            out.extend(census.report(&cpu.cpu, &solstice_machine_impi::module_at));
        }
        Offline::Inspect(line) => {
            // (a System/38's state names no VLIC modules)
            let modules = match p.get("MODS") {
                Some(_) => solstice_machine_impi::Modules::from_entries(sec("MODS")?.get().map_err(|e| format!("MODS: {e}"))?),
                None => solstice_machine_impi::Modules::from_entries(Vec::new()),
            };
            out.push(solstice_machine_impi::debugger::offline(&cpu.view(), Some(&census), &modules, &line).map_err(|e| format!("`{line}`: {e}"))?);
        }
    }
    Ok(out.join("\n"))
}

#[cfg(test)]
mod tests {

    /// A console port another program already holds refuses the run by name, as the RISC
    /// machine's does, and says nothing of a listener "not declared".
    #[test]
    fn a_console_port_this_host_cannot_bind_refuses_the_run() {
        let taken = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = taken.local_addr().unwrap().port();
        let dir = std::env::temp_dir().join(format!("solstice-cisc-console-taken-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("storage")).unwrap();
        let mut cfg = config::cisc_chassis(config::CiscModel::DEFAULT);
        cfg.listen.addresses = vec!["127.0.0.1".parse().unwrap()];
        cfg.stations.iter_mut().find(|st| st.output.is_none()).unwrap().listen_port = Some(port);
        let session = crate::session::open_session(&dir, crate::session::TerminalMode::Trace, true, false, Box::new(std::io::sink())).unwrap();
        let look = ScreenText::from_profile(solstice_media::profile::default()).unwrap();
        let mut chassis = Chassis::new(cfg, session, "test", look);
        let why = start_console(&mut chassis).unwrap_err().0;
        assert!(why.contains(&format!("cannot listen on 127.0.0.1:{port}")), "{why}");
        assert!(why.contains("[station.\"0.0\"] port"), "{why}");
        let logs = chassis.session.dir.clone();
        drop(chassis);
        let trace = std::fs::read_to_string(logs.join("trace.log")).unwrap();
        assert!(!trace.contains("no TN5250 listener declared"), "{trace}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_report_name_alone_is_the_report_and_anything_else_the_debuggers_command() {
        let w = |s: &str| s.split_whitespace().map(str::to_string).collect::<Vec<_>>();
        assert_eq!(super::Offline::of(&w("")), super::Offline::Report(crate::control::Report::Tasks));
        assert_eq!(super::Offline::of(&w("tasks")), super::Offline::Report(crate::control::Report::Tasks));
        assert_eq!(super::Offline::of(&w("tde 061400")), super::Offline::Inspect("tde 061400".into()));
        assert_eq!(super::Offline::of(&w("dis 800000070C64 4")), super::Offline::Inspect("dis 800000070C64 4".into()));
        assert_eq!(super::Offline::of(&w("tasks now")), super::Offline::Inspect("tasks now".into()));
    }

    /// The system VPD areas real machines' stores kept (SP 0x0A18..0x0A46): a V3R2 A02 installed
    /// before the hand-over wrote the model at +1EC (type 9402, model four zero bytes), a V2R1
    /// D02 installed after (model " D02"), a V1R1 B10 (model 00 C2 F1 F0), and a store with no
    /// type (never written).
    #[test]
    fn only_a_kept_record_naming_the_type_but_no_model_is_taken_for_an_installation_without_one() {
        let area = |hex: &str| (0..hex.len() / 2).map(|i| u8::from_str_radix(&hex[2 * i..2 * i + 2], 16).unwrap()).collect::<Vec<u8>>();
        let a02_before = area("de2caa1b000000100100000100100100000000000000060cb9f9f4f0f20000000000100000000000000000e39410");
        let d02_after = area("00000000000000100100000100100100000000000000020000f9f4f0f240c4f0f200000000000000000000000000");
        let b10_v1r1 = area("00000000000000100100000100000000000000000000000000f9f4f0f400c2f1f000000000000000000000000000");
        assert!(super::kept_vpd_names_no_model(&a02_before));
        assert!(!super::kept_vpd_names_no_model(&d02_after));
        assert!(!super::kept_vpd_names_no_model(&b10_v1r1));
        assert!(!super::kept_vpd_names_no_model(&[0; solstice_machine_impi::sp::SYSTEM_VPD.len]), "a record never written");
        assert!(!super::kept_vpd_names_no_model(&a02_before[..20]), "a short area");
    }

    #[test]
    fn a_units_serial_is_the_machines_unless_the_chassis_declares_its_own() {
        assert_eq!(super::unit_serial_at_ipl(Some("10-1000001"), "0000001", "0000001", "D1"), "00001D1");
        assert_eq!(super::unit_serial_at_ipl(Some("10-1000001"), "0000000", "0000000", "E0"), "00001E0");
        assert_eq!(super::unit_serial_at_ipl(Some("10-1000001"), "1234567", "0000001", "D1"), "1234567", "declared: kept");
        assert_eq!(super::unit_serial_at_ipl(None, "0000001", "0000001", "D1"), "0000001", "no serial: the built-in");
        assert_eq!(super::unit_serial_at_ipl(Some(""), "0000001", "0000001", "D1"), "0000001", "a factory-blank store");
    }

    use super::*;
    use crate::media::Cartridge;
    use solstice_media::medium::Named;

    /// The V1 forms are declared for a nucleus built 1987 to 1989, and for no other: not for
    /// one built 86 or 90, not for V2's and V3's years, not for a nucleus with no stamp.
    #[test]
    fn the_v1_forms_follow_the_nucleus_build_year() {
        assert!(v1_forms(Some(87)) && v1_forms(Some(88)) && v1_forms(Some(89)));
        assert!(!v1_forms(Some(86)) && !v1_forms(Some(90)));
        assert!(!v1_forms(Some(91)) && !v1_forms(Some(93)) && !v1_forms(Some(96)) && !v1_forms(None));
    }

    /// The V2R1 forms are declared for a V2R1 or V2R2 load source, by its LIC level or, at level
    /// 0 (a fresh install's first IPL), by the year its nucleus was built; never for V2R3 or V3,
    /// and never with V1's forms, whatever level the load source holds.
    #[test]
    fn the_v2r1_forms_follow_the_lic_level_and_else_the_nucleus_build_year() {
        assert!(v2r1_forms(Some(0x0443), None) && v2r1_forms(Some(0x0665), Some(92)));
        assert!(v2r1_forms(Some(0), Some(91)) && v2r1_forms(None, Some(92)));
        assert!(!v2r1_forms(Some(0x0766), Some(93)) && !v2r1_forms(Some(0x0A69), Some(96)));
        assert!(!v2r1_forms(Some(0), Some(93)) && !v2r1_forms(None, None));
        // a V1 nucleus loaded over a V2R1 or V2R2 load source: V1's forms alone
        for level in [0x0443, 0x0665] {
            assert!(v1_forms(Some(88)) && !v2r1_forms(Some(level), Some(88)));
        }
    }

    /// A D02 with two 6103-030 units: the
    /// chassis validates, and the MFIOP declares two disk resources, each behind its controller,
    /// with distinct keys (01000000 and 02000000), both with the CISC disk flag and only unit 1,
    /// the load source, with the load-source flag on a disk IPL.
    #[test]
    fn a_d02_with_two_disk_units_declares_both_on_the_mfiop() {
        let mut c = config::cisc_chassis(config::CiscModel::D02);
        c.disk_units.push(config::DiskUnit { number: 2, part: config::Part::new("6103", "030", "0000002"), image: config::dasd_image_file(2), load_source: false });
        assert_eq!(config::validate(&c).map_err(|e| e.0), Ok(()));
        let images = crate::assets::dasd_image_paths(&c, Path::new("/m"));
        let mut disks = mfiop_disks(&c, &images, None);
        assert_eq!(disks.iter().map(|d| (d.position, d.load_source, d.sectors)).collect::<Vec<_>>(), [(1, true, 0xBF108), (2, false, 0xBF108)]);
        assert_ne!(disks[0].image, disks[1].image, "each unit over its own image");
        disks.iter_mut().for_each(|d| d.image = None);
        use solstice_machine_impi::mfiop::{Function, LoadSource, Mfiop, Part};
        let decl = MfiopDeclaration {
            function: Function::Mfiop,
            iop: Part::new("9146", "001"),
            tape: None,
            disks,
            console: None,
            workstation: Part::new("2638", "001"),
            printers: Vec::new(),
            load_source: LoadSource::Disk,
            card_serial: None,
            console_serial: None,
            lan: None,
        };
        let t = Mfiop::new(&decl).unwrap().rst().unwrap();
        let entries: Vec<(u32, u8)> = (0..t[0] as usize).map(|i| (u32::from_be_bytes(t[4 + 32 * i..8 + 32 * i].try_into().unwrap()), t[4 + 32 * i + 0x1C])).collect();
        assert_eq!(entries, [(0xFFFF_FFFF, 0x80), (0x01FF_FFFF, 0x80), (0x0100_0000, 0x98), (0x02FF_FFFF, 0x80), (0x0200_0000, 0x88)]);
        // a second load source, a unit type the MFIOP does not hold, and a shared image are refused
        let mut two = c.clone();
        two.disk_units[1].load_source = true;
        assert!(config::validate(&two).unwrap_err().0.contains("[disk_unit.1] and [disk_unit.2] each say load_source = true"));
        let mut risc = c.clone();
        risc.disk_units[1].part = config::Part::new("6607", "050", "1000002");
        assert!(config::validate(&risc).is_err());
        let mut shared = c.clone();
        shared.disk_units[1].image = shared.disk_units[0].image.clone();
        assert!(config::validate(&shared).unwrap_err().0.contains("names that file too"));
    }

    /// A keystroke stands until the console's records are taken for the station, then is let go
    /// (the wait state naps again); one with nothing queued is let go at once.
    #[test]
    fn taking_the_operators_records_lets_the_keystroke_go() {
        use crate::console::{Kind, Record};
        let shared = Shared::new();
        let con = Console::new("0.0", None, None, shared.clone());
        con.queue(Record { kind: Kind::Aid, step: 1, rec: vec![0xF1], framelen: 0, sense: Vec::new(), write: 0 });
        shared.set_keystroke(true);
        let taken = take_operator(Some(&con), &shared);
        assert_eq!(taken.len(), 1);
        assert!(!shared.keystroke(), "the records are the station's: the keystroke is let go");
        shared.set_keystroke(true);
        assert!(take_operator(Some(&con), &shared).is_empty());
        assert!(!shared.keystroke());
    }

    /// At the control panel's power on the CISC machine performs an IPL type A or B from its
    /// load-source disk, and a type D when a cartridge is in the tape unit; anything else is
    /// refused in the machine's own words and the machine stays in standby.
    #[test]
    fn a_power_on_takes_the_ipl_types_the_cisc_machine_performs() {
        let empty = Media::default();
        let loaded = Media { disc: None, cartridge: Some(Cartridge { file: "/t/i.tap".into(), named: Named::given("/t/i.tap") }) };
        for t in [IplType::A, IplType::B] {
            assert_eq!(performs(t, &empty), Ok(()), "{t}");
        }
        assert_eq!(performs(IplType::D, &loaded), Ok(()));
        assert_eq!(performs(IplType::D, &empty), Err(NotPerformed::NoTape));
        assert_eq!(performs(IplType::C, &loaded), Err(NotPerformed::Type(IplType::C)));
        let Refused(why) = NotPerformed::NoTape.at_power_on();
        assert!(why.starts_with("an IPL type D of the CISC machine reads its install tape, and the tape unit is empty"), "{why}");
        let Refused(why) = NotPerformed::Type(IplType::C).at_power_on();
        assert!(why.starts_with("an IPL type C: the CISC machine performs a type D IPL"), "{why}");
        assert!(NotPerformed::NoTape.at_boot().starts_with("--ipl D: the CISC machine's D IPL reads the V3R2 install tape"));
    }

    /// A directed programmed IPL (0x14e) takes the type of the block the system staged at SP
    /// 0x0E00; any other request takes the control panel's, whatever 0x0E00 holds: nothing
    /// (a machine whose last IPL was the panel's), or an earlier directed IPL's block.
    #[test]
    fn only_a_directed_reipl_takes_the_staged_parameters() {
        use crate::system::IplMessage;
        let mut side_b = SpStorage::default();
        let mut staged = [0u8; 0x40];
        staged[0] = 0x41;
        staged[0x0A] = 0x80;
        side_b.set(STAGED_IPL_PARAMETERS, &staged);
        let nothing = SpStorage::default();
        assert_eq!(ReiplParameters::of(IplMessage::Directed), ReiplParameters::Staged);
        assert_eq!(reipl_type(IplMessage::Directed, &side_b, IplType::A), IplType::B, "the staged side");
        assert_eq!(reipl_type(IplMessage::Directed, &nothing, IplType::B), IplType::A, "side A staged");
        for m in [IplMessage::Programmed4e, IplMessage::Programmed, IplMessage::Cold, IplMessage::Programmed44e] {
            assert_eq!(ReiplParameters::of(m), ReiplParameters::Panel, "{m}");
            assert_eq!(reipl_type(m, &nothing, IplType::B), IplType::B, "{m}: nothing staged, the panel's B");
            assert_eq!(reipl_type(m, &side_b, IplType::A), IplType::A, "{m}: an old block staged, the panel's A");
        }
    }

    /// The IPL parameters say the IPL's type at +16 (SP 0x0A96), apart from the side at +0A: a
    /// directed re-IPL's staged block gets it from the service processor, and the side a type
    /// loads is B's alone for B.
    #[test]
    fn the_ipl_parameters_carry_the_type_apart_from_the_side() {
        use solstice_environment::cisc::Side;
        assert_eq!(IplType::ALL.map(disk_side), [Side::A, Side::B, Side::A, Side::A]);
        assert_eq!(IplType::ALL.map(IplType::code), [0, 1, 2, 3]);
        for t in [IplType::A, IplType::B] {
            let mut sp = SpStorage::default();
            let mut staged = [0u8; 0x40];
            staged[0] = 0x41;
            staged[0x0A] = if t == IplType::B { 0x80 } else { 0 };
            sp.set(STAGED_IPL_PARAMETERS, &staged);
            assert_eq!(staged_type(&sp), t);
            assert_eq!(take_staged_parameters(&mut sp, t), staged);
            let now = sp.field(IPL_PARAMETERS);
            assert_eq!(now[0x16], t.code(), "type {t} at +16");
            assert_eq!((now[0], now[0x0A]), (staged[0], staged[0x0A]), "the staged block otherwise as staged");
        }
    }

    /// Per-IPL SP VPD seeding, persisted `sp-nvram.json` system VPD records, and the boot banner
    /// use each CISC model's declared machine type (`9402` or `9404`) and exact 4-byte SP model
    /// alignment (preserving leading-space `" 200"` without trailing-space corruption).
    #[test]
    fn seed_system_vpd_and_banner_use_the_models_machine_type_and_four_byte_sp_model() {
        use solstice_machine_impi::mfiop::{Function, LoadSource, Part};
        use solstice_machine_impi::sp::{SYSTEM_MODEL, SYSTEM_SERIAL, SYSTEM_TYPE, SYSTEM_VPD};
        let dir = std::env::temp_dir().join(format!("solstice-cisc-sp-vpd-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("storage")).unwrap();

        let make_bus = |sp: Arc<Mutex<solstice_sp::ServiceProcessor>>| {
            let decl = MfiopDeclaration {
                function: Function::Mfiop,
                iop: Part::new("2642", "001"),
                tape: None,
                disks: Vec::new(),
                console: None,
                workstation: Part::new("2661", "001"),
                printers: Vec::new(),
                load_source: LoadSource::Disk,
                card_serial: None,
                console_serial: None,
                lan: None,
            };
            CiscBus::new(sp, &[], &decl, false).unwrap()
        };

        for (tag, model_text, want_type, want_model, want_banner) in [
            ("a02", "A02", [0xF9, 0xF4, 0xF0, 0xF2], [0xC1, 0xF0, 0xF2, 0x40], "a 9402 A02"),
            ("f02", "F02", [0xF9, 0xF4, 0xF0, 0xF2], [0xC6, 0xF0, 0xF2, 0x40], "a 9402 F02"),
            ("f04", "F04", [0xF9, 0xF4, 0xF0, 0xF2], [0xC6, 0xF0, 0xF4, 0x40], "a 9402 F04"),
            ("d02", "D02", [0xF9, 0xF4, 0xF0, 0xF2], [0xC4, 0xF0, 0xF2, 0x40], "a 9402 D02"),
            ("b10", "B10", [0xF9, 0xF4, 0xF0, 0xF2], [0xC2, 0xF1, 0xF0, 0x40], "a 9402 B10"),
            ("m200", " 200", [0xF9, 0xF4, 0xF0, 0xF4], [0x40, 0xF2, 0xF0, 0xF0], "a 9404 200"),
        ] {
            let mdir = dir.join(tag);
            std::fs::create_dir_all(mdir.join("storage")).unwrap();
            let mut cfg = config::cisc_chassis(config::CiscModel::of(model_text).unwrap_or(config::CiscModel::DEFAULT));
            cfg.machine.model = model_text.to_string();
            let store = crate::assets::nv_store(&mdir);
            let records = crate::chassis::factory_nv_typed(
                "10-1000001",
                "0004AC001234",
                config::cisc_machine_type(model_text),
                model_text,
                &cfg.machine.feature,
            )
            .unwrap();
            crate::chassis::write_nv(&store, &records, &[]).unwrap();

            let session = crate::session::open_session(&mdir, crate::session::TerminalMode::Trace, true, false, Box::new(std::io::sink())).unwrap();
            let look = ScreenText::from_profile(solstice_media::profile::default()).unwrap();
            let mut chassis = Chassis::new(cfg, session, "test", look);
            let mut bus = make_bus(chassis.sp.clone());

            seed_system_vpd(&mut chassis, &mut bus);
            assert_eq!(bus.service.storage_field(SYSTEM_TYPE), want_type, "{tag} SP 0x0A31");
            assert_eq!(bus.service.storage_field(SYSTEM_MODEL), want_model, "{tag} SP 0x0A35");
            assert_eq!(bus.service.storage_field(SYSTEM_SERIAL), [0x00, 0x00, 0x00, 0x10, 0x01, 0x00, 0x00, 0x01], "{tag} SP 0x0A1C");
            assert!(banner_machine_line(model_text).contains(want_banner), "{tag}: {}", banner_machine_line(model_text));

            // Persist the SP system VPD area to sp-nvram.json, corrupt its type/model with VLIC's
            // empty-record fallback (9401 + 4 zero bytes), and verify the next IPL restores the
            // model's declared type and exact 4-byte SP model while keeping the persisted serial.
            let mut area = bus.service.storage_field(SYSTEM_VPD).to_vec();
            let type_off = SYSTEM_TYPE.at - SYSTEM_VPD.at;
            let model_off = SYSTEM_MODEL.at - SYSTEM_VPD.at;
            assert_eq!(&area[type_off..type_off + 4], &want_type);
            assert_eq!(&area[model_off..model_off + 4], &want_model);
            crate::chassis::write_system_vpd(&store, &area, 42, 0x0451).unwrap();
            let persisted = crate::chassis::read_system_vpd(&store, SYSTEM_VPD.len).unwrap().unwrap();
            assert_eq!(&persisted[type_off..type_off + 4], &want_type, "{tag} persisted type");
            assert_eq!(&persisted[model_off..model_off + 4], &want_model, "{tag} persisted model");

            area[type_off..type_off + 4].copy_from_slice(&[0xF9, 0xF4, 0xF0, 0xF1]);
            area[model_off..model_off + 4].copy_from_slice(&[0, 0, 0, 0]);
            crate::chassis::write_system_vpd(&store, &area, 99, 0x0451).unwrap();
            let mut next_bus = make_bus(chassis.sp.clone());
            seed_system_vpd(&mut chassis, &mut next_bus);
            assert_eq!(next_bus.service.storage_field(SYSTEM_TYPE), want_type, "{tag} corrected SP 0x0A31");
            assert_eq!(next_bus.service.storage_field(SYSTEM_MODEL), want_model, "{tag} corrected SP 0x0A35");
            assert_eq!(next_bus.service.storage_field(SYSTEM_SERIAL), [0x00, 0x00, 0x00, 0x10, 0x01, 0x00, 0x00, 0x01], "{tag} kept serial");
            chassis.session.finish(None);
        }
        crate::remove_test_dir(&dir);
    }

    /// `mfiop_tape` wires the model's MFIOP tape bus position into `TapeUnit::position`: 00 for
    /// A02/F02/F04/D02/B10 and 07 for 917B-based models (Model 200), alongside multi-disk
    /// `mfiop_disks` at positions 01–04.
    #[test]
    fn mfiop_tape_uses_the_models_tape_bus_position_alongside_multi_disk_declarations() {
        use solstice_machine_impi::mfiop::{Function, LoadSource, Mfiop, MfiopDeclaration, Part, P03_TAPE_POSITION, TAPE_POSITION, WSC_IOP_PART};

        for model in config::CiscModel::ALL {
            let cfg = config::cisc_chassis(model);
            let tape = mfiop_tape(&cfg, None, Some("10-1000001")).expect("tape declared");
            let want_pos = if model == config::CiscModel::M200 { P03_TAPE_POSITION } else { TAPE_POSITION };
            assert_eq!(tape.position, want_pos, "{}", model.name());
            assert_eq!(tape.serial, "00001E0");
        }

        let mut cfg = config::cisc_chassis(config::CiscModel::M200);
        cfg.disk_units = (1..=4u32)
            .map(|number| config::DiskUnit {
                number,
                part: config::Part::new("6606", "030", &format!("{number:07}")),
                image: format!("storage/dasd{}.qcow2", number - 1),
                load_source: number == 1,
            })
            .collect();
        let tape = mfiop_tape(&cfg, None, Some("10-1234567")).expect("6378-001 tape declared");
        assert_eq!((tape.part.ccin.as_str(), tape.part.model.as_str(), tape.position), ("6378", "001", P03_TAPE_POSITION));
        assert_eq!(tape.serial, "34567E0");

        let images = crate::assets::dasd_image_paths(&cfg, Path::new("/m"));
        let mut disks = mfiop_disks(&cfg, &images, Some("10-1234567"));
        assert_eq!(disks.iter().map(|d| d.position).collect::<Vec<_>>(), vec![1, 2, 3, 4]);
        disks.iter_mut().for_each(|d| d.image = None);

        let decl = MfiopDeclaration {
            function: Function::Mfiop,
            iop: Part::new(config::CiscModel::M200.mfiop().0, config::CiscModel::M200.mfiop().1),
            tape: Some(tape),
            disks,
            console: None,
            workstation: Part::new(WSC_IOP_PART.0, WSC_IOP_PART.1),
            printers: Vec::new(),
            load_source: LoadSource::Disk,
            card_serial: None,
            console_serial: None,
            lan: None,
        };
        let mfiop = Mfiop::new(&decl).unwrap();
        let rst = mfiop.rst().unwrap();
        let key = |i: usize| u32::from_be_bytes([rst[4 + 32 * i], rst[5 + 32 * i], rst[6 + 32 * i], rst[7 + 32 * i]]);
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
    }

    /// `system_vpd` wires Model 200's pseudomodel (`"00B"`), processor pseudomodel (`"00B"`),
    /// control-store load ID (`0x8480_0030`), and extended model-feature table (`818002F1`) flag,
    /// while leaving existing A02/F02/F04/D02/B10 models on their legacy VPD path.
    #[test]
    fn system_vpd_wires_model_200_pseudomodel_cs_lid_and_extended_model_table() {
        let m200 = system_vpd(&config::cisc_chassis(config::CiscModel::M200));
        assert_eq!(m200.model, "200");
        assert_eq!(m200.display_model(), "200");
        assert_eq!(m200.pseudomodel.as_deref(), Some("00B"));
        assert_eq!(m200.lookup_model(), "00B");
        assert_eq!(m200.processor_pseudomodel.as_deref(), Some("00B"));
        assert_eq!(m200.feature, "2030");
        assert_eq!(m200.piece, "2030");
        assert_eq!(m200.cs_lid, 0x8480_0030);
        assert!(m200.extended_model_table);
        assert!(m200.uses_extended_model_table());

        // Leading-space model spelling in chassis.toml produces the exact same SystemVpd.
        let mut spaced = config::cisc_chassis(config::CiscModel::M200);
        spaced.machine.model = " 200".into();
        assert_eq!(system_vpd(&spaced), m200);

        for model in [config::CiscModel::A02, config::CiscModel::F02, config::CiscModel::F04, config::CiscModel::D02, config::CiscModel::B10] {
            let v = system_vpd(&config::cisc_chassis(model));
            assert_eq!(v.pseudomodel, None, "{}", model.name());
            assert_eq!(v.processor_pseudomodel, None, "{}", model.name());
            assert!(!v.uses_extended_model_table(), "{}", model.name());
        }
    }

    /// A D02's hand-over puts its model at system VPD +1EC, four characters with a blank first
    /// (`" D02"`), and three at +1E9.  OS/400 V2R1 takes `QMODEL` and the main card enclosure's
    /// model from +1EC, not from SP 0x0A35: with +1EC empty, `DSPSYSVAL QMODEL` is blank and
    /// CEC01 shows `9402-***` (public issue #262).
    #[test]
    fn a_d02s_system_vpd_has_its_model_where_v2r1_reads_it() {
        use solstice_machine_impi::handover::{Contract, MS_DEFAULT};
        let c = Contract::new(MS_DEFAULT).unwrap().with_system_vpd(&system_vpd(&config::cisc_chassis(config::CiscModel::D02)));
        let at = |addr: u64| c.system_vpd.iter().find(|p| p.at == addr).map(|p| p.bytes.clone());
        assert_eq!(at(0x1A00 + 0x1EC), Some(vec![0x40, 0xC4, 0xF0, 0xF2]), "system VPD +1EC: \" D02\"");
        assert_eq!(at(0x1A00 + 0x1E9), Some(vec![0xC4, 0xF0, 0xF2]), "system VPD +1E9: \"D02\"");
    }

    /// `seed_ipl_parameters` writes `SP 0x0AA0 = 917B`, `SP 0x0AA4 = 0x70` (Model 200 system
    /// package, enabling V3R2's no-MULIC path for feature 2030), and the `SP 0x0AC0` area
    /// directory on initial boot; re-seeding on a panel re-IPL restores `0x0AA0`/`0x0AA4` without
    /// clobbering `0x0AC0`, while non-200 models leave `SP 0x0AA4` zero; and `take_staged_parameters`
    /// preserves staged `917B`/`70` bytes across directed re-IPL.
    #[test]
    fn model_200_seeds_sp_ipl_system_package_and_preserves_it_across_reipl() {
        use solstice_machine_impi::mfiop::{Function, LoadSource, Part};
        use solstice_machine_impi::sp::SP_AREA_DIRECTORY;

        let dir = std::env::temp_dir().join(format!("solstice-cisc-sp-ipl-pkg-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("storage")).unwrap();

        let make_bus = |model: config::CiscModel| {
            let mdir = dir.join(model.name().trim());
            std::fs::create_dir_all(mdir.join("storage")).unwrap();
            let cfg = config::cisc_chassis(model);
            let session = crate::session::open_session(&mdir, crate::session::TerminalMode::Trace, true, false, Box::new(std::io::sink())).unwrap();
            let look = ScreenText::from_profile(solstice_media::profile::default()).unwrap();
            let mut ch = Chassis::new(cfg, session, "test", look);
            let decl = MfiopDeclaration {
                function: Function::Mfiop,
                iop: Part::new(model.mfiop().0, model.mfiop().1),
                tape: None,
                disks: Vec::new(),
                console: None,
                workstation: Part::new("2661", "001"),
                printers: Vec::new(),
                load_source: LoadSource::Disk,
                card_serial: None,
                console_serial: None,
                lan: None,
            };
            let mut bus = CiscBus::new(ch.sp.clone(), &[], &decl, false).unwrap();
            seed_ipl_parameters(&mut ch, &mut bus, model.mfiop().0, true);
            (ch, bus)
        };

        let (mut ch, mut bus) = make_bus(config::CiscModel::M200);
        assert_eq!(bus.service.storage_field(LOAD_SOURCE_CARD_TYPE), &[0x91, 0x7B]);
        assert_eq!(bus.service.storage_field(IPL_SYSTEM_PACKAGE), &[0x70]);
        let want_dir = solstice_machine_impi::sp::sp_area_directory(0x917B).unwrap();
        assert_eq!(bus.service.storage_field(SP_AREA_DIRECTORY), &want_dir);

        // Simulate a panel re-IPL where the IML pokes reset 0x0AA0 to 2642 and clear 0x0AA4.
        bus.service.set_storage_field(LOAD_SOURCE_CARD_TYPE, &[0x26, 0x42]);
        bus.service.set_storage_field(IPL_SYSTEM_PACKAGE, &[0x00]);
        seed_ipl_parameters(&mut ch, &mut bus, config::CiscModel::M200.mfiop().0, false);
        assert_eq!(bus.service.storage_field(LOAD_SOURCE_CARD_TYPE), &[0x91, 0x7B]);
        assert_eq!(bus.service.storage_field(IPL_SYSTEM_PACKAGE), &[0x70]);
        assert_eq!(bus.service.storage_field(SP_AREA_DIRECTORY), &want_dir);

        // Directed re-IPL preserves staged 917B + 0x70 copied from SP 0x0E00 -> 0x0A80.
        let mut storage = SpStorage::default();
        let mut staged = [0u8; 0x40];
        staged[0x00] = 0x41;
        staged[0x20..0x22].copy_from_slice(&[0x91, 0x7B]);
        staged[0x24] = 0x70;
        storage.set(STAGED_IPL_PARAMETERS, &staged);
        let _ = take_staged_parameters(&mut storage, IplType::A);
        assert_eq!(storage.field(LOAD_SOURCE_CARD_TYPE), &[0x91, 0x7B]);
        assert_eq!(storage.field(IPL_SYSTEM_PACKAGE), &[0x70]);
        assert_eq!(storage.field(IPL_TYPE_PARAMETER), &[IplType::A.code()]);

        // Non-200 models leave SP 0x0AA4 untouched (zero).
        for model in [config::CiscModel::A02, config::CiscModel::F02, config::CiscModel::F04, config::CiscModel::D02, config::CiscModel::B10] {
            let (_, b) = make_bus(model);
            assert_eq!(b.service.storage_field(IPL_SYSTEM_PACKAGE), &[0x00], "{}", model.name());
        }

        crate::remove_test_dir(&dir);
    }
}

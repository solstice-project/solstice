//! The display pipeline's provenance trace (`screen-trace.*`): for each selected 5250 write a
//! twinax display takes, where it came from and what it did.
//!
//! * **Submission**: the guest PC of the store that rang the command's doorbell (the machine
//!   hands the lap back at that store), its object and offset, the registers (SRR0 named too:
//!   a submission made under a system call names its caller there), the stack from r1, a
//!   back-chain walk (the back chain at `0(r1)`, the saved LR at `16(frame)`, the 64-bit
//!   PowerPC convention; it says where it ended) and the return addresses found on the stack
//!   whatever its layout (each doubleword after a branch that links).
//! * **Source**: where the bus gathered the command's DATA-OUT -- each descriptor's real address
//!   (in line, inside the request control block; out of line, through the I/O translation
//!   window), the effective addresses that map it now (the `E=R` form and every page-table
//!   entry for the page), the raw bytes, the bytes just past the transmitted length, and where
//!   the datastream sits in them.
//! * **Datastream**: the TH, RH and 5250 bytes the display took, decoded as the display decodes
//!   them (`screen_decode.rs`): each command and order with its row, column, attribute and text.
//! * **Screen**: the rows that differ between the screen before the write and after it.
//! * **Fate**: whether a later write replaced the text -- a Clear Unit, a Restore Screen, a
//!   write that paints every row, or one that overwrote the rows -- and by which record.
//! * **Bus**: the request id of the command, its op-end (ring slot, status), and the response
//!   the controller sent the system for it.
//!
//! The trace is off by default and costs nothing then: the bus reports provenance only while a
//! trace runs (`SpdBus::set_provenance`), and the system tests one flag per bus event.  While it
//! runs, every display write is looked at (a write the filters leave out can still replace one
//! they kept); only the selected ones are recorded.  Filters: station, screen rows, step range,
//! source object (of the submitting PC, SRR0, the back chain or a return address), command type.  Records
//! go to `screen-trace.jsonl` in the session directory, one JSON object per line, and the
//! newest [`RECORDS_KEPT`] stay in memory for the queries (`screen-trace.history` of a row,
//! `screen-trace.records`, `screen-trace.get`).

#[path = "screen_decode.rs"]
pub mod decode;

use std::collections::{BTreeMap, VecDeque};
use std::fs::File;
use std::io::Write;
use std::path::PathBuf;

use solstice_bus::{DataSource, Provenance};
use solstice_devices::Rendered;
use solstice_formats::json::{Object, Value};
use solstice_machine_ppcas::machine::{BusEvent, Machine, Register};
use solstice_machine_ppcas::PowerPcMachine;

use self::decode::{decode, hex, parse_command, Decoded};
use crate::debug::{Cx, DebugError, Reply};
use crate::system::System;

/// Records kept in memory for the queries (the file keeps them all).
pub const RECORDS_KEPT: usize = 2048;
/// Source bytes a record carries per descriptor (the rest is named by its length).
pub const SOURCE_SHOWN: usize = 0x2000;
/// Bytes shown past the end of each DATA-OUT descriptor's transmitted length.
pub const PAST_END: usize = 32;
/// Frames a back chain is walked through, at most.
pub const FRAMES: usize = 16;
/// Bytes of the stack shown from r1 at the submission.
pub const STACK_SHOWN: u64 = 0x80;
/// Bytes of the stack scanned from r1 for return addresses.
pub const STACK_SCAN: u64 = 0x800;
/// Effective addresses named for one source page, at most.
pub const FORMS: usize = 8;
/// The page table is scanned up to this size for a source page's mappings.
const TABLE_SCAN_MAX: u64 = 64 << 20;
/// The file the records go to, in the session directory.
pub const FILE: &str = "screen-trace.jsonl";
/// Earlier records a write is checked against for replacing their text.
const REPLACEMENT_WINDOW: usize = 64;

/// The 0x0d10 LD write: the command that carries a 5250 write (`solstice_iop::workstation`).
const LD_WRITE: u16 = 0x0d10;

// ------------------------------------------------------------------------------- filters

/// What a trace records.  Every part left empty selects everything.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Filter {
    /// Stations by LU number (`7 x port + switch setting`; the console is 0).
    pub stations: Vec<u8>,
    /// Screen rows (1-based, inclusive): a write that addresses or changes one.
    pub rows: Option<(u8, u8)>,
    /// Instruction steps (inclusive).
    pub steps: Option<(u64, u64)>,
    /// Objects the submitting PC, the last interrupt's SRR0, a frame of its back chain or a
    /// return address on its stack is in.
    pub objects: Vec<String>,
    /// 5250 command bytes the write carries (any of them).
    pub commands: Vec<u8>,
}

/// A station named `P.S` or by its LU number.
pub fn parse_station(text: &str) -> Result<u8, String> {
    if text.contains('.') {
        let at = crate::twinax::parse_address(text).map_err(|e| e.0)?;
        return Ok(u8::from(at.lu()));
    }
    text.trim().parse::<u8>().ok().filter(|n| *n < 56).ok_or_else(|| format!("station {text:?}: \"P.S\" (port.switch) or an LU number 0..55"))
}

/// "P.S" of an LU number.
pub fn station_name(lu: u8) -> String {
    format!("{}.{}", lu / 7, lu % 7)
}

/// A range `A..B`, `A-B` or one number.
fn parse_range<T: Copy + PartialOrd>(text: &str, number: impl Fn(&str) -> Option<T>) -> Result<(T, T), String> {
    let t = text.trim();
    let (a, b) = match t.split_once("..").or_else(|| t.split_once('-')) {
        Some((a, b)) => (number(a.trim()), number(b.trim())),
        None => (number(t), number(t)),
    };
    match (a, b) {
        (Some(a), Some(b)) if a <= b => Ok((a, b)),
        _ => Err(format!("{text:?}: a range is N, N..M or N-M with N <= M")),
    }
}

/// A step, a row, a record's number or a limit: a count ([`crate::debug::numbers`]).
fn number(s: &str) -> Option<u64> {
    crate::debug::numbers::count(s)
}

impl Filter {
    /// The filter of `key=value` words: `station=0.0,1.2 rows=9 rows=1..3 steps=100..200
    /// object=OBJ command=wtd,clear`.
    pub fn parse_words(words: &[&str]) -> Result<Filter, String> {
        let mut f = Filter::default();
        for w in words {
            let (k, v) = w.split_once('=').ok_or_else(|| format!("{w:?}: a filter is key=value (station, rows, steps, object, command)"))?;
            f.set(k, v)?;
        }
        Ok(f)
    }

    fn set(&mut self, key: &str, value: &str) -> Result<(), String> {
        match key {
            "station" | "stations" => {
                for s in value.split(',') {
                    self.stations.push(parse_station(s)?);
                }
            }
            "row" | "rows" => {
                self.rows = Some(parse_range(value, |s| s.parse::<u8>().ok().filter(|r| *r >= 1))?);
            }
            "step" | "steps" => self.steps = Some(parse_range(value, number)?),
            "object" | "objects" => self.objects.extend(value.split(',').map(|s| s.trim().to_string())),
            "command" | "commands" => {
                for c in value.split(',') {
                    self.commands.push(parse_command(c).ok_or_else(|| format!("command {c:?}: a 5250 command byte or name (wtd, clear, restore, save, wsf, ...)"))?);
                }
            }
            other => return Err(format!("{other:?}: not a filter (station, rows, steps, object, command)")),
        }
        Ok(())
    }

    /// The filter of a request's arguments (each optional): `station` (text or a list),
    /// `rows`, `steps`, `object`, `command` (text or a list).
    pub fn from_args(args: &Object) -> Result<Filter, String> {
        let mut f = Filter::default();
        for key in ["station", "stations", "rows", "row", "steps", "step", "object", "objects", "command", "commands"] {
            let Some(v) = args.get(key) else { continue };
            let text = match v {
                Value::String(s) => s.clone(),
                Value::Int(i) => i.to_string(),
                Value::Array(a) => a.iter().map(|x| x.as_str().map(str::to_string).unwrap_or_else(|| x.dump())).collect::<Vec<_>>().join(","),
                other => return Err(format!("{key}: {} is not a filter value", other.dump())),
            };
            f.set(key, &text)?;
        }
        Ok(f)
    }

    pub fn to_json(&self) -> Object {
        let mut o = Object::new();
        o.set("stations", Value::from(self.stations.iter().map(|l| station_name(*l)).collect::<Vec<_>>()));
        o.set("rows", self.rows.map(|(a, b)| Value::from(vec![u64::from(a), u64::from(b)])));
        o.set("steps", self.steps.map(|(a, b)| Value::from(vec![a, b])));
        o.set("objects", Value::from(self.objects.clone()));
        o.set("commands", Value::from(self.commands.iter().map(|c| format!("{c:02x}")).collect::<Vec<_>>()));
        o
    }

    fn station(&self, lu: u8) -> bool {
        self.stations.is_empty() || self.stations.contains(&lu)
    }

    fn step(&self, step: u64) -> bool {
        self.steps.map_or(true, |(a, b)| a <= step && step <= b)
    }

    fn command(&self, d: &Decoded) -> bool {
        self.commands.is_empty() || d.commands().iter().any(|c| self.commands.contains(c) || (*c == 0x70 && self.commands.contains(&0xf3)))
    }

    fn row(&self, rows: &[u8]) -> bool {
        self.rows.map_or(true, |(a, b)| rows.iter().any(|r| a <= *r && *r <= b))
    }

    fn object(&self, objects: &[String]) -> bool {
        self.objects.is_empty() || objects.iter().any(|o| self.objects.iter().any(|f| f.eq_ignore_ascii_case(o)))
    }
}

// ------------------------------------------------------------------------------- records

/// A row that differs between the screen before a write and after it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RowDiff {
    pub row: u8,
    pub before: String,
    pub after: String,
    /// The attribute plane of the row changed.
    pub attrs: bool,
}

/// A later write that replaced a record's text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Replacement {
    /// The record of the replacing write, when it was recorded.
    pub by: Option<u64>,
    pub step: u64,
    /// `clear`, `restore`, `full-screen write` or `overwrite`.
    pub how: &'static str,
    /// The rows of the record's text that no longer show it.
    pub rows: Vec<u8>,
}

/// One display write, traced.
#[derive(Clone, Debug)]
pub struct Record {
    pub id: u64,
    /// Instructions retired when the write was taken (at the submitting store).
    pub step: u64,
    /// The bus's clock at the doorbell (the controller's own step).
    pub bus_step: u64,
    pub port: u16,
    pub lu: u8,
    pub conn: u32,
    pub definite: bool,
    /// The read the write arms, if any.
    pub read: String,
    /// The display refused it: (sense, why).
    pub rejected: Option<(u32, String)>,
    pub submit: Option<Object>,
    pub source: Option<Object>,
    /// The command (code, RRCB request id).
    pub request: Option<(u16, u32)>,
    /// Its op-end: (ring slot, status).
    pub op_end: Option<(u64, u32)>,
    /// The controller's response: (inbound post number, ring slot, bus step, what).
    pub response: Option<(u64, u64, u64, String)>,
    /// TH, RH and the datastream.
    pub frame: Vec<u8>,
    pub decoded: Decoded,
    pub diff: Vec<RowDiff>,
    pub replaced: Option<Replacement>,
}

impl Record {
    fn lsid(&self) -> Option<u8> {
        self.frame.get(1).copied()
    }

    /// The datastream: the frame after its TH and RH.
    pub fn datastream(&self) -> &[u8] {
        self.frame.get(5..).unwrap_or(&[])
    }

    /// Rows the write addressed, painted or changed.
    pub fn rows(&self) -> Vec<u8> {
        let mut r = self.decoded.rows();
        r.extend(self.diff.iter().map(|d| d.row));
        r.sort_unstable();
        r.dedup();
        r
    }

    pub fn to_json(&self) -> Object {
        let mut o = Object::new();
        o.set("event", "write");
        o.set("id", self.id);
        o.set("step", self.step);
        o.set("bus_step", self.bus_step);
        o.set("station", station_name(self.lu));
        o.set("lu", u64::from(self.lu));
        o.set("port", u64::from(self.port));
        o.set("conn", u64::from(self.conn));
        o.set("lsid", self.lsid().map(|l| format!("{l:02x}")));
        o.set("definite", self.definite);
        o.set("read", self.read.clone());
        if let Some((sense, why)) = &self.rejected {
            o.set("rejected", Object::new().with("sense", format!("{sense:08x}")).with("why", why.clone()));
        }
        o.set("submit", self.submit.clone());
        o.set("source", self.source.clone());
        let mut bus = Object::new();
        bus.set("request_id", self.request.map(|(_, id)| format!("{id:08x}")));
        bus.set("code", self.request.map(|(c, _)| format!("{c:04x}")));
        bus.set("op_end", self.op_end.map(|(slot, status)| Object::new().with("slot", slot).with("status", format!("{status:08x}"))));
        bus.set(
            "response",
            self.response.as_ref().map(|(seq, slot, step, why)| Object::new().with("inbound", *seq).with("slot", *slot).with("bus_step", *step).with("what", why.clone())),
        );
        o.set("bus", bus);
        o.set("th", hex(self.frame.get(..2).unwrap_or(&[])));
        o.set("rh", hex(self.frame.get(2..5).unwrap_or(&[])));
        o.set("datastream", hex(self.datastream()));
        o.set("commands", Value::from(self.decoded.commands().iter().map(|c| format!("{c:02x} {}", decode::command_name(*c))).collect::<Vec<_>>()));
        o.set("ops", Value::from(self.decoded.ops.iter().map(|op| op.to_json()).collect::<Vec<_>>()));
        o.set("rows", Value::from(self.rows().into_iter().map(u64::from).collect::<Vec<_>>()));
        o.set("diff", Value::from(self.diff.iter().map(diff_json).collect::<Vec<_>>()));
        o.set("replaced", self.replaced.as_ref().map(replacement_json));
        o
    }
}

fn diff_json(d: &RowDiff) -> Object {
    Object::new().with("row", u64::from(d.row)).with("before", d.before.clone()).with("after", d.after.clone()).with("attrs_changed", d.attrs)
}

fn replacement_json(r: &Replacement) -> Object {
    Object::new()
        .with("by", r.by)
        .with("step", r.step)
        .with("how", r.how)
        .with("rows", Value::from(r.rows.iter().map(|x| u64::from(*x)).collect::<Vec<_>>()))
}

/// The rows that differ between two renderings of a screen (text or attribute plane); with no
/// rendering before, every row of the one after.
pub fn diff(before: Option<&Rendered>, after: &Rendered) -> Vec<RowDiff> {
    let cols = after.rows.first().map_or(80, |r| r.chars().count());
    let bcols = before.and_then(|b| b.rows.first()).map_or(cols, |r| r.chars().count());
    let blank = String::new();
    let mut out = Vec::new();
    for (i, row) in after.rows.iter().enumerate() {
        let was = before.and_then(|b| b.rows.get(i)).unwrap_or(&blank);
        let plane_after = after.attrs.get(i * cols..(i + 1) * cols);
        let plane_before = before.and_then(|b| b.attrs.get(i * bcols..(i + 1) * bcols));
        let attrs = before.is_some() && plane_after != plane_before;
        if before.is_none() || was != row || attrs {
            out.push(RowDiff { row: i as u8 + 1, before: was.clone(), after: row.clone(), attrs });
        }
    }
    out
}

// --------------------------------------------------------------------------- the tracer

/// What the trace reads from the machine and the system around it.
pub trait Env {
    /// Instructions retired now.
    fn step(&self) -> u64;
    /// The display `port`/`lu`'s screen now.
    fn screen(&self, port: u16, lu: u8) -> Option<Rendered>;
    /// The submitting instruction, its object, registers and back chain.
    fn submission(&mut self) -> Option<Object>;
    fn read_real(&mut self, real: u64, len: usize) -> Option<Vec<u8>>;
    /// The effective addresses that map the real page of `real` now (its offset kept).
    fn effective_forms(&mut self, real: u64) -> Vec<u64>;
    fn say(&mut self, line: &str);
}

/// A command's DATA-OUT as the bus reported where it lay.
#[derive(Clone, Debug)]
struct Gathered {
    code: u16,
    conn: u32,
    request_id: u32,
    bus_step: u64,
    block: Vec<u8>,
    sources: Vec<DataSource>,
}

/// Counts of what the trace saw.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Counts {
    pub writes: u64,
    pub recorded: u64,
    pub replaced: u64,
}

/// The trace: on or off, its filter, its records.  Host state: not part of the machine's.
#[derive(Default)]
pub struct Tracer {
    pub on: bool,
    pub filter: Filter,
    /// The step the trace was started at.
    started: Option<u64>,
    file: Option<(PathBuf, File)>,
    records: VecDeque<Record>,
    next_id: u64,
    /// Each station's screen as the trace last saw it, by (port, LU).
    screens: BTreeMap<(u16, u8), Rendered>,
    gathered: VecDeque<Gathered>,
    pub counts: Counts,
}

impl Tracer {
    /// Start (or restart with a new filter): records go on to `dir/screen-trace.jsonl`.
    pub fn start(&mut self, filter: Filter, step: u64, dir: Option<&std::path::Path>) -> Result<(), String> {
        if self.file.is_none() {
            if let Some(dir) = dir {
                let path = dir.join(FILE);
                let f = std::fs::OpenOptions::new().create(true).append(true).open(&path).map_err(|e| format!("{}: {e}", path.display()))?;
                self.file = Some((path, f));
            }
        }
        self.on = true;
        self.filter = filter;
        self.started = Some(step);
        self.gathered.clear();
        let line = Object::new().with("event", "start").with("step", step).with("filter", self.filter.to_json());
        self.emit(&line);
        Ok(())
    }

    pub fn stop(&mut self, step: u64) {
        if !self.on {
            return;
        }
        self.on = false;
        let line = Object::new().with("event", "stop").with("step", step).with("recorded", self.counts.recorded).with("writes", self.counts.writes);
        self.emit(&line);
        self.gathered.clear();
    }

    fn emit(&mut self, o: &Object) {
        if let Some((_, f)) = self.file.as_mut() {
            let _ = writeln!(f, "{}", Value::from(o.clone()).dump());
        }
    }

    pub fn status(&self) -> Object {
        let mut o = Object::new();
        o.set("on", self.on);
        o.set("filter", self.filter.to_json());
        o.set("started", self.started);
        o.set("file", self.file.as_ref().map(|(p, _)| p.display().to_string()));
        o.set("writes", self.counts.writes);
        o.set("recorded", self.counts.recorded);
        o.set("replaced", self.counts.replaced);
        o.set("kept", self.records.len() as u64);
        o.set("first", self.records.front().map(|r| r.id));
        o.set("last", self.records.back().map(|r| r.id));
        o
    }

    pub fn records(&self) -> impl Iterator<Item = &Record> {
        self.records.iter()
    }

    /// Forget the screens (a new machine: a new IPL).
    pub fn new_machine(&mut self) {
        self.screens.clear();
        self.gathered.clear();
    }

    /// The screen of `port`/`lu` as it stands now becomes the one the next write is compared
    /// with (the operator's keystrokes and a repaint change it with no host write).
    pub fn refresh(&mut self, port: u16, lu: u8, now: Option<Rendered>) {
        match now {
            Some(r) => {
                self.screens.insert((port, lu), r);
            }
            None => {
                self.screens.remove(&(port, lu));
            }
        }
    }

    /// The stations whose screens the trace holds.
    pub fn stations(&self) -> Vec<(u16, u8)> {
        self.screens.keys().copied().collect()
    }

    /// One bus event, while the trace runs.
    pub fn observe(&mut self, ev: &BusEvent, env: &mut dyn Env) {
        match ev.kind.as_str() {
            "provenance" => match &ev.provenance {
                Some(Provenance::Command { code, conn, request_id, step, block, sources }) => {
                    if *code == LD_WRITE {
                        self.gathered.push_back(Gathered { code: *code, conn: *conn, request_id: *request_id, bus_step: *step, block: block.clone(), sources: sources.clone() });
                        while self.gathered.len() > 16 {
                            self.gathered.pop_front();
                        }
                    }
                }
                Some(Provenance::Inbound { seq, slot, conn, step, why }) => self.response(*seq, *slot, *conn, *step, why),
                None => {}
            },
            "posted" if ev.record_kind == "command" => {
                if let Some(r) = self.records.iter_mut().rev().take(REPLACEMENT_WINDOW).find(|r| r.op_end.is_none() && r.request.is_some_and(|(_, id)| id == ev.request_id)) {
                    r.op_end = Some((ev.slot, ev.status));
                    let line = Object::new().with("event", "op-end").with("id", r.id).with("slot", ev.slot).with("status", format!("{:08x}", ev.status));
                    self.emit(&line);
                }
            }
            "console_write" if ev.record_kind != "Print" => self.write(ev, None, env),
            "console_rejected" => self.rejected(ev, env),
            "console_repaint" => self.refresh(ev.port, ev.lu, env.screen(ev.port, ev.lu)),
            _ => {}
        }
    }

    /// The controller's response to a write the trace holds: `+RSP` or `-RSP` on its LSID.
    fn response(&mut self, seq: u64, slot: u64, conn: u32, step: u64, why: &str) {
        if !(why.starts_with("+RSP(FMD write)") || why.starts_with("-RSP")) {
            return;
        }
        let lsid = why.rsplit("LSID 0x").next().and_then(|t| u8::from_str_radix(t.get(..2)?, 16).ok());
        let Some(r) = self
            .records
            .iter_mut()
            .filter(|r| r.conn == conn && r.response.is_none() && (r.definite || r.rejected.is_some()) && lsid.map_or(true, |l| r.lsid() == Some(l)))
            .find(|r| r.bus_step <= step)
        else {
            return;
        };
        r.response = Some((seq, slot, step, why.to_string()));
        let line = Object::new().with("event", "response").with("id", r.id).with("inbound", seq).with("slot", slot).with("what", why);
        self.emit(&line);
    }

    /// The DATA-OUT the bus gathered for the write of `bus_step` on `conn`.
    fn gathered_for(&self, conn: u32, bus_step: u64) -> Option<&Gathered> {
        self.gathered.iter().rev().find(|g| g.conn == conn && g.bus_step == bus_step)
    }

    /// A write the display refused: its frame is built from the bytes the bus gathered.
    fn rejected(&mut self, ev: &BusEvent, env: &mut dyn Env) {
        let g = self.gathered.iter().rev().find(|g| g.bus_step == ev.step).cloned();
        let mut w = ev.clone();
        if let Some(g) = g {
            let data = gather_bytes(&g, env);
            let frame = entries(&g.block).into_iter().find_map(|(at, len)| {
                let piu = data.get(at..at + len)?;
                (piu.len() >= 5 && piu[1] & 0x3f == ev.lu).then(|| piu.to_vec())
            });
            w.bytes = frame.unwrap_or_default();
            w.conn = g.conn;
        }
        // RH1's exception-response bit clear: a definite response was asked
        w.definite = w.bytes.get(3).is_some_and(|rh1| rh1 & 0x10 == 0);
        self.write(&w, Some((ev.sense, ev.text.clone())), env);
    }

    /// A write the display took (or refused: `rejected`).
    fn write(&mut self, ev: &BusEvent, rejected: Option<(u32, String)>, env: &mut dyn Env) {
        self.counts.writes += 1;
        let key = (ev.port, ev.lu);
        let after = env.screen(ev.port, ev.lu);
        let before = match &after {
            Some(a) => self.screens.insert(key, a.clone()),
            None => self.screens.remove(&key),
        };
        let size = |r: &Rendered| (r.rows.len(), r.rows.first().map_or(80, |x| x.chars().count()));
        let before_size = before.as_ref().map(size).unwrap_or((24, 80));
        let after_size = after.as_ref().map(size).unwrap_or(before_size);
        let frame = ev.bytes.clone();
        let decoded = decode(frame.get(5..).unwrap_or(&[]), before_size, (after_size != before_size).then_some(after_size));
        let step = env.step();
        let id = self.next_id + 1;

        // A write the filters leave out can still replace the text of one they kept; a write
        // the display refused changed nothing.
        let replacing = if rejected.is_some() { Vec::new() } else { self.replacements(key, &decoded, after.as_ref(), after_size.0, step) };

        let diff = after.as_ref().map(|a| diff(before.as_ref(), a)).unwrap_or_default();
        let f = &self.filter;
        let mut rows = decoded.rows();
        rows.extend(diff.iter().map(|d| d.row));
        let selected = f.station(ev.lu) && f.step(step) && f.command(&decoded) && f.row(&rows);
        let submit = if selected { env.submission() } else { None };
        let objects: Vec<String> = submit
            .as_ref()
            .map(|s| {
                let mut v: Vec<String> = [s.get("object"), s.get("srr0_at").and_then(|x| x.get("object"))].into_iter().flatten().filter_map(Value::as_str).map(str::to_string).collect();
                for list in ["backtrace", "return_addresses"] {
                    if let Some(frames) = s.get(list).and_then(Value::as_array) {
                        v.extend(frames.iter().filter_map(|fr| fr.get("object").and_then(Value::as_str).map(str::to_string)));
                    }
                }
                v
            })
            .unwrap_or_default();
        let recorded = selected && f.object(&objects);
        for (rid, rep) in replacing {
            let rep = Replacement { by: recorded.then_some(id), ..rep };
            let line = Object::new().with("event", "replaced").with("id", rid).with("replaced", replacement_json(&rep));
            if let Some(r) = self.records.iter_mut().find(|r| r.id == rid) {
                env.say(&format!(
                    "screen-trace #{rid}: its text on row(s) {} replaced at step {step} ({}{})",
                    rep.rows.iter().map(u8::to_string).collect::<Vec<_>>().join(","),
                    rep.how,
                    rep.by.map(|b| format!(", by #{b}")).unwrap_or_default()
                ));
                r.replaced = Some(rep);
            }
            self.counts.replaced += 1;
            self.emit(&line);
        }
        if !recorded {
            return;
        }
        self.next_id = id;
        let g = self.gathered_for(ev.conn, ev.step).cloned();
        let source = g.as_ref().map(|g| source_json(g, &frame, env));
        let rec = Record {
            id,
            step,
            bus_step: ev.step,
            port: ev.port,
            lu: ev.lu,
            conn: ev.conn,
            definite: ev.definite,
            read: ev.record_kind.clone(),
            rejected,
            submit,
            source,
            request: g.as_ref().map(|g| (g.code, g.request_id)),
            op_end: None,
            response: None,
            frame,
            decoded,
            diff,
            replaced: None,
        };
        self.counts.recorded += 1;
        env.say(&summary(&rec));
        let json = rec.to_json();
        self.emit(&json);
        self.records.push_back(rec);
        while self.records.len() > RECORDS_KEPT {
            self.records.pop_front();
        }
    }

    /// The records of station `key` whose text the write `decoded` (screen `after`, `rows`
    /// rows) replaced, and how.
    fn replacements(&self, key: (u16, u8), decoded: &Decoded, after: Option<&Rendered>, rows: usize, step: u64) -> Vec<(u64, Replacement)> {
        let cmds = decoded.commands();
        let painted = decoded.rows();
        let how = if cmds.iter().any(|c| *c == 0x40 || *c == 0x20) {
            Some("clear")
        } else if cmds.contains(&0x12) {
            Some("restore")
        } else if rows > 0 && painted.len() >= rows {
            Some("full-screen write")
        } else {
            None
        };
        let mut out = Vec::new();
        for r in self.records.iter().rev().take(REPLACEMENT_WINDOW) {
            if (r.port, r.lu) != key || r.replaced.is_some() || r.rejected.is_some() {
                continue;
            }
            // the rows where the record's text runs no longer show them
            let mut gone: Vec<u8> = r
                .decoded
                .texts()
                .into_iter()
                .filter(|(row, col, text)| {
                    let Some(now) = after.and_then(|a| a.rows.get(*row as usize - 1)) else { return true };
                    let at: String = now.chars().skip(*col as usize - 1).take(text.chars().count()).collect();
                    at != *text
                })
                .map(|(row, ..)| row)
                .collect();
            if r.decoded.texts().is_empty() {
                continue;
            }
            gone.sort_unstable();
            gone.dedup();
            match how {
                Some(h) => out.push((r.id, Replacement { by: None, step, how: h, rows: gone })),
                None => {
                    let over: Vec<u8> = gone.into_iter().filter(|x| painted.contains(x)).collect();
                    if !over.is_empty() {
                        out.push((r.id, Replacement { by: None, step, how: "overwrite", rows: over }));
                    }
                }
            }
        }
        out
    }

    /// The history of row `row` (of station `lu`, or of every station): each kept record that
    /// addressed, painted or changed it, oldest first (the newest `limit`), with the row before
    /// and after, the operations on it and its fate; and the row as the trace last saw it.
    pub fn history(&self, lu: Option<u8>, row: u8, limit: usize) -> Object {
        let mut out = Vec::new();
        for r in self.records.iter().filter(|r| lu.map_or(true, |l| r.lu == l)) {
            let ops: Vec<Value> = r.decoded.ops.iter().filter(|o| o.rows(r.decoded.cols).contains(&row)).map(|o| Value::from(o.to_json())).collect();
            let d = r.diff.iter().find(|d| d.row == row);
            if ops.is_empty() && d.is_none() {
                continue;
            }
            let mut o = Object::new();
            o.set("id", r.id);
            o.set("step", r.step);
            o.set("station", station_name(r.lu));
            o.set("before", d.map(|d| d.before.clone()));
            o.set("after", d.map(|d| d.after.clone()));
            o.set("changed", d.is_some());
            o.set("ops", Value::from(ops));
            o.set(
                "submit",
                r.submit.as_ref().map(|s| {
                    Object::new()
                        .with("pc", s.get("pc").cloned().unwrap_or(Value::Null))
                        .with("object", s.get("object").cloned().unwrap_or(Value::Null))
                        .with("offset", s.get("offset").cloned().unwrap_or(Value::Null))
                }),
            );
            o.set("source_real", r.source.as_ref().and_then(|s| s.get("segments")?.as_array()?.first()?.get("real").cloned()));
            o.set("rejected", r.rejected.as_ref().map(|(s, _)| format!("{s:08x}")));
            o.set("replaced", r.replaced.as_ref().filter(|x| x.rows.contains(&row) || x.how != "overwrite").map(replacement_json));
            out.push(Value::from(o));
        }
        let skip = out.len().saturating_sub(limit);
        let shown: Vec<Value> = out.into_iter().skip(skip).collect();
        let now = self.screens.iter().find(|((_, l), _)| *l == lu.unwrap_or(0)).and_then(|(_, s)| s.rows.get(row as usize - 1).cloned());
        Object::new().with("row", u64::from(row)).with("station", station_name(lu.unwrap_or(0))).with("now", now).with("writes", Value::from(shown))
    }
}

/// The 0x0d10 block's entries: (offset in the DATA-OUT, length) of each PIU
/// (`solstice_iop::workstation::block`: the entry's length at +0, its DATA-OUT count at +4).
fn entries(block: &[u8]) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let (mut off, mut at) = (0usize, 0usize);
    while off + 12 <= block.len() {
        let len = u16::from_be_bytes([block[off], block[off + 1]]) as usize;
        let data = u16::from_be_bytes([block[off + 4], block[off + 5]]) as usize;
        if len < 12 {
            break;
        }
        out.push((at, data));
        at += data;
        off += len;
    }
    out
}

/// The DATA-OUT bytes, read back from where the bus gathered them (descriptor order).
fn gather_bytes(g: &Gathered, env: &mut dyn Env) -> Vec<u8> {
    let mut out = Vec::new();
    for s in &g.sources {
        match s.real.and_then(|r| env.read_real(r, s.len as usize)) {
            Some(b) => out.extend_from_slice(&b),
            None => out.extend(std::iter::repeat(0).take(s.len as usize)),
        }
    }
    out
}

/// The source of a write: each DATA-OUT descriptor with its real and effective addresses, its
/// bytes and the bytes past its end, and where the frame's datastream lies in them.
fn source_json(g: &Gathered, frame: &[u8], env: &mut dyn Env) -> Object {
    let mut segments = Vec::new();
    let mut all = Vec::new();
    for (i, s) in g.sources.iter().enumerate() {
        let mut o = Object::new();
        o.set("index", i as u64);
        o.set("in_line", s.token.is_none());
        o.set("token", s.token.map(|t| format!("{t:08x}")));
        o.set("len", u64::from(s.len));
        o.set("real", s.real.map(|r| format!("{r:08x}")));
        let bytes = s.real.and_then(|r| env.read_real(r, s.len as usize));
        if let Some(r) = s.real {
            let forms = env.effective_forms(r);
            o.set("ea", Value::from(forms.iter().map(|ea| format!("{ea:016x}")).collect::<Vec<_>>()));
            let past = env.read_real(r + u64::from(s.len), PAST_END);
            o.set("past_end", past.map(|b| hex(&b)));
        }
        o.set("bytes", bytes.as_ref().map(|b| hex(&b[..b.len().min(SOURCE_SHOWN)])));
        all.extend(bytes.unwrap_or_else(|| vec![0; s.len as usize]));
        segments.push(Value::from(o));
    }
    let mut o = Object::new();
    o.set("request_id", format!("{:08x}", g.request_id));
    o.set("block", hex(&g.block));
    o.set("segments", Value::from(segments));
    o.set("data_out_len", all.len() as u64);
    // where the frame's RU (for a chain, each element's) lies in the DATA-OUT
    let ds = frame.get(5..).unwrap_or(&[]);
    let mut pieces = Vec::new();
    let mut covered = 0usize;
    for (at, len) in entries(&g.block) {
        let Some(piu) = all.get(at..at + len) else { continue };
        if piu.len() < 5 || frame.len() < 2 || piu[1] != frame[1] {
            continue;
        }
        let ru = &piu[5..];
        if !ru.is_empty() && ds.get(covered..covered + ru.len()) == Some(ru) {
            pieces.push(Value::from(
                Object::new().with("data_out_offset", (at + 5) as u64).with("len", ru.len() as u64).with("datastream_offset", covered as u64),
            ));
            covered += ru.len();
        }
    }
    o.set("datastream_at", Value::from(pieces));
    o.set("datastream_found", !ds.is_empty() && covered == ds.len());
    o
}

/// The trace line of a record.
fn summary(r: &Record) -> String {
    let at = r
        .submit
        .as_ref()
        .map(|s| {
            let pc = s.get("pc").and_then(Value::as_str).unwrap_or("?").to_string();
            match (s.get("object").and_then(Value::as_str), s.get("offset").and_then(Value::as_str)) {
                (Some(o), Some(off)) => format!(" from pc {pc} ({o}+{off})"),
                _ => format!(" from pc {pc}"),
            }
        })
        .unwrap_or_default();
    let src = r
        .source
        .as_ref()
        .and_then(|s| s.get("segments")?.as_array()?.first()?.get("real")?.as_str().map(|x| format!(", source real {x}")))
        .unwrap_or_default();
    let rows: Vec<String> = r.diff.iter().map(|d| d.row.to_string()).collect();
    format!(
        "screen-trace #{} step {} station {}: {} byte(s), {} op(s), {}{}{}{}",
        r.id,
        r.step,
        station_name(r.lu),
        r.datastream().len(),
        r.decoded.ops.len(),
        if rows.is_empty() { "no row changed".to_string() } else { format!("row(s) {} changed", rows.join(",")) },
        at,
        src,
        r.rejected.as_ref().map(|(s, _)| format!(", REJECTED sense {s:08x}")).unwrap_or_default()
    )
}

// ------------------------------------------------------------------- the machine's side

/// The trace's view of a running machine and its system.
pub(crate) struct MachineEnv<'a, 'r> {
    pub m: &'a mut Machine,
    pub sys: &'a mut System<'r>,
}

impl Env for MachineEnv<'_, '_> {
    fn step(&self) -> u64 {
        crate::debug::service::retired(self.m)
    }

    fn screen(&self, port: u16, lu: u8) -> Option<Rendered> {
        self.m.console_screen(port, lu)
    }

    fn submission(&mut self) -> Option<Object> {
        Some(submission(self.m, self.sys))
    }

    fn read_real(&mut self, real: u64, len: usize) -> Option<Vec<u8>> {
        self.m.read_real(real, len).ok()
    }

    fn effective_forms(&mut self, real: u64) -> Vec<u64> {
        effective_forms(self.m, real)
    }

    fn say(&mut self, line: &str) {
        self.sys.say(&format!("DEBUG| {line}"));
    }
}

/// Where code at `ea` is: its object and offset, its location's name.
fn locate(m: &Machine, sys: &System, ea: u64, real: Option<u64>) -> Object {
    // the placed image's own forms first: the processor's state at the submission may not be
    // the one the code runs under
    let real = real.or_else(|| sys.environment.symbols.as_ref().and_then(|s| s.real_of_ea(ea))).or_else(|| m.translate(ea, false));
    let at = super::symbols::object_at(&sys.environment, ea, real);
    let mut o = Object::new();
    o.set("pc", format!("{ea:016x}"));
    o.set("real", real.map(|r| format!("{r:08x}")));
    o.set("object", at.as_ref().map(|(o, _)| o.clone()));
    o.set("offset", at.as_ref().map(|(_, off)| format!("{off:x}")));
    o.set("location", sys.environment.name_code(ea));
    o
}

/// The submitting store (the instruction whose doorbell store handed the lap back; the PC
/// when the last hand-back was not the bus's), the registers and the back chain.
fn submission(m: &Machine, sys: &System) -> Object {
    let (pc, real, exact) = match &sys.last_trap {
        Some(t) if t.kind == "bus" => (t.pc, Some(t.fetch_real), true),
        _ => (m.read(Register::Pc), None, false),
    };
    let mut o = locate(m, sys, pc, real);
    o.set("doorbell_store", exact);
    let insn = crate::debug::service::instruction_at(m, pc);
    o.set("instruction", insn.word.map(|w| format!("{w:08x}")));
    o.set("disassembly", insn.disassembly);
    let mut regs = Object::new();
    for (name, r) in [("lr", Register::Lr), ("r1", Register::Gpr(1)), ("r2", Register::Gpr(2)), ("r3", Register::Gpr(3)), ("r4", Register::Gpr(4)), ("r5", Register::Gpr(5))] {
        regs.set(name, format!("{:016x}", m.read(r)));
    }
    regs.set("srr0", format!("{:016x}", m.read(Register::Spr(26))));
    regs.set("srr1", format!("{:016x}", m.read(Register::Spr(27))));
    o.set("registers", regs);
    // where the last interrupt was taken from: a submission made under a system call names its
    // caller there
    o.set("srr0_at", locate(m, sys, m.read(Register::Spr(26)), None));
    let sp = m.read(Register::Gpr(1));
    o.set("stack", m.read_ea(sp, STACK_SHOWN).map(|b| hex(&b)));
    let (frames, end) = backtrace(m, sys);
    o.set("backtrace", Value::from(frames.into_iter().map(Value::from).collect::<Vec<_>>()));
    o.set("backtrace_end", end);
    o.set("return_addresses", Value::from(return_addresses(m, sys, sp).into_iter().map(Value::from).collect::<Vec<_>>()));
    o
}

/// Whether `word` is a branch that sets the link register: `bl`/`bla`, `bcl`, `bclrl`,
/// `bcctrl` (PowerPC Book I).
fn links(word: u32) -> bool {
    let lk = word & 1 == 1;
    match word >> 26 {
        16 | 18 => lk,
        19 => lk && matches!((word >> 1) & 0x3ff, 16 | 528),
        _ => false,
    }
}

/// The stack from r1 scanned for return addresses, whatever the frames' layout: each
/// doubleword whose previous instruction is a branch that links, with its offset from r1 and
/// its object -- a call chain read without knowing where each frame keeps its saved LR.
fn return_addresses(m: &Machine, sys: &System, sp: u64) -> Vec<Object> {
    let Some(stack) = m.read_ea(sp, STACK_SCAN) else { return Vec::new() };
    let mut out = Vec::new();
    for (i, w) in stack.chunks_exact(8).enumerate() {
        let ret = u64::from_be_bytes([w[0], w[1], w[2], w[3], w[4], w[5], w[6], w[7]]);
        if ret & 3 != 0 || ret < 4 {
            continue;
        }
        let Some(before) = m.read_ea(ret - 4, 4) else { continue };
        if !links(u32::from_be_bytes([before[0], before[1], before[2], before[3]])) {
            continue;
        }
        out.push(locate(m, sys, ret, None).with("stack_offset", format!("{:x}", i * 8)));
        if out.len() >= FRAMES {
            break;
        }
    }
    out
}

/// The back chain from r1: each frame's stack pointer and the return address saved in it,
/// with its object.  The link register is the first return address.  Also why the walk ended.
fn backtrace(m: &Machine, sys: &System) -> (Vec<Object>, String) {
    let word = |ea: u64| m.read_ea(ea, 8).map(|b| u64::from_be_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]]));
    let mut out = Vec::new();
    let lr = m.read(Register::Lr);
    let mut sp = m.read(Register::Gpr(1));
    out.push(locate(m, sys, lr, None).with("sp", format!("{sp:016x}")).with("from", "lr"));
    for _ in 0..FRAMES {
        let Some(next) = word(sp) else { return (out, format!("the back chain at {sp:#x} does not translate")) };
        if next == 0 || next <= sp {
            return (out, format!("the back chain at {sp:#x} is {next:#x}, not a frame above it"));
        }
        let Some(ret) = word(next + 16) else { return (out, format!("the saved LR at {:#x} does not translate", next + 16)) };
        if ret == 0 {
            return (out, format!("the saved LR at {:#x} is 0", next + 16));
        }
        out.push(locate(m, sys, ret, None).with("sp", format!("{next:016x}")).with("from", "frame"));
        sp = next;
    }
    (out, format!("{FRAMES} frames walked"))
}

/// The effective addresses that map the real page of `real` now (offset kept): the `E=R` form
/// in supervisor state, and every valid hashed page-table entry whose real page it is, the
/// effective addresses rebuilt from the entry, its group and the segments (`mmu::EffectiveForms`),
/// each kept only when it translates back to `real`.
pub(crate) fn effective_forms(m: &Machine, real: u64) -> Vec<u64> {
    const PR: u64 = 1 << 14;
    const PTE_V: u64 = 1;
    const RPN: u64 = 0x000F_FFFF_FFFF_F000;
    const CHUNK: u64 = 1 << 20;
    let mut out = Vec::new();
    if m.read(Register::Msr) & PR == 0 && real < 1 << 52 {
        out.push(0x8000_0000_0000_0000 | real);
    }
    let sdr1 = m.read(Register::Spr(25));
    if sdr1 == 0 {
        return out;
    }
    let (base, end) = solstice_machine_ppcas::cpu::mmu::page_table(sdr1);
    let size = (end - base).min(TABLE_SCAN_MAX);
    let forms = solstice_machine_ppcas::cpu::mmu::EffectiveForms::of(&m.processor().regs, &m.processor().mem);
    let page = real & RPN;
    let mut at = 0;
    while at < size && out.len() < FORMS {
        let Ok(chunk) = m.read_real(base + at, CHUNK.min(size - at) as usize) else { break };
        for (i, pte) in chunk.chunks_exact(16).enumerate() {
            let pte0 = u64::from_be_bytes([pte[0], pte[1], pte[2], pte[3], pte[4], pte[5], pte[6], pte[7]]);
            let pte1 = u64::from_be_bytes([pte[8], pte[9], pte[10], pte[11], pte[12], pte[13], pte[14], pte[15]]);
            if pte0 & PTE_V == 0 || pte1 & RPN != page {
                continue;
            }
            let group = (at + i as u64 * 16) / 128;
            for page in forms.pages(pte0, group) {
                let ea = page | (real & 0xFFF);
                if m.translate(ea, true) == Some(real) && !out.contains(&ea) && out.len() < FORMS {
                    out.push(ea);
                }
            }
            if out.len() >= FORMS {
                break;
            }
        }
        at += CHUNK;
    }
    out
}

impl System<'_> {
    /// One bus event to the screen trace, while it runs.
    pub(crate) fn debug_screen_event(&mut self, m: &mut Machine, ev: &BusEvent) {
        let Some(mut dbg) = self.chassis.debug.take() else { return };
        if dbg.screen.on {
            let mut env = MachineEnv { m, sys: self };
            dbg.screen.observe(ev, &mut env);
        }
        self.chassis.debug = Some(dbg);
    }

    /// Whether the screen trace runs (one test per bus event).
    #[inline]
    pub(crate) fn debug_screen_on(&self) -> bool {
        self.chassis.debug.as_ref().is_some_and(|d| d.screen.on)
    }
}

/// At each IPL (a new machine): the bus told to report again, the screens forgotten.
pub(crate) fn on_ipl(m: &mut Machine, dbg: &mut crate::debug::DebugController) {
    if dbg.screen.on {
        dbg.screen.new_machine();
        m.set_bus_provenance(true);
    }
}

/// After a checkpoint restore: the screens the trace held are the run's before the restore,
/// so they are read again from the restored displays, and the bus told to report.
pub(crate) fn on_restore(cx: &mut Cx<'_, '_>) {
    if !cx.dbg.screen.on {
        return;
    }
    let stations = cx.dbg.screen.stations();
    cx.dbg.screen.new_machine();
    if let Some(m) = cx.m.as_deref_mut() {
        m.set_bus_provenance(true);
        for (port, lu) in stations {
            let now = m.console_screen(port, lu);
            cx.dbg.screen.refresh(port, lu, now);
        }
    }
}

// ------------------------------------------------------------------------------ commands

/// The family's commands.
#[derive(Clone, Debug, PartialEq)]
pub enum Command {
    /// Start the trace (or change its filter).
    Start(Filter),
    Stop,
    Status,
    /// The writes that touched `row` of station `station` (every station: `None`), the
    /// newest `limit`.
    History { station: Option<u8>, row: u8, limit: usize },
    /// The kept records after id `since`, at most `limit`.
    Records { since: u64, limit: usize },
    Get(u64),
}

impl Command {
    pub fn name(&self) -> &'static str {
        match self {
            Command::Start(_) => "screen-trace.start",
            Command::Stop => "screen-trace.stop",
            Command::Status => "screen-trace.status",
            Command::History { .. } => "screen-trace.history",
            Command::Records { .. } => "screen-trace.records",
            Command::Get(_) => "screen-trace.get",
        }
    }

    /// Whether the command is answered while the machine runs: all are (host state).
    pub fn answered_running(&self) -> bool {
        true
    }

    /// A native request of this family: `screen-trace.start` {station, rows, steps, object,
    /// command}, `.stop`, `.status`, `.history` {row, station, limit}, `.records` {since,
    /// limit}, `.get` {id}.  `None`: not this family's name.
    pub fn from_request(name: &str, args: &Object) -> Option<Result<Command, String>> {
        let num = |k: &str| match args.get(k) {
            Some(Value::Int(i)) if *i >= 0 => Some(*i as u64),
            Some(Value::String(s)) => number(s),
            _ => None,
        };
        Some(match name {
            "screen-trace.start" => Filter::from_args(args).map(Command::Start),
            "screen-trace.stop" => Ok(Command::Stop),
            "screen-trace.status" => Ok(Command::Status),
            "screen-trace.history" => (|| {
                let row = num("row").filter(|r| (1..=255).contains(r)).ok_or_else(|| format!("{name}: \"row\" (1..) is required"))? as u8;
                let station = match args.get("station").and_then(Value::as_str) {
                    Some(s) => Some(parse_station(s)?),
                    None => num("station").map(|n| n as u8),
                };
                Ok(Command::History { station, row, limit: num("limit").unwrap_or(64) as usize })
            })(),
            "screen-trace.records" => Ok(Command::Records { since: num("since").unwrap_or(0), limit: num("limit").unwrap_or(16) as usize }),
            // the op's own field: the native server strips a request's "id" (the envelope's)
            "screen-trace.get" => num("record").map(Command::Get).ok_or_else(|| format!("{name}: \"record\" is required")),
            _ => return None,
        })
    }
}

/// The native API's `screen-trace.*` requests ([`Command::from_request`]).
impl super::FamilyOps for Command {
    fn from_op(op: &str, args: &Object) -> Option<Result<Self, DebugError>> {
        Command::from_request(op, args).map(|r| r.map_err(|e| DebugError::new("bad-request", e)))
    }
}

/// Perform `cmd` on the emulation thread.
pub(crate) fn execute(cmd: Command, cx: &mut Cx<'_, '_>) -> Result<Reply, DebugError> {
    match cmd {
        Command::Start(filter) => {
            let step = cx.m.as_deref().map_or(0, crate::debug::service::retired);
            let dir = cx.dbg.session_dir.clone();
            cx.dbg.screen.start(filter, step, dir.as_deref()).map_err(|e| DebugError::new("bad-request", format!("screen-trace.start: {e}")))?;
            if let Some(m) = cx.m.as_deref_mut() {
                m.set_bus_provenance(true);
                // the screens the first writes are compared with
                let lus: Vec<u8> = cx.sys.as_deref().map(|s| s.chassis.consoles.keys().map(|l| u8::from(*l)).collect()).unwrap_or_default();
                let port = u16::from(crate::twinax::STATION_PORT);
                for lu in lus {
                    let now = m.console_screen(port, lu);
                    cx.dbg.screen.refresh(port, lu, now);
                }
            }
            let filter = Value::from(cx.dbg.screen.filter.to_json()).dump();
            cx.say(&format!("screen-trace started at step {step}, filter {filter}"));
            Ok(Reply::Value(Value::from(cx.dbg.screen.status())))
        }
        Command::Stop => {
            let step = cx.m.as_deref().map_or(0, crate::debug::service::retired);
            cx.dbg.screen.stop(step);
            if let Some(m) = cx.m.as_deref_mut() {
                m.set_bus_provenance(false);
            }
            let c = cx.dbg.screen.counts.clone();
            cx.say(&format!("screen-trace stopped at step {step}: {} write(s) seen, {} recorded, {} replacement(s)", c.writes, c.recorded, c.replaced));
            Ok(Reply::Value(Value::from(cx.dbg.screen.status())))
        }
        Command::Status => Ok(Reply::Value(Value::from(cx.dbg.screen.status()))),
        Command::History { station, row, limit } => Ok(Reply::Value(Value::from(cx.dbg.screen.history(station, row, limit)))),
        Command::Records { since, limit } => {
            let recs: Vec<Value> = cx.dbg.screen.records().filter(|r| r.id > since).take(limit).map(|r| Value::from(r.to_json())).collect();
            Ok(Reply::Value(Value::from(recs)))
        }
        Command::Get(id) => cx
            .dbg
            .screen
            .records()
            .find(|r| r.id == id)
            .map(|r| Reply::Value(Value::from(r.to_json().with("record", r.id))))
            .ok_or_else(|| DebugError::new("bad-request", format!("screen-trace.get: no record {id} is kept"))),
    }
}

#[cfg(test)]
#[path = "screen_tests.rs"]
mod tests;

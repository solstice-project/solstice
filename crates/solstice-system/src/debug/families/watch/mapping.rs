//! The mapping diagnostics: a translation in detail, the object at an address, the mappings of
//! a range (forward through the page table, or backward from real frames by a search of the
//! whole table), the mapping history of selected ranges, the translation cache's statistics.
//! Every read here is the host's: a fresh search that writes nothing (no reference or change
//! bit, no cache fill).

use std::collections::BTreeMap;

use solstice_machine_ppcas::cpu::mem::Memory;
use solstice_machine_ppcas::cpu::mmu::{self, PTE_RPN_MASK, PTE_V};
use solstice_machine_ppcas::cpu::regs::{spr, Regs};
use solstice_formats::json::{Object, Value};
use solstice_machine_ppcas::machine::{Machine, Register};
use solstice_machine_ppcas::PowerPcMachine;

use super::{bad, trace_event, MapChange, Range, Selection, HISTORY_KEEP};
use crate::debug::{hex, Cx, DebugController, DebugError, Reply};
use crate::system::System;

/// The most pages one forward listing or one effective selection covers.
const PAGES_MAX: u64 = 1024;
/// The most mappings a search of the page table returns.
const REVERSE_MAX: usize = 4096;
/// A real-range selection's page-table search is made at most once per this many steps.
const REVERSE_EVERY: u64 = 1_000_000;
/// The selections are sampled at least this often (steps): a new entry needs no `tlbie`, so
/// the translation generation does not tell of it.
const SAMPLE_EVERY: u64 = 65_536;

pub(crate) use crate::debug::families::symbols::object_of_real;
use crate::debug::families::symbols::object_at as object_of_ea;
use solstice_environment::Environment;

/// A datum's name: the object and offset its address names (by the rule a stop record names
/// code with, [`object_of_ea`]), else its effective address.
pub(crate) fn name_data(sys: &System, ea: u64, real: Option<u64>) -> String {
    match object_of_ea(&sys.environment, ea, real) {
        Some((o, off)) => format!("{o}+{off:#x}"),
        None => format!("{ea:#x}"),
    }
}

/// Every effective page the page table maps into real `[lo, hi)`: `(ea, real, entry)`, at
/// most `cap`, in table order.  The effective address is rebuilt from the entry and, in tags
/// inactive mode, the segments (`mmu::EffectiveForms`).
pub fn reverse_mappings(regs: &Regs, mem: &Memory, lo: u64, hi: u64, cap: usize) -> Vec<(u64, u64, u64)> {
    let sdr1 = regs.spr[spr::SDR1 as usize];
    if sdr1 == 0 {
        return Vec::new();
    }
    let (base, end) = mmu::page_table(sdr1);
    let groups = (end - base) / 128;
    let forms = mmu::EffectiveForms::of(regs, mem);
    let mut out = Vec::new();
    for g in 0..groups {
        for i in 0..8u64 {
            let p = base + g * 128 + i * 16;
            let Ok(pte0) = mem.read_u64(p) else { return out };
            if pte0 & PTE_V == 0 {
                continue;
            }
            let pte1 = mem.read_u64(p + 8).unwrap_or(0);
            let frame = pte1 & PTE_RPN_MASK;
            if frame + 0x1000 <= lo || frame >= hi {
                continue;
            }
            for ea in forms.pages(pte0, g) {
                out.push((ea, frame, p));
                if out.len() >= cap {
                    return out;
                }
            }
        }
    }
    out
}

/// The frame the page table maps `ea`'s page to (the E=R override's frame for its addresses):
/// a fact of the table, whatever map the MSR picks at the moment.
fn table_frame(m: &Machine, ea: u64) -> Option<u64> {
    if ea >> 52 == 0x800 {
        return Some(ea & ((1u64 << 52) - 1) & !0xFFF);
    }
    let c = m.processor();
    mmu::walk(&c.regs, &c.mem, ea).entry.map(|e| e.pte1 & PTE_RPN_MASK)
}

fn walk_json(w: &mmu::Walk) -> Object {
    let entry = w.entry.map(|e| {
        let p1 = e.pte1;
        Object::new()
            .with("at", hex(e.at))
            .with("pte0", format!("{:016x}", e.pte0))
            .with("pte1", format!("{:016x}", e.pte1))
            .with("group", if e.secondary { "secondary" } else { "primary" })
            .with("slot", u64::from(e.slot))
            .with("frame", hex(p1 & PTE_RPN_MASK))
            .with("pp", u64::from(((p1 >> 63) as u8) << 2 | (p1 & 3) as u8))
            .with("wimg", format!("{:04b}", (p1 >> 3) & 0xF))
            .with("n", p1 & 4 != 0)
            .with("r", p1 & mmu::PTE_R != 0)
            .with("c", p1 & mmu::PTE_C != 0)
            .with("tag_set", p1 & mmu::PTE_TS != 0)
    });
    let answer = |a: Option<&'static str>| a.unwrap_or("allowed");
    Object::new()
        .with("form", w.form)
        .with("fetch_form", w.fetch_form)
        .with("sdr1", hex(w.sdr1))
        .with("table", Object::new().with("base", hex(w.table.0)).with("end", hex(w.table.1)))
        .with("slb", w.segment.map(|s| {
            Object::new()
                .with("from", match s.origin {
                    solstice_machine_ppcas::cpu::slb::Origin::Slb(i) => format!("slb entry {i}"),
                    solstice_machine_ppcas::cpu::slb::Origin::Table(at) => format!("segment table entry at {at:#x}"),
                })
                .with("esid", hex(s.entry.esid()))
                .with("vsid", hex(s.entry.vsid()))
                .with("ks", s.entry.ks())
                .with("kp", s.entry.kp())
                .with("n", s.entry.no_execute())
                .with("class", s.entry.class())
        }))
        .with("segment_fault", w.segment_fault)
        .with("vpn", format!("{:#x}", w.vpn))
        .with("avpn", hex(w.avpn))
        .with("hash", hex(w.hash))
        .with("groups", Object::new().with("primary", hex(w.groups.0)).with("secondary", hex(w.groups.1)))
        .with("entry", entry)
        .with("real", w.real.map(hex))
        .with("load", answer(w.load))
        .with("store", answer(w.store))
        .with("fetch", answer(w.fetch))
}

/// `translate.detail`.
pub(super) fn translate(cx: &mut Cx<'_, '_>, ea: u64) -> Result<Reply, DebugError> {
    let m = cx.machine()?;
    let c = m.processor();
    let w = mmu::walk(&c.regs, &c.mem, ea);
    let cached = c.tlb.cached(&c.regs, ea).map(|f| f | (ea & 0xFFF));
    let (now, forced) = (m.translate(ea, false), m.translate(ea, true));
    let real = w.real.or(now);
    let msr = m.read(Register::Msr);
    let mut o = Object::new()
        .with("ea", hex(ea))
        .with("real", now.map(hex))
        .with("forced", forced.map(hex))
        .with("cached", cached.map(hex))
        .with("msr", hex(msr))
        .with("walk", walk_json(&w));
    if let Some(sys) = cx.sys.as_deref() {
        let obj = object_of_ea(&sys.environment, ea, real);
        o.set("object", obj.as_ref().map(|(n, _)| n.clone()));
        o.set("offset", obj.map(|(_, off)| hex(off)));
        o.set("code", sys.environment.name_code(ea));
    }
    Ok(Reply::Value(o.into()))
}

/// The object holding real `real`, named as its code executes: through every effective page the
/// page table maps to its frame, each by its own forms; where no mapping names one, the object
/// the IPL placed in the frame.  `(object, offset, named by)`.
fn object_of_frame(regs: &Regs, mem: &Memory, env: &Environment, real: u64) -> Option<(String, u64, &'static str)> {
    let frame = real & !0xFFF;
    let mapped = reverse_mappings(regs, mem, frame, frame + 0x1000, REVERSE_MAX);
    if let Some((o, off)) = mapped.iter().find_map(|(ea, ..)| object_of_ea(env, ea | (real & 0xFFF), None)) {
        return Some((o, off, "mapping"));
    }
    object_of_real(env, real).map(|(o, off)| (o, off, "placement"))
}

/// `object-at`: an effective address is named by its forms (as a stop record and an object
/// breakpoint name it), a real one by the mappings of its frame, else its placement.
pub(super) fn object_at(cx: &mut Cx<'_, '_>, addr: u64, real: bool) -> Result<Reply, DebugError> {
    let m: &Machine = cx.m.as_deref().ok_or_else(|| DebugError::new("no-processor", "the processor has no power"))?;
    let c = m.processor();
    let r = if real { Some(addr) } else { mmu::walk(&c.regs, &c.mem, addr).real.or_else(|| m.translate(addr, false)) };
    let sys = cx.sys.as_deref().ok_or_else(|| DebugError::new("no-processor", "no image is placed"))?;
    let env = &sys.environment;
    let obj = if real {
        object_of_frame(&c.regs, &c.mem, env, addr)
    } else {
        object_of_ea(env, addr, r).map(|(o, off)| (o, off, "form"))
    };
    let placed = obj.as_ref().and_then(|(name, ..)| env.placement.objects.iter().find(|(id, ..)| id == name));
    let mut o = Object::new()
        .with(if real { "real" } else { "ea" }, hex(addr))
        .with("frame", r.map(hex))
        .with("object", obj.as_ref().map(|(n, ..)| n.clone()))
        .with("offset", obj.as_ref().map(|(_, off, _)| hex(*off)))
        .with("named_by", obj.as_ref().map(|(.., by)| *by))
        .with("function", placed.zip(obj.as_ref()).and_then(|((_, base, ..), (_, off, _))| env.name_real(Some(base + off))));
    if !real {
        o.set("code", env.name_code(addr));
    }
    if let Some((_, base, size, why)) = placed {
        o.set("placed", Object::new().with("base", hex(*base)).with("size", hex(*size)).with("as", why.as_str()));
    }
    Ok(Reply::Value(o.into()))
}

/// `mappings`: forward page by page, or backward from a real range.
pub(super) fn mappings(cx: &mut Cx<'_, '_>, addr: u64, len: u64, real: bool) -> Result<Reply, DebugError> {
    if len == 0 {
        return Err(bad("mappings: the length is at least 1".to_string()));
    }
    if addr.checked_add(len).is_none() {
        return Err(bad(format!("mappings: [{addr:#x}, +{len:#x}) wraps past the end of the address space")));
    }
    let m = cx.machine()?;
    let c = m.processor();
    let mut rows = Vec::new();
    let truncated;
    if real {
        let found = reverse_mappings(&c.regs, &c.mem, addr & !0xFFF, addr.saturating_add(len), REVERSE_MAX);
        truncated = found.len() >= REVERSE_MAX;
        for (ea, frame, at) in found {
            rows.push(Object::new().with("ea", hex(ea)).with("frame", hex(frame)).with("entry", hex(at)).with("cached", c.tlb.cached(&c.regs, ea) == Some(frame)).into());
        }
    } else {
        let first = addr & !0xFFF;
        let pages = ((addr + len - 1) >> 12) - (first >> 12) + 1;
        truncated = pages > PAGES_MAX;
        for i in 0..pages.min(PAGES_MAX) {
            let ea = first + (i << 12);
            let w = mmu::walk(&c.regs, &c.mem, ea);
            rows.push(
                Object::new()
                    .with("ea", hex(ea))
                    .with("form", w.form)
                    .with("frame", w.real.map(|r| hex(r & !0xFFF)))
                    .with("entry", w.entry.map(|e| hex(e.at)))
                    .with("cached", c.tlb.cached(&c.regs, ea).map(hex))
                    .with("load", w.load.unwrap_or("allowed"))
                    .with("store", w.store.unwrap_or("allowed"))
                    .into(),
            );
        }
    }
    let mut o = Object::new().with(if real { "real" } else { "ea" }, hex(addr)).with("len", len).with("truncated", truncated);
    if let Some(sys) = cx.sys.as_deref() {
        for row in rows.iter_mut() {
            if let Value::Object(r) = row {
                let frame = r.get("frame").and_then(|v| v.as_str()).and_then(|s| u64::from_str_radix(s, 16).ok());
                let ea = r.get("ea").and_then(|v| v.as_str()).and_then(|s| u64::from_str_radix(s, 16).ok()).unwrap_or(0);
                let obj = object_of_ea(&sys.environment, ea, frame);
                r.set("object", obj.map(|(n, off)| format!("{n}+{off:#x}")));
            }
        }
    }
    o.set("mappings", Value::Array(rows));
    Ok(Reply::Value(o.into()))
}

/// `mapping-history.select`.
pub(super) fn select(cx: &mut Cx<'_, '_>, range: Option<Range>, object: Option<String>) -> Result<Reply, DebugError> {
    let range = match (range, &object) {
        (Some(r), None) => r,
        (None, Some(name)) => {
            let sys = cx.sys.as_deref().ok_or_else(|| DebugError::new("no-processor", "no image is placed"))?;
            let (_, base, size, _) = sys
                .environment
                .placement
                .objects
                .iter()
                .find(|(id, ..)| id.eq_ignore_ascii_case(name))
                .ok_or_else(|| bad(format!("mapping-history.select: no object {name} is placed in this IPL")))?;
            Range { addr: *base, len: *size, real: true }
        }
        _ => return Err(bad("mapping-history.select: a range or an object".to_string())),
    };
    if range.len == 0 || (!range.real && range.len.saturating_add(0xFFF) >> 12 > PAGES_MAX) {
        return Err(bad(format!("mapping-history.select: an effective range is 1 byte to {PAGES_MAX} pages")));
    }
    if range.addr.checked_add(range.len).is_none() {
        return Err(bad(format!("mapping-history.select: [{:#x}, +{:#x}) wraps past the end of the address space", range.addr, range.len)));
    }
    let id = cx.dbg.watch.id();
    let json = range.to_json().with("id", u64::from(id)).with("selection", u64::from(id)).with("object", object.clone());
    cx.say(&format!(
        "mapping-history.select #{id}: {} [{:#x}, +{:#x}){}",
        if range.real { "real" } else { "ea" },
        range.addr,
        range.len,
        object.as_ref().map_or(String::new(), |o| format!(" (object {o})"))
    ));
    cx.dbg.watch.selections.insert(id, Selection { range, object, seen: BTreeMap::new(), sampled: None });
    if let (Some(m), Some(sys)) = (cx.m.as_deref_mut(), cx.sys.as_deref_mut()) {
        sample(cx.dbg, m, sys, true);
    }
    Ok(Reply::Value(json.into()))
}

/// Sample the selections' mappings: when the translation generation moved since the last
/// sample, at least every [`SAMPLE_EVERY`] steps, or when `force`d.  A change is recorded between the last sample's step and this one; a
/// selection the mapping trace made also logs it as a `MAP` event.
pub(crate) fn sample(dbg: &mut DebugController, m: &mut Machine, sys: &mut System, force: bool) {
    let c = m.processor();
    let key = (c.tlb.generation(), c.regs.spr[spr::SDR1 as usize]);
    let step = crate::debug::service::retired(m);
    if let Some((gen, sdr1, at)) = dbg.watch.sampled {
        if !force && (gen, sdr1) == key && step < at + SAMPLE_EVERY {
            return;
        }
    }
    dbg.watch.sampled = Some((key.0, key.1, step));
    let traced: Vec<u32> = dbg.watch.trace.as_ref().map_or_else(Vec::new, |t| t.selections.clone());
    // (the change, whether it is the selection's first sample: traced, not history)
    let mut changes = Vec::new();
    for (id, sel) in dbg.watch.selections.iter_mut() {
        let r = &sel.range;
        let now: BTreeMap<u64, Option<u64>> = if r.real {
            if !force && sel.sampled.is_some_and(|s| step < s + REVERSE_EVERY) {
                continue;
            }
            let c = m.processor();
            reverse_mappings(&c.regs, &c.mem, r.addr & !0xFFF, r.addr + r.len, REVERSE_MAX).into_iter().map(|(ea, f, _)| (ea, Some(f))).collect()
        } else {
            let first = r.addr & !0xFFF;
            let pages = ((r.addr + r.len - 1) >> 12) - (first >> 12) + 1;
            (0..pages.min(PAGES_MAX)).map(|i| first + (i << 12)).map(|ea| (ea, table_frame(m, ea))).collect()
        };
        let first = sel.sampled.is_none();
        let since = sel.sampled.unwrap_or(step);
        for (ea, to) in &now {
            let from = sel.seen.get(ea).copied().flatten();
            if first || from != *to {
                changes.push((MapChange { selection: *id, step, since, ea: *ea, from, to: *to }, first));
            }
        }
        if r.real {
            for (ea, from) in &sel.seen {
                if !now.contains_key(ea) {
                    changes.push((MapChange { selection: *id, step, since, ea: *ea, from: *from, to: None }, false));
                }
            }
        }
        sel.seen = now;
        sel.sampled = Some(step);
    }
    for (ch, first) in changes {
        if traced.contains(&ch.selection) {
            let text = match (ch.to, first) {
                (Some(f), _) => format!("{} EA {:x} -> real {:08x}", name_data(sys, ch.ea, Some(f)), ch.ea, f),
                (None, true) => format!("EA {:x} not mapped by the page table", ch.ea),
                (None, false) => format!("EA {:x} unmapped (was {})", ch.ea, ch.from.map_or("unmapped".to_string(), |f| format!("{f:08x}"))),
            };
            trace_event(dbg, sys, step, "MAP", text);
        }
        if first {
            continue;
        }
        if dbg.watch.history.len() == HISTORY_KEEP {
            dbg.watch.history.pop_front();
            dbg.watch.history_dropped += 1;
        }
        dbg.watch.history.push_back(ch);
    }
}

/// `mapping-history`: the selections and the changes recorded (those of `addr`'s page when
/// given: an effective page, or a frame).
pub(super) fn history(dbg: &DebugController, addr: Option<u64>) -> Object {
    let page = addr.map(|a| a & !0xFFF);
    let changes: Vec<Value> = dbg
        .watch
        .history
        .iter()
        .filter(|c| page.map_or(true, |p| c.ea == p || c.from == Some(p) || c.to == Some(p)))
        .map(|c| c.to_json().into())
        .collect();
    let selections: Vec<Value> = dbg
        .watch
        .selections
        .iter()
        .map(|(id, s)| {
            let mapped: Vec<Value> = s.seen.iter().map(|(ea, f)| Object::new().with("ea", hex(*ea)).with("frame", f.map(hex)).into()).collect();
            s.range.to_json().with("id", u64::from(*id)).with("object", s.object.clone()).with("sampled", s.sampled).with("now", Value::Array(mapped)).into()
        })
        .collect();
    Object::new()
        .with("sampling", "the page table's mapping, at the service tick (at most 4096 instructions apart) when the translation generation moved and at least every 65536 steps; a real range's page-table search at most once per 1000000 steps")
        .with("selections", Value::Array(selections))
        .with("changes", Value::Array(changes))
        .with("dropped", dbg.watch.history_dropped)
}

/// `translation-cache`.
pub(super) fn cache_stats(cx: &mut Cx<'_, '_>) -> Result<Reply, DebugError> {
    let m = cx.machine()?;
    let why = m.callout_why();
    let t = &m.processor().tlb;
    let lookups = t.hits + t.misses;
    Ok(Reply::Value(
        Object::new()
            .with("on", t.on)
            .with("entries", mmu::TLB_ENTRIES as u64)
            .with("live", t.live_entries() as u64)
            .with("generation", u64::from(t.generation()))
            .with("hits", t.hits)
            .with("misses", t.misses)
            .with("hit_rate", if lookups == 0 { Value::Null } else { Value::Float(t.hits as f64 / lookups as f64) })
            .with("flushes", t.flushes)
            .with("flush_tlbie", t.flush_tlbie)
            .with("flush_sdr1", t.flush_sdr1)
            .with("flush_foreign", t.flush_foreign)
            .with("flush_segment", Object::new()
                .with("slbie", t.meter.slbie)
                .with("slbia", t.meter.slbia)
                .with("slbmte", t.meter.slbmte)
                .with("mtsr", t.meter.mtsr)
                .with("asr", t.meter.asr))
            .with("tags_inactive", Object::new().with("hits", t.meter.ti_hits).with("misses", t.meter.ti_misses))
            .with("verify", t.verify)
            .with("mismatches", t.mismatches.len() as u64)
            .with("slb", {
                let (slb, st) = (&m.processor().regs.slb, m.processor().regs.slb.stats);
                Object::new()
                    .with("valid", slb.valid_entries() as u64)
                    .with("slbmte", st.slbmte)
                    .with("slbie", st.slbie_hit)
                    .with("slbie_no_entry", st.slbie_miss)
                    .with("slbie_class_mismatch", st.slbie_class_mismatch)
                    .with("slbia", st.slbia)
                    .with("mtsr", st.mtsr)
                    .with("segment_faults", st.segment_faults)
                    .with("asr_writes", st.asr_writes)
                    .with("asr", hex(m.processor().regs.spr[spr::ASR as usize]))
            })
            .with(
                "callouts",
                Object::new()
                    .with("hot_real", why.hot_real)
                    .with("hot_ea", why.hot_ea)
                    .with("hot_prev", why.hot_prev)
                    .with("deadline", why.deadline)
                    .with("total", why.total()),
            )
            .into(),
    ))
}

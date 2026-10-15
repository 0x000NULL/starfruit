//! A hot-PC histogram over a window of fields: `pchist <rom> <from> <to> [top]`. Runs fields
//! 0..from normally, then steps fields from..to one instruction at a time, counting each PC and
//! each load's address (kseg0/kseg1 only), and prints the per-field counts, the top PCs with
//! their disassembly and the top load addresses. Diagnostic only (M8's idle-detection survey).
//! REAL=1 runs the window as `run_frame` does, per-field counts (and, built with the feature
//! `rsp-hist`, the RSP's operations); BENCH=n times it; STATE=file caches the machine at `from`.

use starfruit_core::cpu::disasm::disasm;
use starfruit_core::cpu::{Bus, Size};
use std::collections::HashMap;

fn peek(n64: &mut starfruit_core::N64, pc: u64) -> u32 {
    let v = pc as u32;
    if v >> 29 == 4 || v >> 29 == 5 { n64.sys.read(v & 0x1FFF_FFFF, Size::Word).map_or(0, |x| x as u32) } else { 0 }
}

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let rom = &a[1];
    let from: u32 = a[2].parse().unwrap();
    let to: u32 = a[3].parse().unwrap();
    let top: usize = a.get(4).map_or(60, |x| x.parse().unwrap());
    let mut n64 = starfruit_core::N64::new(starfruit_test::open(std::path::Path::new(rom)).unwrap(), true);
    // INPUT=script.toml: the pad as `starfruit --bench --input` sets it, field by field.
    let script = std::env::var("INPUT").ok().map(|p| starfruit_test::input::InputScript::load(std::path::Path::new(&p)).unwrap());
    let feed = |n64: &mut starfruit_core::N64| {
        if let Some(s) = &script {
            let (b, st) = s.input(n64.frames as u32).unwrap();
            n64.set_pad(b, st);
        }
    };
    // STATE=file: the machine at `from`, loaded from the file when it exists, else run to and
    // saved there (a long window's lead-in once).
    let cached = std::env::var("STATE").ok().and_then(|p| std::fs::read(&p).ok().map(|s| (p, s)));
    if let Some((p, s)) = &cached {
        n64.load_state(s).unwrap();
        assert_eq!(n64.frames, from as u64, "{p} holds another field");
    } else {
        for _ in 0..from {
            feed(&mut n64);
            n64.run_frame();
        }
        if let Ok(p) = std::env::var("STATE") {
            std::fs::write(p, n64.save_state()).unwrap();
        }
    }
    if let Ok(d) = std::env::var("DIS") {
        // DIS=lo-hi,lo-hi: disassemble kseg0 ranges after `from` fields.
        for r in d.split(',') {
            let (lo, hi) = r.split_once('-').unwrap();
            let (lo, hi) = (u32::from_str_radix(lo, 16).unwrap(), u32::from_str_radix(hi, 16).unwrap());
            println!("--- {lo:08x}-{hi:08x}");
            for pc in (lo..hi).step_by(4) {
                let op = peek(&mut n64, pc as u64);
                println!("{pc:08x}  {op:08x}  {}", disasm(op, pc));
            }
        }
        return;
    }
    if let Ok(w) = std::env::var("WATCH") {
        // WATCH=addr: every store to that word over the window (pc, value, field, cause/status).
        let w = u32::from_str_radix(&w, 16).unwrap() & 0x1FFF_FFFC;
        for f in from..to {
            n64.sys.frame_done = false;
            let limit = n64.sys.cycles + 2 * starfruit_core::system::CYCLES_PER_FRAME_PAL;
            while !n64.sys.frame_done && n64.sys.cycles < limit {
                let pc = n64.cpu.pc;
                let op = peek(&mut n64, pc);
                let o = op >> 26;
                let store = matches!(o, 0x28 | 0x29 | 0x2B | 0x2A | 0x2E | 0x3F | 0x2C | 0x2D);
                let before = n64.sys.read(w, Size::Word).map_or(0, |x| x as u32);
                n64.step();
                let after = n64.sys.read(w, Size::Word).map_or(0, |x| x as u32);
                if after != before {
                    println!("field {f} pc {:08x} {} {:08x} -> {:08x} cycles {}", pc as u32, if store { "store" } else { "OTHER (dma/rsp)" }, before, after, n64.sys.cycles);
                }
            }
            n64.frames += 1;
        }
        return;
    }
    if std::env::var_os("CONT").is_some() {
        // CONT=1: fields from..to timed right after the lead-in, with no state saved or loaded
        // (as `starfruit --bench` plays them), with the TV picture each field.
        let t = std::time::Instant::now();
        for _ in from..to {
            feed(&mut n64);
            n64.run_frame();
            std::hint::black_box(n64.vi_output());
        }
        println!("fields {from}-{to} continuous: {:.2} ms per field", t.elapsed().as_secs_f64() * 1e3 / (to - from) as f64);
        return;
    }
    if std::env::var_os("BENCH").is_some() {
        // BENCH=1: fields from..to replayed from a state taken at `from`, best of 5 (build with
        // --profile dist): the stepped CPU instructions per second over the window, everything
        // else included (OoT 260-280, the Yaz0 window, has the RSP and RDP idle).
        let state = n64.save_state();
        let mut best = f64::MAX;
        let mut stepped = 0;
        let reps: u32 = std::env::var("BENCH").unwrap().parse().unwrap_or(5);
        // VI=1: the TV picture each field too, as `starfruit --bench` takes it.
        let vi = std::env::var_os("VI").is_some();
        for _ in 0..reps {
            n64.load_state(&state).unwrap();
            let (r0, i0) = (n64.cpu.retired, n64.cpu.idle_retired);
            let t = std::time::Instant::now();
            for _ in from..to {
                feed(&mut n64);
                n64.run_frame();
                if vi {
                    std::hint::black_box(n64.vi_output());
                }
            }
            best = best.min(t.elapsed().as_secs_f64());
            stepped = (n64.cpu.retired - r0) - (n64.cpu.idle_retired - i0);
        }
        println!("blocks: {} of the instructions retired", n64.cpu.block_retired);
        println!("fields {from}-{to}: {stepped} stepped in {:.1} ms best of {reps}: {:.1} stepped MIPS, {:.2} ms per field", best * 1e3, stepped as f64 / best / 1e6, best * 1e3 / (to - from) as f64);
        return;
    }
    if std::env::var_os("REAL").is_some() {
        // The real loop (`run_frame`, idle fast path included): per-field stepped and idle counts.
        // With the feature `rsp-hist`, the RSP's operations over the window too.
        #[cfg(feature = "rsp-hist")]
        starfruit_core::rsp::hist::ON.store(true, std::sync::atomic::Ordering::Relaxed);
        for f in from..to {
            let (r0, i0, b0) = (n64.cpu.retired, n64.cpu.idle_retired, n64.cpu.block_retired);
            let (s0, l0) = (n64.rsp.retired, n64.rsp.lead_stats);
            feed(&mut n64);
            n64.run_frame();
            let l = n64.rsp.lead_stats;
            println!(
                "field {f}: block {} stepped {} idle {} rsp {} leads {} ahead {} syncs {} pc {:08x} sp_status {:08x}",
                n64.cpu.block_retired - b0,
                n64.cpu.retired - r0 - (n64.cpu.idle_retired - i0),
                n64.cpu.idle_retired - i0,
                n64.rsp.retired - s0,
                l[0] - l0[0],
                l[1] - l0[1],
                l[2] - l0[2],
                n64.cpu.pc as u32,
                n64.sys.sp.status
            );
        }
        #[cfg(feature = "rsp-hist")]
        {
            let v = starfruit_core::rsp::hist::take();
            let total: u64 = v.iter().map(|x| x.0).sum();
            println!("\n{total} RSP instructions:");
            for (n, name) in v {
                println!("{name:12} {n:>11} {:6.2}%", n as f64 * 100.0 / total as f64);
            }
            let mut stops = starfruit_core::rsp::hist::take_stops();
            stops.sort_by(|a, b| b.0.cmp(&a.0));
            println!("
leads ended by a non-local instruction, by address:");
            for (n, pc, w) in stops.iter().take(20) {
                println!("stop {pc:03x} {n:>9} {w:08x}  {}", disasm(*w, *pc));
            }
            if std::env::var_os("RSP_PCS").is_some() {
                // RSP_PCS=1: every IMEM address run, in order, with its count and last word.
                for (n, pc, w) in starfruit_core::rsp::hist::take_pcs() {
                    println!("rsp {pc:03x} {n:>10} {w:08x}  {}", disasm(w, pc));
                }
            }
        }
        return;
    }
    let mut pcs: HashMap<u32, u64> = HashMap::new();
    let mut loads: HashMap<u32, u64> = HashMap::new();
    let mut load_pc: HashMap<(u32, u32), u64> = HashMap::new();
    for f in from..to {
        let (r0, i0, c0) = (n64.cpu.retired, n64.cpu.idle_retired, n64.sys.cycles);
        n64.sys.frame_done = false;
        let limit = n64.sys.cycles + 2 * starfruit_core::system::CYCLES_PER_FRAME_PAL;
        while !n64.sys.frame_done && n64.sys.cycles < limit {
            let pc = n64.cpu.pc;
            *pcs.entry(pc as u32).or_default() += 1;
            let op = peek(&mut n64, pc);
            let o = op >> 26;
            if (0x20..=0x27).contains(&o) || o == 0x37 || o == 0x31 || o == 0x35 {
                let base = n64.cpu.r[((op >> 21) & 31) as usize];
                let addr = base.wrapping_add(op as u16 as i16 as i64 as u64) as u32;
                *loads.entry(addr).or_default() += 1;
                *load_pc.entry((pc as u32, addr)).or_default() += 1;
            }
            n64.step();
        }
        n64.frames += 1;
        println!(
            "field {f}: retired {} idle {} cycles {}",
            n64.cpu.retired - r0,
            n64.cpu.idle_retired - i0,
            n64.sys.cycles - c0
        );
    }
    let total: u64 = pcs.values().sum();
    // The mix: instructions by mnemonic (the disassembly's first word), FPU ops by format too.
    let mut mix: HashMap<String, u64> = HashMap::new();
    for (pc, n) in &pcs {
        let op = peek(&mut n64, *pc as u64);
        let d = disasm(op, *pc);
        let m = d.split_whitespace().next().unwrap_or("?").to_string();
        *mix.entry(m).or_default() += n;
    }
    let mut mix: Vec<_> = mix.into_iter().collect();
    mix.sort_by(|x, y| y.1.cmp(&x.1));
    println!("
instruction mix:");
    for (m, n) in mix.iter().take(40) {
        println!("{m:10} {n:>10} {:5.2}%", *n as f64 * 100.0 / total as f64);
    }
    let mut v: Vec<_> = pcs.into_iter().collect();
    v.sort_by(|x, y| y.1.cmp(&x.1));
    println!("\n{total} instructions; top PCs:");
    let mut cum = 0;
    for (pc, n) in v.iter().take(top) {
        cum += n;
        let op = peek(&mut n64, *pc as u64);
        println!("{pc:08x} {n:>9} {:5.2}% cum {:5.1}%  {op:08x}  {}", *n as f64 * 100.0 / total as f64, cum as f64 * 100.0 / total as f64, disasm(op, *pc));
    }
    let mut l: Vec<_> = loads.into_iter().collect();
    l.sort_by(|x, y| y.1.cmp(&x.1));
    println!("\ntop load addresses:");
    for (addr, n) in l.iter().take(30) {
        let mut who: Vec<_> = load_pc.iter().filter(|((_, a), _)| a == addr).map(|((p, _), c)| (*p, *c)).collect();
        who.sort_by(|x, y| y.1.cmp(&x.1));
        let who: Vec<String> = who.iter().take(4).map(|(p, c)| format!("{p:08x}x{c}")).collect();
        println!("{addr:08x} {n:>9}  {}", who.join(" "));
    }
}

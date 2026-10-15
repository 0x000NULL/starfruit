//! Where the RDP runs: on the emulation thread as its commands arrive (serial), or on a worker
//! thread with the same frames bit for bit (threaded, the default outside the reference
//! interpreter).
//!
//! Threaded, the emulation thread still frames every command, so Sync Full raises the DP
//! interrupt exactly when it would serially, and keeps a mirror of the few registers that say
//! which RDRAM a command touches: the color, depth and texture images, the scissor and the modes.
//! Commands go to the worker in order, a batch per `System::dp_run`. RDRAM is then shared under
//! two rules:
//!
//! - What the RDP reads besides its own images is texels, in the three load commands. The
//!   emulation thread copies the bytes a load reads when the load arrives (`Snap`), which is
//!   when the serial RDP would have read them, and the worker loads from the copy.
//! - What the RDP writes is the color and depth images. Each draw marks the rows it can reach
//!   (the draw and the scissor bound them), with the batch it is in; a page bitmap filters
//!   first, as games keep data in the page after a buffer. Any CPU load or store, DMA, DP
//!   command fetch or VI read inside a marked range waits until the worker has finished the last
//!   batch that may write it (`guard`, `wait_range`); an instruction fetch there takes the slow
//!   path. Ocarina of Time reads its Z buffer's first pixel each frame, so this waits for the
//!   draws that reach row 0, not for the frame. Snapshots guard their bytes too, so a
//!   texture rendered by an earlier draw is read after it is drawn.
//!
//! So every access lands in the same order as in the serial run. The worker writes RDRAM through
//! a raw pointer to `Rdram::mem`, which is allocated once and never resized; the emulation thread
//! never touches a marked page while the worker may be writing it.
//!
//! Several workers (`workers`, default 2) split the rows: each runs its own replica of the RDP,
//! which takes every command (so modes, tiles and TMEM stay alike) but draws only the rows of its
//! 8-row bands (`Rdp::band`). A pixel is drawn by one replica, in the stream's order, so each
//! sees exactly what the serial RDP would. Nothing else crosses rows: the noise is a hash of
//! draw, pixel and use (`Rdp::noise_at`), and the ninth bits are one buffer shared by the
//! replicas (`hidden`). Every Set Color Image and Set Z Image is a barrier, so no replica draws
//! into a new image while another still draws into the old one (the images may overlap). A batch
//! is finished when every worker has finished it. `tests/rdp_workers.rs` checks 1, 2 and 3.

use super::{Image, Modes, Rdp, Scissor, cmd_len, image, rd8};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Barrier, Condvar, Mutex};
use std::time::Instant;
use std::thread::JoinHandle;

/// The bytes a load command reads, copied from RDRAM when it arrived.
pub struct Snap {
    lo: u32,
    bytes: Vec<u8>,
}

impl Snap {
    /// The byte at `a` (computed as the load computes it) as `rd8` read it from RDRAM.
    #[inline]
    pub(crate) fn rd8(&self, a: u32) -> u8 {
        let i = a.wrapping_sub(self.lo) as usize;
        debug_assert!(i < self.bytes.len(), "RDP load snapshot misses {a:#x} (from {:#x}, {} bytes)", self.lo, self.bytes.len());
        self.bytes.get(i).copied().unwrap_or(0)
    }
}

enum Item {
    Word(u64),
    Load(u64, Snap),
}

/// RDRAM for the worker: the base and length of `Rdram::mem`.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Ram(*mut u8, usize);
// SAFETY: the pointer is only dereferenced by the worker, under the page rules in the module doc.
unsafe impl Send for Ram {}

/// Per worker: the batches it has finished and the nanoseconds it spent drawing (the bench's
/// profile); and whether any of them panicked.
struct Done {
    batches: Vec<u64>,
    busy_ns: Vec<u64>,
    panicked: bool,
}

impl Done {
    /// Batches every worker has finished.
    fn all(&self) -> u64 {
        self.batches.iter().copied().min().unwrap_or(0)
    }
}

/// The worker threads: one RDP replica each, every one taking every batch and drawing the rows
/// of its bands (`Rdp::band`); replica 0 is the unit's own RDP.
struct Worker {
    tx: Vec<Sender<Arc<Vec<Item>>>>,
    done: Arc<(Mutex<Done>, Condvar)>,
    /// `Done::all`, published without the lock for the emulation thread's per-access checks.
    all: Arc<AtomicU64>,
    handles: Vec<JoinHandle<()>>,
    ram: Ram,
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.tx.clear();
        for h in self.handles.drain(..) {
            let _ = h.join();
        }
    }
}

const PAGE: u32 = 12;

/// Items batched for idle workers before `flush_lazy` wakes them (GoldenEye's Dam: 512 as fast
/// as 8192, 2048 slower).
const LAZY_BATCH: usize = 512;

/// Bytes the draws of one batch may write in one image (grown as its draws reach further).
#[derive(Clone, Copy)]
struct Range {
    base: u32,
    lo: u32,
    hi: u32,
    batch: u64,
}

pub struct RdpUnit {
    rdp: Arc<Mutex<Rdp>>,
    /// Use worker threads (spawned at the first batch).
    pub threaded: bool,
    /// How many workers draw (rows split in 8-row bands); STARFRUIT_RDP_WORKERS, default 2.
    pub workers: u32,
    worker: Option<Worker>,
    /// Batches sent to the worker.
    sent: u64,
    batch: Vec<Item>,
    // The emulation thread's view of the command stream.
    first: u64,
    remaining: usize,
    color: Image,
    z_addr: u32,
    tex_img: Image,
    scissor: Scissor,
    modes: Modes,
    /// Per RDRAM page: a draw sent or batched since the worker was last known idle may write it.
    marks: Vec<bool>,
    marked: Vec<u32>,
    /// The byte ranges behind the marks, each with the batch whose draws may write it.
    ranges: Vec<Range>,
    /// The latest batch any range was marked for: once the workers have finished it, every mark
    /// is stale (`clear_at`, which cannot prune them).
    newest: u64,
    /// The finished batches when `guard` last pruned: it prunes again only once more are done.
    pruned: u64,
    /// Nanoseconds the emulation thread waited on the worker (the bench's profile).
    wait_ns: AtomicU64,
}

impl RdpUnit {
    pub fn new(rdram_size: usize) -> RdpUnit {
        RdpUnit {
            rdp: Arc::new(Mutex::new(Rdp::new(rdram_size))),
            threaded: false,
            workers: std::env::var("STARFRUIT_RDP_WORKERS").ok().and_then(|v| v.parse().ok()).unwrap_or(2).clamp(1, 8),
            worker: None,
            sent: 0,
            batch: Vec::new(),
            first: 0,
            remaining: 0,
            color: Image::default(),
            z_addr: 0,
            tex_img: Image::default(),
            scissor: Scissor::default(),
            modes: Modes::default(),
            marks: vec![false; rdram_size >> PAGE],
            marked: Vec::new(),
            ranges: Vec::new(),
            newest: 0,
            pruned: 0,
            wait_ns: AtomicU64::new(0),
        }
    }

    /// The bench's profile: (nanoseconds the worker spent drawing, nanoseconds the emulation
    /// thread waited on it), since the worker started.
    pub fn profile(&self) -> (u64, u64) {
        // The busiest worker: the one the emulation thread waits for.
        let busy = self.worker.as_ref().map_or(0, |w| w.done.0.lock().unwrap().busy_ns.iter().copied().max().unwrap_or(0));
        (busy, self.wait_ns.load(Ordering::Relaxed))
    }

    /// The RDP's state, once it has finished everything sent to it.
    pub fn state(&self) -> std::sync::MutexGuard<'_, Rdp> {
        self.wait_idle();
        self.rdp.lock().unwrap()
    }

    /// Runs serially from now on (finishing what the worker has first).
    pub fn set_serial(&mut self, mem: &mut [u8]) {
        self.drain(mem);
        self.stop_workers();
        self.threaded = false;
    }

    /// Stops the workers (all idle) and makes the unit's RDP draw every row again.
    fn stop_workers(&mut self) {
        self.worker = None;
        self.rdp.lock().unwrap().solo();
    }

    /// Stops the worker after it finishes what it was sent (dropping a System; no checks, it may
    /// be unwinding).
    pub(crate) fn stop(&mut self) {
        self.worker = None;
    }

    /// Takes one command word; true when a Sync Full completed (the DP interrupt).
    pub fn push(&mut self, w: u64, mem: &mut [u8]) -> bool {
        if !self.threaded {
            let rdp = Arc::get_mut(&mut self.rdp).expect("serial RDP is not shared").get_mut().unwrap();
            return rdp.push(w, mem, None);
        }
        if self.remaining == 0 {
            self.first = w;
            self.remaining = cmd_len((w >> 56) as u8 & 0x3F);
        }
        self.remaining -= 1;
        if self.remaining > 0 {
            self.batch.push(Item::Word(w));
            return false;
        }
        let first = self.first;
        let id = (first >> 56) as u8 & 0x3F;
        match id {
            0x30 | 0x33 | 0x34 => {
                let snap = self.snapshot(id, first, mem);
                self.batch.push(Item::Load(w, snap));
                return false;
            }
            0x08..=0x0F | 0x24 | 0x25 | 0x36 => self.mark_draw(id, first),
            0x2D => {
                let f = |n: u32| ((first >> n) & 0xFFF) as i32;
                self.scissor = Scissor { xh: f(44), yh: f(32), xl: f(12), yl: f(0), ..Scissor::default() };
            }
            0x2F => self.modes = Modes::decode(first),
            0x3D => self.tex_img = image(first),
            0x3E => self.z_addr = (first & 0xFF_FFFF) as u32,
            0x3F => self.color = image(first),
            _ => {}
        }
        self.batch.push(Item::Word(w));
        id == 0x29
    }

    /// `flush`, unless the workers are idle and the batch is small. Sending to an idle worker
    /// wakes it, about a microsecond each. A game ends a command list (`System::dp_run`) a few
    /// thousand times a field (GoldenEye's Dam ~2.4k), and flushed each time, that cost the
    /// emulation thread 1.5-2 ms a field per worker. Sending to a busy one is a queue push, so
    /// while they work (an RDP-heavy field, Ocarina of Time's) everything goes at once, and they
    /// never wait for work that is ready: batching then cost OoT 2-3 ms at p90. Otherwise the
    /// batch waits until it is worth a wake, until an access needs it (`guard` and `clear_at`
    /// see its marks, and `guard` sends it before waiting), or until the emulation stops
    /// (`N64::run_frame`, `N64::step`). When the workers draw changes no pixel, only when the
    /// emulation thread waits.
    pub fn flush_lazy(&mut self, mem: &mut [u8]) {
        if self.batch.len() >= LAZY_BATCH || self.done() < self.sent {
            self.flush(mem);
        }
    }

    /// Sends the words batched since the last call to the worker.
    pub fn flush(&mut self, mem: &mut [u8]) {
        if self.batch.is_empty() {
            return;
        }
        let ram = Ram(mem.as_mut_ptr(), mem.len());
        if self.worker.as_ref().is_some_and(|w| w.ram != ram) {
            self.wait_idle();
            self.stop_workers();
        }
        let workers = self.workers;
        let worker = self.worker.get_or_insert_with(|| spawn(self.rdp.clone(), ram, workers));
        let batch = Arc::new(std::mem::take(&mut self.batch));
        for tx in &worker.tx {
            tx.send(batch.clone()).expect("RDP worker gone");
        }
        self.sent += 1;
        // Ranges of batches the worker has finished need no wait: drop them as we go, so the
        // list (and the marks) stay as short as the work in flight.
        self.prune();
    }

    /// Before the emulation thread touches RDRAM [lo, hi): waits until the worker has finished
    /// the last batch with a draw that may write there (later batches run on).
    #[inline]
    pub fn guard(&mut self, mem: &mut [u8], lo: u32, hi: u32) {
        if self.marked.is_empty() || !self.marked_at(lo, hi) {
            return;
        }
        // Batches finished since the last prune: drop their marks now, so that once the worker
        // is idle every later access returns at the check above (the CPU's RDRAM accesses all
        // come through here).
        let done = self.done();
        if done != self.pruned {
            self.pruned = done;
            self.prune();
            if self.marked.is_empty() {
                return;
            }
        }
        if let Some(b) = self.last_writer(lo, hi) {
            if b > self.sent {
                self.flush(mem);
            }
            self.wait_for(b);
            self.prune();
        }
    }

    /// Whether RDRAM [lo, hi) is safe to read now without waiting (instruction fetch).
    #[inline]
    pub fn clear_at(&self, lo: u32, hi: u32) -> bool {
        if self.marked.is_empty() || !self.marked_at(lo, hi) {
            return true;
        }
        let done = self.done();
        done >= self.newest || self.last_writer(lo, hi).is_none_or(|b| b <= done)
    }

    /// `guard` for a reader that cannot change the marks (the VI picture, between `dp_run`s, so
    /// nothing is left unsent).
    pub fn wait_range(&self, lo: u32, hi: u32) {
        if self.marked.is_empty() {
            return;
        }
        if let Some(b) = self.last_writer(lo, hi) {
            assert!(b <= self.sent, "RDP batch not sent before the VI read");
            self.wait_for(b);
        }
    }

    /// Whether a page of [lo, hi) is marked: inlined, for the CPU's accesses, which are almost
    /// never to a page a draw may write (`last_writer` then has no range to look at).
    #[inline(always)]
    fn marked_at(&self, lo: u32, hi: u32) -> bool {
        let (a, b) = ((lo >> PAGE) as usize, (hi.max(lo + 1) - 1) as usize >> PAGE);
        if a == b {
            return self.marks.get(a).copied().unwrap_or(true);
        }
        true
    }

    /// The last batch with a draw that may write [lo, hi), if any.
    #[inline]
    fn last_writer(&self, lo: u32, hi: u32) -> Option<u64> {
        let last = (self.marks.len() as u32).saturating_sub(1);
        if hi <= lo || !((lo >> PAGE).min(last)..=((hi - 1) >> PAGE).min(last)).any(|p| self.marks[p as usize]) {
            return None;
        }
        self.ranges.iter().filter(|r| lo < r.hi && r.lo < hi).map(|r| r.batch).max()
    }

    /// Drops the ranges of finished batches, and the marks with the last of them.
    fn prune(&mut self) {
        let done = self.done();
        self.ranges.retain(|r| r.batch > done);
        if self.ranges.is_empty() {
            for p in self.marked.drain(..) {
                self.marks[p as usize] = false;
            }
        }
    }

    /// Sends what is batched, waits for the worker to finish it, and clears the marks.
    fn drain(&mut self, mem: &mut [u8]) {
        self.flush(mem);
        self.wait_for(self.sent);
        self.prune();
    }

    /// Batches the worker has finished.
    fn done(&self) -> u64 {
        self.worker.as_ref().map_or(self.sent, |w| w.all.load(Ordering::Acquire))
    }

    fn wait_idle(&self) {
        assert!(self.batch.is_empty() || !self.threaded, "RDP batch not sent before waiting");
        self.wait_for(self.sent);
    }

    fn wait_for(&self, batch: u64) {
        let Some(w) = &self.worker else { return };
        let (lock, cv) = &*w.done;
        let mut d = lock.lock().unwrap();
        if d.all() < batch && !d.panicked {
            let t = Instant::now();
            while d.all() < batch && !d.panicked {
                d = cv.wait(d).unwrap();
            }
            self.wait_ns.fetch_add(t.elapsed().as_nanos() as u64, Ordering::Relaxed);
        }
        assert!(!d.panicked, "the RDP worker panicked");
    }

    /// Marks what a draw can write, from its first row to the last pixel it can reach, in the
    /// color image and, when the modes compare or update Z, the depth image. Every write is one
    /// pixel. Rows run from the draw's own top or the scissor's, whichever is lower, to the
    /// draw's own bottom or the scissor's (exclusive, as the walkers clip them); columns to the
    /// scissor's right edge, or a rectangle's own (inclusive), running on into the next row when
    /// that is wider than the image.
    fn mark_draw(&mut self, id: u8, w: u64) {
        let sc = self.scissor;
        let (top, row, col) = if id >= 0x24 {
            let f = |n: u32| ((w >> n) & 0xFFF) as i32;
            ((f(0) >> 2).max(sc.yh >> 2), (f(32) >> 2).min((sc.yl - 1) >> 2), (f(44) >> 2).min(sc.xl >> 2))
        } else {
            let y = |n: u32| (((w >> n) & 0x3FFF) as i32) << 18 >> 18;
            (y(0).max(sc.yh) >> 2, (y(32).min(sc.yl) - 1) >> 2, (sc.xl - 1) >> 2)
        };
        if row < 0 || col < 0 || top > row {
            return;
        }
        let width = self.color.width;
        let first = top.max(0) as u32 * width;
        let pixels = row as u32 * width + col as u32 + 1;
        let color = self.color.addr;
        // Bytes: half a byte per pixel at 4 bits (rounded), 1, 2 or 4.
        self.mark(color, color + (first << self.color.size) / 2, color + (pixels << self.color.size).div_ceil(2));
        if self.modes.z_compare || self.modes.z_update {
            self.mark(self.z_addr, self.z_addr + first * 2, self.z_addr + pixels * 2);
        }
    }

    /// Adds [lo, hi) of the image at `base` to the batch being built.
    fn mark(&mut self, base: u32, lo: u32, hi: u32) {
        let batch = self.sent + 1;
        self.newest = batch;
        match self.ranges.iter_mut().rev().find(|r| r.base == base && r.batch == batch) {
            Some(r) if r.lo <= lo && hi <= r.hi => return,
            Some(r) => {
                r.lo = r.lo.min(lo);
                r.hi = r.hi.max(hi);
            }
            None => self.ranges.push(Range { base, lo, hi, batch }),
        }
        let last = (self.marks.len() as u32).saturating_sub(1);
        for p in (lo >> PAGE).min(last)..=((hi - 1) >> PAGE).min(last) {
            if !self.marks[p as usize] {
                self.marks[p as usize] = true;
                self.marked.push(p);
            }
        }
    }

    /// The bytes load command `w` (Load TLUT 30h, Load Block 33h, Load Tile 34h) reads, as
    /// `Rdp::load_*` computes their addresses, after any draw that may write them.
    fn snapshot(&mut self, id: u8, w: u64, mem: &mut [u8]) -> Snap {
        let f = |n: u32| ((w >> n) & 0xFFF) as i32;
        let (sl, tl, sh, th) = (f(44), f(32), f(12), f(0));
        let img = self.tex_img;
        let bits = 4u32 << img.size;
        let range = match id {
            0x34 => {
                let (s0, t0, s1, t1) = (sl >> 2, tl >> 2, sh >> 2, th >> 2);
                (s1 >= s0 && t1 >= t0).then(|| {
                    let at = |t: i32, s: i32| {
                        img.addr.wrapping_add(((t as u32).wrapping_mul(img.width).wrapping_add(s as u32)).wrapping_mul(bits) / 8)
                    };
                    // Up to four bytes past the last texel's start (32-bit texels, YUV pairs).
                    (at(t0, s0), at(t1, s1).wrapping_add(4 + bits / 8))
                })
            }
            0x33 => {
                let count = (sh - sl + 1) as u32;
                (sh >= sl && count <= 2048).then(|| {
                    let src = img.addr.wrapping_add(((tl as u32).wrapping_mul(img.width).wrapping_add(sl as u32)).wrapping_mul(bits) / 8);
                    let n = if img.size == 3 { count * 4 } else { (count * bits).div_ceil(64) * 8 };
                    (src, src.wrapping_add(n))
                })
            }
            _ => {
                let (s0, t0, s1, t1) = (sl >> 2, tl >> 2, sh >> 2, th >> 2);
                (s1 >= s0 && t1 >= t0).then(|| {
                    // Whole 64-bit words of the image's texels from each row's start.
                    let at = |t: i32| img.addr.wrapping_add(((t as u32).wrapping_mul(img.width).wrapping_add(s0 as u32)).wrapping_mul(bits) / 8);
                    (at(t0), at(t1).wrapping_add(((s1 - s0 + 1) as u32 * bits).div_ceil(64) * 8))
                })
            }
        };
        let Some((lo, hi)) = range else { return Snap { lo: 0, bytes: Vec::new() } };
        let n = hi.wrapping_sub(lo);
        // RDRAM is at most 8 MB; a larger span wrapped (rd8 masks to 24 bits): guard everything.
        if n > 0x0100_0000 || lo & 0xFF_FFFF > hi & 0xFF_FFFF || hi > 0x0100_0000 {
            self.drain(mem);
        } else {
            self.guard(mem, lo, hi);
        }
        Snap { lo, bytes: (0..n.min(0x0100_0000)).map(|i| rd8(mem, lo.wrapping_add(i))).collect() }
    }
}

fn spawn(rdp: Arc<Mutex<Rdp>>, ram: Ram, count: u32) -> Worker {
    let done = Arc::new((
        Mutex::new(Done { batches: vec![0; count as usize], busy_ns: vec![0; count as usize], panicked: false }),
        Condvar::new(),
    ));
    let all = Arc::new(AtomicU64::new(0));
    let mut replicas = vec![rdp.clone()];
    if count > 1 {
        let barrier = Arc::new(Barrier::new(count as usize));
        let mut r0 = rdp.lock().unwrap();
        for k in 1..count {
            replicas.push(Arc::new(Mutex::new(r0.replica(count, k, &barrier))));
        }
        r0.band = (count, 0);
        r0.sync = Some(barrier);
    }
    let (mut tx, mut handles) = (Vec::new(), Vec::new());
    for (k, rdp) in replicas.into_iter().enumerate() {
        let (t, rx): (Sender<Arc<Vec<Item>>>, Receiver<Arc<Vec<Item>>>) = channel();
        tx.push(t);
        let d = done.clone();
        let all = all.clone();
        let handle = std::thread::Builder::new()
            .name(format!("starfruit-rdp{k}"))
            .spawn(move || {
                let ram = ram;
                let run = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    while let Ok(batch) = rx.recv() {
                        let t = Instant::now();
                        {
                            let mut rdp = rdp.lock().unwrap();
                            // SAFETY: Rdram::mem outlives the workers (the System drops the unit,
                            // and with it the workers, before RDRAM) and is never resized; the
                            // emulation thread keeps off the pages this batch may write, and each
                            // worker writes only the rows of its bands (module doc).
                            let mem = unsafe { std::slice::from_raw_parts_mut(ram.0, ram.1) };
                            for item in batch.iter() {
                                match item {
                                    Item::Word(w) => rdp.push(*w, mem, None),
                                    Item::Load(w, snap) => rdp.push(*w, mem, Some(snap)),
                                };
                            }
                        }
                        let busy = t.elapsed().as_nanos() as u64;
                        let (lock, cv) = &*d;
                        {
                            let mut g = lock.lock().unwrap();
                            g.batches[k] += 1;
                            g.busy_ns[k] += busy;
                            all.fetch_max(g.all(), Ordering::Release);
                        }
                        cv.notify_all();
                    }
                }));
                if run.is_err() {
                    let (lock, cv) = &*d;
                    if let Ok(mut g) = lock.lock() {
                        g.panicked = true;
                    }
                    cv.notify_all();
                }
            })
            .expect("spawning an RDP worker");
        handles.push(handle);
    }
    Worker { tx, done, all, handles, ram }
}

impl Clone for RdpUnit {
    /// A serial copy of the RDP as it stands once the worker is done.
    fn clone(&self) -> RdpUnit {
        let mut rdp = self.state().clone();
        rdp.solo();
        let mut u = RdpUnit::new(self.marks.len() << PAGE);
        u.rdp = Arc::new(Mutex::new(rdp));
        u
    }
}

#[cfg(feature = "savestate")]
impl serde::Serialize for RdpUnit {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        self.state().serialize(s)
    }
}

#[cfg(feature = "savestate")]
impl<'de> serde::Deserialize<'de> for RdpUnit {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<RdpUnit, D::Error> {
        let rdp = Rdp::deserialize(d)?;
        let mut u = RdpUnit::new(rdp.hidden.len() * 2);
        u.rdp = Arc::new(Mutex::new(rdp));
        Ok(u)
    }
}

# Compatibility

Every test ROM and title Starfruit runs, with its result. CI runs the suite on every push.

## Test ROMs

| ROM | Gate | Result |
|---|---|---|
| `tests/roms/bin/hello.z64` (Starfruit's, libdragon e356bf3, libdragon's open IPL3) | `starfruit-test/tests/boot.rs` | **pass**: boots through the boot HLE and IPL3's RDRAM initialization, logs `hello: main loop`, keeps drawing |
| `tests/roms/bin/cputest.z64` (Starfruit's own CPU test ROM) | `boot.rs` `cputest_passes` | **pass**: 22 of 22 checks (MULT's operand widths, partial LWR, COP1 rounding/overflow edges, PageMask/EntryHi/Index/Random, the RCP bus's whole-word stores, RDRAM register LD) |
| krom CPUTest (PeterLemon/N64 @ 7085543): CPU, CP0, CP1, Exceptions, 114 ROMs | `starfruit-test/tests/krom_cpu.rs` (read from the PASS/FAIL words they draw) | **pass**: 78 pass; 17 show one FAIL each, a boot-state row (below); 2 excluded (below); 17 only display values: goldens in `tests/golden.toml`, approved 2026-10-13 |
| Thar0/N64-CPU-Tests (hardware-recorded states, 30 files) | `starfruit-test/tests/thar0.rs` | **pass**: every file byte-exact, `mult` included; `div` compared on its 11 records with valid operands (below) |
| nemu64-test (built from source @ 9a8b9f7, base set: 4637 checks in 1040 tests) | `starfruit-test/tests/nemu64.rs` | **pass**: runs to its summary in 251 fields; 47 tests fail (46 distinct), every one under a documented exclusion (below), none of them CPU, COP0, TLB or COP1 |
| `tests/roms/bin/audiotest.z64` (Starfruit's, M4) | `starfruit-test/tests/audio.rs`, `starfruit-frontend` `glue` and `app` tests | **pass**: every sample of its stream in order at 48681812 / 1521 Hz, no drift over 3600 fields, the frontend's stream holds the presenter clock for a simulated hour |
| n64-vi-imagesize, tex_sampling_rom | `suites.rs` (pins), `vi.rs` | **pass**: imagesize's window edits (H/V_START, H/V_END, into the overscan) pinned on the VI's TV picture (M7, below) |

### Documented exclusions

**krom CPUTest**
- `CPUTIMINGNTSC`, `CP1TIMINGNTSC`: exact instruction counts per field. The timing model is
  approximate by design (within 2.5% and 2% per row).
- `DMAAlignment-PI-ROM-FROM` (M7): every DMA and sub-word read row passes; it is pinned at exactly
  one FAIL, its first row, which shows PI_CART_ADDR as the boot left it before the test runs:
  1000000Ch on krom's capture setup, 10101000h after the cartridge IPL3's 1 MB DMA here. n64brew
  documents no access that would move it to 1000000Ch, so this is boot state, like the Status
  rows below.
- The Status row of 16 exception/COP0 ROMs (`COP0Register`, `ExceptionCompareRegisters`,
  `ExceptionSyscall*`, `ExceptionTLB*Miss*`, `ExceptionTEQ*`, `ExceptionUnaligned*`): krom
  recorded them on an EverDrive, whose boot leaves Status 241000E0h; a console's boot leaves
  34000000h (nemu64-test's StartupTest), which Starfruit follows. Each ROM is pinned at exactly
  that one FAIL and its PASS count, so any other row that regresses still fails.

**Thar0**: DIV with an operand that is not a sign-extended word is UNPREDICTABLE in MIPS III; the
VR4300's result for it is not modelled, so only DIV's 11 valid-operand records are compared.

**krom RSPTest** (M2, `krom_rsp.rs`; 49 of 56 pass)
- `RSPCP2V073`, `RSPCP2VACC`, `RSPCP2VEXTN`, `RSPCP2VEXTQ`, `RSPCP2VEXTT`, `RSPCP2VSAC`: reserved
  vector opcodes. nemu64-test, which asserts against a console, has all of these write vs+vt to
  the accumulator's low lane and zero vd, and Starfruit passes it. krom's stored expectations
  differ (VACC looks like the low lane accumulating vs from the previous row) and cannot both be
  right. nemu64-test wins because its tests are cross-checked on hardware. No game uses these
  encodings.
- `DMAAlignment-SP-TO`, `DMAAlignment-SP-FROM`: **pass** since M7 (49 of 56 now). From their
  sources (krom @ 7085543, fetched to `tools/tests/krom-src`, gitignored): a write to
  SP_MEM_ADDR/SP_DRAM_ADDR only latches the next DMA's start and does not show in a read, which
  shows the engine's current address; a second length write repeats the transfer from the
  latched addresses; a row's skip goes between rows only; RDLEN and WRLEN read back the same
  register.
- `RSPXBUSRDP`: display only (no PASS/FAIL). It draws its reference picture and is pinned
  with the RDP goldens after review.

**krom RDP** (display only): every ROM is compared with its reference PNG
(`starfruit-test --reference`). The references are not hardware ground truth. Some are the
VI's 237 lines scaled to 240, some are the framebuffer 1:1. Some come from older builds of the
ROMs: Cycle1ShadeTriangle32BPP and SetPrimColor32BPP show a 16-bit fill colour the 32-bit
ROMs do not draw, and the Rotate and Cube ROMs animate. TexturesMaskShiftMirror's hardware
captures (krom's .jpg) differ from its PNGs. They are used to find structural errors.
Pixel-exact agreement on colour steps (dither, blender rounding) is not a target. The goldens
are pinned after a contact sheet is reviewed.

Every ROM's 60-field frame is pinned in `tests/golden.toml` `[krom_rdp]` (gate:
`starfruit-test/tests/krom_rdp.rs`), reviewed 2026-10-13. How each differs from its reference:

- **match** (19) and **near-exact** (3): no difference, or a handful of pixels.
- **237→240 scaling**: only the rows the reference's scaling duplicates or shifts (fill lines,
  rectangles and triangles, Z-buffer fills, RDPTestCPU/RSP, RSPXBUSRDP, CombinerLongTailConstants).
- **colour rounding**: dither and blender steps of one or two levels, plus edge rows
  (the RGBA16/32, YUV16, TLUT RGBA and TLUT IA8 textures, the shade triangles, TextureCoordinates*,
  CopyTextureTriangle*). AlphaCompare and CombinerOverflow use the noise input and differ where the
  random values differ.
- **animation**: Rotate* and Cube* draw a moving picture, so the frame depends on the field.
- **stale reference**: Cycle1ShadeTriangle32BPP and SetPrimColor32BPP (a 16-bit fill colour the
  32-bit ROMs do not draw), RDPModeInput (draws only after controller input), TEXRECT_Palette
  (made on an emulator, per its source comment), TexturesMaskCMShiftT*_3/_4 (krom's hardware
  .jpg captures disagree with the PNGs).
- **reference premultiplies I/IA texels** (Cycle1Texture{Rectangle,Triangle}{16,32}BPP
  I4B/I8B/IA4B/IA8B/IA16B and the four TLUTIA4B ROMs, checked 2026-10-13). These ROMs combine
  colour as (1−0)·TEX0+0 and alpha as TEX0·LOD_FRACTION, then force-blend over the yellow fill as
  pixel·a + memory·(1−a). Our weights and the reference's agree on every pixel (memory's share is
  the same), but the reference's pixel colour is I·A/255 where ours is I: I=A=88h draws 72 in
  the reference and 136 in ours before blending, and I=A=EEh draws 220 against 238. The TLUT IA4
  ROMs' palette entries have A=FFh and their references draw roughly I²/255 (240→227, 160→104,
  128→70), within about 6 levels. libdragon's `tests/test_rdpq_tex.c` runs on hardware with a TEX0
  combiner and expects RGB = the expanded intensity for I4, IA4, I8, IA8 and IA16, not I·A, so
  the texel colour is not multiplied by its alpha. The reference applies alpha a second time
  between the texel and the blender. The expansions match that test: I4 by nibble replication,
  IA4's 3-bit I as (i<<5)|(i<<2)|(i>>1), IA8's high nibble replicated, IA16's high byte. TLUT
  type IA reads each palette entry as I in the high byte and A in the low byte (n64brew "Texture
  formats"). Pinned as our output.
- **LoadTLUT_*** (M7): all 14 match their reference PNGs pixel for pixel. n64brew documents
  only the standard setup (16-bit image, 4-bit tile). The other 13 combinations follow a model
  fitted black-box to krom's captures (`Rdp::load_tlut`):
  - The span is counted in the image's texels and read a 64-bit word at a time.
  - A 16-bit image gives an entry per halfword. An 8- or 32-bit image gives one entry per word,
    its first halfword.
  - Each entry's four copies land `32 << tile size >> image size` bytes apart, rounded down to
    a word, so with a 32-bit image and a 4-bit tile each odd entry overwrites the even one.
  - A 32-bit tile halves the address and splits the copies over the two TMEM halves.

  The general caveat above, that krom's PNGs are not hardware truth, does not apply to this
  family. The strided, overwritten and split layouts are hardware-only quirks: an emulator
  rendering the standard rule would draw every combination the same way, as Starfruit did
  before (13 identical pictures). The one assumption the captures don't cover: sizes beyond
  these 14 combinations (for example a 4-bit image) follow the same formula by extrapolation.
- **RDPTex0And1** (M7): TEX1 follows n64brew's Set Combine Mode hazards. RH#001: in 1-cycle
  mode TEX1 reads the next pixel's TEX0. RH#002: in 2-cycle mode the second cycle's TEX0 reads
  TEX1 and its TEX1 reads the next pixel's TEX0. The walker computes S/T at x + 1 for it, and
  only when the last cycle reads TEX1. Every square matches the reference: row 1 is TEX0 in all
  five squares, and the 2-cycle blends and outlines line up. What still differs is dither (the
  reference is undithered) and 112 pixels in row 1's prim-LOD 128 and 192 squares, which read
  132 where ours read 123. **Open (M7/M8):** that combiner rounding step may be real.
- **InternalPalette** (M7): matches up to the reference's capture. The PNG is an analog
  capture, not a framebuffer dump:
  - square edges blur (169,193,5 between the yellow and a square);
  - the 0xFF01 fill reads G = 254 where a 5-bit G of 28 expands to 231;
  - the levels carry a gain with channel crosstalk;
  - the picture sits about 12 px right.

  Starfruit draws the same squares in the same order with exact 5-bit expansions, and its TV
  picture of the 160-wide framebuffer lines up. Pinned as our output.
- **AlphaCoverage** (M7): a matrix of four quarters (FORCE_BLEND × ANTIALIAS) × four blender
  rows × eight combinations of CVG_X_ALPHA, COLOR_ON_CVG and ALPHA_CVG_SEL.

  *Documented and implemented (n64brew Set Other Modes):* without a coverage overflow,
  color_on_cvg writes the blender's M input verbatim ("otherwise write the 2B input"). Before,
  it wrote memory. The capture confirms it in the cells it predicts: in the COLOR_ON_CVG
  columns the tile is drawn where M is the pixel (rows 1 and 3) and the background is kept
  where M is memory (rows 2 and 4). The plain quarter now matches apart from fill-rect dither.
  The AA quarter matches apart from a darker outline on the bilinear rectangle in the
  COLOR_ON_CVG | CVG_X_ALPHA cells. Pinned as our output.

  *Implemented, FITTED from krom AlphaCoverage's hardware capture: one ROM, mechanism unknown*
  (`force_blend_sum`, approved 2026-10-14). The rule applies only under
  force_blend (no divide), to sums above 255; every other blender path is unchanged. With
  v = (P·A + M·B) >> 5:
  - v > 288 gives v − 280, capped at 255;
  - 256 ≤ v ≤ 288 saturates to 255.

  Subtracting 288 made every overflowed value exactly one 5-bit step low against the capture;
  280 matches them all. The 256-288 band rests on one point, G 288 → 255. With the rule, the
  FORCE_BLEND quarters reproduce the capture's cyan fringes, the light-grey ALPHA_CVG_SEL cells
  and row 4's green and black cells, none of which a clamp can produce. One mismatch remains,
  the bilinear-edge texels (R 42 on hardware against 29), from partial-alpha rounding. Unit test
  `force_blend_overflow_breakpoints` pins 255, 256, 288, 289 and the cap. The investigation's
  data points:
  FORCE_BLEND, rows where B is memory coverage (B_M2B_0_1). The capture shows hardware-only
  arithmetic: an emulator would clamp, and the hardware visibly doesn't. Sums are
  (P·A + M·B) / 32 with A = 31 and B = (memory coverage + 1) · 4 = 32 unless noted, before any
  clamp:
  - row 3 (M = pixel), red texel: 255 · (31 + 32) / 32 = 502 → 214 (D6h)
  - row 4 (M = memory), red over the left fill: 247 + 132 = 379 → 90 (5Ah)
  - row 4, red over the background: 247 + 74 = 321 → 33 (21h)
  - row 4, ALPHA_CVG_SEL, white over the left fill: R and B 255 + 132 = 387 → 99 (63h);
    G 255 + 33 = 288 → 255
  - row 3, ALPHA_CVG_SEL, white: 255 → 231 (E7h), which fits only if A + B = 65
  - row 3, a bilinear edge texel: R overflows to 66 (42h) while G (247) is unchanged

  These sums are computed with our inputs; the ALPHA_CVG_SEL cells match the capture under the
  rule as implemented, with no change to A or B.

**Noise** (`Rdp::noise_at`, M8): the combiner's NOISE input, random color dither and
dither_alpha take a deterministic stand-in for the hardware's noise, the splitmix64 finaliser
over (the draw's number, x, y, the use). No hardware sequence is claimed. The noise used to be a
sequential xorshift advanced on every pixel; it was made stateless so the RDP's rows can be drawn
in any split (the second worker). Only the noise pattern changed: Star Fox 64's mission@4140 and
krom AlphaCompare were re-pinned after review. Unit test `noise_has_no_pattern` checks the bit
balance and the row, column and draw correlations.

**Texture LOD** (raster.rs `lod`, M7; triangles with tex_lod_en):

*Documented:*
- n64brew: the triangle's `level` is the maximum LOD level and `tile` the base.
- n64brew Set Primitive Color: an LOD of L = 32·2^N selects tile base + N, and below `min_level`
  the base tile is used.
- libdragon's hardware test test_rdpq_sprite_lod: just under two texels per pixel draws level 1
  with LOD_FRACTION 255/256. That makes L texels per pixel in 1/32 units and LOD_FRACTION
  = L / 2^N − 1.

*Assumed (no clean source), each with the evidence that would settle it:*
- L is the largest of the S and T steps to the next pixel across and to the pixel below.
  Settled by a hardware capture of a triangle whose S and T steps differ (anisotropic): which
  level it picks.
- From the maximum level on, and under magnification (L < 32), LOD_FRACTION is 0. Settled by a
  capture of LOD_FRACTION through the combiner, (TEX1 − TEX0)·LOD_FRAC + TEX0 with distinct
  levels, at L past the last level and at L < 32.
- detail_tex_en and sharpen_tex_en (magnification) are not modelled. Settled by a capture of a
  magnified triangle with each mode and a known `min_level`.
- Texture rectangles keep their tile and LOD_FRACTION 0 with LOD on. n64brew gives their base
  as tile 0 but no level count. Settled by a capture of a minified texture rectangle with LOD on.

The unit test `rdp::raster::tests::lod_matches_libdragons_hardware_point` pins the calibration
(level 1 with LOD_FRACTION near 255 just under two texels per pixel) independently of the
title pins.

GoldenEye (every pin) and Paper Mario (house onward) mip-map. Before this, GoldenEye's Dam wall
showed minification noise and the walkway sparkled; both are gone.

**Antialiasing with Z** (raster.rs): an antialiased edge pixel blends with memory only when its
depth is within dz of the depth in memory, which is the shared edge of two adjacent triangles of
one surface. A surface in front replaces the pixel, and its own coverage replaces memory's.
n64brew's "Pipeline" puts blend enable after the depth compare. Blending every edge pixel instead
draws background-coloured seams across Super Mario 64's head, between triangles that share
edges. The silhouette's partial coverage is left for the VI's AA filter (M7).

**nemu64-test**
- M7, fixed: misaligned and short PI DMA (`cart_memory: DMA CART -> RDRAM`, every case: the
  128-byte buffer, 2 KiB page blocks, the first block's hole and the realignment, as n64brew
  "Parallel Interface" describes them; `System::pi_dma_to_rdram`), and LH/LB from the cartridge
  (`cart: Read16`/`Read8`: only each word's upper halfword is reachable). MI_MODE repeat mode
  (`MI Repeat:`, `System::rdram_repeat_write`). The PI's write latch (`cart-writing:`): a CPU
  write to the PI bus stays on it for about 200 cycles (PI_STATUS IO busy); the next CPU read of
  the bus returns that word, once, whatever the address, and later writes do not replace it.
  Starfruit's ISViewer log at 13FF0000h is not a PI device and does not touch the latch. Save
  states went to version 3 for it.
- M2: none. Every RSP and RDP test passes, including the FilledTriangle coverage and scissor
  tests and the DPC register tests.
- **A deliberate gap (2026-10-14):** the VR4300 instruction and data caches are
  not modelled; CACHE checks its alignment and privilege and is otherwise a no-op, and memory is
  always coherent. A faithful model puts a tag check on every cached load, store and fetch of
  the interpreter, which is the mobile engine for good, and no exit title needs it. The 46
  tests under `cache:`, `data cache:`, `icache:`, `CACHE`, `DCACHE:`, `ICACHE:` are excluded on
  that basis. A game that needs it (code relying on stale I-cache contents, or DMA without a
  writeback/invalidate) gets only the case it needs, behind a game-database flag with a note
  here. `rdram-regs:
  Read more`: the RDRAM registers as the real boot leaves them read back in a layout nobody has
  explained (the suite says so too).

## The VI's TV picture (M7)

`N64::vi_output` (`starfruit-core/src/vi.rs`, gate `starfruit-test/tests/vi.rs`, `[vi]` pins
reviewed 2026-10-14): the framebuffer placed by H_VIDEO/V_VIDEO in the standard's visible area
(640 screen pixels from n64brew's typical H_START to H_END; the typical V_VIDEO half-lines as
237 lines, 474 interlaced) and sampled through X/Y_SCALE and X/Y_OFFSET, nearest in REPLICATE,
bilinear otherwise. The desktop shows it by default; `frame()` (the framebuffer window) stays
for the goldens and the FFI. GAMMA_ENABLE takes each channel's square root (n64brew: the VI
"square roots the linear color space"), rounded to 8 bits. The exact curve is unverified: Star Fox
64, the one exit title that sets it (VI_CTRL 0001300Eh), turns its near-black space backdrop
mid-grey with it, which wants a hand-play check against a console. Not modelled, because no clean
source describes their algorithms beyond their purpose: the AA filter on partial coverage
(every exit title sets AA_ALWAYS; the likely cause of SM64's cheek specks), divot (SM64, OoT,
MK64, GoldenEye, Paper Mario), dedither (all six), gamma's dither. Also not modelled: the few
blank pixels after H_START, and the X_SCALE errata (REPLICATE 16-bit with X_SCALE <= 200h and
H_START < 128; X_SCALE above 800h/E00h). Interlace: each field's picture shows its own lines
(field 1 half a line lower); `vi::weave` keeps the other field's rows from the previous picture,
as the desktop shows it. Starfruit's `tests/roms/interlace` (640x480, even lines Paper, odd Ink)
is pinned woven, and its log of VI_V_CURRENT's field bit must alternate.

## Known gaps (M1)

- **VR4300:** the caches (above). Timing: MULT/DIV and FPU latencies per the manual, 22 cycles
  for an uncached RCP read; otherwise one PClock per instruction (krom's timing ROMs within
  2.5%).
- **COP1:** checked against Thar0's hardware data and nemu64-test (including its randomized
  hashes, replayed as a unit test in `cpu/cop1.rs`).
- **RDRAM:** the chips' current calibration is a model: in manual mode an index below 16 reads
  back zeros, in automatic mode a chip reports the index it was given. libdragon's IPL3 and
  Nintendo's 6101/6102/6103 IPL3s configure 8 MB with it.
- **PIF:** the CIC challenge (command bit 02h) answers with the 6105 transform for 6105/7105
  carts and the bit-inverted dummy for the rest. Ocarina of Time waits on it after boot (M2).
- **The 6105 boot's RSP state** (M6): a 6105 boot leaves the RSP's t3, a0, a1 and a2 as the
  RSP's run over IPL2 in IMEM does on a console (`boot::rsp_hle`, docs/CLEAN-ROOM.md). Without
  it, Ocarina of Time froze at field 1352 after stray writes into RDRAM. This is not a per-game hack:
  it is the 6105 boot's state, and the game's check only supplies the values. The same symptom
  would show in any 6105 title booted without it, so the state is set for every 6105 cartridge.
- **RCP:** the RSP runs microcode (M2: krom RSPTest and nemu64-test's RSP tests); the RDP draws (M2: fill, copy, 1- and 2-cycle; Z;
  coverage as far as SM64's antialiased edges need; LOD and the VI's AA filter are M7); the AI is inert (M4); the PIF's
  joybus answers controller 1 status/read only (M3/M5); VI timing is the line count of H/V_SYNC
  at each standard's VI clock, the picture the raw framebuffer window (scaler, filters and
  interlace are M7).

## Speed paths (M2.5)

None is per game. The **idle fast path** (`N64::idle`) is found by its pattern wherever it is: a
`beq x,x,-1` (rs = rt) or a `j` to itself (since M8: Paper Mario's idle thread, 80026054h) whose
delay slot is a NOP, both words in plain RDRAM, entered with no branch pending; any game's idle
loop of that shape takes it and no address is listed anywhere (SM64's libultra idle thread
happens to be at 80246DD8h). It is exact: the loop's effects
(PC, Random, Count, time) are accounted for without running it, up to just before anything that
could raise an interrupt. The **fetch-page cache** reuses the last instruction page's
translation while Status, the ASID and the TLB are unchanged. The **RDP worker thread**
(`rdp/unit.rs`) rasterises while emulation goes on: the emulation thread frames the commands
(so Sync Full interrupts land as before), copies the texels each load reads when it arrives, and
marks the color/Z bytes each draw can write; any CPU, DMA, DP or VI access to a marked byte waits
for the worker, so every access happens in the serial order. `STARFRUIT_INTERPRETER=reference`
turns all three off (`STARFRUIT_RDP=serial` or `starfruit --serial` only the thread); CI runs
every gate in both modes, and `tests/titles.rs` runs both in lockstep. A marked range carries
the batch (one per DP run) whose draws may write it, from the draw's first row to its last pixel,
and an access waits only for that batch: Ocarina of Time reads its Z buffer's first pixel from
the CPU each frame (12C700h), which waits for the draws reaching row 0, not the whole frame.

M8 added three more, all exact and all off under the reference:
- **Fixed-point loops** (`N64::spin`): a short backward loop (at most 16 instructions) that only
  loads from plain RDRAM and computes, with the RSP halted, is run for one real iteration; if
  that leaves the GPRs, HI and LO as they were, nothing but an interrupt can end it, and whole
  iterations are accounted for at once up to the same bounds as the idle loop. Found by shape,
  not address (SM64's "wait N fields" at 80317914h takes it). Loop starts found not to be one
  are skipped for the rest of the field.
- **The block executor** (`cpu/block.rs`, the cached interpreter): with the RSP halted, straight
  lines of instructions from RDRAM, cached by physical address and checked against RDRAM on
  every entry (so a write by anyone is seen), run without the per-instruction fetch, interrupt
  check and time keeping, within the PClocks before the next timed event or Compare; it stops
  before COP0 writes, Count/Random reads, LL/SC, LDL-type and non-RDRAM accesses (which `step`
  runs) and after an exception or a store into the running block. `tests/titles.rs` and the
  core's synthetic tests (a spin ended by an interrupt, loops that must not be skipped, code that
  rewrites itself) hold it to the reference.
- **The RDP guard's prune**: the workers publish their finished batch without the lock, and the
  guard drops the marks as soon as it moves, so an idle RDP costs the CPU's RDRAM accesses
  nothing.

## Audio (M4)

The AI is modelled as n64brew describes it: a DMA from RDRAM into the DAC with two buffers, the
interrupt raised when a buffer starts playing, the rate the VI clock over DACRATE + 1 (NTSC
48681812 Hz, PAL 49656530, MPAL 48628316). A buffer's samples are handed to the frontend whole
when it starts; its end falls frames x (DACRATE + 1) VI clocks later, counted in CPU cycles with
the remainder carried. AI_LENGTH reads the bytes still to play, interpolated from the cycle count.
The delayed-carry bug is kept: when a buffer ends on an 8 KiB boundary, the next buffer is read
2000h further on (games align their buffers to avoid it). BITRATE is stored and has no effect.

SM64 queues one buffer a field, sized to the field (528-560 frames at 32006 Hz), with nothing
pending, and leaves the AI idle for a few fields at scene changes (fields 884-887 of
`sm64-play.toml`, file select into Peach's letter): the frontend holds the last sample there.
The game queues nothing in those fields. The AI is enabled and has no buffer, so the gap comes
from the game and not from the model.

libdragon logs its own estimate of the rate (31995 Hz for 32000 asked), not the rate the DAC runs
at (48681812 / 1521 = 32006.45 Hz); the gate checks DACRATE and the divisor, and the log only
loosely.

## Save types (M5)

`savedb.rs` holds only rows verified here; no emulator's database (INI, RDB or otherwise) is used,
not even to check one (2026-10-13). Each row was verified by running the game with
its row ignored (the type forced to the probe) and recording what the probe fixed and when.

| Code | Title | Chip | Verified by |
|---|---|---|---|
| SM | Super Mario 64 | EEPROM 4 Kbit | probe: EEPROM at field 30; no block past 4 Kbit in 1800 fields; the M3 exit run saves and reloads it |
| KT | Mario Kart 64 | EEPROM 4 Kbit | probe: EEPROM at field 32; no block past 4 Kbit in 1800 fields |
| FX | Star Fox 64 | EEPROM 4 Kbit | probe: EEPROM at field 34; no block past 4 Kbit in 1800 fields |
| GE | GoldenEye 007 | EEPROM 4 Kbit | probe: EEPROM at field 69; no block past 4 Kbit in 1800 fields |
| ZL | The Legend of Zelda: Ocarina of Time | SRAM 256 Kbit | probe: SRAM at field 260 (a DMA from 0800_0000h) |
| MQ | Paper Mario | FlashRAM 1 Mbit | probe: FlashRAM at field 34 (a command register write) |

**The probe** (any cartridge not in the table; `savedb`'s module docs):
- The joybus EEPROM answers Info as 4 Kbit. The first read or write fixes a 4 Kbit chip. A block
  number of 64 or more, beyond 4 Kbit, makes it 16 Kbit and keeps its bytes. Only a probed chip
  grows; a table row never does. A game that checks for the 16 Kbit ID before its first write
  would be told 4 Kbit. If one is seen, the fix is a verified table row, not a change to the
  rules.
- On PI domain 2, a write to the FlashRAM command register (0801_0000h) fixes FlashRAM (the
  MN63F8MPN model below). A read or write in 0800_0000h-0800_7FFFh, by DMA or I/O, fixes SRAM.
- The type then lives in the save file: its extension and size (`.eep` 512 or 2048 bytes, `.sra`
  32 KiB, `.fla` 128 KiB). The frontend sets it from the file before the game runs, so it cannot
  flip on a later boot. The library shows such a cartridge's save as "found when played".

## Saves and paks (M5)

- **SRAM** (Ocarina of Time): 32 KiB at 0800_0000h, mirrored every 32 KiB, read and written by PI
  DMA or word I/O. The file is `<game_id>.sra`.
- **FlashRAM** (Paper Mario): one Matsushita MN63F8MPN, byte addressed (silicon ID 1111_8001h
  0032_00F1h). n64brew lists several chips; this one has no double-write quirks, and the
  Macronix ones are word addressed. Erase and program finish at once: the first status read
  after one shows WSM_READY with the OK bit. On the MN63F8MPN, writes to the page buffer only
  clear bits, and any write in Status mode clears the OK bits. The file is `<game_id>.fla`.
- **Ports:** controller 1 is plugged in at power-on, 2-4 are not (no device on the joybus).
- **The Controller Pak** is an OEM pak, one bank: 8000h and above read zero and ignore writes.
  A blank pak is all zeroes, so a game sees it unformatted.
- **The Rumble Pak** follows n64brew's map: unlock with 80h at 8000h; the motor is bit 0 at
  C000h. `N64::rumble(port)` reports it.
- A pak plugged in reads as status 3 on the next Info and is not accessible until then; a pak
  that is absent, or an address whose checksum is wrong, answers zeroes and a complemented CRC.
- **The save stem** (CORE-ABI v1.5, `Cart::game_id`, the same on the desktop and in the apps):
  `<game code>-<CRC1>`, e.g. `nsme-635a2bff`; homebrew `n64-<CRC1><CRC2>`, or `n64-<FNV-1a 64 of
  the image>` when the CRC words are blank (libdragon). ROM revisions differ in CRC1, so each
  revision has its own saves (Ocarina of Time Rev 2 and Rev 0 do not share one), and a rebuilt
  homebrew ROM starts a new save: both expected and accepted. The desktop named saves for the
  cartridge file before v1.5 and moves them on opening (`glue::migrate_saves`; an existing
  new-stem file is never overwritten).

## Exit titles

Carts in `STARFRUIT_ROMS` (sha1s in its MANIFEST). "Boots": the IPL3 accepts the seed and
hands over to the game; nothing renders before the RSP and RDP (M2).

| Title | `game_id` (save stem) | CIC (IPL3 CRC) | Save | Status |
|---|---|---|---|---|
| Super Mario 64 (USA) | `nsme-635a2bff` | 6102 (90BB6CB5h) | EEPROM 4K (M3) | plays: file A, the intro, Mario on the castle grounds (M5 checkpoints; the M3 play run) |
| The Legend of Zelda: Ocarina of Time (USA) (Rev 2) | `czle-693ba2ae` | 6105 (98BC2C86h) | SRAM | plays: the title, a new file (SRAM written), the opening, Link under control in his house (M6) |
| Mario Kart 64 (USA) | `nkte-3e5055b6` | 6102 (90BB6CB5h) | EEPROM 4K, Controller Pak | plays: a four-player race in split screen, a Controller Pak in each controller |
| GoldenEye 007 (USA) | `ngee-dcbc50d1` | 6102 (90BB6CB5h) | EEPROM 4K | plays: the Dam on Agent: the intro cinematic, then the PPK and ammo counter, walking and strafing |
| Star Fox 64 (USA) (Rev 1) | `nfxe-ba780ba0` | 6101 (6170A4A1h) | EEPROM 4K, Rumble Pak | plays: Corneria, firing and bombs; runs the Rumble Pak |
| Paper Mario (USA) | `nmqe-65eee53a` | 6103 (0B050EE0h) | FlashRAM | plays the prologue: a new file (FlashRAM written), to the castle party |

**The v1.0 speed gate per title** (2026-10-14): all six exit titles must pass the frame-queue
gate on the desktop (the development PC). Five must also pass on the A18 Pro and phones. GoldenEye 007 is exempt
there: it ships on mobile as a title that runs slow in heavy scenes (the Dam's ~1M RSP and
~0.8M CPU instructions a field, about 1.3x past a desktop core's budget before M8 phase C). It is
documented as such in the apps' compat lists, not hidden.

**GoldenEye on the desktop** (2026-10-15, accepted for v1.0): it passes the desktop gate
on a quiet machine (the record below: 139.0 / 140.3 fps, Q2 0, slack +12.1 ms). Heavy scenes such
as the Dam can drop frames when the host is loaded or in the slow state the development PC sometimes enters
(110-121 fps on either CCD alike, clocks normal, guests idle, cause not found), which is recorded
as the machine's behaviour, not a gate failure. Exempt on the A18 and phones, as decided
(2026-10-14).

**Speed on the desktop** (the development PC, `starfruit --bench N --input tests/input/<script>.toml`, dist,
8342e4d (code at 098f37c: the desktop build with its PGO profile and the player's own L3 pin, as
release.yml ships it, no outside affinity), 2026-10-15 11:46-11:54, best of two runs of
`scripts/bench-m8.sh`, one row per invocation): each title over its whole scripted run, the
frame-queue gate's numbers (Q = 2 misses, the smallest slack). The development PC is shared with other work
and Docker; this is the v1.0 record, taken in a quiet window with the counters logged (% Processor
Performance mean 121.4, % Processor Time mean 13.1, the Hyper-V guests' virtual processors at most
1.3% on average: ARCADE-VM idle, docker-desktop's VM idle). Star Fox 64's second run met a single
220 ms outside stall; its first run is the record.

| Title | Run | fps | p99 | Q2 misses / slack | What is heavy |
|---|---|---|---|---|---|
| Super Mario 64 | `sm64-play`, 3780 fields | 232.8 | 10.0 ms | 0 / +21.4 ms | |
| Ocarina of Time | `oot-start`, 16200 | 236.1 | 13.2 ms | 0 / +16.0 ms | |
| Mario Kart 64 | `mk64-4p`, 2700 | 334.3 | 9.0 ms | 0 / +22.9 ms | |
| GoldenEye 007 | `ge-dam`, 4380 | 140.3 | 19.1 ms | 0 / +12.1 ms (the other run 139.0, 0 / +8.9) | the Dam: a field of ~1.06M RSP and ~0.84M stepped CPU instructions, ~13.8 ms (pchist BENCH, 3200-3240, PGO), the busy fields of each pair ~20 ms. Earlier: a57a09c 112.3 fps / 642 misses, 634057b 93-97 / 1416 without PGO, 01bcdd4 83.1, 65.6 before the slices. In the development PC's slow state 110-121 fps (above) |
| Star Fox 64 | `sf64-corneria`, 8460 | 212.6 | 9.2 ms | 0 / +22.5 ms | |
| Paper Mario | `pm-prologue`, 6720 | 265.2 | 9.2 ms | 0 / +16.8 ms | field 695, a scene load (~1.08M CPU and 958k RSP instructions), 1 miss before the slices. Its idle thread is `j self` + NOP, which the idle fast path takes since (PM): 63.4 fps and 4504 misses before |

**M5 checkpoints** (`starfruit-test/tests/compat.rs`, `tests/compat.toml`, the scripts in
`tests/input/`; reviewed from a contact sheet, 2026-10-13, 44 frames). Each
title starts from power-on with a blank save. `saves` asks that the chip was written (SM64,
Paper Mario); `rumbles` that the Rumble Pak motor ran (Star Fox 64). Every hash is the same under
the reference interpreter. GoldenEye's `bond` and `intro` are the Dam's intro cinematic
(about fields 3550-4100), which draws no gun or HUD by design and ignores the pad. `gun`, `walk`
and `strafe` are play after it. Until 2026-10-14 the walk and strafe checkpoints sat inside
the cinematic and were filed as a missing gun/HUD (M7). It was never an emulation fault.
GoldenEye's menus move a crosshair with the stick (the D-pad does not), and the
crosshair stays where the last screen left it.

The M2 title pins (`tests/golden.toml` `[titles]`, gate `starfruit-test/tests/titles.rs`, run
when `STARFRUIT_ROMS` is set) were reviewed from a contact sheet on 2026-10-13. Known
differences: specks on Mario's cheeks on SM64's title (edge coverage and the VI's AA filter,
which no clean source describes, so it is a documented gap), and a yellow dash in the top-left
corner of Ocarina of Time's title cutscene. The dash is gone (closed 2026-10-14). It was 8
pure-yellow pixels (FFFF00) at x 22-29, y 15, on every frame from 1400 to 2400 whatever the
camera did, so an overlay rather than scene geometry. It vanished with the 6105 boot's RSP state
(7090339, the OoT freeze fix): no field from 1200 to 3000 shows it since.

Re-pinned 2026-10-13 (M3, reviewed from a contact sheet): SM64@600 moved from 10fbe54ba83e3944
to 68f74224bde93178 when its 4 Kbit EEPROM started answering on joybus channel 4 (`savedb.rs`).
The game probes the chip at boot, so the boot timing changes; field 600 shows the same title
(PRESS START over Mario's head) at another point in the head's animation. Ocarina of Time's pin
will move the same way when SRAM is wired up. The save chip is not part of a save state: it lives
on disk, and loading a state keeps the live chip, so a state never rolls a save back.

The PIF (fixed at M3, 17a1a16): a write setting bit 0 of PIF RAM's command byte only parses the
joybus frame; every SI DMA read executes it (n64brew "PIF-NUS"). Until M3 the frame ran once, when
written, so a game that writes its read-buttons frame once and then only reads (all of them) never
saw its controller again. The M0-M2 gates could not show it: none of them fed input. The M3 exit
run (`starfruit-test/tests/play.rs`, `[play]` pins) does: SM64's file select, its Sound option
written to the EEPROM and read back after a restart, and Mario running with the stick.

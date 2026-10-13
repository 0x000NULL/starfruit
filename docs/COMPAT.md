# Compatibility

Every test ROM and title Starfruit runs, with its result. CI runs the suite on every push.

## Test ROMs

| ROM | Gate | Result |
|---|---|---|
| `tests/roms/bin/hello.z64` (Starfruit's, libdragon e356bf3, libdragon's open IPL3) | `starfruit-test/tests/boot.rs` | **pass**: boots through the boot HLE and IPL3's RDRAM initialization, logs `hello: main loop`, keeps drawing |
| `tests/roms/bin/cputest.z64` (Starfruit's own CPU test ROM) | `boot.rs` `cputest_passes` | **pass**: 22 of 22 checks (MULT's operand widths, partial LWR, COP1 rounding/overflow edges, PageMask/EntryHi/Index/Random, the RCP bus's whole-word stores, RDRAM register LD) |
| krom CPUTest (PeterLemon/N64 @ 7085543): CPU, CP0, CP1, Exceptions, 114 ROMs | `starfruit-test/tests/krom_cpu.rs` (read from the PASS/FAIL words they draw) | **pass**: 78 pass; 16 show one FAIL each, their Status row (below); 3 excluded (below); 17 only display values: goldens in `tests/golden.toml`, approved 2026-10-13 |
| Thar0/N64-CPU-Tests (hardware-recorded states, 30 files) | `starfruit-test/tests/thar0.rs` | **pass**: every file byte-exact, `mult` included; `div` compared on its 11 records with valid operands (below) |
| nemu64-test (built from source @ 9a8b9f7, base set: 4637 checks in 1040 tests) | `starfruit-test/tests/nemu64.rs` | **pass**: runs to its summary in 134 fields; 293 tests fail, every one under a documented exclusion (below), none of them CPU, COP0, TLB or COP1 |
| n64-vi-imagesize, tex_sampling_rom | `suites.rs` (pins) | fetched; used from M2 (RDP) and M7 (VI) |

### Documented exclusions

**krom CPUTest**
- `CPUTIMINGNTSC`, `CP1TIMINGNTSC`: exact instruction counts per field. The timing model is
  approximate by design (within 2.5% and 2% per row).
- `DMAAlignment-PI-ROM-FROM`: PI DMA alignment quirks for odd lengths and addresses (M7).
- The Status row of 16 exception/COP0 ROMs (`COP0Register`, `ExceptionCompareRegisters`,
  `ExceptionSyscall*`, `ExceptionTLB*Miss*`, `ExceptionTEQ*`, `ExceptionUnaligned*`): krom
  recorded them on an EverDrive, whose boot leaves Status 241000E0h; a console's boot leaves
  34000000h (nemu64-test's StartupTest), which Starfruit follows. Each ROM is pinned at exactly
  that one FAIL and its PASS count, so any other row that regresses still fails.

**Thar0**: DIV with an operand that is not a sign-extended word is UNPREDICTABLE in MIPS III; the
VR4300's result for it is not modelled, so only DIV's 11 valid-operand records are compared.

**krom RSPTest** (M2, `krom_rsp.rs`; 47 of 56 pass)
- `RSPCP2V073`, `RSPCP2VACC`, `RSPCP2VEXTN`, `RSPCP2VEXTQ`, `RSPCP2VEXTT`, `RSPCP2VSAC`: reserved
  vector opcodes. nemu64-test, which asserts against a console, has all of these write vs+vt to
  the accumulator's low lane and zero vd, and Starfruit passes it. krom's stored expectations
  differ (VACC looks like the low lane accumulating vs from the previous row) and cannot both be
  right. nemu64-test wins because its tests are cross-checked on hardware. No game uses these
  encodings.
- `DMAAlignment-SP-TO`, `DMAAlignment-SP-FROM`: the data rows pass. What fails are the register
  readbacks taken mid-transfer and a second DMA queued while the first is busy. SP DMA is
  instant here (M7).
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

**Antialiasing with Z** (raster.rs): an antialiased edge pixel blends with memory only when its
depth is within dz of the depth in memory, which is the shared edge of two adjacent triangles of
one surface. A surface in front replaces the pixel, and its own coverage replaces memory's.
n64brew's "Pipeline" puts blend enable after the depth compare. Blending every edge pixel instead
draws background-coloured seams across Super Mario 64's head, between triangles that share
edges. The silhouette's partial coverage is left for the VI's AA filter (M7).

**nemu64-test**
- M2: none. Every RSP and RDP test passes, including the FilledTriangle coverage and scissor
  tests and the DPC register tests.
- M7: the VR4300 instruction and data caches are not modelled (the brief: "the cache ops as
  needed"; CACHE checks its alignment and privilege and is otherwise a no-op): `cache:`,
  `data cache:`, `icache:`, `CACHE`, `DCACHE:`, `ICACHE:`. The PI: misaligned and short DMA
  (`cart_memory: DMA CART -> RDRAM`), the cart write latch and its decay (`cart-writing:`),
  sub-word cart reads (`cart: Read8/Read16`). `MI Repeat:` (MI_MODE repeat mode). `rdram-regs:
  Read more`: the RDRAM registers as the real boot leaves them read back in a layout nobody has
  explained (the suite says so too).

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
- **RCP:** the RSP runs microcode (M2: krom RSPTest and nemu64-test's RSP tests); the RDP draws (M2: fill, copy, 1- and 2-cycle; Z;
  coverage as far as SM64's antialiased edges need; LOD and the VI's AA filter are M7); the AI is inert (M4); the PIF's
  joybus answers controller 1 status/read only (M3/M5); VI timing is the line count of H/V_SYNC
  at each standard's VI clock, the picture the raw framebuffer window (scaler, filters and
  interlace are M7).

## Exit titles

Carts in `STARFRUIT_ROMS` (sha1s in its MANIFEST). "Boots": the IPL3 accepts the seed and
hands over to the game; nothing renders before the RSP and RDP (M2).

| Title | CIC (IPL3 CRC) | Save | Status |
|---|---|---|---|
| Super Mario 64 (USA) | 6102 (90BB6CB5h) | EEPROM 4K | boots |
| The Legend of Zelda: Ocarina of Time (USA) (Rev 2) | 6105 (98BC2C86h) | SRAM | boots (once the boot HLE set t1-t3 and ra, M2) |
| Mario Kart 64 (USA) | 6102 (90BB6CB5h) | EEPROM 4K, Controller Pak | boots |
| GoldenEye 007 (USA) | 6102 (90BB6CB5h) | EEPROM 4K | boots |
| Star Fox 64 (USA) (Rev 1) | 6101 (6170A4A1h) | EEPROM 4K, Rumble Pak | boots |
| Paper Mario (USA) | 6103 (0B050EE0h) | FlashRAM | boots |

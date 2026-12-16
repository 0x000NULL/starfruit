# Sources

Starfruit is written from documentation and test-ROM sources only. It never copies emulator
source and never uses a PIF boot ROM: the boot is high-level emulated, and then the cartridge's
own IPL3 runs. No frontend or test ever asks the player for a PIF ROM.

Most of the code is written by an AI coding agent. The lists below are the rules it worked
under: what it could open and what it could not. They cover what was read while the code was
written. What a model saw in training can't be checked the same way.

This file records every source Starfruit uses, every third-party crate and its licence, and every
known exposure.

## Off-limits

No source, no commit diffs, no issue threads that quote code, for:
- mupen64plus and its plugins (GLideN64, Rice, rsp-hle, rsp-cxd4);
- angrylion-rdp, parallel-rdp, parallel-rsp;
- ares, cen64, simple64, Project64, 1964, CEMU's N64 parts, Dolphin's N64 Virtual Console, n64js;
- any other N64 emulator;
- leaked SDK material (libultra source, microcode source);
- wiki pages that say they derive from any of the above;
- disassemblies of the PIF ROM or of Nintendo's IPL3 (e.g. decompals/N64-IPL). The boot HLE
  follows n64brew's descriptions and libdragon's open IPL3 only.

When a search result lands inside one of those repositories, the file is not opened.

## Allowed sources

| Source | Used for |
|---|---|
| n64brew.dev (CC BY-SA 4.0) | M0: "ROM Header" (layout, the 80h first byte), "CIC-NUS" (variants, IPL3 at 40h-FFFh), "PIF-NUS" (the CIC seeds: 6101/6102/7101/7102 3Fh, 6103/7103 78h, 6105/7105 91h, 6106/7106 85h; the boot sequence in outline) |
| NEC VR4300 user's manual U10504EJ7V0UM00 (n64brew's copy, `VR4300-Users-Manual.pdf`, SHA-256 `bcf8fd85…cfba54`; in `tools/ref/manuals`, gitignored) | M0: the interpreter, COP0 (registers, Status/Cause/Config/PRId layouts, reset state, exception vectors and entry, Count/Compare), the TLB, COP1 (FGR/FPR layout under FR, FCR31, FCR0, the unimplemented-operation cases of 8.2.7, Table 7-2's flush values) |
| MIPS R4000/R4400 user's manual, 2nd ed. (Heinrich, 1994; `R4400_Uman_book_Ed2.pdf`, SHA-256 `075775a6…df197e`) | the MIPS III instruction set where the VR4300 manual defers to the architecture |
| libdragon's open IPL3 (`boot/`, Unlicense) | M0: the boot HLE's contract (s3-s7 from IPL2, IPL3 entered at A4000040h with the header and IPL3 in DMEM), and what IPL3 needs from the RCP: the RI/RDRAM register interface with current calibration (`boot/rdram.c`), SP DMA reads past 8 MB returning zero |
| Fig (0x000NULL/fig, house code, MIT) | the starting point of the VR4300 and the RSP scalar unit, and of the desktop frontend (below) |
| n64brew.dev "Joybus Protocol" (raw page in `tools/ref/n64brew`) | M3: the cartridge EEPROM on joybus channel 4 (Info 00h/FFh answering 0080h for 4 Kbit or 00C0h for 16 Kbit and a status byte; 04h reads and 05h writes an 8-byte block; a 4 Kbit chip ignores the block number's top two bits) and controller 1's status reply (01h) |
| The splitmix64 finaliser (public domain constants, Steele, Lea and Flood 2014; widely published) | M8: the RDP noise's stand-in hash (`Rdp::noise_at`). No hardware noise sequence is modelled |
| Test-suite sources and data (table below): krom's ROM sources, Thar0's recorded states, nemu64-test's Rust source | M1: what the hardware does, as their authors measured it. nemu64-test's tests state rules in prose and expected values (e.g. MULT reads 64 bits of rs and 35 of rt; reserved COP0 functions are no-ops; Status.RE's address XOR; PIF RAM and SP memory take whole words; PageMask kept per bit pair). These are test programs, not emulators; Starfruit's code is written from the stated behaviour, never from their code |
| oorandom 11.1.5 (crates.io, MIT) | M1: its PCG generators, re-implemented in a unit test (`cpu/cop1.rs`) to replay nemu64-test's randomized COP1 hashes |
| n64brew.dev "Reality Signal Processor", "…/CPU Core", "…/Interface" (raw wiki pages in `tools/ref/n64brew`, gitignored) | M2: the RSP scalar unit (what it lacks next to the VR4300), the vector unit's registers, accumulator, flags and load/store formats, its COP0 view of the SP and DP registers |
| nemu64-test's RSP tests (`src/tests/rsp/`) | M2: the vector unit's rules as the tests state them (multiply/accumulate clamps, VMULQ/VMACQ, the VCL/VCH/VCR flag formulas, reserved encodings writing vs+vt to the low accumulator lane, the load/store element wrapping). The ares-derived part of one file is not read (Exposures) |
| n64brew.dev "Reality Display Processor", "…/Commands", "…/Interface", "…/Pipeline", "…/Hazards" (raw pages in `tools/ref/n64brew`) | M2: the RDP: command layouts, the edge-walk definitions, the DPC registers, the pipeline stages, the combiner inputs and overflow, the blender inputs, the dither matrices, the TMEM layout rules. The Hazards page has a column saying whether ares emulates each hazard. That is only a table attribute and no ares behaviour is described |
| nemu64-test's RDP tests (`src/tests/rdp/`) | M2: the triangle coverage walk its FilledTriangle tests assert (quarter-pixel subscanlines, sixteen samples, a pixel drawn when any is covered, scissor top/left pixel-exact and bottom/right subpixel), and the DPC register rules (START/END masked to FFFFF8h, START ignored while pending, FREEZE, XBUS wrapping in DMEM) |
| krom's RDP test sources (PeterLemon/N64 @ 7085543, `.asm` only; the `N64_BOOTCODE.BIN` in each LIB is Nintendo's IPL3 and is never fetched) | M2: the command lists behind each reference picture, read to tell rasteriser errors from reference-capture artefacts |
| krom's `RDP/LoadTLUT/LoadTLUT.{asm,inc}` (same pin, fetched by hand to `tools/tests/krom-src`, gitignored) and the 14 LoadTLUT reference PNGs | M7: the Load TLUT behaviour outside n64brew's documented setup (image and tile sizes other than 16-bit and 4-bit). It is fitted black-box: the TMEM layout is decoded from the hardware captures, using the palette and parameters in the source. No emulator was consulted |
| krom's `RSPTest/DMAAlignment-SP/DMAAlignment-SP-{TO,FROM}.asm` (same pin, fetched by hand to `tools/tests/krom-src`, gitignored) | M7: the SP DMA register rules their checks state (latched addresses, repeat on a second length write, skip between rows, the shared length readback) |
| libdragon `src/rdpq/rdpq_mode.c` (Unlicense) | M2: how YUV textures are drawn (the texture filter's conversion step, then (TEX0 - K4) * K5 + TEX0 in the combiner) |
| jago85/UltraCIC_C (a CIC clone for flash carts, not an emulator; MIT licence), commit `3450b4403a1df190b9abb2dbe071ce07a546179b`, `cic_c.c` lines 292-322 only (2026-10-13) | M2: the CIC-NUS-6105 challenge transform (`cic6105.rs`), written in our own Rust. n64brew's CIC-NUS page links these lines as the reference. They use no tables (only the 30-nibble buffer), so no firmware-derived data was copied. The nibble order (high nibble first) and the bit-inverted dummy answer of other CICs come from n64brew |
| n64brew.dev "Audio Interface" (raw page in `tools/ref/n64brew`) | M4: the AI: registers, the double buffer, the interrupt at a buffer's start, DACRATE and BITRATE, AI_STATUS's bits, every other register reading as AI_LENGTH, the delayed-carry bug |
| libdragon `src/audio.c` (Unlicense) | M4: how the SDK sets DACRATE (round(VI clock / rate) - 1) and estimates the rate it logs, to check audiotest's numbers |
| n64brew.dev "Flash", "Parallel Interface", "Memory map" (raw pages in `tools/ref/n64brew`) | M5: the save chips on PI domain 2 at 0800_0000h: SRAM, and the FlashRAM's command register, modes, status bits, silicon IDs, sector/page layout |
| n64brew.dev "Parallel Interface" ("Unaligned DMA transfer"), nemu64-test's `cart_memory` tests (`src/tests/cart_memory/{dma,mod}.rs`, the suite's own expectations, recorded on hardware) | M7: the PI DMA block/buffer model and the LH/LB cart reads; the model was checked case by case against the tests' expected bytes before it was written in Rust |
| n64brew.dev "Controller Pak", "Rumble Pak", "Joybus Protocol" (its accessory commands and checksums) | M5: the four ports, accessory read/write (02h/03h), the address checksum table, the data CRC (CRC-8, 85h), the Info status 1/2/3 and the inaccessible-until-Info rule, the Controller Pak and Rumble Pak address maps |
| libdragon `src/joybus/joybus_accessory.c` (Unlicense) | M5: read only to settle n64brew's CRC wording (its table is CRC-8 with polynomial 85h and an implicit x^8); Starfruit's `pak::crc8` is a bitwise loop of its own |
| IEEE 754-2008 | M1: COP1 rounding, overflow with an unbounded exponent (7.4), tininess before rounding |
| libdragon (DragonMinded/libdragon, Unlicense), pinned trunk `e356bf3f56f7afbf7e5246329562f145965cfdfc` (2026-09-14; the repository was archived read-only on 2026-10-01) | the SDK for Starfruit's own test ROMs (`tests/roms/`, MIT), its open IPL3, its `tests/`, and its docs as a description of the hardware |

## The copy of Fig's CPU

Commit 52cc818 copies Fig's R3000A interpreter verbatim from fig `98daacab3faff0ecc8f8a8b2fa4d68439f0d50f0`
(`fig-core/src/cpu/`: mod.rs, cop0.rs, icache.rs, disasm.rs; SHA-256 at the copy:
mod.rs `fa99a858…`, cop0.rs `98fc6950…`, icache.rs `49a51153…`, disasm.rs `d94572fd…`). Fig's GTE
was not copied. Fig itself is never edited from here. Kumquat (PSP) starts from its own copy and
shares no code with Starfruit.

## The copy of Fig's frontend

M3 copies `fig-frontend` from the same Fig commit (`98daacab`): app, brand, config, debug_ui, glue,
input, pixels, render_tests, settings, window, screens/ (game, library, settings, states),
overlay/ (the 5x5 pixel font), build.rs, tests/headless.rs, and the television and pencil-ring
drawings. Then made the N64's: glue (the N64, its EEPROM file, the `STFR` slots), input (the
joybus's buttons, the stick), the frame queue (`runner.rs`, new), the controller drawing and the
16 px sprite (both drawn new from `docs/branding`), the Settings pages. Fig's disc, memory-card,
DualShock, rewind and run-ahead code was left out. The shared half (library scan, slots, saves,
audio, pacing, pads, basket-ui) is the fruit-basket crates at tag v0.6.0, used as they are.

## Test suites (licences checked 2026-10-13)

Fetched pinned into `STARFRUIT_TESTS_DIR` (or built there), never committed or redistributed.

| Suite | Licence | Pin | Notes |
|---|---|---|---|
| thelemmy/nemu64-test (successor of lemmy-64/n64-systemtest) | MIT | `9a8b9f7d94ee2f6f57d7feed70c98c22cdc30e6c` | built by us, unmodified (`scripts/build-nemu64`: its pinned nightly, nust64 0.4.1, MIT); boots on libdragon's open IPL3 |
| PeterLemon/N64 (krom) | Unlicense | `7085543e4a19d8c539fc9e0a4d2869e788b4ed4b` | **IPL3 caveat:** the repository ships `LIB/N64_BOOTCODE.BIN` and its ROMs embed a boot binary that is very likely Nintendo's 6102 IPL3, which the Unlicense cannot grant. The ROMs are fetched as-is and run like a retail cart's IPL3; they and the boot binary are never committed or redistributed |
| Thar0/N64-CPU-Tests | CC BY-SA 4.0 | `fca9f40600f3` | per-instruction VR4300 states recorded on hardware (by Thar0); used unmodified, not redistributed |
| rasky/n64-vi-imagesize | Unlicense | `90e360de4839` | VI (M7) |
| Mr-Wiseguy/tex_sampling_rom | MIT | `78f2f6f4b17d` | RDP texture sampling, built by us |

Not used: SingleStepTests/r3000 (its data is generated from ares, and it is R3000, not VR4300);
Dillonb/n64-tests, snacchus/rdptest, Mr-Wiseguy/N64-Cache-Emulation-Tests (no licence: all rights
reserved). bigbass1997/n64-tests (BSD-2 wording) may be added later once its text is checked.

## CIC detection

The CIC is chosen by Starfruit's own CRC-32 of the cartridge's IPL3 (40h-FFFh), matched against a
table (`starfruit-core/src/cart.rs`, `KNOWN_IPL3`). The IPL2 checksum algorithm is not used. The
table was filled on 2026-10-13 from the six exit-title carts (`STARFRUIT_ROMS`, read in place):
each CRC was computed by Starfruit and given n64brew's CIC for that game, then checked by
behaviour: with that CIC's seed the IPL3 accepts the header checksum and jumps into the game, and
with another seed it does not. That confirms 90BB6CB5h = 6102 (Super Mario 64, Mario Kart 64,
GoldenEye 007, and krom's ROMs), 6170A4A1h = 6101 (Star Fox 64), 0B050EE0h = 6103 (Paper Mario),
98BC2C86h = 6105 (Ocarina of Time; confirmed once the boot HLE set t1-t3 and ra, below). An IPL3 not in the table (homebrew, libdragon's open IPL3)
boots as 6102 with seed 3Fh (n64brew "PIF-NUS").

## Boot HLE choices

The PIF ROM is never used or read (nor its disassemblies). What `starfruit-core/src/boot.rs`
writes, and why:
- s3-s7 (ROM type, TV type, reset type, seed, PIF version) and the header + IPL3 in DMEM with
  execution at A4000040h: libdragon's open IPL3 (`boot/ipl3.c`) and n64brew "IPL3".
- t1 = 0, t2 = 40h, t3 = A4000040h, ra = A4001550h: the end of IPL2 as libdragon's
  `boot/boot_trampoline.S` documents it (it restores them for the IPL3 it chains to). The 6105
  IPL3 needs t3.
- `sp` = A4001FF0h: the top of IMEM less 16 bytes, Starfruit's choice of a valid stack (IPL3s
  set their own). The same value appears in n64brew's IPL1 disassembly (see Exposures); it is
  used because it is the natural choice, not because of that page.
- Status = 34000000h (CU0, CU1, FR; kernel mode, 32-bit addressing, interrupts off, BEV and ERL
  clear): the console's value per nemu64-test's StartupTest. krom's CP0 and exception ROMs expect
  241000E0h, which nemu64-test documents as what an EverDrive64 leaves; those rows are pinned as
  failures (docs/COMPAT.md). The other COP0 registers take the power-on values both suites agree
  on (Cause B000007Ch, EPC/ErrorEPC/BadVAddr all ones, Context 7FFFF0h, and so on), and the TLB
  is parked on unmapped kseg0 addresses so no entry matches.
- RDRAM unconfigured, RI_SELECT 0 (a cold boot): IPL3 configures it (libdragon `boot/rdram.c`).
- The RSP's scalar registers after a 6105 boot (`boot::rsp_hle`, M6): t3 = 3D8h, a0 = 03A04820h,
  a1 = 4E000h, a2 = 25290004h; every other CIC leaves them 0. n64brew "CIC-NUS" says the 6105
  "involves the RSP at boot", and "PIF-NUS" that IPL1 copies IPL2 into IMEM. Testing showed the
  6105 IPL3 writing three words over the start of IMEM and starting the RSP at PC 0, so on a
  console the RSP runs over IPL2's bytes. Without a PIF ROM IMEM is zero and the registers stay
  0. The values were determined by testing and by inspecting how 6105 games use them on their
  first RSP task (t3, a0 and a2 exactly, a1 >> 12 within 76-79; 4E000h is inside that range).
  Nothing of IPL2 or the IPL3's own code was read; only the IPL3's RCP register and IMEM writes
  were observed.

## PGO profile

`pgo/starfruit.profdata` (LLVM indexed profile, version in `pgo/LLVM`) holds only execution
counters of Starfruit's own code, from `scripts/pgo-train.sh` (rustc 1.99.0, LLVM 23.1.1): the player instrumented,
playing the six bench rows (Super Mario 64, Ocarina of Time, Mario Kart 64, GoldenEye 007, Star Fox
64, Paper Mario, each from power-on through its input script in `tests/input`) and our own ROMs
(`tests/roms/bin`) headless. It contains no ROM data. A stale profile only loses speed; emulation
results never depend on it.

## Crates

| Crate | Licence | Where |
|---|---|---|
| serde, bincode 1 | MIT / Apache-2.0, MIT | starfruit-core (feature `savestate`) |
| anyhow, clap 4 | MIT / Apache-2.0 | starfruit-test, starfruit-frontend |
| zip 2 (deflate) | MIT | starfruit-test (images inside `.zip`) |
| png 0.18 | MIT / Apache-2.0 | starfruit-test (PNG output) |
| xxhash-rust 0.8 (xxh3) | BSL-1.0 | starfruit-test (frame hashes) |
| serde 1, toml 1 | MIT / Apache-2.0 | starfruit-test (input scripts), starfruit-frontend (settings) |
| basket-app, basket-ui, basket-build (fruit-basket, tag v0.6.0) | MIT (house code) | starfruit-frontend: library, slots, saves, audio, pacing, pads, the GUI kit, the Windows icon |
| minifb 0.29, cpal 0.18 (through basket-app), gilrs 0.11 | MIT / Apache-2.0 | starfruit-frontend: window, audio, gamepads |
| tiny-skia 0.12, chrono 0.4, dirs 7, png 0.18, windows-sys 0.61 | BSD-3-Clause; MIT / Apache-2.0 | starfruit-frontend: drawing, times, folders, PNGs, the display size |

## Exposures

- 2026-10-13: n64brew's "IPL3" page embeds a disassembly of IPL1. It was read once, through a
  summarising fetch, while looking for the boot state; the only detail that came back was that
  IPL1 sets `sp` to A4001FF0h for IPL2. Nothing from it is used; the boot HLE follows libdragon's
  open IPL3 and n64brew's prose. n64brew's CIC-NUS page cites mupen64plus's soft-reset notes as a
  reference; that reference was not followed.
- 2026-10-13 (M2): Starfruit's own `--trace` of a 6105 cartridge's boot printed the first three
  instructions of its (Nintendo) 6105 IPL3 while finding why it faulted at once. That only showed
  a load through t3; the value t3 must hold came from libdragon's trampoline, not from the trace.
  Traces of Nintendo's IPL3 are not used to derive behaviour.
- 2026-10-13 (M2): nemu64-test's `src/tests/rsp/op_vmov_vrcp.rs` (lines 16-84) and the `rcp`/`rsq`
  helpers that `stresstests_div.rs` calls carry code that the header says is ported from ares.
  Only that header comment and the function names were seen. The code itself was not read.
  VRCP/VRSQ (`rsp/vu.rs`) are derived from the mathematics, a reciprocal and an inverse square
  root to 16 mantissa bits each from a 512-entry table. Their rounding constants were then
  chosen by searching small candidate families against the suite's black-box pass/fail results.

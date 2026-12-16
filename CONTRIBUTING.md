# Contributing to Starfruit

Starfruit is a from-scratch Nintendo 64 emulator in Rust, Fruit Basket No. 5. The other fruits
share its layout. Fig (PlayStation) was the template for the workspace, the test harness, CI and
the docs. The same goes for releases, the FFI and the desktop frontend. Fig's R3000A interpreter
was the starting point of the VR4300. Kumquat (PSP) started at the same time from its own copy of
Fig's CPU. The two share no code. `docs/COMPAT.md` lists every test ROM and title with its result.
`docs/SOURCES.md` records the sources, crates and exposures.

## Ground rules

- Starfruit is written from these sources only:
  - n64brew.dev
  - the NEC VR4300 and MIPS R4000 manuals
  - public RSP/RDP command documentation
  - libdragon and its docs (Unlicense)
  - test-ROM sources (licence checked and recorded first)
  - Fig's code
- These are off-limits. That means no source, no diffs and no reading their code:
  - mupen64plus and its plugins (GLideN64, Rice, rsp-hle, rsp-cxd4)
  - angrylion-rdp, parallel-rdp, parallel-rsp
  - ares, cen64, simple64, Project64, 1964
  - CEMU's N64 parts and Dolphin's N64 Virtual Console
  - n64js and any other N64 emulator
  - leaked SDK material (libultra or microcode source)
  - disassemblies of the PIF ROM or of Nintendo's IPL3
  - wiki pages derived from any of them

  I can't accept a contribution that's derived from one of them. Every source, crate (with its
  licence) and exposure goes in `docs/SOURCES.md`.
- The CPU started from a copy of Fig's R3000A (fig `fig-core/src/cpu/`: mod.rs, cop0.rs,
  icache.rs, disasm.rs). It grew into the VR4300. A cut-down copy became the RSP scalar unit. The
  copy is recorded in `docs/SOURCES.md`.
- Cartridge images only, and no PIF ROM. The formats are `.z64`, `.n64` and `.v64` (also inside a
  `.zip`). The byte order is detected from the header and normalized to big-endian. The boot is
  high-level. It sets up the PIF/IPL1/IPL2 end state, the CIC seed and the IPL3 copy. Then it runs
  the cartridge's own IPL3. The CIC variant comes from the IPL3 checksum. Constants come from
  n64brew, each with a SOURCES note.
- Save types come from Starfruit's own game database, keyed by the header's game code. The types
  are 4K/16K EEPROM, 32K SRAM, 128K FlashRAM and Controller Pak. It holds only verified rows. A
  cartridge that isn't in it is probed on its first save access. Non-obvious rows get a COMPAT
  note.
- Low-level only. The RSP runs the games' own microcode (no HLE). The RDP is a software
  rasteriser.
- No per-game hacks without a documented justification in `docs/COMPAT.md`.
- A milestone is done only when its gate passes headless through `cargo test`. Don't weaken, skip
  or special-case a test. A change that causes a regression doesn't go in.
- Review a contact sheet of the PNGs before you pin a golden. PNGs from commercial carts are
  never committed.
- ROMs are never committed. `STARFRUIT_TESTS_DIR` holds the test ROMs (`scripts/fetch-tests.*`).
  `STARFRUIT_ROMS` points at your own copies of the titles in `docs/COMPAT.md`. Their sha1s go in a
  `MANIFEST` beside them. Starfruit only reads them and never writes next to them. Tests that need
  them are skipped when the variable isn't set.
- Read `docs/branding/README.txt` before you touch any UI, README, icon, window title or about
  screen. In short:
  - Paper/Ink/Seed
  - the Archivo ExtraBold wordmark
  - red only as seeds (points, never a fill)
  - the `-small` mark below 32 px
  - the mark only where no game is

  The names and marks are not MIT-licensed (see `NOTICE`).
- Mobile is the target and speed is the main risk. iOS forbids a JIT, so the interpreter is the
  mobile engine. Keep VR4300 fetch/decode, the TLB and the memory map allocation-free and
  table-driven. The same goes for the RSP vector unit and the RDP rasteriser. Measure under
  `--profile dist` (never judge speed under `--release`). The cached interpreter (block executor)
  keeps the plain interpreter as its reference. RDP worker threads must keep frames deterministic.
- Commits are signed.

## Layout

```
starfruit-core/      no deps by default (feature `savestate`)
  cart.rs            images (.z64/.v64/.n64, order from the first byte), header, IPL3 CRC-32 -> CIC
                     (KNOWN_IPL3 table, filled from the exit carts; unknown = 6102, seed 3Fh)
  boot.rs            the boot HLE: header+IPL3 into DMEM, s3-s7, PC A4000040h (no PIF ROM, ever);
                     the 6105 boot's RSP state (rsp_hle)
  cic6105.rs         the CIC-NUS-6105 challenge transform
  savedb.rs          the save-type table and the probe rules for cartridges not in it
  cpu/               the VR4300, grown from Fig's R3000A copy: mod.rs (interpreter, 64-bit GPRs, no
                     load delay, branch-likely, 32-bit-mode translation), block.rs (the block
                     executor: cached blocks checked against RDRAM on entry, run with the RSP
                     halted; exact, off under the reference), cop0.rs, tlb.rs, cop1.rs
                     (FR views, FCR31, rounding by residual, E cases), disasm.rs, tests.rs
  rsp/               mod.rs (scalar unit: IMEM fetch, 12-bit PC, 2/3 the CPU clock, COP0 = SP/DP
                     regs) and vu.rs (vector unit: 48-bit acc, VCO/VCC/VCE, VRCP/VRSQ tables,
                     LWC2/SWC2)
  rdp/               mod.rs (command decode, state, TMEM loads), raster.rs (edge walk per
                     nemu64-test's coverage rules, the pixel pipeline: combiner, blender, Z,
                     coverage, dither), tex.rs (coordinates, formats, TLUT, bilinear).
                     STARFRUIT_RDP_TRACE / STARFRUIT_RDP_PIXEL=x,y print commands / one pixel's
                     pipeline inputs; STARFRUIT_RDP_WORKERS sets the worker count
  rdram.rs           RDRAM + the Rambus chips' registers (device IDs, current-calibration model)
  system.rs          the Bus: memory map, MI, VI (timing + regs), PI DMA, SI + PIF RAM joybus, RI,
                     SP mem/regs/DMA, RSP COP0 hooks, DP regs feeding the RDP, ISViewer at
                     13FF0000h (the tty)
  lib.rs             N64 { cpu, sys }: new (boot HLE), run_frame (to the next VI field), frame (VI
                     framebuffer window, RGBA), vi_output (the TV picture), tty, save states
starfruit-test/      lib (tests_dir, roms_dir, open incl. .zip, run, frame_hash xxh3, write_png,
                     long_run) + CLI (--boot --frames --png --expect --tty --trace N --vi; exit 0
                     pass / 1 check failed / 2 error); tests: boot.rs (hello + cputest gates,
                     own_roms_are_current), suites.rs, krom_cpu.rs, krom_rdp.rs, krom_rsp.rs,
                     thar0.rs, nemu64.rs (exclusions documented in COMPAT), vi.rs, audio.rs,
                     play.rs, states.rs, titles.rs, compat.rs, rdp_workers.rs
starfruit-frontend/  bin `starfruit`, ported from Fig's frontend on basket v0.6.0: library, slots
                     `STFR`/9 = resume, settings, couch mode, LAUNCHER-CONTRACT flags, the 2-field
                     frame queue (runner.rs), the L3 pin (affinity.rs), --headless, --bench
starfruit-ffi/       the mobile core (CORE-ABI v1.0, v1.1, v1.3's pieces and v1.5, abi_minor 5;
                     docs/ffi-v1.5.md, frozen); tests/abi.rs pins hello.z64's 60th frame and
                     game_id. Saves everywhere are keyed on `Cart::game_id`
tests/roms/          Starfruit's own MIT test ROMs (libdragon e356bf3); hello.z64 is the app golden,
                     cputest.z64 the self-checking CPU ROM (PASS/FAIL lines over ISViewer).
                     Built ROMs + MANIFEST are COMMITTED in tests/roms/bin (CI does not build them)
pgo/                 starfruit.profdata, the desktop builds' PGO profile, and LLVM (the LLVM version
                     it was trained under)
scripts/             tests-pin.txt + fetch-tests.sh/.ps1 (krom sparse-fetched: .N64 + .png only);
                     build-test-roms.sh (Linux) / .ps1 (runs the .sh in Docker): libdragon's
                     toolchain built from source once, cached as
                     $STARFRUIT_TESTS_DIR/libdragon/n64inst-<pin>.tar.gz; build-nemu64.sh/.ps1:
                     nemu64-test built unmodified into $STARFRUIT_TESTS_DIR/nemu64; bench-m8.sh
                     (the speed gate); pgo-train.sh/.ps1 and pgo-flags.sh (the PGO profile);
                     site-data.py (the site's nightly zip and compat.txt)
.github/             ci.yml (tests on every push and pull request); release.yml (tests, then four
                     player packages; a tag publishes, a manual run uploads artifacts only)
```

Workspace: edition 2024, rust-version 1.89, release = thin LTO, `dist` profile = fat LTO.

## Commands

```powershell
pwsh -File scripts/fetch-tests.ps1                      # suites into tools/tests
pwsh -File scripts/build-test-roms.ps1                  # after editing tests/roms (Docker Desktop)
pwsh -File scripts/build-nemu64.ps1                     # once per nemu64 pin (Docker Desktop)
$env:STARFRUIT_TESTS_DIR = "$PWD\tools\tests"
cargo test --workspace
cargo run --release -p starfruit-test -- <rom> --frames 60 --png out.png --tty --trace 40
cargo run --profile dist -p starfruit-frontend -- --headless --frames 60 --dump out.png <rom>
bash scripts/bench-m8.sh "$STARFRUIT_ROMS"              # the speed gate (dist build, PGO)
```

On Linux and macOS, `sh scripts/fetch-tests.sh tools/tests` and `sh scripts/build-nemu64.sh
tools/tests` do the same. `STARFRUIT_TESTS_REQUIRED=1` turns the "STARFRUIT_TESTS_DIR unset" skip
into a failure (CI sets it). Run `.ps1` scripts with `pwsh -File`. Linux builds need
`pkg-config` and the ALSA and udev headers (`libasound2-dev libudev-dev`). The VR4300 and
R4000/R4400 manuals can live in `tools/ref/` (gitignored). So can libdragon at its pin.

Desktop release builds apply the PGO profile `pgo/starfruit.profdata` through
`scripts/pgo-flags.sh`. That script fails when the toolchain's LLVM major differs from `pgo/LLVM`.
So a release is never built unoptimised by accident. The profile was trained with rustc 1.99.0
(LLVM 23.1.1), and `release.yml` pins that toolchain. Retraining (`scripts/pgo-train.sh ROMS`)
needs the six bench titles. It's done by hand, never in CI. Results never depend on the profile. A
stale one only loses speed. `STARFRUIT_PGO=0` benches without it.

## Shared docs

The fruit-basket repository's `docs/` cover re-pins, releases and launcher flags. Those are
ECOSYSTEM, LAUNCHER-CONTRACT, RELEASING and DEPS. The basket-* crates are used at tag v0.6.0.
CORE-ABI is defined in the fruit-basket-ios repository's `docs/CORE-ABI.md`. Any ABI change is a
new CORE-ABI revision. Beyond CORE-ABI, `docs/APP-NOTES.md` has what the apps need to host
Starfruit.

## CI

`.github/workflows/ci.yml` runs on GitHub-hosted runners on every push and pull request. It:

- fetches the test suites and builds nemu64-test from its pin (both cached between runs)
- runs `cargo test --workspace` three times with `STARFRUIT_TESTS_REQUIRED=1`: debug (overflow
  checks), `--release` (every gate at full length) and `--release` under the reference interpreter
- runs the core's and starfruit-test's tests with `STARFRUIT_RSP_CHECK=1`. That replays and
  compares every RSP slice's lead.
- builds starfruit-ffi for aarch64-apple-ios(-sim) and checks it, and the core's tests, for
  aarch64-linux-android

The long-run gates (`starfruit_test::long_run`) run full length only in the fast release pass. In
the other two they run 600 fields.

`release.yml` runs the unit tests, then builds the PGO'd `--profile dist` packages for Windows,
Linux and both macOS targets. Only a `v*` tag publishes a release. That release has the checksums,
starfruit-hello.z64 for the apps, and the CHANGELOG notes.

# Compatibility

Every test ROM and title Starfruit runs, with its result. CI runs the suite on every push.

## Test ROMs

| ROM | Gate | Result |
|---|---|---|
| `tests/roms/bin/hello.z64` (Starfruit's, libdragon e356bf3, libdragon's open IPL3) | `starfruit-test/tests/boot.rs` | **pass**: boots through the boot HLE and IPL3's RDRAM initialization, logs `hello: main loop`, keeps drawing |
| krom (PeterLemon/N64 @ 7085543), 294 ROMs | `starfruit-test/tests/suites.rs` | fetched at the pin; every ROM loads. Their checks start at M1. Observed at M0: `CPUTest/CPU/ADD` boots through Nintendo's 6102 IPL3 (embedded in krom's ROMs) and shows PASS on every row |
| Thar0/N64-CPU-Tests, nemu64-test, n64-vi-imagesize, tex_sampling_rom | `suites.rs` (pins) | fetched; used from M1 (CPU), M2 (RDP), M7 (VI) |

## Known gaps (M0)

- **VR4300:** 32-bit addressing only (KX/SX/UX ignored: no 64-bit segments, no XTLB refill
  from 64-bit regions); the caches are not modelled (CACHE is a no-op, all accesses go to
  memory); one PClock per instruction plus nothing for memory (timing is measured at M1); LWR's
  upper 32 bits on a partial load and the reserved COP0 registers' read-back are to be checked
  against the test ROMs.
- **COP1:** arithmetic is checked against Thar0's hardware data at M1 (flags, the
  unimplemented-operation corner cases, CVT from 64-bit integers).
- **RDRAM:** the chips' current calibration is a model: in manual mode an index below 16 reads
  back zeros, in automatic mode a chip reports the index it was given. libdragon's IPL3 and
  Nintendo's 6102 IPL3 both configure 8 MB with it.
- **RCP:** the RSP stays halted (M2); the RDP is not drawn (M2); the AI is inert (M4); the PIF's
  joybus answers controller 1 status/read only (M3/M5); VI timing is 60/50 Hz divided evenly by
  V_SYNC and the picture is the raw framebuffer window (the scaler, filters and interlace are M7).

## Exit titles

| Title | Save | Status |
|---|---|---|
| Super Mario 64 | EEPROM 4K | not started |
| The Legend of Zelda: Ocarina of Time | SRAM | not started |
| Mario Kart 64 | EEPROM 4K, Controller Pak | not started |
| GoldenEye 007 | EEPROM 4K | not started |
| Star Fox 64 | EEPROM 4K, Rumble Pak | not started |
| Paper Mario | FlashRAM | not started |

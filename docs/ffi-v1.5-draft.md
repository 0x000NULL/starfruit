# starfruit-ffi: CORE-ABI mapping and the v1.5 draft

**Status: draft for review (M6, 2026-10-13). Nothing here is frozen.**

Starfruit (Nintendo 64, No. 5, `fb_starfruit_`) on fruit-basket-ios `docs/CORE-ABI.md`. Part 1 is
how the existing calls (v1.0, v1.1 and the v1.3 pieces a cartridge machine needs) mean on the
N64. Nothing new is needed there. Part 2 lists what the N64 has that no revision covers yet. Those
are additive calls for a **v1.5**, and each one says what Starfruit does if it is not agreed.

## 1. Mapping onto v1.0, v1.1 and v1.3

`abi_minor()` returns **3**. Starfruit implements all of v1.0 and v1.1, none of v1.2 (one screen,
no touch, no lid) and these v1.3 pieces:
- the `FB_DISPLAY_ASPECT_4_3` flag;
- input bits 12-16;
- `set_pad`, `set_axes` and `rumble`;
- the `card_*` calls, for the Controller Pak.

Nothing of v1.4 applies: a cartridge is one file. The brief said "v1.4"; minor 3 is the honest
number for what is implemented. **Question 1:** 3, or 4 with v1.4's calls absent?

| Call | Starfruit |
|---|---|
| `create` | a cartridge image in memory: `.z64`, `.v64` or `.n64`. The byte order is taken from the first word (unzipping is the app's job). `bios` is ignored; there is no PIF ROM, ever (HLE boot); pass NULL/0. Anything else is `FB_ERR_ROM`, 4096 zero bytes included. The Expansion Pak is in (8 MB RDRAM) unless the v1.5 call below says otherwise |
| `FbInfo` | 320 × 240 (PAL 320 × 288). NTSC `fps_num 2863636`, `fps_den 47775` (VI clock 48681812 Hz over 3094 × 262.5, reduced, ≈ 59.94 Hz); PAL `1418758 / 28375` (≈ 50.0003 Hz); MPAL `48628316 / 812175`. 48000 Hz. **4 ports** |
| `FbDisplay` | base 320 × 240 (PAL 288). Max 640 × 576, the largest VI window: 640 × 480 interlaced NTSC, 576 PAL. `tv_par` 1/1. Flags `FB_DISPLAY_VARIABLE_SIZE \| FB_DISPLAY_ASPECT_4_3`: every frame fills 4:3 |
| `frame_size` | the VI window as the game programs it: 256-640 wide, 1-576 high |
| `framebuffer` | RGBA8888 of that window, the VI's colour (16- or 32-bit framebuffer) expanded. The pointer never moves (allocated at max) |
| input mask | ports 0-3, **by position**: B (south, bit 1) = N64 **A**; Y (west, bit 11) = N64 **B**; Start (3); the D-pad (4-7); R (8) = **R**; L (9) = **L**; L2 (bit 12) = **Z**. Select, A, X and bits 13-16 are ignored. The C buttons: part 2, item 1 |
| `set_axes` | LX, LY = **the stick**: -32768..32767, Y positive down, scaled to the controller's ±80 counts (the range the desktop and the input scripts use), no dead zone (the app's). RX, RY press the **C buttons** past half deflection, as the desktop's right stick |
| `set_pad` | `FB_PAD_NONE` unplugs the controller; any other kind plugs in a standard N64 controller (its stick is always analog). Default: port 0 in, 1-3 out. A host input |
| `pad_analog` | true for a plugged-in controller (the stick is always analog) |
| `rumble` | `out[0]` (small) 255 while the Rumble Pak's motor runs, else 0; `out[1]` (large) 0. The N64's motor is on/off. Zero unless that port holds a Rumble Pak |
| `card_*` | slot = port (0-3): that controller's **Controller Pak**, exactly 32768 bytes (n64brew "Controller Pak": one bank, OEM). `card_insert(slot, true)` puts a Controller Pak in, and it reads as newly inserted (status 3); `false` takes it out. Default: none |
| `audio_read` | 48 kHz stereo resampled from the AI, whose rate the game sets (often 32 or 44.1 kHz), paced by emulated time: exactly 48000 frames per emulated second |
| `sram_*` | the **cartridge's save chip**, by Starfruit's own table or, for a cartridge it does not know, the probe (COMPAT "Save types"): 512 or 2048 (EEPROM), 32768 (SRAM), 131072 (FlashRAM). Pear's rules (a) and (b) apply: `sram_size` is 0 until the chip settles; once nonzero it never changes, except that a probed 4 Kbit EEPROM may grow to 16 Kbit (512 → 2048, its bytes kept). `sram_write` before the first frame accepts those four sizes and fixes the chip; any other size is `FB_ERR_ARG`. Once fixed, only the same size is accepted (`FB_ERR_SAVE` otherwise) |
| `state_*` | Starfruit's own format: `STFR`, the state version (2), the cartridge's identity (the FNV-1a 64 and size of the whole image; homebrew can share header CRC words and an empty game code), the RDRAM size, then the machine. **No save chip and no Controller Paks**: a load keeps the live ones, so a state never rolls a save back (as on the desktop). Another game's, another version's or another RDRAM size's state, or garbage, is `FB_ERR_STATE` and changes nothing |
| `reset` | a power-on with the same cartridge. The save chip, the paks and the host inputs stay |

Host inputs survive `reset` and `state_load` (v1.2 rule (d)): the masks, the axes, the pad kinds,
the pak choice and Controller Pak insertion.

**The golden:** `hello.z64` (Starfruit's MIT `tests/roms`, libdragon's open IPL3) after 60
frames with no input. Its FNV-1a 64 over the whole frame is sent to you for approval with the
first crate.

## 2. Misfits: proposed v1.5 additions

All additive. No v1.0-v1.4 signature, layout or meaning changes.

1. **The C buttons as buttons: mask bits 17-20 = C-Up, C-Down, C-Left, C-Right.** A pad can drive
   them through RX/RY (part 1). Touch controls, and pads without a right stick, need four buttons.
   No core uses bits above 16 (Fig's top is 16), so every shipped core already ignores them.
   *If not agreed:* C buttons only through RX/RY; on-screen C buttons would have to send axes.
2. **The pak choice: `void fb_starfruit_set_pak(FbCore*, uint32_t port, uint32_t kind)`, kind
   0 none, 1 Controller Pak, 2 Rumble Pak.** One slot per controller holds either pak, never both.
   v1.3's `card_insert` covers the Controller Pak but has no way to say "Rumble Pak". With the
   call, `card_insert(slot, true)` is the same as `set_pak(slot, 1)`. A host input. Default: none.
   *If not agreed:* a Rumble Pak in every connected controller unless `card_insert` put a
   Controller Pak there. That is the desktop's default, but the app could never offer "none".
3. **The Expansion Pak: `FbStatus fb_starfruit_set_expansion(FbCore*, bool on)`**, a power-on
   setting: before the first `run_frame` it applies at once; after that, at the next `reset`.
   States record the RDRAM size, so a state from the other size is `FB_ERR_STATE`. Default on.
   *If not agreed:* always on (the desktop's default).
4. **(Question, no call.)** Durian's `game_id` pattern is an ASCII key for saves and states. For a
   cartridge the apps can use the header's four-character game code plus its CRC words, read
   from the file (bytes 10h-17h and 3Bh-3Eh after byte-order normalisation). Is a
   `fb_starfruit_game_id` wanted anyway, so the apps don't parse N64 headers themselves?

Tests starfruit-ffi ships (`starfruit-ffi/tests/abi.rs`, on Windows, no commercial ROMs):
- the CORE-ABI v1.0 list, with the test ROMs `hello.z64` (picture), `audiotest.z64` (48 kHz
  pace) and `cputest.z64`;
- `abi_minor`, `info`, `display` and `frame_size`, and struct layouts;
- the mask by position, the stick and the C buttons;
- four ports and plugging;
- a Controller Pak written through the joybus round-trip, and the Rumble Pak's `rumble`, from a
  scripted joybus frame;
- the save rules (settle, restore before the first frame, sizes);
- state round trips and foreign states;
- the iOS and Android builds in CI.

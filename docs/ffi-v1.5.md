# starfruit-ffi: CORE-ABI mapping and v1.5

**Status: FROZEN 2026-10-14** (agreed with the iOS and Android apps).
The draft (cf67068) with the iOS review's amendments folded in; Android agreed to them with no
ABI changes. Changes from here on are a new CORE-ABI revision.

Starfruit (Nintendo 64, No. 5, `fb_starfruit_`) on fruit-basket-ios `docs/CORE-ABI.md`. Part 1 is
what the existing calls (v1.0, v1.1 and the v1.3 pieces a cartridge machine needs) mean on the
N64. Part 2 is v1.5: the additive calls for what the N64 has that no earlier revision covers.

## 1. Mapping onto v1.0, v1.1 and v1.3

`abi_minor()` returns **5**: the number names the newest revision whose calls the core carries
(Durian's precedent: 4, with none of v1.2 and part of v1.3). Starfruit implements all of v1.0 and
v1.1, none of v1.2 (one screen, no touch, no lid), none of v1.4 (a cartridge is one file), these
v1.3 pieces:
- the `FB_DISPLAY_ASPECT_4_3` flag;
- input bits 12-16;
- `set_pad`, `set_axes` and `rumble`;
- the `card_*` calls, for the Controller Pak;

and all of v1.5 (part 2).

| Call | Starfruit |
|---|---|
| `create` | a cartridge image in memory: `.z64`, `.v64` or `.n64`. The byte order is taken from the first word (unzipping is the app's job). `bios` is ignored; there is no PIF ROM, ever (HLE boot); pass NULL/0. Anything else is `FB_ERR_ROM`, 4096 zero bytes included. The Expansion Pak is in (8 MB RDRAM) unless `set_expansion` says otherwise |
| `FbInfo` | 320 × 240 (PAL 320 × 288). NTSC `fps_num 2863636`, `fps_den 47775` (VI clock 48681812 Hz over 3094 × 262.5, reduced, ≈ 59.94 Hz); PAL `1418758 / 28375` (≈ 50.0003 Hz); MPAL `48628316 / 812175`. 48000 Hz. **4 ports** |
| `FbDisplay` | base 320 × 240 (PAL 288). Max 640 × 576, the largest VI window: 640 × 480 interlaced NTSC, 576 PAL. `tv_par` 1/1. Flags `FB_DISPLAY_VARIABLE_SIZE \| FB_DISPLAY_ASPECT_4_3`: every frame fills 4:3 |
| `frame_size` | the VI window as the game programs it: 256-640 wide, 1-576 high |
| `framebuffer` | RGBA8888 of that window, the VI's colour (16- or 32-bit framebuffer) expanded. The pointer never moves (allocated at max) |
| input mask | ports 0-3, **by position**: B (south, bit 1) = N64 **A**; Y (west, bit 11) = N64 **B**; Start (3); the D-pad (4-7); R (8) = **R**; L (9) = **L**; L2 (bit 12) = **Z**; bits 17-20 = the **C buttons** (part 2, item 1). Select, A, X and bits 13-16 are ignored |
| `set_axes` | LX, LY = **the stick**: -32768..32767, Y positive down, scaled to the controller's ±80 counts (the range the desktop and the input scripts use), no dead zone (the app's). RX, RY press the **C buttons** past half deflection, as the desktop's right stick, OR'd with mask bits 17-20 |
| `set_pad` | `FB_PAD_NONE` unplugs the controller; any other kind plugs in a standard N64 controller (its stick is always analog). Default: port 0 in, 1-3 out. A host input |
| `pad_analog` | true for a plugged-in controller (the stick is always analog) |
| `rumble` | `out[0]` (small) 255 while the Rumble Pak's motor runs, else 0; `out[1]` (large) 0. The N64's motor is on/off. Zero unless that port holds a Rumble Pak |
| `card_*` | **slot = port** (0-3): that controller's **Controller Pak**, exactly 32768 bytes (n64brew "Controller Pak": one bank, OEM). **Unlike Fig, slot 0 is NOT `sram_*`**: it is controller 1's Controller Pak, and the cartridge's save is only ever `sram_*`. `card_insert(slot, true)` puts a Controller Pak in, and it reads as newly inserted (status 3); `false` takes it out (and does nothing when the slot holds a Rumble Pak: part 2, item 2). `card_size`, `card_read`, `card_write` and `card_dirty` address the Controller Pak's 32 KiB **whether or not it is plugged in**, so the app saves and restores the `.mpk` without inserting it. Default: none |
| `audio_read` | 48 kHz stereo resampled from the AI, whose rate the game sets (often 32 or 44.1 kHz), paced by emulated time: exactly 48000 frames per emulated second |
| `sram_*` | the **cartridge's save chip**, by Starfruit's own table or, for a cartridge it does not know, the probe (COMPAT "Save types"): 512 or 2048 (EEPROM), 32768 (SRAM), 131072 (FlashRAM). Pear's rules (a) and (b) apply, with one **named exception to rule (a)**: "512 may become 2048 once, bytes kept, never anything else" (a probed 4 Kbit EEPROM that the game addresses as 16 Kbit). `sram_size` is 0 until the chip settles. `sram_write` before the first frame accepts those four sizes and fixes the chip; any other size is `FB_ERR_ARG`. Once fixed, only the same size is accepted (`FB_ERR_SAVE` otherwise). The app re-reads `sram_size` on every flush (it writes the `.sav` from the current `sram_read`) |
| `state_*` | Starfruit's own format: `STFR`, the state version, the cartridge's identity (the FNV-1a 64 and size of the whole image; homebrew can share header CRC words and an empty game code), the RDRAM size, then the machine. **No save chip and no Controller Paks**: a load keeps the live ones, so a state never rolls a save back (as on the desktop). Another game's or another version's state, or garbage, is `FB_ERR_STATE` and changes nothing. A state of the other RDRAM size loads (part 2, item 3) |
| `reset` | a power-on with the same cartridge. The save chip, the paks and the host inputs stay |

Host inputs survive `reset` and `state_load` (v1.2 rule (d)): the masks, the axes, the pad kinds,
the pak choice and Controller Pak insertion.

**The golden:** `hello.z64` (Starfruit's MIT `tests/roms`, libdragon's open IPL3) after 60
frames with no input: 320 × 237, FNV-1a 64 `d48b21527211f159` (approved and pinned at f46f921).
Its `game_id` is in part 2, item 4.

## 2. v1.5 additions

All additive. No v1.0-v1.4 signature, layout or meaning changes.

1. **The C buttons as buttons: mask bits 17-20 = C-Up, C-Down, C-Left, C-Right.** For touch
   controls and pads without a right stick. A C button is pressed when its bit is set **or** RX/RY
   is past half deflection its way (either one presses). No core uses bits above 16 (Fig's top is
   16), so every shipped core already ignores them.
2. **The pak choice:**
   ```c
   void fb_starfruit_set_pak(FbCore* core, uint32_t port, uint32_t kind); // 0 none, 1 Controller Pak, 2 Rumble Pak
   ```
   One slot per controller holds either pak, never both. A host input (survives `reset` and
   `state_load`). Default: none in every port (the app picks its own default, e.g. a Rumble Pak
   on port 0 when the controller has haptics). A port above 3 or an unknown kind does nothing.
   - (a) `card_insert(slot, true)` is the same as `set_pak(slot, 1)`. `card_insert(slot, false)`
     when that slot holds a Rumble Pak is a no-op: it removes only a Controller Pak.
   - (b) The Controller Pak's 32 KiB are addressed by `card_*` whether or not it is plugged in
     (part 1), and survive a switch to the Rumble Pak and back.
   - (c) Changing a pak mid-game reads to the game as a pak swap (the next joybus status shows
     the new pak, a newly inserted Controller Pak reports status 3).
3. **The Expansion Pak:**
   ```c
   FbStatus fb_starfruit_set_expansion(FbCore* core, bool on);
   ```
   A **Durian-style power-on setting**: before the first `run_frame` it applies at once; after
   that, at the next `reset`. It survives `reset` and `state_load`. **A loaded state runs at its
   own RDRAM size until the next reset**, which brings the setting back. Default on (8 MB). NULL
   core: `FB_ERR_ARG`.
4. **The game's key:**
   ```c
   size_t fb_starfruit_game_id(const FbCore* core, char* out, size_t cap); // snprintf style
   ```
   What the apps key saves and states on, so iOS, Android and the launcher never parse N64
   headers. snprintf style as Durian's `game_id`: returns the full length (excluding the NUL)
   whatever `cap` is; writes at most `cap - 1` bytes and a NUL when `cap > 0`; NULL `out` with
   `cap` 0 just measures; a NULL core returns 0. ASCII `[a-z0-9_-]`, at most 32 bytes, stable
   across runs, devices and byte orders. **It is the desktop's save stem**, so saves move between
   platforms: the app names its save `<game_id>.sav`, the desktop `<game_id>.eep` / `.sra` /
   `.fla` and its Controller Paks `<game_id>.mpk`, `<game_id>.p2.mpk` .. `.p4.mpk`.
   - From the big-endian header: the game code (bytes 3Bh-3Eh, e.g. "NSME") and the CRC words
     (CRC1 at 10h, CRC2 at 14h).
   - When all four game-code bytes are ASCII letters or digits:
     `<game code, lower case>-<CRC1, 8 lower-case hex>`, e.g. "nsme-635a2bff" (21 bytes).
   - Otherwise (homebrew, blank or odd codes): `n64-<CRC1, 8 hex><CRC2, 8 hex>` (20 bytes).
   - **Clarified at implementation, 2026-10-14:** when the CRC words are both zero
     as well (libdragon leaves them blank, so every such ROM would share one key):
     `n64-<FNV-1a 64 of the whole big-endian image, 16 hex>` (20 bytes). A rebuilt homebrew ROM
     therefore gets a new id, and so a new save: accepted.
   - The pinned values: `hello.z64` → `n64-2db94bd5470db650` (`tests/abi.rs`); `audiotest.z64`
     → `n64-c7aa04c2136a900e`; Super Mario 64 (USA) → `nsme-635a2bff`.
   - ROM revisions differ in CRC1, so each revision has its own saves (Ocarina of Time Rev 2 and
     Rev 0 do not share one): expected, and accepted.
   - **The desktop migration:** the desktop used `<rom file stem>` until v1.5. On opening a
     cartridge, each save or Controller Pak file under the old stem is renamed to the new one
     when the new name does not exist yet (if it does, the old file is left untouched and
     reported). Save-state slots stay where the launcher contract puts them.

**No JIT on mobile:** the iOS and Android build profiles never enable a JIT or any
runtime-generated code; the interpreter (with M8's cached interpreter, which predecodes into
data, not code) is the mobile engine. On-device speed is checked by hand, or with a
shippable homebrew stress ROM.

Tests starfruit-ffi ships (`starfruit-ffi/tests/abi.rs`, on Windows, no commercial ROMs):
- the CORE-ABI v1.0 list, with the test ROMs `hello.z64` (picture), `audiotest.z64` (48 kHz
  pace) and `cputest.z64`;
- `abi_minor` (5), `info`, `display` and `frame_size`, and struct layouts;
- the mask by position, the stick and the C buttons (bits 17-20 and RX/RY, OR'd);
- four ports and plugging;
- a Controller Pak written through the joybus round-trip, `card_*` without insertion, and the
  Rumble Pak's `rumble`, from a scripted joybus frame; `set_pak` and `card_insert(false)` over a
  Rumble Pak;
- `set_expansion` before the first frame, after it (at reset), and a state of the other size;
- `game_id`: the value, the snprintf convention, every byte order;
- the save rules (settle, restore before the first frame, sizes);
- state round trips and foreign states;
- the iOS and Android builds in CI.

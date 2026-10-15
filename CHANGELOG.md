# Changelog

## Unreleased

Starfruit's first release will be v1.0.0; there is no public v0.x.

- Cartridge images (`.z64`, `.v64`, `.n64`, also zipped), booted without a PIF ROM.
- The VR4300, the RSP (the games' own microcode) and the RDP (software).
- Sound through the Audio Interface.
- Saves: EEPROM (4 and 16 Kbit), SRAM and FlashRAM, by the game, plus four controllers with the
  Controller Pak and the Rumble Pak.
- The desktop player: library, pause panel, save states with a resume point, fast-forward, and a
  frame queue that keeps the picture smooth when a game's frames vary in cost.
- `starfruit-ffi`, the core for the Fruit Basket mobile apps.
- On CPUs with two L3 caches the desktop player keeps its threads on the largest
  (`STARFRUIT_PIN=0` turns it off); desktop builds are profile-guided.

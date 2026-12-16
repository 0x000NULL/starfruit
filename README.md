# Starfruit

Starfruit is a Nintendo 64 emulator for Windows, macOS and Linux. It's part of Fruit Basket, 15 console emulators and one launcher. No PIF ROM needed.

[![Download the Fruit Basket launcher](https://img.shields.io/badge/download-Fruit%20Basket%20launcher-c0392b)](https://projects.ethanaldrich.net/fruit-basket/launcher/) [![Latest release](https://img.shields.io/github/v/release/0x000NULL/starfruit?label=release)](https://github.com/0x000NULL/starfruit/releases/latest) [![GitHub downloads](https://img.shields.io/github/downloads/0x000NULL/starfruit/total?label=GitHub%20downloads)](https://github.com/0x000NULL/starfruit/releases) [![License: MIT](https://img.shields.io/github/license/0x000NULL/starfruit)](LICENSE)

Or download Starfruit alone: https://projects.ethanaldrich.net/fruit-basket/starfruit/ · Compatibility list: https://projects.ethanaldrich.net/fruit-basket/starfruit/compat.txt.html

Starfruit is Fruit Basket No. 5. It's a from-scratch Nintendo 64 emulator in Rust. It only plays cartridge images.
It never uses a PIF ROM. Starfruit boots the cartridge's own IPL3 from a high-level PIF boot. The RSP runs the
games' own microcode. The RDP is a software rasteriser.

`QUICKSTART.md` has the keys, the files it opens and how to run it. `CHANGELOG.md` has what changed.
`CONTRIBUTING.md` has building, testing and the project's rules. Compatibility is in `docs/COMPAT.md`. The sources
Starfruit is written from are in `docs/SOURCES.md`.

```
cargo run --profile dist -p starfruit-frontend -- --headless --frames 60 --dump out.png <game.z64>
```

## Troubleshooting

Some CPUs have more than one L3 cache, like Ryzen parts with two CCDs. On those, the player keeps itself on the
largest cache at startup. That's the V-Cache CCD on X3D parts. Its threads share data every field. When they're
split across caches, games like GoldenEye lose a quarter of their speed. The choice is printed at startup and in
`starfruit --version`. If you'd rather leave the threads to the scheduler, set `STARFRUIT_PIN=0`.

## How it's built

Most of this code is written by an AI coding agent. I set the rules it works under and the
documents it can use. I write some of the code myself and review the rest. I test the builds by
hand and decide what ships. `docs/SOURCES.md` lists what it's written from, and
`docs/COMPAT.md` lists what was tested.

## Licence

MIT licensed (see `LICENSE`). The Fruit Basket and Starfruit names, marks and icons are not
covered by the MIT License. See `NOTICE`.

# Starfruit

Fruit Basket No. 5: a from-scratch Nintendo 64 emulator in Rust. Cartridge images only, with no
PIF ROM ever: Starfruit boots the cartridge's own IPL3 from a high-level PIF boot. The RSP runs
the games' own microcode, and the RDP is a software rasteriser.

Work in progress; see `PROGRESS.md`. Compatibility is in `docs/COMPAT.md`, and the sources
Starfruit is written from are in `docs/CLEAN-ROOM.md`.

```
cargo run --profile dist -p starfruit-frontend -- --headless --frames 60 --dump out.png <game.z64>
```

MIT licensed.

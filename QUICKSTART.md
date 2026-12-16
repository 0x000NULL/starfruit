# Starfruit: quick start

Starfruit is a Nintendo 64 emulator, Fruit Basket No. 5. It has its own library, a pause panel
and save-state slots. It also has fast-forward and resume where you left off. It plays cartridge images: `.z64`,
`.v64` and `.n64` (any byte order), also inside a `.zip`. You don't need a PIF ROM or any other
system file.

## Run it

- Windows: unzip, then double-click `starfruit.exe` or run it from a terminal.
- macOS (x64 and arm64): run `tar xzf starfruit-*.tar.gz`, then `./starfruit`.
  - The binary isn't notarised, so the first launch may need *System Settings › Privacy &
    Security › Open Anyway*.
- Linux: run `tar xzf starfruit-*.tar.gz`, then `./starfruit`. It needs ALSA (`libasound2`) and an
  X11 or XWayland display.

Run it with no arguments and the library opens. Add your game folder in *Settings › System*, or
give it on the command line:

```
starfruit --library "D:\Games\N64"
starfruit "D:\Games\N64\Some Game (USA).z64"             # play straight away
starfruit --slot 2 "Some Game (USA).z64"                 # start from save-state slot 2 (1-8)
starfruit --no-resume "Some Game (USA).z64"              # start fresh, without the resume point
starfruit --fullscreen --exit-on-quit "Some Game (USA).z64"  # for launchers and the couch
```

`--fullscreen` is for that run only (nothing is saved). With `--exit-on-quit`, Quit in the pause
panel closes the program. Without it, Quit opens the library.

## The picture

The picture is shown at 4:3, as a TV shows it. The console's video registers place and scale it.
You also see the black border a game leaves around a smaller picture. The pause panel's *Picture*
switch shows the game's framebuffer itself instead. Integer scaling scales the lines by whole
steps.

## Controllers (defaults, rebindable in Settings)

| Nintendo 64 | Keyboard | Gamepad |
|---|---|---|
| Stick | arrows (Left Shift: half way) | left stick |
| A / B | X / Z | South / West |
| Z | A | left trigger |
| L / R | Q / W | bumpers |
| C-Up / Down / Left / Right | I / K / J / L | the right stick; North, right trigger, Select, East |
| Start | Enter | Start |
| D-pad | — | D-pad |

The keyboard and the first gamepad are player 1. The second to fourth gamepads are players 2-4.
Each controller holds the pak chosen in *Settings › Controls*. That's a Rumble Pak, a Controller
Pak, or none. The Rumble Pak is the default, and it shakes that player's gamepad. The Expansion Pak
is in by default. You can take it out there too, and that applies from the next game.

- Esc: pause
- Tab: fast-forward
- N: field step (paused)
- F5: save state
- F7: load state
- F2: the states screen
- F6: write the cartridge save now
- F4: reset
- F11: full screen
- F12: screenshot

## Files

The cartridge's save (EEPROM, SRAM or FlashRAM) is one file per game: `<game>.eep`, `.sra` or
`.fla`. It goes in `<data dir>/starfruit/saves/`. On Windows that's `%APPDATA%\starfruit\saves`.
A Controller Pak is `<game>.mpk` (player 1) or `<game>.p2.mpk` .. `.p4.mpk` beside it. Save
states go next to the cartridge as `<game>.s<N>.state`, each with a picture. Slot 9 is the resume
point. A save state never rolls the cartridge save or a Controller Pak back.

## What runs

`docs/COMPAT.md` lists every game and test checked. Sound is the console's own audio, as the
games mix it. It plays at 44.1 kHz.

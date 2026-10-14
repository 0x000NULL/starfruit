# Notes for the apps

What the Fruit Basket apps (iOS, Android, the launcher's players) need to know to host Starfruit
well, beyond CORE-ABI. Written for the app ports when Starfruit reaches M6;
anything here that turns out to need an ABI change goes to a new CORE-ABI revision after `docs/ffi-v1.5.md` (frozen) instead.

## Run emulation ahead with a 2-field frame queue

Decided 2026-10-13. N64 games do a whole frame's work in one field and then idle (Super
Mario 64 draws at 30 fps, Ocarina of Time at 20), so the time to emulate a field is lumpy: on the
A18 Pro a heavy field takes 20-30 ms while the average is well under 16.7 ms. Run field by field
against vsync, the heavy fields would drop frames even though the core is fast enough on average.

So Starfruit wants its host to run `fb_starfruit` frames on their own thread, up to **2 fields
ahead** of display, and present finished frames from a queue at the display's rate:

- The emulation thread runs a field whenever the queue holds fewer than 2 finished fields, and
  waits otherwise.
- The presenter takes one field per 59.94 Hz refresh (50 Hz for PAL carts). If the queue is
  empty, it shows the previous field again.
- Audio is paced by the same clock as presentation, not by emulation, so the lead does not drift.
- Input is read when a field starts emulating, so the queue adds about 1-2 fields of input lag.
  Offer a setting to turn the queue off (depth 0) for the lowest latency on fast devices.

The speed gate measures exactly this (`scripts/bench-m8.sh`), from the measured field costs: field
i (from 0) is shown at (i + 2) x 16.683 ms, may start only once field i - 2 has been shown, and
must be finished when it is shown, with zero misses on each exit title. The margin is a few ms
on Ocarina of Time, so a depth below 2 drops frames there. The desktop
frontend implements the queue at M3 and is the reference for the apps.

No ABI change is needed: the queue lives entirely in the host, around the existing run-a-frame
call.

## The TV picture (an option for later)

Since M7 the desktop shows `N64::vi_output`: the framebuffer placed and scaled by the VI's
registers inside the standard's visible area (640 pixels wide, 237 lines, 474 interlaced), with
the black border a game leaves around a smaller picture. The FFI's frame is still the framebuffer
window (`N64::frame`), which costs nothing extra. Offering the TV picture to the apps would need a
CORE-ABI revision (another frame call or a setting) and costs about 1 ms a field on the development PC; it is
not proposed for v1.5.

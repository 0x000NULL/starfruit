//! Keyboard (minifb) and gamepads (gilrs) -> the four controllers; the gamepads themselves are
//! `basket_app::pads` (four ports, `Ports::Assigned`: pads pinned by `gamepad_ports` first, the
//! rest in connection order). The keyboard drives player 1 only; players 2-4 are gamepads 2-4.
//! A port is plugged in ([`Controllers::connected`]) while a pad is assigned to it ([`PadWatch`]);
//! port 1 always is, because the keyboard drives it.
//!
//! [`N64_BUTTONS`] describes the fourteen buttons to the generic input code in the joybus's own
//! bit order (`N64::set_pad`, `starfruit_test::input::BUTTONS`: A B Z START UP DOWN LEFT RIGHT
//! from bit 15, two unused bits, L R C-UP C-DOWN C-LEFT C-RIGHT). The live layouts are
//! `ui::input::KeyMap` and `ui::input::PadMap`; the tables here are their defaults.
//!
//! The stick ([`controller`]): a gamepad's left stick is the N64's stick and its right stick
//! presses the C buttons. On the keyboard the four D-pad keys (the arrows by default) push the
//! stick instead (all the way; half way while Left Shift is held), so a keyboard has no D-pad of
//! its own; the menus still read those keys as their arrows.

use crate::ui::input::{ButtonSet, KeyMap, MenuRoles, PadMap};
use basket_app::pads::{STICK_DEADZONE, stick_to_dpad};
use gilrs::Button;
use minifb::Key;

pub const A: u16 = 1 << 15;
pub const B: u16 = 1 << 14;
pub const Z: u16 = 1 << 13;
pub const START: u16 = 1 << 12;
pub const UP: u16 = 1 << 11;
pub const DOWN: u16 = 1 << 10;
pub const LEFT: u16 = 1 << 9;
pub const RIGHT: u16 = 1 << 8;
pub const L: u16 = 1 << 5;
pub const R: u16 = 1 << 4;
pub const C_UP: u16 = 1 << 3;
pub const C_DOWN: u16 = 1 << 2;
pub const C_LEFT: u16 = 1 << 1;
pub const C_RIGHT: u16 = 1 << 0;

/// Every button bit.
pub const ALL: u16 = 0xFF3F;
/// The D-pad.
pub const DPAD: u16 = UP | DOWN | LEFT | RIGHT;

/// The names the settings file and the input scripts use (`starfruit_test::input::button_bit`).
pub const NAMES: [&str; 14] = ["A", "B", "Z", "START", "UP", "DOWN", "LEFT", "RIGHT", "L", "R", "C_UP", "C_DOWN", "C_LEFT", "C_RIGHT"];

/// The console's buttons and the ones the menus use: A confirms, B backs out, L and R turn
/// pages, START starts.
pub const N64_BUTTONS: ButtonSet = ButtonSet {
    names: &NAMES,
    bits: &[A, B, Z, START, UP, DOWN, LEFT, RIGHT, L, R, C_UP, C_DOWN, C_LEFT, C_RIGHT],
    roles: MenuRoles { up: UP, down: DOWN, left: LEFT, right: RIGHT, confirm: A, back: B, prev_page: L, next_page: R, start: START },
};

/// The button bit of a button name, as the generic code wants it.
pub fn bit(name: &str) -> u16 {
    NAMES.iter().position(|n| n.eq_ignore_ascii_case(name)).map(|i| N64_BUTTONS.bits[i]).unwrap_or(0)
}

/// What a keycap or a settings row calls a button.
pub fn label(bit: u16) -> &'static str {
    match bit {
        C_UP => "C-Up",
        C_DOWN => "C-Down",
        C_LEFT => "C-Left",
        C_RIGHT => "C-Right",
        START => "START",
        _ => N64_BUTTONS.bits.iter().position(|b| *b == bit).map(|i| NAMES[i]).unwrap_or("?"),
    }
}

pub fn default_keymap() -> KeyMap {
    KeyMap::new(N64_BUTTONS, KEYBOARD_MAP)
}

pub fn default_padmap() -> PadMap {
    PadMap::new(N64_BUTTONS, GAMEPAD_MAP)
}

/// Default keyboard layout, confirm and back where the other fruits have them: X = A, Z = B,
/// A = the Z trigger; Q / W = L / R; I K J L = the C buttons; Enter = START; the arrows push the
/// stick.
pub const KEYBOARD_MAP: &[(Key, u16)] = &[
    (Key::X, A),
    (Key::Z, B),
    (Key::A, Z),
    (Key::Enter, START),
    (Key::Up, UP),
    (Key::Down, DOWN),
    (Key::Left, LEFT),
    (Key::Right, RIGHT),
    (Key::Q, L),
    (Key::W, R),
    (Key::I, C_UP),
    (Key::K, C_DOWN),
    (Key::J, C_LEFT),
    (Key::L, C_RIGHT),
];

/// Default gamepad layout by position: A at the bottom, B on the left, the Z trigger on the
/// left trigger, L and R on the bumpers, C-Up and C-Right on the top and right face buttons,
/// C-Down on the right trigger, C-Left on Select (the right stick presses all four C buttons too).
pub const GAMEPAD_MAP: &[(Button, u16)] = &[
    (Button::South, A),
    (Button::West, B),
    (Button::LeftTrigger2, Z),
    (Button::Start, START),
    (Button::DPadUp, UP),
    (Button::DPadDown, DOWN),
    (Button::DPadLeft, LEFT),
    (Button::DPadRight, RIGHT),
    (Button::LeftTrigger, L),
    (Button::RightTrigger, R),
    (Button::North, C_UP),
    (Button::RightTrigger2, C_DOWN),
    (Button::Select, C_LEFT),
    (Button::East, C_RIGHT),
];

/// How long Z+START must be held to open the pause menu from a pad.
pub const PAD_PAUSE_HOLD: std::time::Duration = std::time::Duration::from_secs(1);

/// The controller route to the pause menu (the Fruit Basket couch convention): the Guide button,
/// or Z+START held for [`PAD_PAUSE_HOLD`] (the N64 has no SELECT). The hold fires once; both
/// buttons must be released before it can fire again. The game still sees them.
#[derive(Debug, Default)]
pub struct PadPause {
    held_since: Option<std::time::Instant>,
    fired: bool,
}

impl PadPause {
    /// `pad_pressed`: pad buttons that went down this frame; `mask`: the buttons held now. True
    /// when the pause menu should toggle.
    pub fn update(&mut self, pad_pressed: &[Button], mask: u16, now: std::time::Instant) -> bool {
        let combo = Z | START;
        let mut toggle = pad_pressed.contains(&Button::Mode);
        if mask & combo == combo {
            let since = *self.held_since.get_or_insert(now);
            if !self.fired && now.duration_since(since) >= PAD_PAUSE_HOLD {
                self.fired = true;
                toggle = true;
            }
        } else {
            self.held_since = None;
            self.fired = false;
        }
        toggle
    }
}

/// The stick's full reach: a real controller's stick reads about +-80 at its gate.
pub const STICK_MAX: f32 = 80.0;
/// A gamepad stick inside this radius (of 1) reads as centred.
pub const STICK_CENTRE: f32 = 0.12;

/// One gamepad stick (`Gamepads::axes` order and range: -32768..32767, Y positive down) as the
/// N64's (x right, y up, about +-80): a round dead zone, the rest scaled to the full reach.
pub fn stick(x: i16, y: i16) -> (i8, i8) {
    let (x, y) = (x as f32 / 32767.0, -(y as f32) / 32767.0);
    let r = (x * x + y * y).sqrt();
    if r <= STICK_CENTRE {
        return (0, 0);
    }
    let k = ((r - STICK_CENTRE) / (1.0 - STICK_CENTRE)).min(1.0) / r * STICK_MAX;
    ((x * k).round() as i8, (y * k).round() as i8)
}

/// Controller 1 from the host: `keys` the keyboard's mask (its D-pad bits push the stick),
/// `pad` the gamepads' mask as basket-app folds it (the left stick's arrows are taken out again:
/// the stick is its own input), `axes` the pads' sticks, `half` a half push for the keyboard's
/// stick (Left Shift). Returns the buttons and the stick.
pub fn controller(keys: u16, pad: u16, axes: [i16; 4], half: bool) -> (u16, (i8, i8)) {
    let (lx, ly) = (axes[0] as f32 / 32767.0, -(axes[1] as f32) / 32767.0);
    let pad = pad & !stick_to_dpad(lx, ly, STICK_DEADZONE, &N64_BUTTONS.roles);
    let (rx, ry) = (axes[2] as f32 / 32767.0, -(axes[3] as f32) / 32767.0);
    let c = stick_to_dpad(rx, ry, STICK_DEADZONE, &MenuRoles { up: C_UP, down: C_DOWN, left: C_LEFT, right: C_RIGHT, ..N64_BUTTONS.roles });
    let mut s = stick(axes[0], axes[1]);
    if s == (0, 0) {
        let reach = if half { STICK_MAX / 2.0 } else { STICK_MAX } as i8;
        let k = sanitize(keys & DPAD);
        let x = if k & RIGHT != 0 {
            reach
        } else if k & LEFT != 0 {
            -reach
        } else {
            0
        };
        let y = if k & UP != 0 {
            reach
        } else if k & DOWN != 0 {
            -reach
        } else {
            0
        };
        s = (x, y);
    }
    (sanitize((keys & !DPAD) | pad | c), s)
}

/// The console's four controller ports.
pub const PORTS: usize = 4;

/// What the host holds on the four controllers for the next field: each port's buttons and stick
/// (`N64::set_port`) and which ports have a controller plugged in (bit `i` = port `i + 1`;
/// port 1 is always plugged in, whatever bit 0 says).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Controllers {
    pub pads: [(u16, (i8, i8)); PORTS],
    pub connected: u8,
}

impl Controllers {
    /// Whether port `i` (0-3) has a controller.
    pub fn is_connected(&self, i: usize) -> bool {
        i == 0 || self.connected & (1 << i) != 0
    }

    /// The same ports with nothing held (the game is paused).
    pub fn released(self) -> Controllers {
        Controllers { pads: [(0, (0, 0)); PORTS], connected: self.connected }
    }
}

/// The four controllers from the host: player 1 is the keyboard (`keys`, `half`) and the pads on
/// port 1; players 2-4 are the pads on their ports. `masks` and `axes` are each port's
/// `PadPoll::mask` and `Gamepads::axes`; `connected` the ports with a pad ([`PadWatch`]).
pub fn controllers(keys: u16, half: bool, masks: [u16; PORTS], axes: [[i16; 4]; PORTS], connected: u8) -> Controllers {
    let pads =
        std::array::from_fn(|i| if i == 0 { controller(keys, masks[0], axes[0], half) } else { controller(0, masks[i], axes[i], false) });
    Controllers { pads, connected: connected | 1 }
}

/// The ports that have a pad, from `basket_app::pads::assign`'s answer (each connected pad's
/// port): a bit per port, port 1's always set (the keyboard drives it).
pub fn connected_mask(port_of: &[Option<usize>]) -> u8 {
    port_of.iter().flatten().filter(|p| **p < PORTS).fold(1, |m, p| m | 1 << p)
}

/// How hard a pad shakes while the game runs its Rumble Pak's motor (the pak's one motor has a
/// single speed): both of the pad's motors at this strength.
pub const RUMBLE_STRENGTH: f32 = 0.75;

/// The `Gamepads::set_rumble_dual(port, strong, weak)` calls for the four ports' Rumble Pak
/// motors (`N64::rumble`): a running motor shakes both of its pad's motors at
/// [`RUMBLE_STRENGTH`], a stopped one (or a paused or closed game: all false) neither.
pub fn rumble_calls(motors: [bool; PORTS]) -> [(usize, f32, f32); PORTS] {
    std::array::from_fn(|i| {
        let s = if motors[i] { RUMBLE_STRENGTH } else { 0.0 };
        (i, s, s)
    })
}

/// Which ports have a pad. `basket_app::pads::Gamepads` assigns pads to ports but does not say
/// which ports are taken, so this keeps a gilrs instance of its own (it never touches force
/// feedback) and asks `assign` with the same `Ports` and the pads' UUIDs in connection order.
pub struct PadWatch {
    gilrs: Option<gilrs::Gilrs>,
    ports: basket_app::pads::Ports,
}

impl PadWatch {
    pub fn new(ports: basket_app::pads::Ports) -> PadWatch {
        PadWatch { gilrs: gilrs::Gilrs::new().ok(), ports }
    }

    pub fn set_ports(&mut self, ports: basket_app::pads::Ports) {
        self.ports = ports;
    }

    /// The ports with a pad now ([`connected_mask`]); without gamepad support, port 1 alone.
    pub fn connected(&mut self) -> u8 {
        let Some(g) = self.gilrs.as_mut() else { return 1 };
        // the events keep its list of pads current; what they say is `Gamepads`' business
        while g.next_event().is_some() {}
        let mut pads: Vec<(usize, [u8; 16])> = g.gamepads().map(|(id, pad)| (usize::from(id), pad.uuid())).collect();
        pads.sort_by_key(|(id, _)| *id);
        let uuids: Vec<[u8; 16]> = pads.into_iter().map(|(_, u)| u).collect();
        connected_mask(&basket_app::pads::assign(&self.ports, &uuids))
    }
}

/// Drop simultaneous opposite directions (possible when keyboard and pad disagree); the
/// controller cannot report them and some games misbehave.
pub fn sanitize(mask: u16) -> u16 {
    let mut m = mask & ALL;
    if m & (LEFT | RIGHT) == (LEFT | RIGHT) {
        m &= !(LEFT | RIGHT);
    }
    if m & (UP | DOWN) == (UP | DOWN) {
        m &= !(UP | DOWN);
    }
    m
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pad_pause_is_guide_or_a_one_second_z_start_hold() {
        use std::time::{Duration, Instant};
        let t0 = Instant::now();
        let at = |ms: u64| t0 + Duration::from_millis(ms);
        let combo = Z | START;
        let mut p = PadPause::default();
        assert!(p.update(&[Button::Mode], 0, at(0)), "Guide toggles at once");
        assert!(!p.update(&[], 0, at(16)));
        assert!(!p.update(&[], combo, at(100)));
        assert!(!p.update(&[], combo | A, at(1099)));
        assert!(p.update(&[], combo, at(1100)), "a 1 s hold fires");
        assert!(!p.update(&[], combo, at(3000)), "once per hold");
        assert!(!p.update(&[], START, at(3016)));
        assert!(!p.update(&[], combo, at(3600)));
        assert!(p.update(&[], combo, at(4600)), "release, then hold again");
    }

    #[test]
    fn the_set_is_the_joybus_layout() {
        assert_eq!(N64_BUTTONS.names.len(), N64_BUTTONS.bits.len());
        for (n, b) in N64_BUTTONS.names.iter().zip(N64_BUTTONS.bits) {
            assert_eq!(bit(n), *b, "{n}");
            assert_eq!(starfruit_test::input::button_bit(n), Some(*b), "{n}: as the input scripts name it");
        }
        assert_eq!(N64_BUTTONS.bits.iter().fold(0, |m, b| m | b), ALL);
        assert_eq!(bit("nonsense"), 0);
        assert_eq!((label(C_LEFT), label(A), label(START)), ("C-Left", "A", "START"));
    }

    #[test]
    fn default_maps_match_the_tables_and_never_take_a_hotkey() {
        let m = default_keymap();
        for (k, b) in [(Key::X, A), (Key::Z, B), (Key::A, Z), (Key::Q, L), (Key::W, R), (Key::I, C_UP), (Key::Enter, START)] {
            assert_eq!(m.key_for(b), k);
        }
        for k in &m.keys {
            assert!(!crate::debug_ui::HOTKEYS.iter().any(|(h, _)| h == k), "{k:?} is a hotkey");
            assert_ne!(*k, Key::LeftShift, "Left Shift is the half push");
        }
        let p = default_padmap();
        assert_eq!((p.button_for(A), p.button_for(B), p.button_for(Z)), (Button::South, Button::West, Button::LeftTrigger2));
        // the menus: A (X) confirms, B (Z) backs out, L/R page, START starts
        let acts = crate::ui::input::actions(&m, &[Key::X, Key::Z, Key::Q, Key::W, Key::Enter], &[Key::Up], 0, 0);
        use crate::ui::input::Action::*;
        assert_eq!(acts, vec![Up, Confirm, Back, PrevPage, NextPage, Start]);
    }

    #[test]
    fn the_left_stick_is_the_stick() {
        assert_eq!(stick(0, 0), (0, 0));
        assert_eq!(stick(2000, -2000), (0, 0), "inside the dead zone");
        assert_eq!(stick(32767, 0), (80, 0));
        assert_eq!(stick(0, -32768), (0, 80), "up is negative Y on the host, positive on the N64");
        let (x, y) = stick(23170, 23170);
        let r = ((x as f32).powi(2) + (y as f32).powi(2)).sqrt();
        assert!(x == -y && (r - STICK_MAX).abs() <= 1.0, "a full diagonal reaches the rim (radius 80): {x} {y}");
        let (x, _) = stick(16384, 0);
        assert!((33..=37).contains(&x), "half way, the dead zone taken out: {x}");
    }

    #[test]
    fn controller_mixes_keys_pad_and_sticks() {
        // the keyboard's arrows push the stick, not the D-pad
        assert_eq!(controller(LEFT | UP | A, 0, [0; 4], false), (A, (-80, 80)));
        assert_eq!(controller(RIGHT, 0, [0; 4], true), (0, (40, 0)), "Left Shift: half way");
        assert_eq!(controller(LEFT | RIGHT, 0, [0; 4], false), (0, (0, 0)), "opposites cancel");
        // the pad: basket-app folded the left stick into LEFT; the fold goes, the stick stays
        let (buttons, s) = controller(0, LEFT | B, [-32000, 0, 0, 0], false);
        assert_eq!(buttons, B);
        assert!(s.0 < -70 && s.1 == 0, "{s:?}");
        // the pad's own D-pad is the D-pad
        assert_eq!(controller(0, DOWN, [0; 4], false), (DOWN, (0, 0)));
        // the right stick presses the C buttons
        assert_eq!(controller(0, 0, [0, 0, 30000, -30000], false).0, C_RIGHT | C_UP);
        // a pad stick wins over the keyboard's
        assert_eq!(controller(RIGHT, 0, [0, 32767, 0, 0], false).1, (0, -80));
    }

    #[test]
    fn players_two_to_four_are_their_own_pads() {
        let masks = [0, A | C_UP, START, Z];
        let axes = [[0; 4], [32767, 0, 0, 0], [0; 4], [0, 0, 0, 30000]];
        let c = controllers(B | LEFT, false, masks, axes, 0b0110);
        assert_eq!(c.pads[0], (B, (-80, 0)), "the keyboard is player 1's");
        assert_eq!(c.pads[1], (A | C_UP, (80, 0)), "player 2: its pad's buttons and left stick");
        assert_eq!(c.pads[2], (START, (0, 0)));
        assert_eq!(c.pads[3], (Z | C_DOWN, (0, 0)), "the right stick is the C buttons");
        assert_eq!(c.connected, 0b0111, "port 1 is always plugged in");
        assert!(c.is_connected(0) && c.is_connected(1) && c.is_connected(2) && !c.is_connected(3));
        let r = c.released();
        assert_eq!((r.pads, r.connected), ([(0, (0, 0)); PORTS], c.connected), "paused: nothing held, nothing unplugged");
        assert!(Controllers::default().is_connected(0));
    }

    #[test]
    fn connected_ports_follow_the_assignment() {
        use basket_app::pads::{Ports, assign};
        assert_eq!(connected_mask(&[]), 0b0001, "no pads: the keyboard's port");
        let (a, b, c) = ([1u8; 16], [2u8; 16], [3u8; 16]);
        let ports = Ports::Assigned { count: 4, ids: vec![] };
        assert_eq!(connected_mask(&assign(&ports, &[a, b])), 0b0011);
        // a pad pinned to player 3 takes port 3, the others fill ports 1 and 2
        let pinned = Ports::Assigned { count: 4, ids: vec![[9; 16], [8; 16], c] };
        assert_eq!(connected_mask(&assign(&pinned, &[c])), 0b0101);
        assert_eq!(connected_mask(&assign(&pinned, &[a, c, b])), 0b0111);
        assert_eq!(connected_mask(&[None, Some(7)]), 0b0001, "a fifth pad has no port");
    }

    #[test]
    fn rumble_runs_both_pad_motors_while_the_pak_motor_runs() {
        let calls = rumble_calls([true, false, false, true]);
        assert_eq!(calls, [(0, RUMBLE_STRENGTH, RUMBLE_STRENGTH), (1, 0.0, 0.0), (2, 0.0, 0.0), (3, RUMBLE_STRENGTH, RUMBLE_STRENGTH)]);
        assert!(RUMBLE_STRENGTH > 0.0 && RUMBLE_STRENGTH <= 1.0);
        assert!(rumble_calls([false; PORTS]).iter().all(|(_, s, w)| *s == 0.0 && *w == 0.0), "stopped: every port off");
    }

    #[test]
    fn sanitize_opposites() {
        assert_eq!(sanitize(LEFT | RIGHT | A), A);
        assert_eq!(sanitize(UP | DOWN | LEFT), LEFT);
        assert_eq!(sanitize(0xFFFF), ALL & !(LEFT | RIGHT | UP | DOWN));
    }
}

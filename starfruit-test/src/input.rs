//! Input scripts for headless runs (Fig's format, with the N64's stick): buttons and a stick held
//! from field `at` (0-based, the field they are held during) for `frames` fields. With
//! `every = N` the step repeats every N fields until field `until` (exclusive), e.g. a tap that
//! keeps advancing dialogue.
//!
//! ```toml
//! [[step]]
//! at = 300
//! buttons = ["START"]
//! frames = 4
//!
//! [[step]]
//! at = 400
//! stick = [0, 80]   # x right, y up; a real stick reaches about +-80
//! frames = 60
//! ```
//!
//! Steps covering the same field add their buttons; the stick is the last such step's that sets
//! one. A step drives controller `port` (1-4, default 1). At the top of the script, `players`
//! (default 1) plugs controllers 1..=players in and `pak` ("none", "controller" or "rumble",
//! default none) puts that pak in each; both apply when a run starts at field 0.

use anyhow::{Result, anyhow};
use starfruit_core::N64;
use std::path::Path;

/// Controller 1's buttons by name, as the joybus reports them (n64brew "Joybus Protocol",
/// command 01h): A B Z START UP DOWN LEFT RIGHT in the first byte from bit 7, then two unused
/// bits, L R C_UP C_DOWN C_LEFT C_RIGHT.
pub const BUTTONS: [(&str, u16); 14] = [
    ("A", 1 << 15),
    ("B", 1 << 14),
    ("Z", 1 << 13),
    ("START", 1 << 12),
    ("UP", 1 << 11),
    ("DOWN", 1 << 10),
    ("LEFT", 1 << 9),
    ("RIGHT", 1 << 8),
    ("L", 1 << 5),
    ("R", 1 << 4),
    ("C_UP", 1 << 3),
    ("C_DOWN", 1 << 2),
    ("C_LEFT", 1 << 1),
    ("C_RIGHT", 1 << 0),
];

/// The bit of a button name (case ignored; `C-UP` is `C_UP`).
pub fn button_bit(name: &str) -> Option<u16> {
    let name = name.replace('-', "_");
    BUTTONS.iter().find(|(n, _)| n.eq_ignore_ascii_case(&name)).map(|(_, b)| *b)
}

#[derive(serde::Deserialize, Default, Clone, Debug)]
pub struct InputScript {
    /// Controllers plugged in (1-4; 0 or unset: 1).
    #[serde(default)]
    pub players: u8,
    /// The pak in each controller.
    pub pak: Option<String>,
    #[serde(default)]
    pub step: Vec<Step>,
}

#[derive(serde::Deserialize, Clone, Debug)]
pub struct Step {
    pub at: u32,
    #[serde(default)]
    pub buttons: Vec<String>,
    /// The stick, x right and y up.
    pub stick: Option<[i8; 2]>,
    #[serde(default = "one")]
    pub frames: u32,
    /// Repeat every this many fields ...
    pub every: Option<u32>,
    /// ... up to this field (exclusive; required with `every`).
    pub until: Option<u32>,
    /// The controller it drives, 1-4.
    #[serde(default = "one_u8")]
    pub port: u8,
}

fn one_u8() -> u8 {
    1
}

impl Step {
    /// The step is held during `field`.
    pub fn covers(&self, field: u32) -> bool {
        match (self.every, self.until) {
            (Some(n), Some(end)) if n > 0 => field >= self.at && field < end && (field - self.at) % n < self.frames,
            _ => field >= self.at && field < self.at + self.frames,
        }
    }
}

fn one() -> u32 {
    1
}

impl InputScript {
    pub fn load(path: &Path) -> Result<InputScript> {
        let text = std::fs::read_to_string(path).map_err(|e| anyhow!("{}: {e}", path.display()))?;
        Ok(toml::from_str(&text)?)
    }

    /// The buttons and the stick held during `field` on controller 1.
    pub fn input(&self, field: u32) -> Result<(u16, (i8, i8))> {
        self.input_port(field, 1)
    }

    /// The buttons and the stick held during `field` on controller `port` (1-4).
    pub fn input_port(&self, field: u32, port: u8) -> Result<(u16, (i8, i8))> {
        let (mut held, mut stick) = (0, (0, 0));
        for s in self.step.iter().filter(|s| s.port == port && s.covers(field)) {
            for b in &s.buttons {
                held |= button_bit(b).ok_or_else(|| anyhow!("unknown button {b}"))?;
            }
            if let Some([x, y]) = s.stick {
                stick = (x, y);
            }
        }
        Ok((held, stick))
    }

    /// Controllers plugged in.
    pub fn players(&self) -> usize {
        (self.players as usize).clamp(1, 4)
    }

    /// The pak each controller holds.
    pub fn pak(&self) -> Result<starfruit_core::pak::Pak> {
        use starfruit_core::pak::Pak;
        Ok(match self.pak.as_deref().unwrap_or("none") {
            "none" => Pak::None,
            "controller" => Pak::Controller,
            "rumble" => Pak::Rumble,
            p => return Err(anyhow!("unknown pak {p}")),
        })
    }

    /// Plugs the script's controllers and paks into a machine at power-on.
    pub fn setup(&self, n64: &mut N64) -> Result<()> {
        let pak = self.pak()?;
        for port in 0..4 {
            n64.connect(port, port < self.players());
            if port < self.players() && pak != starfruit_core::pak::Pak::None {
                n64.insert_pak(port, pak);
            }
        }
        Ok(())
    }

    /// The last field any step covers (0 for an empty script).
    pub fn end(&self) -> u32 {
        self.step.iter().map(|s| s.until.unwrap_or(s.at + s.frames)).max().unwrap_or(0)
    }
}

/// Runs fields `start..end` with an input script, calling `each(field_number, n64)` after each one
/// (field numbers start at 1; a machine that has already run `start` fields keeps counting).
/// A run from field 0 first plugs in the script's controllers and paks (`InputScript::setup`).
pub fn run_with_input(n64: &mut N64, script: &InputScript, start: u32, end: u32, mut each: impl FnMut(u32, &mut N64)) -> Result<()> {
    if start == 0 {
        script.setup(n64)?;
    }
    for f in start..end {
        for port in 0..script.players() {
            let (buttons, stick) = script.input_port(f, port as u8 + 1)?;
            n64.set_port(port, buttons, stick);
        }
        n64.run_frame();
        each(f + 1, n64);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steps_hold_buttons_and_the_stick() {
        let s: InputScript = toml::from_str(
            "[[step]]\nat = 10\nbuttons = [\"a\"]\nframes = 2\nevery = 5\nuntil = 21\n\
             [[step]]\nat = 3\nbuttons = [\"START\", \"C-Up\"]\nframes = 2\n\
             [[step]]\nat = 4\nstick = [-80, 40]\nframes = 3\n",
        )
        .unwrap();
        let held: Vec<u32> = (0..30).filter(|&f| s.input(f).unwrap().0 != 0).collect();
        assert_eq!(held, [3, 4, 10, 11, 15, 16, 20]);
        assert_eq!(s.input(3).unwrap(), (1 << 12 | 1 << 3, (0, 0)));
        assert_eq!(s.input(4).unwrap(), (1 << 12 | 1 << 3, (-80, 40)));
        assert_eq!(s.input(6).unwrap(), (0, (-80, 40)));
        assert_eq!(s.input(7).unwrap(), (0, (0, 0)));
        assert_eq!(s.end(), 21);
        let bad: InputScript = toml::from_str("[[step]]\nat = 0\nbuttons = [\"X\"]\n").unwrap();
        assert!(bad.input(0).is_err());
        assert_eq!((s.players(), s.pak().unwrap()), (1, starfruit_core::pak::Pak::None));
    }

    #[test]
    fn steps_drive_their_port() {
        let s: InputScript = toml::from_str(
            "players = 4\npak = \"rumble\"\n             [[step]]\nat = 0\nbuttons = [\"A\"]\n             [[step]]\nat = 0\nport = 3\nbuttons = [\"B\"]\nstick = [10, 20]\n",
        )
        .unwrap();
        assert_eq!(s.input(0).unwrap(), (1 << 15, (0, 0)));
        assert_eq!(s.input_port(0, 3).unwrap(), (1 << 14, (10, 20)));
        assert_eq!(s.input_port(0, 2).unwrap(), (0, (0, 0)));
        assert_eq!((s.players(), s.pak().unwrap()), (4, starfruit_core::pak::Pak::Rumble));
    }

    #[test]
    fn button_bits_are_the_joybus_layout() {
        let all = BUTTONS.iter().fold(0, |m, (_, b)| m | b);
        assert_eq!(all, 0xFF3F, "the two unused bits (and RST) are never set");
        assert_eq!(button_bit("c_right"), Some(1));
        assert_eq!(button_bit("nonsense"), None);
    }
}

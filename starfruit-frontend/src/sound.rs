//! The AI's samples to the frontend's audio: a FIFO of what the AI played, read out at
//! `config::AUDIO_RATE` with linear interpolation, exactly as many frames as the emulated time
//! that passed (`Sound::run`). The count follows the machine's clock, not the AI's buffers: the
//! AI hands a buffer over when it starts, so the FIFO holds up to a buffer ahead and is read
//! evenly. A FIFO that runs dry (before the game starts its audio, or a game that stops the AI)
//! repeats its last frame without moving on; one that grows past [`MAX_BEHIND`] (it cannot while
//! the AI keeps time) drops its oldest frames, so latency never builds up.
//!
//! The frontend then plays each field's frames when the field is shown (`runner::Field::audio`),
//! so the sound follows the presenter's clock; the presenter's audio-clocked pacing
//! (`basket_app::pacing::paced_period`) trims its period by the ring's fill, which keeps the two
//! together over any length of play (`app::tests::audio_holds_the_presenter_clock`).

use std::collections::VecDeque;

/// AI frames the FIFO may hold before the oldest are dropped (a quarter second at 32 kHz).
pub const MAX_BEHIND: usize = 8192;

#[derive(Clone, Debug, Default)]
pub struct Sound {
    fifo: VecDeque<[i16; 2]>,
    /// The read position between `fifo[0]` and `fifo[1]`, 0..1.
    pos: f64,
    /// Output frames owed for emulated time, the fraction carried.
    owed: f64,
    last: [i16; 2],
    /// Frames repeated because the FIFO was dry, and dropped because it was full.
    pub dry: u64,
    pub dropped: u64,
}

impl Sound {
    /// Takes `played` (the AI's frames at `ai_rate` Hz) and appends to `out` the frames for
    /// `secs` of emulated time at `out_rate` Hz.
    pub fn run(&mut self, played: &[[i16; 2]], ai_rate: f64, secs: f64, out_rate: f64, out: &mut Vec<[i16; 2]>) {
        self.fifo.extend(played.iter().copied());
        if self.fifo.len() > MAX_BEHIND {
            let n = self.fifo.len() - MAX_BEHIND;
            self.fifo.drain(..n);
            self.dropped += n as u64;
        }
        self.owed += secs * out_rate;
        let n = self.owed.floor();
        self.owed -= n;
        let step = ai_rate / out_rate;
        for _ in 0..n as usize {
            if self.fifo.len() < 2 {
                self.dry += 1;
                out.push(self.last);
                continue;
            }
            let (a, b) = (self.fifo[0], self.fifo[1]);
            let t = self.pos;
            let s = [0, 1].map(|c| (a[c] as f64 + (b[c] as f64 - a[c] as f64) * t).round() as i16);
            out.push(s);
            self.last = s;
            self.pos += step;
            while self.pos >= 1.0 && self.fifo.len() >= 2 {
                self.fifo.pop_front();
                self.pos -= 1.0;
            }
        }
    }

    /// AI frames waiting.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn behind(&self) -> usize {
        self.fifo.len()
    }

    /// Forget what was queued (a reset or a state load: the AI starts over).
    pub fn clear(&mut self) {
        self.fifo.clear();
        self.pos = 0.0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_count_is_the_emulated_time() {
        let mut s = Sound::default();
        let mut out = Vec::new();
        // 1001 fields of 1/59.94 s at 44.1 kHz with the AI at 32 kHz: no frame lost or added
        let field = 1001.0 / 60_000.0;
        let mut played = 0f64;
        for _ in 0..1001 {
            played += 32_000.0 * field;
            let n = played.floor() as usize;
            played -= n as f64;
            s.run(&vec![[100, -100]; n], 32_000.0, field, 44_100.0, &mut out);
        }
        let want = 1001.0 * field * 44_100.0;
        assert!((out.len() as f64 - want).abs() <= 1.0, "{} vs {want}", out.len());
        assert!(s.behind() < 4, "the FIFO does not drift: {}", s.behind());
        assert!(out[10..].iter().all(|f| *f == [100, -100]));
    }

    #[test]
    fn interpolates_and_holds_when_dry() {
        let mut s = Sound::default();
        let mut out = Vec::new();
        // a ramp at half the output rate: every other output frame is a midpoint
        s.run(&[[0, 0], [100, 200], [200, 400], [300, 600]], 1.0, 6.0, 2.0, &mut out);
        assert_eq!(&out[..6], &[[0, 0], [50, 100], [100, 200], [150, 300], [200, 400], [250, 500]]);
        assert_eq!(&out[6..], &[[250, 500]; 6], "dry: the last frame held");
        assert_eq!(s.dry, 6);
        s.clear();
        assert_eq!(s.behind(), 0);
    }

    #[test]
    fn a_fifo_that_overfills_drops_its_oldest() {
        let mut s = Sound::default();
        let mut out = Vec::new();
        s.run(&vec![[1, 1]; MAX_BEHIND + 100], 32_000.0, 0.0, 44_100.0, &mut out);
        assert_eq!((s.behind(), s.dropped, out.len()), (MAX_BEHIND, 100, 0));
    }
}

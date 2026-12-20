//! The studio's clock: one tempo and beat position that every room's delays,
//! modulation and loop tracks follow.
//!
//! - **Clock out:** MIDI clock (24 ticks a beat) with the exact sample offset of
//!   each tick, so a backend can place them precisely. Start lands on the next
//!   bar, so gear that follows begins in time.
//! - **Follow:** take the tempo from incoming MIDI clock instead, and line the
//!   bar up with the sender's Start.
//! - **Tap:** a footswitch CC taps the tempo, timed on the audio thread.
//!
//! Everything here runs on the audio thread and never allocates.

/// MIDI clock ticks per beat.
pub const PPQN: f64 = 24.0;
pub const CLOCK: u8 = 0xF8;
pub const START: u8 = 0xFA;
pub const CONTINUE: u8 = 0xFB;
pub const STOP: u8 = 0xFC;
/// Most clock events one process call can produce (a long block at a fast tempo).
const MAX_EVENTS: usize = 1024;
/// Incoming ticks used to measure the tempo (two beats).
const WINDOW: usize = 48;

pub struct Clock {
    pub sr: f64,
    pub tempo: f64,
    /// Beat position (quarter notes since the studio started).
    pub beat: f64,
    pub beats_per_bar: f64,
    frames: u64,
    // ---- out
    running: bool,
    /// The next tick to send, counted in ticks from beat 0.
    next_tick: i64,
    start_at: Option<f64>,
    stop_now: bool,
    /// Clock messages for this process call: (sample offset, status byte).
    pub events: Vec<(u32, u8)>,
    // ---- follow
    pub follow: bool,
    ticks: [u64; WINDOW + 1],
    n_ticks: usize,
    last_tick: u64,
    /// Beat the sender's last tick stands for (after a Start).
    ext_beat: Option<f64>,
    // ---- tap
    pub tap_cc: Option<u8>,
    taps: [u64; 4],
    n_taps: usize,
    /// The tempo changed here (tap or follow) and the control side should hear.
    pub tempo_changed: bool,
}

impl Clock {
    pub fn new(sr: f64) -> Self {
        Self {
            sr, tempo: 120.0, beat: 0.0, beats_per_bar: 4.0, frames: 0,
            running: false, next_tick: 0, start_at: None, stop_now: false, events: Vec::with_capacity(MAX_EVENTS),
            follow: false, ticks: [0; WINDOW + 1], n_ticks: 0, last_tick: 0, ext_beat: None,
            tap_cc: None, taps: [0; 4], n_taps: 0, tempo_changed: false,
        }
    }

    pub fn set_tempo(&mut self, bpm: f64) {
        self.tempo = bpm.clamp(20.0, 300.0);
    }

    /// Clock out is running (Start was sent).
    pub fn running(&self) -> bool {
        self.running
    }

    /// Whether incoming clock is arriving and being followed.
    pub fn following(&self) -> bool {
        self.follow && self.n_ticks > 2 && self.frames.saturating_sub(self.last_tick) < (self.sr * 0.5) as u64
    }

    /// Send Start (and then clock) from the next bar.
    pub fn start(&mut self) {
        if !self.running {
            self.start_at = Some((self.beat / self.beats_per_bar).ceil() * self.beats_per_bar);
        }
    }

    pub fn stop(&mut self) {
        self.start_at = None;
        if self.running {
            self.running = false;
            self.stop_now = true;
        }
    }

    /// A MIDI message, arriving in the block that starts now. Returns true if
    /// it was clock or a tap (the rest of the engine can still look at it).
    pub fn midi(&mut self, m: &[u8]) -> bool {
        let at = self.frames;
        match m.first() {
            Some(&CLOCK) => {
                self.tick_in(at);
                true
            }
            Some(&START) | Some(&CONTINUE) if self.follow => {
                // the sender's bar starts now: line ours up with it
                if m[0] == START || self.ext_beat.is_none() {
                    let bar = self.beats_per_bar;
                    let next = (self.beat / bar).ceil() * bar;
                    // jump to the nearest bar line, the way a DAW relocates
                    self.beat = if self.beat - (next - bar) < next - self.beat { next - bar } else { next };
                    // the first tick after Start is beat one; this stands for the one before
                    self.ext_beat = Some(self.beat - 1.0 / PPQN);
                }
                true
            }
            Some(&STOP) => {
                self.ext_beat = None;
                true
            }
            Some(&s) if s & 0xF0 == 0xB0 && m.len() >= 3 && Some(m[1]) == self.tap_cc => {
                if m[2] >= 64 {
                    self.tap(at);
                }
                true
            }
            _ => false,
        }
    }

    fn tick_in(&mut self, at: u64) {
        if !self.follow {
            return;
        }
        if at.saturating_sub(self.last_tick) > (self.sr * 0.5) as u64 {
            self.n_ticks = 0; // the clock stopped for a while: measure afresh
        }
        self.last_tick = at;
        // keep the last WINDOW+1 tick times
        if self.n_ticks < self.ticks.len() {
            self.ticks[self.n_ticks] = at;
            self.n_ticks += 1;
        } else {
            self.ticks.copy_within(1.., 0);
            self.ticks[WINDOW] = at;
        }
        if let Some(b) = self.ext_beat.as_mut() {
            *b += 1.0 / PPQN;
        }
        if self.n_ticks >= 13 {
            // ticks arrive with block timing; averaging over many evens that out
            let span = (self.ticks[self.n_ticks - 1] - self.ticks[0]) as f64;
            let n = (self.n_ticks - 1) as f64;
            if span > 0.0 {
                let bpm = 60.0 * self.sr * n / (span * PPQN);
                let bpm = bpm.clamp(20.0, 300.0);
                // smooth, and settle on 0.1 BPM steps once close
                let t = self.tempo + (bpm - self.tempo) * 0.2;
                let t = if (t - bpm).abs() < 0.3 { (bpm * 10.0).round() / 10.0 } else { t };
                if (t - self.tempo).abs() > 1e-6 {
                    self.tempo = t;
                    self.tempo_changed = true;
                }
            }
        }
    }

    fn tap(&mut self, at: u64) {
        if self.n_taps > 0 && at.saturating_sub(self.taps[self.n_taps - 1]) > (self.sr * 2.0) as u64 {
            self.n_taps = 0;
        }
        if self.n_taps == self.taps.len() {
            self.taps.copy_within(1.., 0);
            self.n_taps -= 1;
        }
        self.taps[self.n_taps] = at;
        self.n_taps += 1;
        if self.n_taps >= 2 && !self.following() {
            let span = (self.taps[self.n_taps - 1] - self.taps[0]) as f64 / (self.n_taps - 1) as f64;
            if span > 0.0 {
                self.tempo = (60.0 * self.sr / span).clamp(30.0, 300.0);
                self.tempo = (self.tempo * 10.0).round() / 10.0;
                self.tempo_changed = true;
            }
        }
    }

    /// Start of a host process call (clears the events).
    pub fn begin(&mut self) {
        self.events.clear();
    }

    /// Run `n` frames starting `off` frames into the host's block: emit clock,
    /// then move the beat on.
    pub fn advance(&mut self, n: usize, off: u32) {
        // while following after a Start, nudge the speed so our beat meets the sender's
        let mut rate = self.tempo;
        if self.following() {
            if let Some(eb) = self.ext_beat {
                let since = (self.frames - self.last_tick) as f64;
                let target = eb + since * self.tempo / 60.0 / self.sr;
                let err = target - self.beat;
                if err.abs() > self.beats_per_bar / 2.0 {
                    self.beat = target; // far off (a missed Start): just jump
                } else {
                    rate *= 1.0 + (err * 0.5).clamp(-0.03, 0.03);
                }
            }
        }
        let bps = rate / 60.0 / self.sr; // beats per frame
        let b0 = self.beat;
        let b1 = b0 + n as f64 * bps;
        // where beat b falls in this block (None: on or after its end, so next block)
        let at = |b: f64| -> Option<u32> {
            let x = ((b - b0) / bps).round().max(0.0);
            (x < n as f64).then(|| off + x as u32)
        };
        if self.stop_now {
            self.stop_now = false;
            self.push(off, STOP);
        }
        if let Some(s) = self.start_at {
            if let Some(o) = at(s.max(b0)).filter(|_| s < b1) {
                self.start_at = None;
                self.running = true;
                self.next_tick = (s * PPQN).round() as i64;
                self.push(o, START);
            }
        }
        if self.running {
            // never fall behind by more than a block's worth (a tempo jump, a stall)
            let first = (b0 * PPQN).ceil() as i64 - 1;
            if self.next_tick < first {
                self.next_tick = first;
            }
            loop {
                let b = self.next_tick as f64 / PPQN;
                let Some(o) = at(b) else { break };
                self.push(o, CLOCK);
                self.next_tick += 1;
            }
        }
        self.beat = b1;
        self.frames += n as u64;
    }

    fn push(&mut self, at: u32, status: u8) {
        if self.events.len() < MAX_EVENTS {
            self.events.push((at, status));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(c: &mut Clock, blocks: usize, n: usize) -> Vec<(u64, u8)> {
        let mut out = vec![];
        for _ in 0..blocks {
            let base = c.frames;
            c.begin();
            c.advance(n, 0);
            out.extend(c.events.iter().map(|(o, s)| (base + *o as u64, *s)));
        }
        out
    }

    #[test]
    fn clock_out_starts_on_the_bar_with_24_ticks_a_beat() {
        let mut c = Clock::new(48000.0);
        c.set_tempo(120.0);
        run(&mut c, 10, 256); // a little way into the first bar
        c.start();
        let ev = run(&mut c, 400, 256); // a bit over two seconds
        let start = ev.iter().find(|e| e.1 == START).expect("start sent");
        // the next bar at 120 BPM: beat 4 = 2 s = 96000 frames
        assert_eq!(start.0, 96000);
        let ticks: Vec<u64> = ev.iter().filter(|e| e.1 == CLOCK).map(|e| e.0).collect();
        assert_eq!(ticks[0], 96000, "the first tick is with Start");
        // 24 ticks a beat: 1000 frames apart at 120 BPM
        for w in ticks.windows(2) {
            assert!((w[1] as i64 - w[0] as i64 - 1000).abs() <= 1, "{w:?}");
        }
        c.stop();
        let ev = run(&mut c, 4, 256);
        assert_eq!(ev[0].1, STOP);
        assert!(ev.iter().all(|e| e.1 != CLOCK));
    }

    #[test]
    fn follows_incoming_clock() {
        let sr = 48000.0;
        let mut c = Clock::new(sr);
        c.follow = true;
        // a sender at 96 BPM: a tick every 1250 frames; we see them at block starts
        let period = 60.0 * sr / (96.0 * PPQN);
        let mut next = 0.0;
        c.midi(&[START]);
        for _ in 0..3000 {
            let start = c.frames as f64;
            while next < start + 256.0 {
                c.midi(&[CLOCK]);
                next += period;
            }
            c.begin();
            c.advance(256, 0);
        }
        assert!((c.tempo - 96.0).abs() < 0.3, "tempo {}", c.tempo);
        assert!(c.following());
        // our beat keeps up with the sender's: about 16 s at 96 BPM
        let theirs = c.frames as f64 / (60.0 * sr / 96.0);
        assert!((c.beat - theirs).abs() < 0.1, "ours {} theirs {theirs}", c.beat);
    }

    #[test]
    fn footswitch_taps_the_tempo() {
        let sr = 48000.0;
        let mut c = Clock::new(sr);
        c.tap_cc = Some(64);
        // taps every 0.6 s (100 BPM), seen at the block they land in
        for i in 0..4 {
            while (c.frames as f64) < i as f64 * 0.6 * sr {
                c.begin();
                c.advance(128, 0);
            }
            c.midi(&[0xB0, 64, 127]);
            c.midi(&[0xB0, 64, 0]); // the release doesn't tap
        }
        assert!((c.tempo - 100.0).abs() < 0.6, "tempo {}", c.tempo);
        assert!(c.tempo_changed);
    }
}

//! Vocal pedals for the Vocals room (they work on anything):
//!
//! - **Vocal strip**: low cut, mud, presence and air, and output level.
//! - **De-esser**: a high shelf that only dips while sibilance is loud.
//! - **Tune**: pitch correction to a key and scale, from natural to robotic.
//! - **Doubler**: two delayed, slightly detuned copies spread left and right.

use crate::dsp::*;
use crate::pedal::{Ctx, ParamSpec, Pedal, Reading};
use crate::pitch::Grain;

// ---------------------------------------------------------------- strip

pub struct VocalStrip {
    sr: f32,
    v: [f32; 5],
    hp: Biquad,
    hp2: Biquad,
    mud: Biquad,
    pres: Biquad,
    air: Biquad,
    level: Smooth,
}

impl VocalStrip {
    pub fn specs() -> Vec<ParamSpec> {
        vec![
            ParamSpec::log_knob("low_cut", "Low cut", 20.0, 300.0, 90.0, "Hz"),
            ParamSpec::knob("mud", "Mud (300 Hz)", -12.0, 6.0, -2.0, "dB"),
            ParamSpec::knob("presence", "Presence (4 kHz)", -6.0, 9.0, 2.0, "dB"),
            ParamSpec::knob("air", "Air (12 kHz)", -6.0, 9.0, 2.0, "dB"),
            ParamSpec::knob("level", "Level", -12.0, 12.0, 0.0, "dB"),
        ]
    }

    pub fn new(sr: f32) -> Self {
        let mut s = Self { sr, v: [90.0, -2.0, 2.0, 2.0, 0.0], hp: Biquad::default(), hp2: Biquad::default(), mud: Biquad::default(), pres: Biquad::default(), air: Biquad::default(), level: Smooth::new(1.0, sr) };
        s.update();
        s
    }

    fn update(&mut self) {
        let sr = self.sr;
        // two stages: a steep 24 dB/octave cut, the usual for vocals
        self.hp.set(Shape::HighPass, self.v[0], 0.54, sr);
        self.hp2.set(Shape::HighPass, self.v[0], 1.31, sr);
        self.mud.set(Shape::Peak(self.v[1]), 300.0, 0.9, sr);
        self.pres.set(Shape::Peak(self.v[2]), 4000.0, 0.8, sr);
        self.air.set(Shape::HighShelf(self.v[3]), 12000.0, 0.7, sr);
        self.level.target = db_to_gain(self.v[4]);
    }
}

impl Pedal for VocalStrip {
    fn process(&mut self, l: &mut [f32], r: &mut [f32], _ctx: &Ctx) {
        let cut = self.v[0] > 21.0;
        for i in 0..l.len() {
            let g = self.level.next();
            for (ch, x) in [(0usize, &mut l[i]), (1, &mut r[i])] {
                let mut y = *x;
                if cut {
                    y = self.hp2.run(ch, self.hp.run(ch, y));
                }
                y = self.air.run(ch, self.pres.run(ch, self.mud.run(ch, y)));
                *x = y * g;
            }
        }
    }
    fn set(&mut self, index: usize, value: f32) {
        if let Some(x) = self.v.get_mut(index) {
            *x = value;
            self.update();
        }
    }
    fn reset(&mut self) {
        for b in [&mut self.hp, &mut self.hp2, &mut self.mud, &mut self.pres, &mut self.air] {
            b.reset();
        }
    }
}

// ---------------------------------------------------------------- de-esser

pub struct DeEsser {
    sr: f32,
    v: [f32; 3],
    side: Biquad,
    shelf: Biquad,
    env: f32,
    gr: f32,
    gr_peak: f32,
    count: usize,
}

impl DeEsser {
    pub fn specs() -> Vec<ParamSpec> {
        vec![
            ParamSpec::log_knob("freq", "Frequency", 3000.0, 10000.0, 6000.0, "Hz"),
            ParamSpec::knob("threshold", "Threshold", -50.0, 0.0, -28.0, "dB"),
            ParamSpec::knob("range", "Range", 0.0, 24.0, 10.0, "dB"),
        ]
    }

    pub fn new(sr: f32) -> Self {
        let mut d = Self { sr, v: [6000.0, -28.0, 10.0], side: Biquad::default(), shelf: Biquad::default(), env: 0.0, gr: 0.0, gr_peak: 0.0, count: 0 };
        d.side.set(Shape::BandPass, 6000.0, 1.2, sr);
        d.shelf.set(Shape::HighShelf(0.0), 6000.0, 0.7, sr);
        d
    }
}

/// Coefficients are worked out again every this many samples while it acts.
const DE_STEP: usize = 16;

impl Pedal for DeEsser {
    fn process(&mut self, l: &mut [f32], r: &mut [f32], _ctx: &Ctx) {
        let att = coef(0.5, self.sr);
        let rel = coef(60.0, self.sr);
        let (freq, thr, range) = (self.v[0], self.v[1], self.v[2]);
        for i in 0..l.len() {
            // listen to the sibilance band
            let s = self.side.run(0, 0.5 * (l[i] + r[i])).abs();
            let c = if s > self.env { att } else { rel };
            self.env = s + c * (self.env - s);
            if self.count == 0 {
                let over = gain_to_db(self.env.max(1e-6)) - thr;
                // about 6:1 above the threshold, never more than the range
                let want = (over * (1.0 - 1.0 / 6.0)).clamp(0.0, range);
                if (want - self.gr).abs() > 0.05 {
                    self.gr = want;
                    self.shelf.set(Shape::HighShelf(-self.gr), freq * 0.8, 0.7, self.sr);
                }
                self.gr_peak = self.gr_peak.max(self.gr);
            }
            self.count = (self.count + 1) % DE_STEP;
            l[i] = self.shelf.run(0, l[i]);
            r[i] = self.shelf.run(1, r[i]);
        }
    }
    fn set(&mut self, index: usize, value: f32) {
        if let Some(x) = self.v.get_mut(index) {
            *x = value;
        }
        if index == 0 {
            self.side.set(Shape::BandPass, value, 1.2, self.sr);
            self.shelf.set(Shape::HighShelf(-self.gr), value * 0.8, 0.7, self.sr);
        }
    }
    fn reset(&mut self) {
        self.side.reset();
        self.shelf.reset();
        self.env = 0.0;
    }
    fn reading(&self) -> Reading {
        Reading { reduction_db: self.gr, activity: (self.gr / 10.0).min(1.0), value: None }
    }
}

// ---------------------------------------------------------------- tune

pub const KEYS: [&str; 12] = ["C", "C♯/D♭", "D", "D♯/E♭", "E", "F", "F♯/G♭", "G", "G♯/A♭", "A", "A♯/B♭", "B"];
pub const SCALES: [&str; 6] = ["Chromatic", "Major", "Minor", "Major pentatonic", "Minor pentatonic", "Blues"];
const SCALE_NOTES: [&[i32]; 6] = [
    &[0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11],
    &[0, 2, 4, 5, 7, 9, 11],
    &[0, 2, 3, 5, 7, 8, 10],
    &[0, 2, 4, 7, 9],
    &[0, 3, 5, 7, 10],
    &[0, 3, 5, 6, 7, 10],
];

/// Analysis runs at a quarter of the sample rate.
const DECIMATE: usize = 4;
/// Samples (at the analysis rate) looked at for each pitch reading.
const WINDOW: usize = 768;
/// A new reading every this many input samples.
const HOP: usize = 512;

pub struct Tune {
    sr: f32,
    v: [f32; 4],
    hist: Vec<f32>,
    hw: usize,
    analysis: Vec<f32>,
    scratch: Vec<f32>,
    lp: Biquad,
    dec: usize,
    since: usize,
    /// The correction wanted and the one applied, in semitones.
    want: f32,
    shift: f32,
    voiced: bool,
    grains: [Grain; 2],
}

impl Tune {
    pub fn specs() -> Vec<ParamSpec> {
        vec![
            ParamSpec::choice("key", "Key", &KEYS, 0),
            ParamSpec::choice("scale", "Scale", &SCALES, 0),
            ParamSpec::knob("speed", "Retune speed", 0.0, 200.0, 25.0, "ms"),
            ParamSpec::knob("amount", "Amount", 0.0, 100.0, 100.0, "%"),
        ]
    }

    pub fn new(sr: f32) -> Self {
        let asr = sr / DECIMATE as f32;
        let mut lp = Biquad::default();
        lp.set(Shape::LowPass, asr * 0.45, 0.7, sr);
        let mut g = [Grain::new(sr, 40.0), Grain::new(sr, 40.0)];
        for x in g.iter_mut() {
            x.win = 0.03 * sr; // short grains: less smear on a voice
        }
        Self {
            sr, v: [0.0, 0.0, 25.0, 100.0], hist: vec![0.0; WINDOW], hw: 0, analysis: vec![0.0; WINDOW],
            scratch: Vec::with_capacity(WINDOW), lp, dec: 0, since: 0, want: 0.0, shift: 0.0, voiced: false, grains: g,
        }
    }

    /// The note (MIDI number, fractional) the scale pulls `midi` to.
    pub fn target(&self, midi: f32) -> f32 {
        let key = self.v[0] as i32;
        let notes = SCALE_NOTES[(self.v[1] as usize).min(SCALE_NOTES.len() - 1)];
        let base = midi.floor() as i32;
        let mut best = midi;
        let mut dist = f32::MAX;
        for n in (base - 2)..=(base + 2) {
            if notes.contains(&(n - key).rem_euclid(12)) {
                let d = (n as f32 - midi).abs();
                if d < dist {
                    dist = d;
                    best = n as f32;
                }
            }
        }
        best
    }

    fn analyse(&mut self) {
        // the window, oldest first
        for i in 0..WINDOW {
            self.analysis[i] = self.hist[(self.hw + i) % WINDOW];
        }
        let asr = self.sr / DECIMATE as f32;
        let level = self.analysis.iter().fold(0.0f32, |m, v| m.max(v.abs()));
        let f = if level > 0.01 { yin(&self.analysis, asr, &mut self.scratch) } else { None };
        match f.filter(|f| (65.0..1100.0).contains(f)) {
            Some(f) => {
                let midi = 69.0 + 12.0 * (f / 440.0).log2();
                self.want = (self.target(midi) - midi) * self.v[3] / 100.0;
                self.voiced = true;
            }
            None => {
                self.want = 0.0;
                self.voiced = false;
            }
        }
    }
}

impl Pedal for Tune {
    fn process(&mut self, l: &mut [f32], r: &mut [f32], _ctx: &Ctx) {
        // retune speed: how fast the correction follows (0 = at once, the hard effect)
        let ms = self.v[2].max(0.1);
        let c = coef(ms, self.sr);
        for i in 0..l.len() {
            let m = self.lp.run(0, 0.5 * (l[i] + r[i]));
            self.dec += 1;
            if self.dec == DECIMATE {
                self.dec = 0;
                self.hist[self.hw] = m;
                self.hw = (self.hw + 1) % WINDOW;
            }
            self.since += 1;
            if self.since >= HOP {
                self.since = 0;
                self.analyse();
            }
            self.shift = self.want + c * (self.shift - self.want);
            let ratio = 2f32.powf(self.shift / 12.0);
            l[i] = self.grains[0].run(l[i], ratio);
            r[i] = self.grains[1].run(r[i], ratio);
        }
    }
    fn set(&mut self, index: usize, value: f32) {
        if let Some(x) = self.v.get_mut(index) {
            *x = value;
        }
    }
    fn reading(&self) -> Reading {
        // the light shows how hard it's pulling
        Reading { reduction_db: 0.0, activity: if self.voiced { (self.shift.abs() * 2.0).min(1.0).max(0.15) } else { 0.0 }, value: Some(self.shift * 100.0) }
    }
    fn latency(&self) -> usize {
        self.grains[0].win as usize / 2
    }
}

// ---------------------------------------------------------------- doubler

const DBL_MAX_MS: f32 = 60.0;

pub struct Doubler {
    sr: f32,
    v: [f32; 4],
    buf: Vec<f32>,
    w: usize,
    grains: [Grain; 2],
    lfo: f32,
}

impl Doubler {
    pub fn specs() -> Vec<ParamSpec> {
        vec![
            ParamSpec::knob("detune", "Detune", 0.0, 30.0, 9.0, "ct"),
            ParamSpec::knob("delay", "Delay", 5.0, 40.0, 16.0, "ms"),
            ParamSpec::knob("width", "Width", 0.0, 100.0, 100.0, "%"),
            ParamSpec::knob("mix", "Mix", 0.0, 100.0, 50.0, "%"),
        ]
    }

    pub fn new(sr: f32) -> Self {
        let n = (DBL_MAX_MS * 0.001 * sr) as usize + 4;
        Self { sr, v: [9.0, 16.0, 100.0, 50.0], buf: vec![0.0; n], w: 0, grains: [Grain::new(sr, 30.0), Grain::new(sr, 30.0)], lfo: 0.0 }
    }

    fn read(&self, d: f32) -> f32 {
        let n = self.buf.len();
        let d = d.clamp(1.0, n as f32 - 2.0);
        let p = self.w as f32 + n as f32 - d;
        let i = p as usize;
        let f = p - i as f32;
        let a = self.buf[i % n];
        a + (self.buf[(i + 1) % n] - a) * f
    }
}

impl Pedal for Doubler {
    fn process(&mut self, l: &mut [f32], r: &mut [f32], _ctx: &Ctx) {
        let cents = self.v[0];
        let base = self.v[1] * 0.001 * self.sr;
        let width = self.v[2] / 100.0;
        let mix = self.v[3] / 100.0;
        let (up, down) = (2f32.powf(cents / 1200.0), 2f32.powf(-cents / 1200.0));
        let inc = 0.37 / self.sr;
        let n = self.buf.len();
        for i in 0..l.len() {
            let x = 0.5 * (l[i] + r[i]);
            self.buf[self.w] = x;
            self.w = (self.w + 1) % n;
            // the two singers drift a little in time, as real takes do
            self.lfo = (self.lfo + inc).fract();
            let wob = (self.lfo * std::f32::consts::TAU).sin() * 0.0015 * self.sr;
            let a = self.grains[0].run(self.read(base + wob), up);
            let b = self.grains[1].run(self.read(base * 1.37 - wob), down);
            // each voice leans to its side by the width
            let (al, ar) = (0.5 + 0.5 * width, 0.5 - 0.5 * width);
            l[i] += mix * (a * al + b * ar);
            r[i] += mix * (a * ar + b * al);
        }
    }
    fn set(&mut self, index: usize, value: f32) {
        if let Some(x) = self.v.get_mut(index) {
            *x = value;
        }
    }
    fn reset(&mut self) {
        self.buf.fill(0.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SR: f32 = 48000.0;

    fn sine(f: f32, amp: f32, secs: f32) -> Vec<f32> {
        (0..(secs * SR) as usize).map(|i| (i as f32 * f * std::f32::consts::TAU / SR).sin() * amp).collect()
    }

    fn run(p: &mut dyn Pedal, x: &[f32]) -> (Vec<f32>, Vec<f32>) {
        let ctx = Ctx::new(SR, 120.0);
        let (mut l, mut r) = (x.to_vec(), x.to_vec());
        for (a, b) in l.chunks_mut(256).zip(r.chunks_mut(256)) {
            p.process(a, b, &ctx);
        }
        (l, r)
    }

    fn rms(x: &[f32]) -> f32 {
        (x.iter().map(|v| v * v).sum::<f32>() / x.len() as f32).sqrt()
    }

    /// Strongest frequency in a stretch (a plain DFT scan, fine for a test).
    fn pitch_of(x: &[f32]) -> f32 {
        let mut best = (0.0, 0.0);
        let mut f = 380.0;
        while f < 500.0 {
            let (mut re, mut im) = (0.0f32, 0.0f32);
            for (i, v) in x.iter().enumerate() {
                let p = i as f32 * f * std::f32::consts::TAU / SR;
                re += v * p.cos();
                im += v * p.sin();
            }
            let m = re * re + im * im;
            if m > best.1 {
                best = (f, m);
            }
            f += 0.5;
        }
        best.0
    }

    #[test]
    fn de_esser_dips_sibilance_not_the_voice() {
        let mut d = DeEsser::new(SR);
        let (s, _) = run(&mut d, &sine(7000.0, 0.5, 0.5));
        let mut d = DeEsser::new(SR);
        let (v, _) = run(&mut d, &sine(400.0, 0.5, 0.5));
        let tail = |x: &[f32]| rms(&x[x.len() / 2..]);
        assert!(tail(&s) < 0.5 * 0.707 * 0.6, "7 kHz is dipped: {}", tail(&s));
        assert!((tail(&v) - 0.5 * 0.707).abs() < 0.03, "400 Hz passes: {}", tail(&v));
    }

    #[test]
    fn tune_pulls_a_sharp_note_to_a() {
        let mut t = Tune::new(SR);
        t.set(2, 5.0); // fast retune
        // 452 Hz is about 47 cents sharp of A 440
        let (out, _) = run(&mut t, &sine(452.0, 0.4, 1.5));
        let got = pitch_of(&out[(1.0 * SR) as usize..(1.5 * SR) as usize]);
        assert!((got - 440.0).abs() < 3.0, "corrected to {got} Hz");
        // amount 0: left alone
        let mut t = Tune::new(SR);
        t.set(3, 0.0);
        let (out, _) = run(&mut t, &sine(452.0, 0.4, 1.5));
        let got = pitch_of(&out[(1.0 * SR) as usize..(1.5 * SR) as usize]);
        assert!((got - 452.0).abs() < 3.0, "left at {got} Hz");
    }

    #[test]
    fn tune_follows_the_scale() {
        let mut t = Tune::new(SR);
        t.set(0, 0.0); // C
        t.set(1, 1.0); // major: no C#
        // C#4 (61) goes to C or D
        let to = t.target(61.2);
        assert!(to == 60.0 || to == 62.0, "{to}");
        assert_eq!(t.target(64.3), 64.0);
        t.set(1, 0.0);
        assert_eq!(t.target(61.2), 61.0);
    }

    #[test]
    fn doubler_widens_a_mono_voice() {
        let mut d = Doubler::new(SR);
        let x = sine(300.0, 0.3, 0.5);
        let (l, r) = run(&mut d, &x);
        let diff: Vec<f32> = l.iter().zip(&r).map(|(a, b)| a - b).collect();
        assert!(rms(&diff[12000..]) > 0.02, "left and right differ");
        assert!(l.iter().chain(&r).all(|v| v.is_finite()));
    }

    #[test]
    fn strip_cuts_rumble() {
        let mut s = VocalStrip::new(SR);
        let (lo, _) = run(&mut s, &sine(35.0, 0.5, 0.5));
        let mut s = VocalStrip::new(SR);
        let (mid, _) = run(&mut s, &sine(1000.0, 0.5, 0.5));
        assert!(rms(&lo[12000..]) < 0.05, "35 Hz cut: {}", rms(&lo[12000..]));
        assert!(rms(&mid[12000..]) > 0.3);
    }
}

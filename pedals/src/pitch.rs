//! Pitch pedals: shifter, whammy-style bend, intelligent (diatonic) harmonizer,
//! octaver and detune/doubler. They share a granular pitch shifter; the
//! harmonizer also tracks the note you play to pick in-key intervals.

use crate::dsp::*;
use crate::pedal::{Ctx, ParamSpec, Pedal, Reading};
use std::f32::consts::PI;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum PitchKind {
    Shifter,
    Whammy,
    Harmonizer,
    Octaver,
    Detune,
}

impl PitchKind {
    pub const ALL: [PitchKind; 5] = [PitchKind::Shifter, PitchKind::Whammy, PitchKind::Harmonizer, PitchKind::Octaver, PitchKind::Detune];
    pub fn id(self) -> &'static str {
        match self {
            PitchKind::Shifter => "pitch_shifter",
            PitchKind::Whammy => "whammy",
            PitchKind::Harmonizer => "harmonizer",
            PitchKind::Octaver => "octaver",
            PitchKind::Detune => "detune",
        }
    }
    pub fn name(self) -> &'static str {
        match self {
            PitchKind::Shifter => "Pitch shifter",
            PitchKind::Whammy => "Pitch bend (whammy)",
            PitchKind::Harmonizer => "Harmonizer",
            PitchKind::Octaver => "Octaver",
            PitchKind::Detune => "Detune / doubler",
        }
    }
}

pub const KEYS: [&str; 12] = ["C", "C#", "D", "Eb", "E", "F", "F#", "G", "Ab", "A", "Bb", "B"];
pub const SCALES: [&str; 7] = ["Major", "Natural minor", "Dorian", "Mixolydian", "Harmonic minor", "Minor pentatonic", "Blues"];
const SCALE_STEPS: [&[i32]; 7] = [
    &[0, 2, 4, 5, 7, 9, 11],
    &[0, 2, 3, 5, 7, 8, 10],
    &[0, 2, 3, 5, 7, 9, 10],
    &[0, 2, 4, 5, 7, 9, 10],
    &[0, 2, 3, 5, 7, 8, 11],
    &[0, 3, 5, 7, 10],
    &[0, 3, 5, 6, 7, 10],
];
pub const INTERVALS: [&str; 15] = [
    "Off", "Octave down", "6th down", "5th down", "4th down", "3rd down", "2nd down", "Unison",
    "2nd up", "3rd up", "4th up", "5th up", "6th up", "7th up", "Octave up",
];
/// Scale degrees for each interval choice (None = off).
const INTERVAL_DEG: [Option<i32>; 15] = [None, Some(-7), Some(-5), Some(-4), Some(-3), Some(-2), Some(-1), Some(0), Some(1), Some(2), Some(3), Some(4), Some(5), Some(6), Some(7)];
const WHAMMY: [(&str, f32); 10] = [
    ("2 octaves up", 24.0), ("Octave up", 12.0), ("5th up", 7.0), ("4th up", 5.0), ("Whole step up", 2.0),
    ("Whole step down", -2.0), ("4th down", -5.0), ("Octave down", -12.0), ("2 octaves down", -24.0), ("Dive bomb", -36.0),
];

pub fn specs(k: PitchKind) -> Vec<ParamSpec> {
    match k {
        PitchKind::Shifter => vec![
            ParamSpec::knob("semitones", "Semitones", -24.0, 24.0, 12.0, "st"),
            ParamSpec::knob("fine", "Fine", -50.0, 50.0, 0.0, "cents"),
            ParamSpec::knob("mix", "Mix", 0.0, 100.0, 50.0, "%"),
            ParamSpec::log_knob("window", "Grain (tracking)", 15.0, 120.0, 45.0, "ms"),
        ],
        PitchKind::Whammy => vec![
            ParamSpec::knob("position", "Position (expression)", 0.0, 1.0, 0.0, ""),
            ParamSpec::choice("target", "Toe interval", &WHAMMY.map(|w| w.0), 1),
            ParamSpec::switch("blend", "Keep dry (harmony)", false),
            ParamSpec::knob("mix", "Mix", 0.0, 100.0, 100.0, "%"),
        ],
        PitchKind::Harmonizer => vec![
            ParamSpec::choice("key", "Key", &KEYS, 9),
            ParamSpec::choice("scale", "Scale", &SCALES, 5),
            ParamSpec::choice("voice1", "Voice 1", &INTERVALS, 9),
            ParamSpec::choice("voice2", "Voice 2", &INTERVALS, 0),
            ParamSpec::knob("level1", "Voice 1 level", 0.0, 100.0, 70.0, "%"),
            ParamSpec::knob("level2", "Voice 2 level", 0.0, 100.0, 60.0, "%"),
            ParamSpec::knob("dry", "Dry level", 0.0, 100.0, 100.0, "%"),
            ParamSpec::knob("pan", "Spread", 0.0, 100.0, 60.0, "%"),
        ],
        PitchKind::Octaver => vec![
            ParamSpec::knob("sub2", "2 octaves down", 0.0, 100.0, 0.0, "%"),
            ParamSpec::knob("sub1", "Octave down", 0.0, 100.0, 70.0, "%"),
            ParamSpec::knob("up", "Octave up", 0.0, 100.0, 0.0, "%"),
            ParamSpec::knob("dry", "Dry", 0.0, 100.0, 80.0, "%"),
            ParamSpec::choice("style", "Style", &["Polyphonic (clean)", "Analog (tracking)"], 0),
            ParamSpec::log_knob("tone", "Sub tone", 150.0, 2000.0, 500.0, "Hz"),
        ],
        PitchKind::Detune => vec![
            ParamSpec::knob("cents", "Detune", 0.0, 50.0, 9.0, "cents"),
            ParamSpec::knob("delay", "Delay", 0.0, 40.0, 12.0, "ms"),
            ParamSpec::knob("mix", "Mix", 0.0, 100.0, 50.0, "%"),
            ParamSpec::knob("width", "Stereo width", 0.0, 100.0, 100.0, "%"),
        ],
    }
}

/// Two crossfaded read heads through a delay line.
pub struct Grain {
    buf: Vec<f32>,
    w: usize,
    phase: f32,
    pub win: f32,
    extra: f32,
}

impl Grain {
    pub fn new(sr: f32, max_ms: f32) -> Self {
        let n = (max_ms * 0.001 * sr * 2.0) as usize + (0.05 * sr) as usize + 8;
        Self { buf: vec![0.0; n], w: 0, phase: 0.0, win: 0.045 * sr, extra: 0.0 }
    }
    fn tap(&self, d: f32) -> f32 {
        let n = self.buf.len();
        let d = d.clamp(1.0, n as f32 - 3.0);
        let pos = self.w as f32 + n as f32 - d;
        let i = pos as usize;
        let f = pos - i as f32;
        self.buf[i % n] + (self.buf[(i + 1) % n] - self.buf[i % n]) * f
    }
    #[inline]
    pub fn run(&mut self, x: f32, ratio: f32) -> f32 {
        let n = self.buf.len();
        self.buf[self.w] = x;
        self.w = (self.w + 1) % n;
        self.phase = (self.phase + (1.0 - ratio) / self.win).rem_euclid(1.0);
        let mut y = 0.0;
        for k in 0..2 {
            let p = (self.phase + 0.5 * k as f32).rem_euclid(1.0);
            y += self.tap(1.0 + self.extra + p * self.win) * (PI * p).sin();
        }
        y * 0.707
    }
}

pub struct Pitch {
    k: PitchKind,
    sr: f32,
    v: [f32; 8],
    g: [Grain; 4],
    track: Vec<f32>,
    track_w: usize,
    decim: usize,
    acc: f32,
    acc_n: usize,
    scratch: Vec<f32>,
    since: usize,
    note: Option<i32>,
    ratio1: Smooth,
    ratio2: Smooth,
    bend: Smooth,
    // octaver (analog): flip-flop dividers on a squared-up signal
    lp: Biquad,
    sub_lp: Biquad,
    flip1: f32,
    flip2: f32,
    prev: f32,
    env: f32,
}

impl Pitch {
    pub fn new(sr: f32, k: PitchKind) -> Self {
        let mut p = Self {
            k,
            sr,
            v: [0.0; 8],
            g: [Grain::new(sr, 120.0), Grain::new(sr, 120.0), Grain::new(sr, 120.0), Grain::new(sr, 120.0)],
            track: vec![0.0; 1024],
            track_w: 0,
            decim: ((sr / 12000.0).round() as usize).max(1),
            acc: 0.0,
            acc_n: 0,
            scratch: Vec::with_capacity(1024),
            since: 0,
            note: None,
            ratio1: Smooth::with_ms(1.0, sr, 20.0),
            ratio2: Smooth::with_ms(1.0, sr, 20.0),
            bend: Smooth::with_ms(0.0, sr, 15.0),
            lp: Biquad::default(),
            sub_lp: Biquad::default(),
            flip1: 1.0,
            flip2: 1.0,
            prev: 0.0,
            env: 0.0,
        };
        p.lp.set(Shape::LowPass, 700.0, 0.707, sr);
        for (i, s) in specs(k).iter().enumerate() {
            p.set(i, s.default);
        }
        p.ratio1.snap();
        p.ratio2.snap();
        p.bend.snap();
        p
    }

    /// Semitones for scale-degree `deg` above (or below) the played MIDI note.
    fn diatonic(&self, note: i32, deg: i32) -> f32 {
        let key = self.v[0] as i32;
        let steps = SCALE_STEPS[(self.v[1] as usize).min(SCALE_STEPS.len() - 1)];
        let len = steps.len() as i32;
        let rel = (note - key).rem_euclid(12);
        // nearest scale degree at or below the played note
        let mut idx = 0;
        for (i, s) in steps.iter().enumerate() {
            if *s <= rel {
                idx = i as i32;
            }
        }
        // a 7-note "octave" is 7 degrees; pentatonic/blues scale the degree count
        let deg = if len == 7 { deg } else { (deg as f32 * len as f32 / 7.0).round() as i32 };
        let t = idx + deg;
        let oct = t.div_euclid(len);
        let target = steps[t.rem_euclid(len) as usize] + 12 * oct;
        (target - steps[idx as usize]) as f32
    }
}

impl Pedal for Pitch {
    fn process(&mut self, l: &mut [f32], r: &mut [f32], _ctx: &Ctx) {
        let st = |s: f32| 2f32.powf(s / 12.0);
        for i in 0..l.len() {
            let x = 0.5 * (l[i] + r[i]);
            match self.k {
                PitchKind::Shifter => {
                    let ratio = st(self.v[0] + self.v[1] / 100.0);
                    let mix = self.v[2] / 100.0;
                    let y = self.g[0].run(x, ratio);
                    l[i] = l[i] * (1.0 - mix) + y * mix;
                    r[i] = r[i] * (1.0 - mix) + y * mix;
                }
                PitchKind::Whammy => {
                    let target = WHAMMY[(self.v[1] as usize).min(WHAMMY.len() - 1)].1;
                    let b = self.bend.next();
                    let y = self.g[0].run(x, st(target * b));
                    let mix = self.v[3] / 100.0;
                    let wet = if self.v[2] >= 0.5 { 0.6 * x + 0.6 * y } else { y };
                    l[i] = l[i] * (1.0 - mix) + wet * mix;
                    r[i] = r[i] * (1.0 - mix) + wet * mix;
                }
                PitchKind::Harmonizer => {
                    // track the played note on a decimated copy
                    self.acc += x;
                    self.acc_n += 1;
                    if self.acc_n == self.decim {
                        self.track[self.track_w] = self.acc / self.decim as f32;
                        self.track_w = (self.track_w + 1) % self.track.len();
                        self.acc = 0.0;
                        self.acc_n = 0;
                        self.since += 1;
                        if self.since >= 256 {
                            self.since = 0;
                            let n = self.track.len();
                            let w = self.track_w;
                            self.track.rotate_left(w);
                            let hz = yin(&self.track, self.sr / self.decim as f32, &mut self.scratch);
                            self.track.rotate_right(w);
                            let _ = n;
                            if let Some(hz) = hz {
                                self.note = Some((69.0 + 12.0 * (hz / 440.0).log2()).round() as i32);
                            }
                            if let Some(note) = self.note {
                                for (vi, rs) in [(2usize, 0usize), (3, 1)] {
                                    if let Some(deg) = INTERVAL_DEG[(self.v[vi] as usize).min(14)] {
                                        let semis = self.diatonic(note, deg);
                                        let target = st(semis);
                                        if rs == 0 { self.ratio1.target = target } else { self.ratio2.target = target }
                                    }
                                }
                            }
                        }
                    }
                    let v1 = INTERVAL_DEG[(self.v[2] as usize).min(14)].is_some();
                    let v2 = INTERVAL_DEG[(self.v[3] as usize).min(14)].is_some();
                    let r1 = self.ratio1.next();
                    let r2 = self.ratio2.next();
                    let y1 = if v1 { self.g[0].run(x, r1) * self.v[4] / 100.0 } else { 0.0 };
                    let y2 = if v2 { self.g[1].run(x, r2) * self.v[5] / 100.0 } else { 0.0 };
                    let dry = self.v[6] / 100.0;
                    let spread = self.v[7] / 100.0;
                    l[i] = l[i] * dry + y1 * (1.0 - 0.5 * spread) + y2 * (0.5 + 0.5 * spread) * 0.8;
                    r[i] = r[i] * dry + y1 * (0.5 + 0.5 * spread) + y2 * (1.0 - 0.5 * spread) * 0.8;
                }
                PitchKind::Octaver => {
                    let (s2, s1, up, dry) = (self.v[0] / 100.0, self.v[1] / 100.0, self.v[2] / 100.0, self.v[3] / 100.0);
                    let (sub1, sub2, upv);
                    if self.v[4] < 0.5 {
                        sub1 = self.g[0].run(x, 0.5);
                        sub2 = if s2 > 0.0 { self.g[1].run(x, 0.25) } else { 0.0 };
                        upv = if up > 0.0 { self.g[2].run(x, 2.0) } else { 0.0 };
                    } else {
                        // analog: square the signal, divide with flip-flops, shape with the envelope
                        let f = self.lp.run(0, x);
                        self.env = self.env * 0.999 + f.abs() * 0.001;
                        if self.prev <= 0.0 && f > 0.0 {
                            self.flip1 = -self.flip1;
                            if self.flip1 > 0.0 {
                                self.flip2 = -self.flip2;
                            }
                        }
                        self.prev = f;
                        sub1 = self.sub_lp.run(0, self.flip1 * self.env * 3.0);
                        sub2 = self.sub_lp.run(1, self.flip2 * self.env * 3.0);
                        upv = x.abs() * 1.5 - self.env;
                    }
                    let y = sub1 * s1 + sub2 * s2 + upv * up;
                    l[i] = l[i] * dry + y;
                    r[i] = r[i] * dry + y;
                }
                PitchKind::Detune => {
                    let c = self.v[0] / 100.0;
                    let mix = self.v[2] / 100.0;
                    let width = self.v[3] / 100.0;
                    let a = self.g[0].run(x, st(c));
                    let b = self.g[1].run(x, st(-c));
                    let wl = a * (0.5 + 0.5 * width) + b * (0.5 - 0.5 * width);
                    let wr = b * (0.5 + 0.5 * width) + a * (0.5 - 0.5 * width);
                    l[i] = l[i] * (1.0 - mix * 0.5) + wl * mix;
                    r[i] = r[i] * (1.0 - mix * 0.5) + wr * mix;
                }
            }
        }
    }
    fn set(&mut self, index: usize, v: f32) {
        if index < 8 {
            self.v[index] = v;
        }
        match (self.k, index) {
            (PitchKind::Shifter, 3) => self.g[0].win = v * 0.001 * self.sr,
            (PitchKind::Whammy, 0) => self.bend.target = v,
            (PitchKind::Octaver, 5) => {
                self.sub_lp.set(Shape::LowPass, v, 0.707, self.sr);
            }
            (PitchKind::Detune, 1) => {
                for g in self.g.iter_mut() {
                    g.extra = v * 0.001 * self.sr;
                }
            }
            _ => {}
        }
        if self.k == PitchKind::Detune {
            for g in self.g.iter_mut() {
                g.win = 0.03 * self.sr;
            }
        }
    }
    fn reading(&self) -> Reading {
        Reading { value: None, reduction_db: 0.0, activity: self.note.map(|n| (n.rem_euclid(12)) as f32 / 11.0).unwrap_or(0.0) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn freq_of(x: &[f32], sr: f32) -> f32 {
        let mut s = vec![];
        yin(x, sr, &mut s).unwrap_or(0.0)
    }

    #[test]
    fn shifter_moves_an_octave() {
        let sr = 48000.0;
        let ctx = Ctx::new(sr, 120.0);
        let mut p = Pitch::new(sr, PitchKind::Shifter);
        p.set(2, 100.0);
        let mut l: Vec<f32> = (0..48000).map(|i| (2.0 * PI * 220.0 * i as f32 / sr).sin() * 0.5).collect();
        let mut r = l.clone();
        p.process(&mut l, &mut r, &ctx);
        let got = freq_of(&l[30000..34096], sr);
        assert!((got - 440.0).abs() < 12.0, "{got}");
    }

    #[test]
    fn harmonizer_picks_in_key_thirds() {
        let sr = 48000.0;
        let mut p = Pitch::new(sr, PitchKind::Harmonizer);
        p.set(0, 7.0); // G
        p.set(1, 0.0); // major
        // a third above G in G major is B (4 semitones); above A it's C (3)
        assert_eq!(p.diatonic(67, 2), 4.0);
        assert_eq!(p.diatonic(69, 2), 3.0);
        assert_eq!(p.diatonic(67, 7), 12.0);
        assert_eq!(p.diatonic(67, -3), -5.0);
    }
}

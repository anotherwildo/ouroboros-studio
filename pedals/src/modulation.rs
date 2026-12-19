//! Modulation pedals: chorus, dimension chorus, flanger, through-zero flanger,
//! phaser, uni-vibe, vibrato, tremolo, harmonic tremolo, rotary speaker,
//! auto-pan and ring modulator. All share one LFO with shapes and tempo sync.

use crate::dsp::*;
use crate::pedal::{Ctx, ParamSpec, Pedal, Reading};
use std::f32::consts::PI;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ModKind {
    Chorus,
    Dimension,
    Flanger,
    TzFlanger,
    Phaser,
    UniVibe,
    Vibrato,
    Tremolo,
    HarmonicTrem,
    Rotary,
    AutoPan,
    RingMod,
}

impl ModKind {
    pub const ALL: [ModKind; 12] = [
        ModKind::Chorus, ModKind::Dimension, ModKind::Flanger, ModKind::TzFlanger, ModKind::Phaser, ModKind::UniVibe,
        ModKind::Vibrato, ModKind::Tremolo, ModKind::HarmonicTrem, ModKind::Rotary, ModKind::AutoPan, ModKind::RingMod,
    ];
    pub fn id(self) -> &'static str {
        match self {
            ModKind::Chorus => "chorus",
            ModKind::Dimension => "dimension",
            ModKind::Flanger => "flanger",
            ModKind::TzFlanger => "tz_flanger",
            ModKind::Phaser => "phaser",
            ModKind::UniVibe => "univibe",
            ModKind::Vibrato => "vibrato",
            ModKind::Tremolo => "tremolo",
            ModKind::HarmonicTrem => "harmonic_tremolo",
            ModKind::Rotary => "rotary",
            ModKind::AutoPan => "autopan",
            ModKind::RingMod => "ring_mod",
        }
    }
    pub fn name(self) -> &'static str {
        match self {
            ModKind::Chorus => "Chorus",
            ModKind::Dimension => "Dimension chorus",
            ModKind::Flanger => "Flanger",
            ModKind::TzFlanger => "Through-zero flanger",
            ModKind::Phaser => "Phaser",
            ModKind::UniVibe => "Uni-vibe",
            ModKind::Vibrato => "Vibrato",
            ModKind::Tremolo => "Tremolo",
            ModKind::HarmonicTrem => "Harmonic tremolo",
            ModKind::Rotary => "Rotary speaker",
            ModKind::AutoPan => "Auto-pan",
            ModKind::RingMod => "Ring modulator",
        }
    }
}

pub const SHAPES: [&str; 6] = ["Sine", "Triangle", "Square", "Saw up", "Saw down", "Random"];
const SYNC: [&str; 8] = ["Free", "1 bar", "1/2", "1/4", "1/8", "1/8 triplet", "1/16", "2 bars"];
const SYNC_BEATS: [f64; 8] = [0.0, 4.0, 2.0, 1.0, 0.5, 1.0 / 3.0, 0.25, 8.0];

pub fn specs(kind: ModKind) -> Vec<ParamSpec> {
    use ModKind::*;
    let mut v = vec![
        ParamSpec::log_knob("rate", if kind == RingMod { "Frequency" } else if kind == Rotary { "Slow speed" } else { "Rate" }, if kind == RingMod { 20.0 } else { 0.05 }, if kind == RingMod { 2000.0 } else { 12.0 }, match kind { RingMod => 220.0, Rotary => 0.8, Tremolo | HarmonicTrem | AutoPan => 4.0, Vibrato => 5.0, _ => 0.6 }, "Hz"),
        ParamSpec::knob("depth", "Depth", 0.0, 100.0, 60.0, "%"),
        ParamSpec::choice("shape", "Wave", &SHAPES, if kind == Tremolo { 0 } else { 0 }),
        ParamSpec::choice("sync", "Sync", &SYNC, 0),
        ParamSpec::knob("mix", "Mix", 0.0, 100.0, match kind { Vibrato | Tremolo | HarmonicTrem | AutoPan | Rotary | RingMod => 100.0, _ => 50.0 }, "%"),
    ];
    match kind {
        Chorus | Dimension => {
            v.push(ParamSpec::choice("voices", "Voices", &["1", "2", "3", "4"], if kind == Dimension { 1 } else { 2 }));
            v.push(ParamSpec::knob("tone", "Tone", 0.0, 10.0, 7.0, ""));
            v.push(ParamSpec::knob("width", "Stereo width", 0.0, 100.0, 80.0, "%"));
        }
        Flanger | TzFlanger => {
            v.push(ParamSpec::knob("feedback", "Regen", -95.0, 95.0, 50.0, "%"));
            v.push(ParamSpec::log_knob("manual", "Manual", 0.1, 10.0, 1.5, "ms"));
            v.push(ParamSpec::knob("width", "Stereo width", 0.0, 100.0, 50.0, "%"));
        }
        Phaser => {
            v.push(ParamSpec::choice("stages", "Stages", &["4", "6", "8", "12"], 0));
            v.push(ParamSpec::knob("feedback", "Resonance", 0.0, 95.0, 40.0, "%"));
            v.push(ParamSpec::log_knob("manual", "Centre", 100.0, 4000.0, 700.0, "Hz"));
        }
        UniVibe => {
            v.push(ParamSpec::choice("mode", "Mode", &["Chorus", "Vibrato"], 0));
            v.push(ParamSpec::knob("intensity", "Intensity", 0.0, 10.0, 7.0, ""));
        }
        Tremolo | HarmonicTrem | AutoPan => {
            v.push(ParamSpec::knob("smooth", "Smoothing", 0.0, 100.0, 20.0, "%"));
        }
        Rotary => {
            v.push(ParamSpec::choice("speed", "Speed", &["Slow (chorale)", "Fast (tremolo)", "Brake"], 0));
            v.push(ParamSpec::log_knob("fast", "Fast speed", 3.0, 9.0, 6.5, "Hz"));
            v.push(ParamSpec::knob("drive", "Drive", 0.0, 10.0, 2.0, ""));
            v.push(ParamSpec::knob("balance", "Horn / drum", 0.0, 100.0, 60.0, "%"));
        }
        RingMod => {
            v.push(ParamSpec::knob("tracking", "Follow pitch envelope", 0.0, 100.0, 0.0, "%"));
        }
        Vibrato => {}
    }
    v
}

struct Lfo {
    phase: f32,
    rand_now: f32,
    rand_prev: f32,
    seed: u32,
}

impl Lfo {
    fn tick(&mut self, inc: f32, shape: usize) -> f32 {
        self.phase += inc;
        if self.phase >= 1.0 {
            self.phase -= 1.0;
            self.rand_prev = self.rand_now;
            self.seed ^= self.seed << 13;
            self.seed ^= self.seed >> 17;
            self.seed ^= self.seed << 5;
            self.rand_now = self.seed as f32 / u32::MAX as f32;
        }
        Self::at(self.phase, shape, self.rand_prev, self.rand_now)
    }
    /// Unipolar 0..1.
    fn at(p: f32, shape: usize, a: f32, b: f32) -> f32 {
        match shape {
            1 => 1.0 - (2.0 * p - 1.0).abs(),
            2 => if p < 0.5 { 1.0 } else { 0.0 },
            3 => p,
            4 => 1.0 - p,
            5 => a + (b - a) * (0.5 - 0.5 * (PI * p).cos()),
            _ => 0.5 - 0.5 * (2.0 * PI * p).cos(),
        }
    }
}

struct Line {
    buf: Vec<f32>,
    w: usize,
}

impl Line {
    fn new(n: usize) -> Self {
        Self { buf: vec![0.0; n], w: 0 }
    }
    fn push(&mut self, x: f32) {
        self.buf[self.w] = x;
        self.w = (self.w + 1) % self.buf.len();
    }
    fn tap(&self, d: f32) -> f32 {
        let n = self.buf.len();
        let d = d.clamp(1.0, n as f32 - 2.0);
        let pos = self.w as f32 + n as f32 - d;
        let i = pos as usize;
        let f = pos - i as f32;
        self.buf[i % n] + (self.buf[(i + 1) % n] - self.buf[i % n]) * f
    }
}

pub struct Modulation {
    kind: ModKind,
    sr: f32,
    v: Vec<f32>,
    lfo: Lfo,
    lines: [Line; 2],
    fb: [f32; 2],
    ap: [[f32; 12]; 2],
    xover: Biquad,
    tone: Biquad,
    smooth: [f32; 2],
    rot_speed: f32,
    horn: f32,
    drum: f32,
    carrier: f32,
    env: f32,
    now: f32,
}

impl Modulation {
    pub fn new(sr: f32, kind: ModKind) -> Self {
        let n = (0.05 * sr) as usize;
        let sp = specs(kind);
        let mut m = Self {
            kind,
            sr,
            v: sp.iter().map(|s| s.default).collect(),
            lfo: Lfo { phase: 0.0, rand_now: 0.5, rand_prev: 0.5, seed: 0x9e37_79b9 },
            lines: [Line::new(n), Line::new(n)],
            fb: [0.0; 2],
            ap: [[0.0; 12]; 2],
            xover: Biquad::default(),
            tone: Biquad::default(),
            smooth: [1.0; 2],
            rot_speed: 0.8,
            horn: 0.0,
            drum: 0.0,
            carrier: 0.0,
            env: 0.0,
            now: 0.0,
        };
        m.xover.set(Shape::LowPass, 800.0, 0.707, sr);
        for (i, s) in sp.iter().enumerate() {
            m.set(i, s.default);
        }
        m
    }
    fn p(&self, i: usize) -> f32 {
        self.v.get(i).copied().unwrap_or(0.0)
    }
}

impl Pedal for Modulation {
    fn process(&mut self, l: &mut [f32], r: &mut [f32], ctx: &Ctx) {
        use ModKind::*;
        let sr = self.sr;
        let sync = self.p(3) as usize;
        let rate = if sync > 0 && self.kind != RingMod { (ctx.tempo / 60.0 / SYNC_BEATS[sync]) as f32 } else { self.p(0) };
        let depth = self.p(1) / 100.0;
        let shape = self.p(2) as usize;
        let mix = self.p(4) / 100.0;
        let inc = rate / sr;
        let ms = sr * 0.001;
        for i in 0..l.len() {
            let x = [l[i], r[i]];
            let mut y = x;
            match self.kind {
                Chorus | Dimension => {
                    let voices = self.p(5) as usize + 1;
                    let width = self.p(7) / 100.0;
                    let u = self.lfo.tick(inc, shape);
                    self.now = u;
                    for c in 0..2 {
                        self.lines[c].push(x[c]);
                        let mut acc = 0.0;
                        for k in 0..voices {
                            let off = k as f32 / voices as f32 + if c == 1 { 0.25 * width } else { 0.0 };
                            let ph = (self.lfo.phase + off) % 1.0;
                            let m = Lfo::at(ph, shape, 0.3, 0.7);
                            let base = if self.kind == Dimension { 6.0 + k as f32 * 2.5 } else { 9.0 + k as f32 * 3.0 };
                            acc += self.lines[c].tap((base + m * depth * 6.0) * ms);
                        }
                        let wet = self.tone.run(c, acc / voices as f32);
                        // Dimension: the wet of one side goes out of phase on the other
                        y[c] = if self.kind == Dimension { x[c] + wet * if c == 0 { 1.0 } else { -1.0 } * width * mix } else { x[c] * (1.0 - mix) + wet * mix * 1.4 };
                    }
                    if self.kind != Dimension {
                        y = [y[0], y[1]];
                    }
                }
                Flanger | TzFlanger => {
                    let fbk = self.p(5) / 100.0;
                    let manual = self.p(6);
                    let width = self.p(7) / 100.0;
                    let u = self.lfo.tick(inc, shape);
                    self.now = u;
                    for c in 0..2 {
                        let uc = if c == 1 { Lfo::at((self.lfo.phase + 0.25 * width) % 1.0, shape, 0.3, 0.7) } else { u };
                        let d = (0.05 + manual * (1.0 - depth) + manual * depth * uc * 2.0) * ms;
                        self.lines[c].push(x[c] + self.fb[c] * fbk);
                        let wet = self.lines[c].tap(d.max(1.0));
                        self.fb[c] = wet.tanh();
                        y[c] = if self.kind == TzFlanger {
                            // a fixed reference delay against a swept one: passes through zero
                            let reference = self.lines[c].tap(manual * ms);
                            (reference - wet * mix) * 0.7
                        } else {
                            x[c] * (1.0 - mix * 0.5) + wet * mix * 0.7
                        };
                    }
                }
                Phaser => {
                    let stages = [4, 6, 8, 12][self.p(5) as usize];
                    let fbk = self.p(6) / 100.0;
                    let centre = self.p(7);
                    let u = self.lfo.tick(inc, shape);
                    self.now = u;
                    for c in 0..2 {
                        let uc = if c == 1 { 1.0 - u } else { u };
                        let f = centre * (2.0f32).powf((uc - 0.5) * 4.0 * depth);
                        let t = (PI * f.min(sr * 0.45) / sr).tan();
                        let a = (t - 1.0) / (t + 1.0);
                        let mut s = x[c] + self.fb[c] * fbk;
                        for k in 0..stages {
                            let st = self.ap[c][k];
                            let o = a * s + st;
                            self.ap[c][k] = s - a * o;
                            s = o;
                        }
                        self.fb[c] = s;
                        y[c] = x[c] * (1.0 - mix) + (x[c] + s) * 0.5 * mix * 2.0;
                    }
                }
                UniVibe => {
                    // four staggered all-pass stages swept by a lopsided (lamp-like) LFO
                    let vib = self.p(5) >= 0.5;
                    let intensity = self.p(6) / 10.0;
                    let raw = self.lfo.tick(inc, 0);
                    let u = raw.powf(1.8);
                    self.now = u;
                    let centres = [90.0, 450.0, 1100.0, 2400.0];
                    for c in 0..2 {
                        let mut s = x[c];
                        for (k, fc) in centres.iter().enumerate() {
                            let f = fc * (1.0 + 3.0 * u * depth * intensity);
                            let t = (PI * f.min(sr * 0.45) / sr).tan();
                            let a = (t - 1.0) / (t + 1.0);
                            let o = a * s + self.ap[c][k];
                            self.ap[c][k] = s - a * o;
                            s = o;
                        }
                        y[c] = if vib { s } else { x[c] * (1.0 - mix * 0.5) + s * mix * 0.7 };
                    }
                }
                Vibrato => {
                    let u = self.lfo.tick(inc, shape);
                    self.now = u;
                    for c in 0..2 {
                        self.lines[c].push(x[c]);
                        let wet = self.lines[c].tap((1.0 + u * depth * 7.0) * ms);
                        y[c] = x[c] * (1.0 - mix) + wet * mix;
                    }
                }
                Tremolo | HarmonicTrem | AutoPan => {
                    let u = self.lfo.tick(inc, shape);
                    let sm = 1.0 - coef(0.5 + self.p(5) * 0.3, sr);
                    self.now = u;
                    match self.kind {
                        Tremolo => {
                            let g = 1.0 - depth * u;
                            for c in 0..2 {
                                self.smooth[c] += (g - self.smooth[c]) * sm;
                                y[c] = x[c] * (1.0 - mix + mix * self.smooth[c]);
                            }
                        }
                        HarmonicTrem => {
                            // lows and highs pulse in opposite phase, like brownface amps
                            for c in 0..2 {
                                let lo = self.xover.run(c, x[c]);
                                let hi = x[c] - lo;
                                let gl = 1.0 - depth * u;
                                let gh = 1.0 - depth * (1.0 - u);
                                self.smooth[c] += (gl - self.smooth[c]) * sm;
                                let gh_s = gh;
                                let wet = lo * self.smooth[c] + hi * gh_s;
                                y[c] = x[c] * (1.0 - mix) + wet * mix;
                            }
                        }
                        _ => {
                            let pan = 0.5 + (u - 0.5) * depth;
                            let target = [(pan * PI * 0.5).cos(), (pan * PI * 0.5).sin()];
                            let mono = 0.5 * (x[0] + x[1]);
                            for c in 0..2 {
                                self.smooth[c] += (target[c] - self.smooth[c]) * sm;
                                y[c] = x[c] * (1.0 - mix) + mono * self.smooth[c] * 1.414 * mix;
                            }
                        }
                    }
                }
                Rotary => {
                    let want = match self.p(5) as usize {
                        0 => self.p(0),
                        1 => self.p(6),
                        _ => 0.0,
                    };
                    // the horn speeds up quickly, the drum slowly (inertia)
                    let acc = 1.0 - coef(if want > self.rot_speed { 900.0 } else { 1400.0 }, sr);
                    self.rot_speed += (want - self.rot_speed) * acc;
                    self.horn = (self.horn + self.rot_speed * 1.1 / sr) % 1.0;
                    self.drum = (self.drum + self.rot_speed * 0.85 / sr) % 1.0;
                    self.now = self.horn;
                    let drive = 1.0 + self.p(7) * 0.6;
                    let bal = self.p(8) / 100.0;
                    let mono = ((0.5 * (x[0] + x[1])) * drive).tanh() / drive.tanh().max(0.3);
                    let lo = self.xover.run(0, mono);
                    let hi = mono - lo;
                    self.lines[0].push(hi);
                    self.lines[1].push(lo);
                    for c in 0..2 {
                        let side = if c == 0 { 0.0 } else { 0.5 };
                        let hp = 2.0 * PI * (self.horn + side);
                        let dp = 2.0 * PI * (self.drum + side);
                        let h = self.lines[0].tap((1.5 + depth * 1.2 * hp.sin()) * ms) * (1.0 - 0.45 * depth * hp.cos());
                        let d = self.lines[1].tap((1.5 + depth * 0.6 * dp.sin()) * ms) * (1.0 - 0.3 * depth * dp.cos());
                        let wet = h * bal * 1.4 + d * (1.0 - bal) * 1.4;
                        y[c] = x[c] * (1.0 - mix) + wet * mix;
                    }
                }
                RingMod => {
                    let track = self.p(5) / 100.0;
                    let a = 0.5 * (x[0].abs() + x[1].abs());
                    self.env = self.env * 0.999 + a * 0.001;
                    let f = self.p(0) * (1.0 + track * (self.env * 40.0).min(3.0));
                    let lfo_u = self.lfo.tick(1.0 / sr, shape);
                    let f = f * (1.0 + depth * 0.0 * lfo_u);
                    self.carrier = (self.carrier + f / sr) % 1.0;
                    self.now = self.carrier;
                    let car = (2.0 * PI * self.carrier).sin();
                    for c in 0..2 {
                        y[c] = x[c] * (1.0 - mix) + x[c] * car * mix;
                    }
                }
            }
            l[i] = y[0];
            r[i] = y[1];
        }
    }

    fn set(&mut self, index: usize, v: f32) {
        if index < self.v.len() {
            self.v[index] = v;
        }
        if matches!(self.kind, ModKind::Chorus | ModKind::Dimension) && index == 6 {
            self.tone.set(Shape::LowPass, 1500.0 * (10.0f32).powf(v / 10.0), 0.707, self.sr);
        }
    }

    fn reading(&self) -> Reading {
        Reading { value: None, reduction_db: 0.0, activity: self.now }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_kind_runs_finite_and_not_silent() {
        let sr = 48000.0;
        let ctx = Ctx::new(sr, 120.0);
        for k in ModKind::ALL {
            let mut m = Modulation::new(sr, k);
            let mut e = 0.0;
            for b in 0..200 {
                let mut l: Vec<f32> = (0..256).map(|i| ((b * 256 + i) as f32 * 0.03).sin() * 0.5).collect();
                let mut r = l.clone();
                m.process(&mut l, &mut r, &ctx);
                assert!(l.iter().chain(r.iter()).all(|v| v.is_finite()), "{k:?} blew up");
                e += l.iter().map(|v| v * v).sum::<f32>();
            }
            assert!(e > 1.0, "{k:?} is silent");
        }
    }

    #[test]
    fn tremolo_actually_pulses() {
        let sr = 48000.0;
        let ctx = Ctx::new(sr, 120.0);
        let mut m = Modulation::new(sr, ModKind::Tremolo);
        m.set(1, 100.0);
        m.set(5, 0.0);
        let mut env = vec![];
        for _ in 0..375 {
            let mut l = vec![0.5f32; 128];
            let mut r = l.clone();
            m.process(&mut l, &mut r, &ctx);
            env.push(l[64]);
        }
        let (lo, hi) = env.iter().fold((1.0f32, 0.0f32), |(a, b), v| (a.min(*v), b.max(*v)));
        assert!(hi > 0.45 && lo < 0.05, "{lo}..{hi}");
    }
}

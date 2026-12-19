//! The built-in pedals: tuner, noise gate, compressor, overdrive, fuzz,
//! parametric EQ, volume, wah, and Ouroboros's 18 effects.

use crate::dsp::*;
use crate::fx::{FxKind, FxSettings, FxUnit};
use crate::pedal::{Ctx, ParamSpec, Pedal, Reading};
use std::f32::consts::PI;

// ------------------------------------------------------------------ tuner

/// The tuner hands its audio to the control thread, which runs the pitch
/// detection, so the audio thread does almost nothing.
pub struct Tuner {
    tx: rtrb::Producer<f32>,
    decim: usize,
    acc: f32,
    n: usize,
    mute: Smooth,
}

/// The control-thread end of a tuner: reads the audio, finds the note.
pub struct TunerTap {
    rx: rtrb::Consumer<f32>,
    buf: Vec<f32>,
    scratch: Vec<f32>,
    pub sr: f32,
    pub reference: f32,
}

#[derive(Clone, Debug, serde::Serialize, Default)]
pub struct TunerReading {
    pub hz: Option<f32>,
    pub note: Option<String>,
    pub cents: Option<f32>,
}

const NOTES: [&str; 12] = ["C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B"];

impl Tuner {
    pub fn specs() -> Vec<ParamSpec> {
        vec![ParamSpec::switch("mute", "Mute while tuning", true), ParamSpec::knob("reference", "A4", 430.0, 450.0, 440.0, "Hz")]
    }
    pub fn new(sr: f32) -> (Self, TunerTap) {
        let (tx, rx) = rtrb::RingBuffer::new(16384);
        let decim = ((sr / 12000.0).round() as usize).max(1);
        let tap = TunerTap { rx, buf: Vec::with_capacity(8192), scratch: vec![], sr: sr / decim as f32, reference: 440.0 };
        (Self { tx, decim, acc: 0.0, n: 0, mute: Smooth::new(1.0, sr) }, tap)
    }
}

impl Pedal for Tuner {
    fn process(&mut self, l: &mut [f32], r: &mut [f32], _ctx: &Ctx) {
        for i in 0..l.len() {
            self.acc += 0.5 * (l[i] + r[i]);
            self.n += 1;
            if self.n == self.decim {
                let _ = self.tx.push(self.acc / self.decim as f32);
                self.acc = 0.0;
                self.n = 0;
            }
            let g = 1.0 - self.mute.next();
            l[i] *= g;
            r[i] *= g;
        }
    }
    fn set(&mut self, index: usize, value: f32) {
        if index == 0 {
            self.mute.target = value;
        }
    }
}

impl TunerTap {
    pub fn poll(&mut self) -> TunerReading {
        while let Ok(x) = self.rx.pop() {
            self.buf.push(x);
        }
        let win = 2048;
        if self.buf.len() > 4 * win {
            let cut = self.buf.len() - win;
            self.buf.drain(..cut);
        }
        if self.buf.len() < win {
            return TunerReading::default();
        }
        let start = self.buf.len() - win;
        let hz = yin(&self.buf[start..], self.sr, &mut self.scratch);
        let keep = self.buf.len() - win / 2;
        self.buf.drain(..keep.min(self.buf.len() - win / 2));
        match hz {
            Some(hz) => {
                let midi = 69.0 + 12.0 * (hz / self.reference).log2();
                let near = midi.round();
                let cents = (midi - near) * 100.0;
                let n = near as i32;
                let name = format!("{}{}", NOTES[n.rem_euclid(12) as usize], n / 12 - 1);
                TunerReading { hz: Some(hz), note: Some(name), cents: Some(cents) }
            }
            None => TunerReading::default(),
        }
    }
}

// ------------------------------------------------------------- noise gate

pub struct Gate {
    sr: f32,
    threshold: f32,
    range: f32,
    rel: f32,
    att: f32,
    hold: usize,
    held: usize,
    env: f32,
    gain: f32,
}

impl Gate {
    pub fn specs() -> Vec<ParamSpec> {
        vec![
            ParamSpec::knob("threshold", "Threshold", -90.0, -20.0, -60.0, "dB"),
            ParamSpec::knob("release", "Release", 5.0, 500.0, 80.0, "ms"),
            ParamSpec::knob("range", "Range", 0.0, 90.0, 60.0, "dB"),
        ]
    }
    pub fn new(sr: f32) -> Self {
        Self { sr, threshold: db_to_gain(-60.0), range: db_to_gain(-60.0), rel: coef(80.0, sr), att: coef(0.5, sr), hold: (0.04 * sr) as usize, held: 0, env: 0.0, gain: 1.0 }
    }
}

impl Pedal for Gate {
    fn process(&mut self, l: &mut [f32], r: &mut [f32], _ctx: &Ctx) {
        let env_rel = coef(20.0, self.sr);
        for i in 0..l.len() {
            let x = l[i].abs().max(r[i].abs());
            self.env = if x > self.env { x } else { self.env * env_rel + x * (1.0 - env_rel) };
            // a little hysteresis so it doesn't chatter at the threshold
            let open = if self.gain > 0.5 { self.env > self.threshold * 0.6 } else { self.env > self.threshold };
            if open {
                self.held = self.hold;
            } else if self.held > 0 {
                self.held -= 1;
            }
            let target = if open || self.held > 0 { 1.0 } else { self.range };
            let k = if target > self.gain { self.att } else { self.rel };
            self.gain = target + (self.gain - target) * k;
            l[i] *= self.gain;
            r[i] *= self.gain;
        }
    }
    fn set(&mut self, index: usize, v: f32) {
        match index {
            0 => self.threshold = db_to_gain(v),
            1 => self.rel = coef(v, self.sr),
            2 => self.range = db_to_gain(-v),
            _ => {}
        }
    }
    fn reading(&self) -> Reading {
        Reading { value: None, reduction_db: -gain_to_db(self.gain), activity: if self.gain > 0.5 { 1.0 } else { 0.0 } }
    }
}

// ------------------------------------------------------------- compressor

pub struct Compressor {
    sr: f32,
    threshold: f32,
    ratio: f32,
    att: f32,
    rel: f32,
    makeup: Smooth,
    blend: Smooth,
    env_db: f32,
    gr_db: f32,
}

impl Compressor {
    pub fn specs() -> Vec<ParamSpec> {
        vec![
            ParamSpec::knob("threshold", "Threshold", -50.0, 0.0, -24.0, "dB"),
            ParamSpec::knob("ratio", "Ratio", 1.0, 20.0, 4.0, ":1"),
            ParamSpec::log_knob("attack", "Attack", 0.1, 100.0, 8.0, "ms"),
            ParamSpec::log_knob("release", "Release", 20.0, 1000.0, 150.0, "ms"),
            ParamSpec::knob("level", "Level", -12.0, 24.0, 6.0, "dB"),
            ParamSpec::knob("blend", "Blend", 0.0, 100.0, 100.0, "%"),
        ]
    }
    pub fn new(sr: f32) -> Self {
        Self { sr, threshold: -24.0, ratio: 4.0, att: coef(8.0, sr), rel: coef(150.0, sr), makeup: Smooth::new(db_to_gain(6.0), sr), blend: Smooth::new(1.0, sr), env_db: -120.0, gr_db: 0.0 }
    }
}

impl Pedal for Compressor {
    fn process(&mut self, l: &mut [f32], r: &mut [f32], _ctx: &Ctx) {
        for i in 0..l.len() {
            let x_db = gain_to_db(l[i].abs().max(r[i].abs()));
            let over = (x_db - self.threshold).max(0.0);
            let want = over * (1.0 - 1.0 / self.ratio);
            let k = if want > self.gr_db { self.att } else { self.rel };
            self.gr_db = want + (self.gr_db - want) * k;
            self.env_db = x_db;
            let g = db_to_gain(-self.gr_db) * self.makeup.next();
            let b = self.blend.next();
            l[i] *= b * g + (1.0 - b);
            r[i] *= b * g + (1.0 - b);
        }
    }
    fn set(&mut self, index: usize, v: f32) {
        match index {
            0 => self.threshold = v,
            1 => self.ratio = v.max(1.0),
            2 => self.att = coef(v, self.sr),
            3 => self.rel = coef(v, self.sr),
            4 => self.makeup.target = db_to_gain(v),
            5 => self.blend.target = v / 100.0,
            _ => {}
        }
    }
    fn reading(&self) -> Reading {
        Reading { value: None, reduction_db: self.gr_db, activity: (self.gr_db / 12.0).min(1.0) }
    }
}

// --------------------------------------------------------------- overdrive

/// A mid-hump overdrive in the Tube Screamer tradition: only the band above
/// ~720 Hz is clipped and added back to the clean signal, then a tone filter.
pub struct Overdrive {
    sr: f32,
    drive: f32,
    hp: Biquad,
    pre_lp: Biquad,
    tone: Biquad,
    dc: DcBlock,
    level: Smooth,
}

impl Overdrive {
    pub fn specs() -> Vec<ParamSpec> {
        vec![
            ParamSpec::knob("drive", "Drive", 0.0, 10.0, 5.0, ""),
            ParamSpec::knob("tone", "Tone", 0.0, 10.0, 5.0, ""),
            ParamSpec::knob("level", "Level", -24.0, 12.0, 0.0, "dB"),
        ]
    }
    pub fn new(sr: f32) -> Self {
        let mut s = Self { sr, drive: 0.0, hp: Biquad::default(), pre_lp: Biquad::default(), tone: Biquad::default(), dc: DcBlock::default(), level: Smooth::new(1.0, sr) };
        s.hp.set(Shape::HighPass, 720.0, 0.707, sr);
        s.pre_lp.set(Shape::LowPass, 6500.0, 0.707, sr);
        s.set(0, 5.0);
        s.set(1, 5.0);
        s
    }
}

impl Pedal for Overdrive {
    fn process(&mut self, l: &mut [f32], r: &mut [f32], _ctx: &Ctx) {
        for i in 0..l.len() {
            let lv = self.level.next();
            for (ch, s) in [(0usize, &mut l[i]), (1, &mut r[i])] {
                let x = *s;
                let band = self.pre_lp.run(ch, self.hp.run(ch, x));
                let v = band * self.drive;
                // soft, slightly asymmetric diode-style clip
                let c = if v >= 0.0 { v / (1.0 + v.abs()).powf(0.9) } else { v / (1.0 + (1.15 * v).abs()) };
                let y = self.tone.run(ch, x + c * 0.6);
                *s = self.dc.run(ch, y) * lv;
            }
        }
    }
    fn set(&mut self, index: usize, v: f32) {
        match index {
            0 => self.drive = 1.0 + (v / 10.0).powf(1.6) * 120.0,
            1 => self.tone.set(Shape::LowPass, 700.0 * (7.0f32).powf(v / 10.0), 0.707, self.sr),
            2 => self.level.target = db_to_gain(v - 6.0),
            _ => {}
        }
    }
}

// ------------------------------------------------------------------- fuzz

/// A two-stage silicon fuzz with a Big Muff-style tone stack (a low-pass and a
/// high-pass blended by the tone knob, with the usual mid scoop).
pub struct Fuzz {
    sr: f32,
    gain: f32,
    bias: f32,
    pre_hp: Biquad,
    lp: Biquad,
    hp: Biquad,
    tone: Smooth,
    level: Smooth,
    dc: DcBlock,
}

impl Fuzz {
    pub fn specs() -> Vec<ParamSpec> {
        vec![
            ParamSpec::knob("fuzz", "Fuzz", 0.0, 10.0, 7.0, ""),
            ParamSpec::knob("tone", "Tone", 0.0, 10.0, 5.0, ""),
            ParamSpec::knob("bias", "Bias", 0.0, 10.0, 3.0, ""),
            ParamSpec::knob("level", "Level", -24.0, 12.0, -6.0, "dB"),
        ]
    }
    pub fn new(sr: f32) -> Self {
        let mut s = Self { sr, gain: 1.0, bias: 0.0, pre_hp: Biquad::default(), lp: Biquad::default(), hp: Biquad::default(), tone: Smooth::new(0.5, sr), level: Smooth::new(1.0, sr), dc: DcBlock::default() };
        s.pre_hp.set(Shape::HighPass, 100.0, 0.707, sr);
        s.lp.set(Shape::LowPass, 400.0, 0.6, sr);
        s.hp.set(Shape::HighPass, 1200.0, 0.6, sr);
        for (i, v) in [7.0, 5.0, 3.0, -6.0].into_iter().enumerate() {
            s.set(i, v);
        }
        s.tone.snap();
        s.level.snap();
        s
    }
}

impl Pedal for Fuzz {
    fn process(&mut self, l: &mut [f32], r: &mut [f32], _ctx: &Ctx) {
        for i in 0..l.len() {
            let t = self.tone.next();
            let lv = self.level.next();
            for (ch, s) in [(0usize, &mut l[i]), (1, &mut r[i])] {
                let mut v = self.pre_hp.run(ch, *s) * self.gain;
                v = (v + self.bias).tanh() - self.bias.tanh();
                v = (v * 3.0 + self.bias * 0.5).clamp(-1.0, 1.0) - (self.bias * 0.5).clamp(-1.0, 1.0);
                let y = self.lp.run(ch, v) * (1.0 - t) + self.hp.run(ch, v) * t;
                *s = self.dc.run(ch, y) * lv;
            }
        }
    }
    fn set(&mut self, index: usize, v: f32) {
        match index {
            0 => self.gain = 2.0 + (v / 10.0).powf(1.5) * 400.0,
            1 => self.tone.target = v / 10.0,
            2 => self.bias = v / 10.0 * 0.6,
            3 => self.level.target = db_to_gain(v),
            _ => {}
        }
        let _ = self.sr;
    }
}

// ----------------------------------------------------------- parametric EQ

pub struct Eq {
    sr: f32,
    v: [f32; 9],
    cut: Biquad,
    low: Biquad,
    mid: Biquad,
    high: Biquad,
    top: Biquad,
    level: Smooth,
}

impl Eq {
    pub fn specs() -> Vec<ParamSpec> {
        vec![
            ParamSpec::log_knob("low_cut", "Low cut", 20.0, 300.0, 20.0, "Hz"),
            ParamSpec::knob("low_gain", "Low", -15.0, 15.0, 0.0, "dB"),
            ParamSpec::log_knob("low_freq", "Low freq", 60.0, 500.0, 120.0, "Hz"),
            ParamSpec::knob("mid_gain", "Mid", -15.0, 15.0, 0.0, "dB"),
            ParamSpec::log_knob("mid_freq", "Mid freq", 200.0, 5000.0, 800.0, "Hz"),
            ParamSpec::knob("mid_q", "Mid Q", 0.3, 6.0, 1.0, ""),
            ParamSpec::knob("high_gain", "High", -15.0, 15.0, 0.0, "dB"),
            ParamSpec::log_knob("high_freq", "High freq", 1500.0, 12000.0, 4000.0, "Hz"),
            ParamSpec::log_knob("high_cut", "High cut", 2000.0, 20000.0, 20000.0, "Hz"),
        ]
    }
    pub fn level_spec() -> ParamSpec {
        ParamSpec::knob("level", "Level", -15.0, 15.0, 0.0, "dB")
    }
    pub fn new(sr: f32) -> Self {
        let mut s = Self { sr, v: [20.0, 0.0, 120.0, 0.0, 800.0, 1.0, 0.0, 4000.0, 20000.0], cut: Biquad::default(), low: Biquad::default(), mid: Biquad::default(), high: Biquad::default(), top: Biquad::default(), level: Smooth::new(1.0, sr) };
        s.update();
        s
    }
    fn update(&mut self) {
        let v = self.v;
        let sr = self.sr;
        self.cut.set(Shape::HighPass, v[0], 0.707, sr);
        self.low.set(Shape::LowShelf(v[1]), v[2], 0.707, sr);
        self.mid.set(Shape::Peak(v[3]), v[4], v[5], sr);
        self.high.set(Shape::HighShelf(v[6]), v[7], 0.707, sr);
        self.top.set(Shape::LowPass, v[8], 0.707, sr);
    }
}

impl Pedal for Eq {
    fn process(&mut self, l: &mut [f32], r: &mut [f32], _ctx: &Ctx) {
        let full_top = self.v[8] >= 19900.0;
        let no_cut = self.v[0] <= 20.5;
        for i in 0..l.len() {
            let g = self.level.next();
            for (ch, s) in [(0usize, &mut l[i]), (1, &mut r[i])] {
                let mut x = *s;
                if !no_cut {
                    x = self.cut.run(ch, x);
                }
                x = self.high.run(ch, self.mid.run(ch, self.low.run(ch, x)));
                if !full_top {
                    x = self.top.run(ch, x);
                }
                *s = x * g;
            }
        }
    }
    fn set(&mut self, index: usize, v: f32) {
        if index < 9 {
            self.v[index] = v;
            self.update();
        } else if index == 9 {
            self.level.target = db_to_gain(v);
        }
    }
}

// ----------------------------------------------------------------- volume

pub struct Volume {
    pos: f32,
    min: f32,
    taper: f32,
    g: Smooth,
}

impl Volume {
    pub fn specs() -> Vec<ParamSpec> {
        vec![
            ParamSpec::knob("position", "Position", 0.0, 1.0, 1.0, ""),
            ParamSpec::knob("minimum", "Heel level", 0.0, 1.0, 0.0, ""),
            ParamSpec::choice("taper", "Taper", &["Audio (log)", "Linear"], 0),
        ]
    }
    pub fn new(sr: f32) -> Self {
        Self { pos: 1.0, min: 0.0, taper: 0.0, g: Smooth::new(1.0, sr) }
    }
    fn update(&mut self) {
        let p = self.min + (1.0 - self.min) * self.pos;
        self.g.target = if self.taper < 0.5 { if p <= 0.0 { 0.0 } else { db_to_gain(-60.0 * (1.0 - p)) * p.min(0.05) / 0.05 } } else { p };
    }
}

impl Pedal for Volume {
    fn process(&mut self, l: &mut [f32], r: &mut [f32], _ctx: &Ctx) {
        for i in 0..l.len() {
            let g = self.g.next();
            l[i] *= g;
            r[i] *= g;
        }
    }
    fn set(&mut self, index: usize, v: f32) {
        match index {
            0 => self.pos = v,
            1 => self.min = v,
            2 => self.taper = v,
            _ => {}
        }
        self.update();
    }
    fn reading(&self) -> Reading {
        Reading { value: None, reduction_db: 0.0, activity: self.pos }
    }
}

// -------------------------------------------------------------------- wah

pub struct Wah {
    sr: f32,
    pos: Smooth,
    lo: f32,
    hi: f32,
    q: f32,
    mode: f32,
    sens: f32,
    env: f32,
    level: Smooth,
    svf: Svf,
    now: f32,
    voice: usize,
}

impl Wah {
    pub fn specs() -> Vec<ParamSpec> {
        vec![
            ParamSpec::knob("position", "Position", 0.0, 1.0, 0.5, ""),
            ParamSpec::log_knob("low", "Heel freq", 200.0, 800.0, 400.0, "Hz"),
            ParamSpec::log_knob("high", "Toe freq", 1000.0, 3500.0, 2200.0, "Hz"),
            ParamSpec::knob("q", "Q", 1.0, 12.0, 5.0, ""),
            ParamSpec::choice("mode", "Mode", &["Pedal", "Auto (pick attack)"], 0),
            ParamSpec::knob("sensitivity", "Auto sensitivity", 0.0, 10.0, 5.0, ""),
            ParamSpec::knob("level", "Level", -12.0, 12.0, 0.0, "dB"),
            ParamSpec::choice("voice", "Voicing", &["Classic (US)", "British", "Wide range", "Bass wah"], 0),
        ]
    }
    pub fn new(sr: f32) -> Self {
        Self { sr, pos: Smooth::new(0.5, sr), lo: 400.0, hi: 2200.0, q: 5.0, mode: 0.0, sens: 5.0, env: 0.0, level: Smooth::new(1.0, sr), svf: Svf::default(), now: 0.5, voice: 0 }
    }
}

impl Pedal for Wah {
    fn process(&mut self, l: &mut [f32], r: &mut [f32], _ctx: &Ctx) {
        let up = coef(2.0, self.sr);
        let down = coef(180.0, self.sr);
        for i in 0..l.len() {
            let p = if self.mode >= 0.5 {
                let x = l[i].abs().max(r[i].abs()) * (0.5 + self.sens * 2.0);
                self.env = if x > self.env { x + (self.env - x) * up } else { x + (self.env - x) * down };
                self.env.min(1.0)
            } else {
                self.pos.next()
            };
            self.now = p;
            // voicings: sweep range, how Q follows the pedal, how much low end survives
            let (lo_m, hi_m, q_m, low_keep) = match self.voice {
                1 => (1.1, 0.9, 1.25, 0.04), // British: tighter, more vocal
                2 => (0.6, 1.5, 0.9, 0.06),  // Wide range
                3 => (0.35, 0.55, 0.8, 0.35), // Bass: low sweep, keeps the fundamental
                _ => (1.0, 1.0, 1.0, 0.08),
            };
            let f = self.lo * lo_m * (self.hi * hi_m / (self.lo * lo_m)).powf(p);
            let q = self.q * q_m * (0.8 + 0.4 * p);
            let g = self.level.next();
            let (ll, bl, _) = self.svf.run(0, l[i], f, q, self.sr);
            let (lr, br, _) = self.svf.run(1, r[i], f, q, self.sr);
            // band-pass, scaled so the peak sits near unity, with a little dry (or low end) under it
            let k = 1.0 / q;
            let (ul, ur) = if self.voice == 3 { (ll, lr) } else { (l[i], r[i]) };
            l[i] = (bl * k * 2.5 + ul * low_keep) * g;
            r[i] = (br * k * 2.5 + ur * low_keep) * g;
        }
    }
    fn set(&mut self, index: usize, v: f32) {
        match index {
            0 => self.pos.target = v,
            1 => self.lo = v,
            2 => self.hi = v,
            3 => self.q = v,
            4 => self.mode = v,
            5 => self.sens = v,
            6 => self.level.target = db_to_gain(v),
            7 => self.voice = v as usize,
            _ => {}
        }
    }
    fn reading(&self) -> Reading {
        Reading { value: None, reduction_db: 0.0, activity: self.now }
    }
}

// --------------------------------------------------------- envelope filter

/// An envelope filter in the Mu-Tron / Q-Tron tradition: your picking opens
/// (or closes) a resonant filter.
pub struct EnvFilter {
    sr: f32,
    v: [f32; 10],
    env: f32,
    svf: Svf,
    now: f32,
    mix: Smooth,
    level: Smooth,
}

impl EnvFilter {
    pub fn specs() -> Vec<ParamSpec> {
        vec![
            ParamSpec::knob("sensitivity", "Sensitivity", 0.0, 10.0, 6.0, ""),
            ParamSpec::log_knob("start", "Start freq", 100.0, 1000.0, 250.0, "Hz"),
            ParamSpec::log_knob("range", "Peak freq", 800.0, 6000.0, 2500.0, "Hz"),
            ParamSpec::knob("q", "Peak (Q)", 0.7, 15.0, 6.0, ""),
            ParamSpec::choice("mode", "Mode", &["Low-pass", "Band-pass", "High-pass"], 0),
            ParamSpec::choice("direction", "Direction", &["Up", "Down"], 0),
            ParamSpec::log_knob("attack", "Attack", 0.5, 100.0, 4.0, "ms"),
            ParamSpec::log_knob("decay", "Decay", 20.0, 1500.0, 220.0, "ms"),
            ParamSpec::knob("mix", "Mix", 0.0, 100.0, 100.0, "%"),
            ParamSpec::knob("level", "Level", -12.0, 12.0, 0.0, "dB"),
        ]
    }
    pub fn new(sr: f32) -> Self {
        let mut e = Self { sr, v: [6.0, 250.0, 2500.0, 6.0, 0.0, 0.0, 4.0, 220.0, 100.0, 0.0], env: 0.0, svf: Svf::default(), now: 0.0, mix: Smooth::new(1.0, sr), level: Smooth::new(1.0, sr) };
        e.mix.snap();
        e
    }
}

impl Pedal for EnvFilter {
    fn process(&mut self, l: &mut [f32], r: &mut [f32], _ctx: &Ctx) {
        let att = coef(self.v[6], self.sr);
        let dec = coef(self.v[7], self.sr);
        let sens = 0.5 * (10f32).powf(self.v[0] / 4.0);
        let (lo, hi, q) = (self.v[1], self.v[2].max(self.v[1] * 1.2), self.v[3]);
        let mode = self.v[4] as usize;
        let down = self.v[5] >= 0.5;
        for i in 0..l.len() {
            let x = (l[i].abs().max(r[i].abs()) * sens).min(1.0);
            let k = if x > self.env { att } else { dec };
            self.env = x + (self.env - x) * k;
            let e = if down { 1.0 - self.env } else { self.env };
            self.now = e;
            let f = lo * (hi / lo).powf(e);
            let m = self.mix.next();
            let g = self.level.next();
            for (ch, s) in [(0usize, &mut l[i]), (1, &mut r[i])] {
                let (lp, bp, hp) = self.svf.run(ch, *s, f, q, self.sr);
                let wet = match mode {
                    1 => bp * (2.0 / q.sqrt()),
                    2 => hp,
                    _ => lp,
                };
                *s = (*s * (1.0 - m) + wet * m) * g;
            }
        }
    }
    fn set(&mut self, index: usize, v: f32) {
        if index < 10 {
            self.v[index] = v;
        }
        match index {
            8 => self.mix.target = v / 100.0,
            9 => self.level.target = db_to_gain(v),
            _ => {}
        }
    }
    fn reading(&self) -> Reading {
        Reading { value: None, reduction_db: 0.0, activity: self.now }
    }
}

// ---------------------------------------------------- Ouroboros's effects

/// One of Ouroboros's 18 track/input effects as a pedal.
pub struct FxPedal {
    unit: FxUnit,
    s: FxSettings,
}

impl FxPedal {
    pub fn specs(kind: FxKind) -> Vec<ParamSpec> {
        let (a, b) = kind.knobs();
        vec![
            ParamSpec::knob("a", a, 0.0, 1.0, 0.5, ""),
            ParamSpec::knob("b", b, 0.0, 1.0, 0.3, ""),
            ParamSpec::knob("mix", "Mix", 0.0, 1.0, 1.0, ""),
        ]
    }
    pub fn new(sr: f32, kind: FxKind) -> Self {
        Self { unit: FxUnit::new(sr), s: FxSettings { on: true, kind, a: 0.5, b: 0.3, mix: 1.0 } }
    }
}

impl Pedal for FxPedal {
    fn process(&mut self, l: &mut [f32], r: &mut [f32], ctx: &Ctx) {
        self.unit.process(&self.s, l, r, ctx.tempo, ctx.beat);
    }
    fn set(&mut self, index: usize, v: f32) {
        match index {
            0 => self.s.a = v,
            1 => self.s.b = v,
            2 => self.s.mix = v,
            _ => {}
        }
    }
    fn reset(&mut self) {
        self.unit.reset();
    }
}

#[allow(dead_code)]
fn _unused() -> f32 {
    PI
}

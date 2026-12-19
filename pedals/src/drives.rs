//! A family of drive pedals, each voiced after a classic circuit (original
//! names; the circuit each follows is in its blurb). They share one engine,
//! oversampled 2x, with a model picking the input coupling, pre-emphasis,
//! gain stages, op-amp bandwidth, clipping and tone stack.

use crate::dsp::*;
use crate::pedal::{Ctx, ParamSpec, Pedal};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Model {
    /// Big Muff: two cascaded diode-clipping stages, scooped tone stack.
    Triangle,
    /// BOSS FZ: fuzz with vintage / modern / octave modes.
    FuzzStation,
    /// BOSS DS-1: transistor boost into hard silicon clipping, LP/HP tone blend.
    OrangeBox,
    /// ProCo RAT: op-amp whose bandwidth shrinks with gain, hard diodes, reverse filter.
    Rodent,
    /// Ibanez Tube Screamer: mid hump, soft clipping in the feedback loop.
    GreenDrive,
    /// JHS Morning Glory (Bluesbreaker family): transparent, open, low gain.
    DawnBloom,
    /// Strymon Riverside: multistage drive with bass/mid/treble and Push.
    DeltaDrive,
    /// Ibanez Mostortion: MOSFET clipping, wide gain, bass and tone.
    Mosfet,
    /// Nobels ODR-1: natural mids, Spectrum tilt, bass-cut switch.
    Natural,
    /// Klon Centaur: clean blend, germanium clipping, high headroom, treble.
    Gilded,
}

impl Model {
    pub const ALL: [Model; 10] = [
        Model::Triangle, Model::FuzzStation, Model::OrangeBox, Model::Rodent, Model::GreenDrive,
        Model::DawnBloom, Model::DeltaDrive, Model::Mosfet, Model::Natural, Model::Gilded,
    ];
    pub fn id(self) -> &'static str {
        match self {
            Model::Triangle => "triangle_sustainer",
            Model::FuzzStation => "fuzz_station",
            Model::OrangeBox => "orange_box",
            Model::Rodent => "rodent",
            Model::GreenDrive => "green_drive",
            Model::DawnBloom => "dawn_bloom",
            Model::DeltaDrive => "delta_drive",
            Model::Mosfet => "mosfet_distortion",
            Model::Natural => "natural_drive",
            Model::Gilded => "gilded_drive",
        }
    }
    pub fn name(self) -> &'static str {
        match self {
            Model::Triangle => "Triangle Sustainer",
            Model::FuzzStation => "Fuzz Station",
            Model::OrangeBox => "Orange Box Distortion",
            Model::Rodent => "Rodent",
            Model::GreenDrive => "Green Drive",
            Model::DawnBloom => "Dawn Bloom",
            Model::DeltaDrive => "Delta Drive",
            Model::Mosfet => "MOSFET Distortion",
            Model::Natural => "Natural Drive",
            Model::Gilded => "Gilded Drive",
        }
    }
    pub fn blurb(self) -> &'static str {
        match self {
            Model::Triangle => "Big Muff-style sustain fuzz",
            Model::FuzzStation => "BOSS FZ-style fuzz with an octave mode",
            Model::OrangeBox => "BOSS DS-1-style distortion",
            Model::Rodent => "RAT-style distortion with a reverse filter",
            Model::GreenDrive => "Tube Screamer-style mid-hump overdrive",
            Model::DawnBloom => "Morning Glory / Bluesbreaker-style transparent drive",
            Model::DeltaDrive => "Strymon Riverside-style multistage drive",
            Model::Mosfet => "Ibanez Mostortion-style MOSFET distortion",
            Model::Natural => "Nobels ODR-1-style natural overdrive",
            Model::Gilded => "Klon-style clean-blend overdrive",
        }
    }
    pub fn color(self) -> &'static str {
        match self {
            Model::Triangle => "#b8b8b0",
            Model::FuzzStation => "#c8b23c",
            Model::OrangeBox => "#e07020",
            Model::Rodent => "#1a1a1a",
            Model::GreenDrive => "#2f9a4a",
            Model::DawnBloom => "#3c6fb0",
            Model::DeltaDrive => "#8a2a2a",
            Model::Mosfet => "#5a5a8a",
            Model::Natural => "#4e8a3a",
            Model::Gilded => "#c9a64a",
        }
    }
}

pub fn specs(m: Model) -> Vec<ParamSpec> {
    use Model::*;
    let k = ParamSpec::knob;
    match m {
        Triangle => vec![k("sustain", "Sustain", 0.0, 10.0, 7.0, ""), k("tone", "Tone", 0.0, 10.0, 5.0, ""), k("volume", "Volume", 0.0, 10.0, 5.0, "")],
        FuzzStation => vec![
            k("fuzz", "Fuzz", 0.0, 10.0, 7.0, ""),
            k("tone", "Tone", 0.0, 10.0, 5.0, ""),
            k("level", "Level", 0.0, 10.0, 5.0, ""),
            ParamSpec::choice("mode", "Mode", &["Vintage", "Modern", "Octave"], 0),
        ],
        OrangeBox => vec![k("dist", "Dist", 0.0, 10.0, 6.0, ""), k("tone", "Tone", 0.0, 10.0, 5.0, ""), k("level", "Level", 0.0, 10.0, 5.0, "")],
        Rodent => vec![
            k("distortion", "Distortion", 0.0, 10.0, 6.0, ""),
            k("filter", "Filter", 0.0, 10.0, 3.0, ""),
            k("volume", "Volume", 0.0, 10.0, 5.0, ""),
            ParamSpec::choice("diodes", "Clipping", &["Silicon", "LED", "Germanium", "Off (op-amp only)"], 0),
        ],
        GreenDrive => vec![k("drive", "Drive", 0.0, 10.0, 5.0, ""), k("tone", "Tone", 0.0, 10.0, 5.0, ""), k("level", "Level", 0.0, 10.0, 5.0, "")],
        DawnBloom => vec![
            k("drive", "Drive", 0.0, 10.0, 4.0, ""),
            k("tone", "Tone", 0.0, 10.0, 5.0, ""),
            k("volume", "Volume", 0.0, 10.0, 5.0, ""),
            ParamSpec::switch("gain", "Gain switch", false),
            ParamSpec::switch("hi_cut", "Hi-cut", false),
        ],
        DeltaDrive => vec![
            k("drive", "Drive", 0.0, 10.0, 5.0, ""),
            k("bass", "Bass", 0.0, 10.0, 5.0, ""),
            k("middle", "Middle", 0.0, 10.0, 5.0, ""),
            k("treble", "Treble", 0.0, 10.0, 5.0, ""),
            k("level", "Level", 0.0, 10.0, 5.0, ""),
            ParamSpec::choice("gain", "Gain", &["Low", "High"], 0),
            ParamSpec::switch("push", "Push (mid boost)", false),
        ],
        Mosfet => vec![
            k("drive", "Drive", 0.0, 10.0, 6.0, ""),
            k("tone", "Tone", 0.0, 10.0, 5.0, ""),
            k("bass", "Bass", 0.0, 10.0, 5.0, ""),
            k("level", "Level", 0.0, 10.0, 5.0, ""),
        ],
        Natural => vec![
            k("drive", "Drive", 0.0, 10.0, 5.0, ""),
            k("spectrum", "Spectrum", 0.0, 10.0, 5.0, ""),
            k("level", "Level", 0.0, 10.0, 5.0, ""),
            ParamSpec::switch("bass_cut", "Bass cut", false),
        ],
        Gilded => vec![k("gain", "Gain", 0.0, 10.0, 4.0, ""), k("treble", "Treble", 0.0, 10.0, 5.0, ""), k("output", "Output", 0.0, 10.0, 5.0, "")],
    }
}

#[derive(Clone, Copy)]
enum Clip {
    /// Soft, symmetrical (diodes in an op-amp's feedback loop).
    Soft,
    /// Hard to ground, symmetrical (silicon).
    Hard,
    /// Hard, higher threshold (LEDs).
    Led,
    /// Germanium: softer knee, lower threshold.
    Germanium,
    /// MOSFET: soft, slightly asymmetric.
    Mosfet,
    /// Transistor fuzz: asymmetric, gated by the bias.
    Fuzz,
    /// Op-amp rails only.
    Rail,
}

#[inline]
fn clip(c: Clip, x: f32) -> f32 {
    match c {
        Clip::Soft => x / (1.0 + x * x).sqrt(),
        Clip::Hard => x.clamp(-0.6, 0.6) + 0.15 * (x - x.clamp(-0.6, 0.6)).tanh(),
        Clip::Led => (x / 1.7).tanh() * 1.7,
        Clip::Germanium => (x * 1.4).tanh() * 0.45,
        Clip::Mosfet => if x > 0.0 { (x * 0.9).tanh() * 1.1 } else { (x * 1.1).tanh() },
        Clip::Fuzz => if x > 0.0 { (x * 2.0).tanh() } else { (x * 0.7).tanh() * 0.8 },
        Clip::Rail => x.clamp(-4.0, 4.0) / 4.0 * 3.0,
    }
}

/// Polyphase-free 2x oversampler: linear up, two biquad low-passes down.
#[derive(Clone, Copy, Default)]
struct Os {
    prev: [f32; 2],
    aa: [Biquad; 2],
}

pub struct Drive {
    m: Model,
    sr: f32,
    v: [f32; 8],
    os: Os,
    hp_in: Biquad,
    pre: Biquad,
    pre2: Biquad,
    bw: Biquad,
    stage2_hp: Biquad,
    tone_lp: Biquad,
    tone_hp: Biquad,
    bass: Biquad,
    mid: Biquad,
    treble: Biquad,
    out_lp: Biquad,
    dc: DcBlock,
    gain: f32,
    gain2: f32,
    blend: f32,
    tone_mix: Smooth,
    level: Smooth,
    clip: Clip,
    octave: bool,
}

impl Drive {
    pub fn new(sr: f32, m: Model) -> Self {
        let mut d = Self {
            m,
            sr,
            v: [5.0; 8],
            os: Os::default(),
            hp_in: Biquad::default(),
            pre: Biquad::default(),
            pre2: Biquad::default(),
            bw: Biquad::default(),
            stage2_hp: Biquad::default(),
            tone_lp: Biquad::default(),
            tone_hp: Biquad::default(),
            bass: Biquad::default(),
            mid: Biquad::default(),
            treble: Biquad::default(),
            out_lp: Biquad::default(),
            dc: DcBlock::default(),
            gain: 1.0,
            gain2: 1.0,
            blend: 0.0,
            tone_mix: Smooth::new(0.5, sr),
            level: Smooth::new(1.0, sr),
            clip: Clip::Soft,
            octave: false,
        };
        // anti-alias filters run at 2x
        for b in d.os.aa.iter_mut() {
            b.set(Shape::LowPass, sr * 0.45, 0.707, sr * 2.0);
        }
        for (i, s) in specs(m).iter().enumerate() {
            d.v[i] = s.default;
        }
        d.update();
        d.tone_mix.snap();
        d.level.snap();
        d
    }

    fn update(&mut self) {
        use Model::*;
        let sr2 = self.sr * 2.0;
        let sr = self.sr;
        let v = self.v;
        let u = |x: f32| (x / 10.0).clamp(0.0, 1.0);
        let lvl = |x: f32, top: f32| db_to_gain(-30.0 + u(x) * (30.0 + top));
        self.gain2 = 1.0;
        self.blend = 0.0;
        self.octave = false;
        match self.m {
            Triangle => {
                self.hp_in.set(Shape::HighPass, 80.0, 0.707, sr2);
                self.pre.set(Shape::Peak(0.0), 1000.0, 1.0, sr2);
                self.gain = 4.0 + u(v[0]).powf(1.3) * 260.0;
                self.gain2 = 18.0;
                self.stage2_hp.set(Shape::HighPass, 100.0, 0.707, sr2);
                self.bw.set(Shape::LowPass, 6000.0, 0.707, sr2);
                self.clip = Clip::Hard;
                // the classic stack: LP at ~400 Hz and HP at ~1.2 kHz blended (mid scoop)
                self.tone_lp.set(Shape::LowPass, 400.0, 0.6, sr);
                self.tone_hp.set(Shape::HighPass, 1200.0, 0.6, sr);
                self.tone_mix.target = u(v[1]);
                self.level.target = lvl(v[2], 6.0);
            }
            FuzzStation => {
                let mode = v[3] as usize;
                self.hp_in.set(Shape::HighPass, if mode == 0 { 60.0 } else { 120.0 }, 0.707, sr2);
                self.pre.set(Shape::Peak(if mode == 1 { 4.0 } else { 0.0 }), 900.0, 0.8, sr2);
                self.gain = 6.0 + u(v[0]).powf(1.4) * if mode == 1 { 400.0 } else { 180.0 };
                self.bw.set(Shape::LowPass, if mode == 0 { 4500.0 } else { 7000.0 }, 0.707, sr2);
                self.clip = Clip::Fuzz;
                self.octave = mode == 2;
                self.tone_lp.set(Shape::LowPass, 700.0 + u(v[1]) * 5000.0, 0.707, sr);
                self.tone_mix.target = 0.0;
                self.level.target = lvl(v[2], 6.0);
            }
            OrangeBox => {
                // transistor booster brightens, then op-amp into hard silicon diodes
                self.hp_in.set(Shape::HighPass, 30.0, 0.707, sr2);
                self.pre.set(Shape::HighShelf(6.0), 700.0, 0.707, sr2);
                self.gain = 3.0 + u(v[0]).powf(1.5) * 220.0;
                self.bw.set(Shape::LowPass, 9000.0, 0.707, sr2);
                self.clip = Clip::Hard;
                self.tone_lp.set(Shape::LowPass, 230.0, 0.6, sr);
                self.tone_hp.set(Shape::HighPass, 2000.0, 0.6, sr);
                self.tone_mix.target = u(v[1]);
                self.level.target = lvl(v[2], 8.0);
            }
            Rodent => {
                // LM308-style: gain-bandwidth product ~ 1 MHz/gain, so more distortion = darker
                let g = 2.0 + u(v[0]).powf(2.0) * 1500.0;
                self.hp_in.set(Shape::HighPass, 60.0, 0.707, sr2);
                self.pre.set(Shape::HighPass, 560.0 * (1.0 - 0.7 * u(v[0])), 0.6, sr2);
                self.gain = g;
                self.bw.set(Shape::LowPass, (300_000.0 / g).clamp(2500.0, sr2 * 0.45), 0.707, sr2);
                self.clip = match v[3] as usize {
                    1 => Clip::Led,
                    2 => Clip::Germanium,
                    3 => Clip::Rail,
                    _ => Clip::Hard,
                };
                // reverse filter: turning it up lowers the cutoff
                self.tone_lp.set(Shape::LowPass, 32000.0 * (475.0f32 / 32000.0).powf(u(v[1]).powf(0.6)), 0.707, sr);
                self.tone_mix.target = 0.0;
                self.level.target = lvl(v[2], 6.0);
            }
            GreenDrive => {
                self.hp_in.set(Shape::HighPass, 720.0, 0.6, sr2);
                self.pre.set(Shape::LowPass, 6000.0, 0.707, sr2);
                self.gain = 1.0 + u(v[0]).powf(1.4) * 110.0;
                self.bw.set(Shape::LowPass, 7000.0, 0.707, sr2);
                self.clip = Clip::Soft;
                // the clipped band is added to the clean path (op-amp feedback loop)
                self.blend = 1.0;
                self.tone_lp.set(Shape::LowPass, 700.0 * 7f32.powf(u(v[1])), 0.707, sr);
                self.tone_mix.target = 0.0;
                self.level.target = lvl(v[2], 6.0);
            }
            DawnBloom => {
                let hi = v[3] >= 0.5;
                self.hp_in.set(Shape::HighPass, 40.0, 0.707, sr2);
                self.pre.set(Shape::Peak(2.5), 1800.0, 0.6, sr2);
                self.gain = 1.5 + u(v[0]).powf(1.3) * if hi { 45.0 } else { 14.0 };
                self.bw.set(Shape::LowPass, 11000.0, 0.707, sr2);
                self.clip = Clip::Soft;
                self.blend = 0.0;
                self.tone_lp.set(Shape::LowPass, 1500.0 * 8f32.powf(u(v[1])), 0.707, sr);
                self.out_lp.set(Shape::LowPass, if v[4] >= 0.5 { 4500.0 } else { 18000.0 }, 0.707, sr);
                self.tone_mix.target = 0.0;
                self.level.target = lvl(v[2], 10.0);
            }
            DeltaDrive => {
                let high = v[5] >= 0.5;
                self.hp_in.set(Shape::HighPass, 50.0, 0.707, sr2);
                self.pre.set(Shape::Peak(if v[6] >= 0.5 { 6.0 } else { 0.0 }), 800.0, 0.8, sr2);
                self.gain = 2.0 + u(v[0]).powf(1.5) * if high { 300.0 } else { 60.0 };
                self.gain2 = if high { 4.0 } else { 1.5 };
                self.stage2_hp.set(Shape::HighPass, 90.0, 0.707, sr2);
                self.bw.set(Shape::LowPass, 8000.0, 0.707, sr2);
                self.clip = Clip::Soft;
                self.bass.set(Shape::LowShelf((u(v[1]) - 0.5) * 24.0), 120.0, 0.707, sr);
                self.mid.set(Shape::Peak((u(v[2]) - 0.5) * 20.0), 700.0, 0.9, sr);
                self.treble.set(Shape::HighShelf((u(v[3]) - 0.5) * 24.0), 2800.0, 0.707, sr);
                self.tone_mix.target = 0.0;
                self.level.target = lvl(v[4], 8.0);
            }
            Mosfet => {
                self.hp_in.set(Shape::HighPass, 40.0, 0.707, sr2);
                self.pre.set(Shape::Peak(3.0), 1200.0, 0.7, sr2);
                self.gain = 2.0 + u(v[0]).powf(1.6) * 600.0;
                self.bw.set(Shape::LowPass, 8500.0, 0.707, sr2);
                self.clip = Clip::Mosfet;
                self.tone_lp.set(Shape::LowPass, 900.0 * 9f32.powf(u(v[1])), 0.707, sr);
                self.bass.set(Shape::LowShelf((u(v[2]) - 0.5) * 18.0), 110.0, 0.707, sr);
                self.tone_mix.target = 0.0;
                self.level.target = lvl(v[3], 6.0);
            }
            Natural => {
                self.hp_in.set(Shape::HighPass, if v[3] >= 0.5 { 180.0 } else { 40.0 }, 0.707, sr2);
                self.pre.set(Shape::Peak(4.0), 600.0, 0.6, sr2);
                self.gain = 1.5 + u(v[0]).powf(1.4) * 90.0;
                self.bw.set(Shape::LowPass, 9000.0, 0.707, sr2);
                self.clip = Clip::Soft;
                // Spectrum: a tilt, dark at 0, flat at 5, bright at 10
                let t = (u(v[1]) - 0.5) * 16.0;
                self.bass.set(Shape::LowShelf(-t * 0.5), 600.0, 0.5, sr);
                self.treble.set(Shape::HighShelf(t), 1500.0, 0.5, sr);
                self.tone_mix.target = 0.0;
                self.level.target = lvl(v[2], 10.0);
            }
            Gilded => {
                // gain is ganged with the clean/dirty blend; lots of headroom
                let g = u(v[0]);
                self.hp_in.set(Shape::HighPass, 30.0, 0.707, sr2);
                self.pre.set(Shape::Peak(3.0 + g * 5.0), 1000.0, 0.7, sr2);
                self.pre2.set(Shape::LowShelf(-4.0 * g), 200.0, 0.7, sr2);
                self.gain = 1.0 + g.powf(1.5) * 60.0;
                self.bw.set(Shape::LowPass, 9000.0, 0.707, sr2);
                self.clip = Clip::Germanium;
                self.blend = 1.0 - 0.8 * g;
                self.treble.set(Shape::HighShelf((u(v[1]) - 0.5) * 18.0), 1800.0, 0.6, sr);
                self.tone_mix.target = 0.0;
                self.level.target = lvl(v[2], 14.0);
            }
        }
    }

    #[inline]
    fn core(&mut self, ch: usize, x: f32) -> f32 {
        use Model::*;
        let mut s = self.hp_in.run(ch, x);
        s = self.pre.run(ch, s);
        if self.m == Gilded {
            s = self.pre2.run(ch, s);
        }
        if self.octave {
            // full-wave rectifier ahead of the fuzz: the octave-up of the FZ-2/FZ-5
            s = s.abs() * 1.6 - 0.05;
        }
        let mut y = clip(self.clip, self.bw.run(ch, s * self.gain));
        match self.m {
            Triangle | DeltaDrive => {
                y = clip(self.clip, self.stage2_hp.run(ch, y) * self.gain2);
            }
            _ => {}
        }
        match self.m {
            GreenDrive => x + y * 0.8,
            Gilded => x * self.blend * 2.0 + y * (1.2 - self.blend * 0.5),
            _ => y,
        }
    }
}

impl Pedal for Drive {
    fn process(&mut self, l: &mut [f32], r: &mut [f32], _ctx: &Ctx) {
        use Model::*;
        for i in 0..l.len() {
            let tm = self.tone_mix.next();
            let lv = self.level.next();
            for (ch, s) in [(0usize, &mut l[i]), (1, &mut r[i])] {
                let x = *s;
                // 2x: the midpoint and the sample itself, then low-pass and keep every other
                let mid = 0.5 * (self.os.prev[ch] + x);
                self.os.prev[ch] = x;
                let a = self.core(ch, mid);
                let _ = self.os.aa[ch].run(0, a);
                let b = self.core(ch, x);
                let y0 = self.os.aa[ch].run(0, b);
                let mut y = self.dc.run(ch, y0);
                y = match self.m {
                    Triangle | OrangeBox => self.tone_lp.run(ch, y) * (1.0 - tm) + self.tone_hp.run(ch, y) * tm,
                    FuzzStation | Rodent | GreenDrive | Mosfet => {
                        let t = self.tone_lp.run(ch, y);
                        if self.m == Mosfet { self.bass.run(ch, t) } else { t }
                    }
                    DawnBloom => self.out_lp.run(ch, self.tone_lp.run(ch, y)),
                    DeltaDrive => self.treble.run(ch, self.mid.run(ch, self.bass.run(ch, y))),
                    Natural => self.treble.run(ch, self.bass.run(ch, y)),
                    Gilded => self.treble.run(ch, y),
                };
                *s = y * lv;
            }
        }
    }
    fn set(&mut self, index: usize, v: f32) {
        if index < 8 {
            self.v[index] = v;
            self.update();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn thd_and_level(m: Model, drive: f32) -> (f32, f32) {
        let sr = 48000.0;
        let ctx = Ctx::new(sr, 120.0);
        let mut d = Drive::new(sr, m);
        d.set(0, drive);
        let f = 220.0;
        let n = 9600;
        let mut l: Vec<f32> = (0..n).map(|i| (2.0 * std::f32::consts::PI * f * i as f32 / sr).sin() * 0.2).collect();
        let mut r = l.clone();
        d.process(&mut l, &mut r, &ctx);
        let tail = &l[4800..];
        // energy at the fundamental vs total
        let (mut c, mut s) = (0.0, 0.0);
        for (i, y) in tail.iter().enumerate() {
            let t = 2.0 * std::f32::consts::PI * f * (i + 4800) as f32 / sr;
            c += y * t.cos();
            s += y * t.sin();
        }
        let fund = 2.0 * (c * c + s * s).sqrt() / tail.len() as f32;
        let rms = (tail.iter().map(|v| v * v).sum::<f32>() / tail.len() as f32).sqrt();
        let fund_rms = fund / 2f32.sqrt();
        let thd = ((rms * rms - fund_rms * fund_rms).max(0.0)).sqrt() / fund_rms.max(1e-9);
        (thd, rms)
    }

    #[test]
    fn more_drive_means_more_distortion_for_every_model() {
        for m in Model::ALL {
            let (lo, _) = thd_and_level(m, 1.0);
            let (hi, rms) = thd_and_level(m, 10.0);
            assert!(rms.is_finite() && rms > 1e-4, "{m:?} silent");
            assert!(hi > lo, "{m:?}: THD {lo} -> {hi}");
        }
    }

    #[test]
    fn fuzzes_distort_more_than_the_transparent_drives() {
        let (muff, _) = thd_and_level(Model::Triangle, 7.0);
        let (bloom, _) = thd_and_level(Model::DawnBloom, 3.0);
        let (gilded, _) = thd_and_level(Model::Gilded, 2.0);
        assert!(muff > 2.0 * bloom && muff > 2.0 * gilded, "{muff} {bloom} {gilded}");
    }
}

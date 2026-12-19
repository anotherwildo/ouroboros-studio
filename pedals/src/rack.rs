//! Rack gear.
//!
//! - **Dimension rack**: four push-buttons of fixed, subtle stereo widening in
//!   the spirit of the classic 80s dimension units (two bucket-brigade lines
//!   swept by one triangle wave, each fed back out of phase into the other side).
//!   Buttons can be combined.
//! - **Rack compressor**: five styles of studio compressor.
//!   FET (fast, aggressive, with "all buttons" mode), Opto (smooth, with
//!   program-dependent release), VCA bus (clean, punchy glue), Vari-mu (soft
//!   knee, slow and thick) and Multiband (three bands, each with its own amount).

use crate::dsp::*;
use crate::pedal::{Ctx, ParamSpec, Pedal, Reading};
use std::f32::consts::PI;

// --------------------------------------------------------------- dimension

const DIM_MODES: [&str; 7] = ["1", "2", "3", "4", "1 + 4", "2 + 4", "3 + 4"];

pub struct Dimension {
    sr: f32,
    mode: usize,
    lines: [Vec<f32>; 2],
    w: usize,
    phase: f32,
    hp: Biquad,
    lp: Biquad,
    level: Smooth,
    mix: Smooth,
}

impl Dimension {
    pub fn specs() -> Vec<ParamSpec> {
        vec![
            ParamSpec::choice("mode", "Mode buttons", &DIM_MODES, 1),
            ParamSpec::knob("mix", "Mix", 0.0, 100.0, 100.0, "%"),
            ParamSpec::knob("level", "Level", -12.0, 12.0, 0.0, "dB"),
        ]
    }
    pub fn new(sr: f32) -> Self {
        let n = (0.03 * sr) as usize;
        let mut d = Self { sr, mode: 1, lines: [vec![0.0; n], vec![0.0; n]], w: 0, phase: 0.0, hp: Biquad::default(), lp: Biquad::default(), level: Smooth::new(1.0, sr), mix: Smooth::new(1.0, sr) };
        // the wet path is band-limited like the BBD originals
        d.hp.set(Shape::HighPass, 180.0, 0.707, sr);
        d.lp.set(Shape::LowPass, 9000.0, 0.707, sr);
        d
    }
    /// (rate Hz, depth ms) for a button.
    fn button(b: usize) -> (f32, f32) {
        match b {
            0 => (0.25, 0.9),
            1 => (0.25, 1.6),
            2 => (0.25, 2.3),
            _ => (0.5, 2.0),
        }
    }
    fn tap(&self, ch: usize, d: f32) -> f32 {
        let buf = &self.lines[ch];
        let n = buf.len();
        let d = d.clamp(1.0, n as f32 - 2.0);
        let pos = self.w as f32 + n as f32 - d;
        let i = pos as usize;
        let f = pos - i as f32;
        buf[i % n] + (buf[(i + 1) % n] - buf[i % n]) * f
    }
}

impl Pedal for Dimension {
    fn process(&mut self, l: &mut [f32], r: &mut [f32], _ctx: &Ctx) {
        let (rate, depth) = match self.mode {
            m @ 0..=3 => Self::button(m),
            m => {
                // combinations average the two buttons and deepen a little
                let (r1, d1) = Self::button(m - 4);
                let (r2, d2) = Self::button(3);
                ((r1 + r2) * 0.5, (d1 + d2) * 0.6)
            }
        };
        let ms = self.sr * 0.001;
        let n = self.lines[0].len();
        for i in 0..l.len() {
            self.phase = (self.phase + rate / self.sr) % 1.0;
            let tri = 1.0 - (2.0 * self.phase - 1.0).abs();
            let mono = 0.5 * (l[i] + r[i]);
            let x = self.lp.run(0, self.hp.run(0, mono));
            self.lines[0][self.w] = x;
            self.lines[1][self.w] = x;
            let a = self.tap(0, (4.0 + depth * tri) * ms);
            let b = self.tap(1, (4.0 + depth * (1.0 - tri)) * ms);
            self.w = (self.w + 1) % n;
            let g = self.level.next();
            let m = self.mix.next();
            // each side: dry + its line - the other line (the out-of-phase cross mix)
            let wl = mono + (a - b) * 0.5;
            let wr = mono + (b - a) * 0.5;
            l[i] = (l[i] * (1.0 - m) + wl * m) * g;
            r[i] = (r[i] * (1.0 - m) + wr * m) * g;
        }
        let _ = PI;
    }
    fn set(&mut self, index: usize, v: f32) {
        match index {
            0 => self.mode = v as usize,
            1 => self.mix.target = v / 100.0,
            2 => self.level.target = db_to_gain(v),
            _ => {}
        }
    }
}

// --------------------------------------------------------- rack compressor

pub const COMP_STYLES: [&str; 5] = ["FET (fast)", "Opto (smooth)", "VCA bus (glue)", "Vari-mu (tube)", "Multiband"];

pub struct RackComp {
    sr: f32,
    v: [f32; 12],
    gr: [f32; 3],
    opto_slow: f32,
    env: [f32; 3],
    split_lo: Biquad,
    split_hi: Biquad,
    sc_hp: Biquad,
    makeup: Smooth,
    mix: Smooth,
}

impl RackComp {
    pub fn specs() -> Vec<ParamSpec> {
        vec![
            ParamSpec::choice("style", "Style", &COMP_STYLES, 0),
            ParamSpec::knob("threshold", "Threshold / input", -50.0, 0.0, -20.0, "dB"),
            ParamSpec::choice("ratio", "Ratio", &["1.5:1", "2:1", "4:1", "8:1", "12:1", "20:1", "All buttons"], 2),
            ParamSpec::log_knob("attack", "Attack", 0.02, 100.0, 5.0, "ms"),
            ParamSpec::log_knob("release", "Release", 20.0, 2500.0, 200.0, "ms"),
            ParamSpec::switch("auto", "Auto release", false),
            ParamSpec::knob("knee", "Knee", 0.0, 24.0, 6.0, "dB"),
            ParamSpec::log_knob("sc_hp", "Sidechain high-pass", 20.0, 500.0, 20.0, "Hz"),
            ParamSpec::knob("color", "Color (saturation)", 0.0, 10.0, 3.0, ""),
            ParamSpec::knob("makeup", "Makeup", -6.0, 24.0, 4.0, "dB"),
            ParamSpec::knob("mix", "Mix (parallel)", 0.0, 100.0, 100.0, "%"),
            ParamSpec::knob("band_tilt", "Multiband: lows ↔ highs", -100.0, 100.0, 0.0, ""),
        ]
    }
    pub fn new(sr: f32) -> Self {
        let mut c = Self {
            sr,
            v: [0.0, -20.0, 2.0, 5.0, 200.0, 0.0, 6.0, 20.0, 3.0, 4.0, 100.0, 0.0],
            gr: [0.0; 3],
            opto_slow: 0.0,
            env: [0.0; 3],
            split_lo: Biquad::default(),
            split_hi: Biquad::default(),
            sc_hp: Biquad::default(),
            makeup: Smooth::new(db_to_gain(4.0), sr),
            mix: Smooth::new(1.0, sr),
        };
        c.split_lo.set(Shape::LowPass, 200.0, 0.5, sr);
        c.split_hi.set(Shape::HighPass, 2500.0, 0.5, sr);
        c.sc_hp.set(Shape::HighPass, 20.0, 0.707, sr);
        c.makeup.snap();
        c.mix.snap();
        c
    }

    /// Gain-reduction curve (dB of reduction for `x` dB of input).
    fn curve(x: f32, thr: f32, ratio: f32, knee: f32) -> f32 {
        let over = x - thr;
        let slope = 1.0 - 1.0 / ratio;
        if knee > 0.0 && over.abs() < knee * 0.5 {
            slope * (over + knee * 0.5).powi(2) / (2.0 * knee)
        } else if over > 0.0 {
            slope * over
        } else {
            0.0
        }
    }

    fn ratio(&self) -> (f32, bool) {
        match self.v[2] as usize {
            0 => (1.5, false),
            1 => (2.0, false),
            2 => (4.0, false),
            3 => (8.0, false),
            4 => (12.0, false),
            5 => (20.0, false),
            _ => (20.0, true),
        }
    }
}

impl Pedal for RackComp {
    fn process(&mut self, l: &mut [f32], r: &mut [f32], _ctx: &Ctx) {
        let sr = self.sr;
        let style = self.v[0] as usize;
        let thr = self.v[1];
        let (mut ratio, all_buttons) = self.ratio();
        let mut knee = self.v[6];
        let mut att_ms = self.v[3];
        let rel_ms = self.v[4];
        let auto = self.v[5] >= 0.5;
        let color = self.v[8] / 10.0;
        let sc_on = self.v[7] > 21.0;
        match style {
            0 => {
                // FET: very fast and hard; "all buttons" overshoots into crunch
                att_ms = att_ms.min(0.8);
                knee = knee.min(2.0);
                if all_buttons {
                    ratio = 30.0;
                }
            }
            1 => {
                // Opto: fixed ~10 ms attack, soft, about 3:1 on average
                att_ms = 10.0;
                knee = knee.max(10.0);
                ratio = ratio.min(4.0);
            }
            3 => {
                // Vari-mu: the ratio rises with level; very soft knee, slow
                knee = knee.max(18.0);
                att_ms = att_ms.max(15.0);
            }
            _ => {}
        }
        let att = coef(att_ms, sr);
        let tilt = self.v[11] / 100.0;
        let bands = if style == 4 { 3 } else { 1 };
        for i in 0..l.len() {
            let xs = [l[i], r[i]];
            let mut out = [0.0f32; 2];
            if bands == 1 {
                let det = if sc_on { self.sc_hp.run(0, 0.5 * (xs[0] + xs[1])).abs() } else { xs[0].abs().max(xs[1].abs()) };
                // VCA and vari-mu read RMS; FET and opto read peaks
                let lvl = if style == 2 || style == 3 {
                    self.env[0] = self.env[0] * 0.995 + det * det * 0.005;
                    self.env[0].sqrt() * 1.414
                } else {
                    det
                };
                let x_db = gain_to_db(lvl);
                let rr = if style == 3 { ratio.min(2.0) + ((x_db - thr).max(0.0) / 6.0) } else { ratio };
                let want = Self::curve(x_db, thr, rr, knee);
                let rel = if style == 1 {
                    // opto: fast first stage, slow second stage that charges with long gain reduction
                    self.opto_slow += (self.gr[0] - self.opto_slow) * (1.0 - coef(1500.0, sr));
                    let slow = (self.opto_slow / 10.0).clamp(0.0, 1.0);
                    coef(60.0 + slow * 1500.0, sr)
                } else if auto {
                    // program-dependent: short peaks recover fast, sustained squash slowly
                    coef(rel_ms * (0.3 + (self.gr[0] / 6.0).min(2.0)), sr)
                } else {
                    coef(rel_ms, sr)
                };
                let k = if want > self.gr[0] { att } else { rel };
                self.gr[0] = want + (self.gr[0] - want) * k;
                let g = db_to_gain(-self.gr[0]);
                for c in 0..2 {
                    out[c] = xs[c] * g;
                }
            } else {
                // multiband: split, compress each band, sum
                for c in 0..2 {
                    out[c] = 0.0;
                }
                let lo = [self.split_lo.run(0, xs[0]), self.split_lo.run(1, xs[1])];
                let hi = [self.split_hi.run(0, xs[0]), self.split_hi.run(1, xs[1])];
                let mid = [xs[0] - lo[0] - hi[0], xs[1] - lo[1] - hi[1]];
                for (b, band) in [lo, mid, hi].iter().enumerate() {
                    let amt = match b {
                        0 => 1.0 - tilt.max(0.0),
                        2 => 1.0 + tilt.min(0.0),
                        _ => 1.0,
                    };
                    let x_db = gain_to_db(band[0].abs().max(band[1].abs()));
                    let want = Self::curve(x_db, thr, ratio, knee) * amt;
                    let k = if want > self.gr[b] { att } else { coef(rel_ms, sr) };
                    self.gr[b] = want + (self.gr[b] - want) * k;
                    let g = db_to_gain(-self.gr[b]);
                    out[0] += band[0] * g;
                    out[1] += band[1] * g;
                }
            }
            let mk = self.makeup.next();
            let m = self.mix.next();
            for c in 0..2 {
                let mut y = out[c] * mk;
                if color > 0.0 {
                    // each style colours differently: FET odd/hard, tube even/soft, VCA barely
                    let drive = 1.0 + color * match style { 0 => 2.5, 3 => 1.8, 1 => 1.0, _ => 0.4 };
                    y = if style == 3 { ((y * drive) + 0.15 * (y * drive).powi(2)).tanh() / drive } else { (y * drive).tanh() / drive };
                }
                let xs_c = xs[c];
                let res = xs_c * (1.0 - m) + y * m;
                if c == 0 {
                    l[i] = res;
                } else {
                    r[i] = res;
                }
            }
        }
    }
    fn set(&mut self, index: usize, v: f32) {
        if index < 12 {
            self.v[index] = v;
        }
        match index {
            7 => self.sc_hp.set(Shape::HighPass, v, 0.707, self.sr),
            9 => self.makeup.target = db_to_gain(v),
            10 => self.mix.target = v / 100.0,
            _ => {}
        }
    }
    fn reading(&self) -> Reading {
        let gr = self.gr.iter().fold(0.0f32, |m, v| m.max(*v));
        Reading { value: None, reduction_db: gr, activity: (gr / 12.0).min(1.0) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_style_reduces_loud_signals() {
        let sr = 48000.0;
        let ctx = Ctx::new(sr, 120.0);
        for style in 0..5 {
            let mut c = RackComp::new(sr);
            c.set(0, style as f32);
            c.set(1, -30.0);
            c.set(9, 0.0);
            c.set(8, 0.0);
            let mut peak_in = 0.0f32;
            let mut peak_out = 0.0f32;
            for b in 0..200 {
                let mut l: Vec<f32> = (0..256).map(|i| ((b * 256 + i) as f32 * 0.02).sin() * 0.8).collect();
                let mut r = l.clone();
                peak_in = peak_in.max(l.iter().fold(0.0, |m, v| m.max(v.abs())));
                c.process(&mut l, &mut r, &ctx);
                if b > 150 {
                    peak_out = peak_out.max(l.iter().fold(0.0, |m, v| m.max(v.abs())));
                }
                assert!(l.iter().all(|v| v.is_finite()));
            }
            assert!(peak_out < peak_in * 0.7, "style {style}: {peak_in} -> {peak_out}");
            assert!(c.reading().reduction_db > 3.0, "style {style}");
        }
    }

    #[test]
    fn dimension_widens_a_mono_signal() {
        let sr = 48000.0;
        let ctx = Ctx::new(sr, 120.0);
        let mut d = Dimension::new(sr);
        let mut side = 0.0;
        for b in 0..100 {
            let mut l: Vec<f32> = (0..256).map(|i| ((b * 256 + i) as f32 * 0.07).sin() * 0.5).collect();
            let mut r = l.clone();
            d.process(&mut l, &mut r, &ctx);
            side += l.iter().zip(&r).map(|(a, b)| (a - b).abs()).sum::<f32>();
        }
        assert!(side > 10.0, "{side}");
    }
}

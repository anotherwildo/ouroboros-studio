//! Two big ambient reverbs on one engine: an 8-line feedback delay network with
//! modulated lines, input diffusion, a shimmer pitch-shifter in the loop and freeze.
//!
//! - **Starfield**: in the spirit of Strymon's NightSky. Shimmer (octave, fifth
//!   or both) in the feedback, a resonant filter over the tail with its own
//!   sweep, texture (diffusion) and freeze.
//! - **Event Horizon**: in the spirit of Eventide's Blackhole. Sizes far past a
//!   real room, Gravity (positive is a long decay, negative swells in reverse
//!   after each note), feedback past 100% for drones, low/high tone and freeze.

use crate::dsp::*;
use crate::pedal::{Ctx, ParamSpec, Pedal, Reading};
use std::f32::consts::PI;

const BASE: [f32; 8] = [1009.0, 1153.0, 1301.0, 1471.0, 1663.0, 1873.0, 2111.0, 2381.0];
const MAX_SIZE: f32 = 3.0;

#[derive(Clone, Copy, PartialEq)]
pub enum Flavor {
    Starfield,
    Horizon,
}

struct Line {
    buf: Vec<f32>,
    w: usize,
    len: f32,
    lp: f32,
    hp: f32,
    phase: f32,
}

impl Line {
    fn read(&self, d: f32) -> f32 {
        let n = self.buf.len();
        let d = d.clamp(2.0, n as f32 - 3.0);
        let pos = self.w as f32 + n as f32 - d;
        let i = pos as usize;
        let f = pos - i as f32;
        let a = self.buf[i % n];
        let b = self.buf[(i + 1) % n];
        a + (b - a) * f
    }
    fn write(&mut self, x: f32) {
        self.buf[self.w] = x;
        self.w = (self.w + 1) % self.buf.len();
    }
}

struct Allpass {
    buf: Vec<f32>,
    i: usize,
}

impl Allpass {
    fn run(&mut self, x: f32, g: f32) -> f32 {
        let d = self.buf[self.i];
        let v = x + g * d;
        self.buf[self.i] = v;
        self.i = (self.i + 1) % self.buf.len();
        d - g * v
    }
}

/// Granular pitch shifter: two read heads sliding through a short buffer,
/// crossfaded with a sine window.
struct Shifter {
    buf: Vec<f32>,
    w: usize,
    phase: f32,
    win: f32,
}

impl Shifter {
    fn new(sr: f32) -> Self {
        let win = (0.06 * sr).max(64.0);
        Self { buf: vec![0.0; (win as usize) * 2 + 8], w: 0, phase: 0.0, win }
    }
    fn run(&mut self, x: f32, ratio: f32) -> f32 {
        let n = self.buf.len();
        self.buf[self.w] = x;
        self.phase = (self.phase + (1.0 - ratio) / self.win).rem_euclid(1.0);
        let mut y = 0.0;
        for k in 0..2 {
            let p = (self.phase + 0.5 * k as f32).rem_euclid(1.0);
            let d = 2.0 + p * self.win;
            let pos = self.w as f32 + n as f32 - d;
            let i = pos as usize;
            let f = pos - i as f32;
            let s = self.buf[i % n] + (self.buf[(i + 1) % n] - self.buf[i % n]) * f;
            y += s * (PI * p).sin();
        }
        self.w = (self.w + 1) % n;
        y * 0.75
    }
}

pub struct Reverb {
    flavor: Flavor,
    sr: f32,
    v: Vec<f32>,
    lines: Vec<Line>,
    diff: Vec<Allpass>,
    pre: Vec<f32>,
    pre_w: usize,
    shift_a: Shifter,
    shift_b: Shifter,
    size: Smooth,
    mix: Smooth,
    tail_svf: Svf,
    env: f32,
    swell: f32,
    lfo: f32,
    level: f32,
}

impl Reverb {
    pub fn specs(flavor: Flavor) -> Vec<ParamSpec> {
        match flavor {
            Flavor::Starfield => vec![
                ParamSpec::knob("mix", "Mix", 0.0, 100.0, 40.0, "%"),
                ParamSpec::log_knob("decay", "Decay", 0.5, 30.0, 6.0, "s"),
                ParamSpec::knob("size", "Size", 0.2, 2.0, 1.2, ""),
                ParamSpec::log_knob("predelay", "Pre-delay", 1.0, 500.0, 20.0, "ms"),
                ParamSpec::knob("shimmer", "Shimmer", 0.0, 100.0, 30.0, "%"),
                ParamSpec::choice("interval", "Interval", &["Octave up", "Fifth up", "Octave + fifth", "Octave down"], 0),
                ParamSpec::choice("filter", "Filter", &["Off", "Low-pass", "Band-pass", "High-pass"], 1),
                ParamSpec::log_knob("cutoff", "Filter freq", 150.0, 12000.0, 3500.0, "Hz"),
                ParamSpec::knob("resonance", "Resonance", 0.5, 12.0, 1.5, ""),
                ParamSpec::knob("sweep", "Filter sweep", 0.0, 100.0, 0.0, "%"),
                ParamSpec::knob("texture", "Texture", 0.0, 100.0, 70.0, "%"),
                ParamSpec::knob("mod_depth", "Mod depth", 0.0, 100.0, 35.0, "%"),
                ParamSpec::log_knob("mod_rate", "Mod speed", 0.05, 5.0, 0.4, "Hz"),
                ParamSpec::switch("freeze", "Freeze", false),
            ],
            Flavor::Horizon => vec![
                ParamSpec::knob("mix", "Mix", 0.0, 100.0, 45.0, "%"),
                ParamSpec::knob("gravity", "Gravity", -100.0, 100.0, 60.0, ""),
                ParamSpec::knob("size", "Size", 0.2, 3.0, 2.2, ""),
                ParamSpec::log_knob("predelay", "Pre-delay", 1.0, 2000.0, 30.0, "ms"),
                ParamSpec::knob("feedback", "Feedback", 0.0, 110.0, 50.0, "%"),
                ParamSpec::knob("low", "Low", -12.0, 12.0, 0.0, "dB"),
                ParamSpec::knob("high", "High", -12.0, 12.0, -3.0, "dB"),
                ParamSpec::knob("mod_depth", "Mod depth", 0.0, 100.0, 40.0, "%"),
                ParamSpec::log_knob("mod_rate", "Mod rate", 0.05, 5.0, 0.6, "Hz"),
                ParamSpec::switch("freeze", "Freeze", false),
            ],
        }
    }

    pub fn new(sr: f32, flavor: Flavor) -> Self {
        let scale = sr / 48000.0;
        let lines = BASE
            .iter()
            .enumerate()
            .map(|(i, b)| Line { buf: vec![0.0; (b * MAX_SIZE * scale) as usize + 512], w: 0, len: *b, lp: 0.0, hp: 0.0, phase: i as f32 / 8.0 })
            .collect();
        let diff = [142.0f32, 107.0, 379.0, 277.0, 151.0, 113.0, 389.0, 283.0]
            .iter()
            .map(|d| Allpass { buf: vec![0.0; (d * scale) as usize + 1], i: 0 })
            .collect();
        let specs = Self::specs(flavor);
        let v = specs.iter().map(|s| s.default).collect();
        Self {
            flavor,
            sr,
            v,
            lines,
            diff,
            pre: vec![0.0; (2.1 * sr) as usize],
            pre_w: 0,
            shift_a: Shifter::new(sr),
            shift_b: Shifter::new(sr),
            size: Smooth::new(1.2, sr),
            mix: Smooth::new(0.4, sr),
            tail_svf: Svf::default(),
            env: 0.0,
            swell: 0.0,
            lfo: 0.0,
            level: 0.0,
        }
        .init(specs)
    }

    fn init(mut self, specs: Vec<ParamSpec>) -> Self {
        for (i, s) in specs.iter().enumerate() {
            self.set(i, s.default);
        }
        self.size.snap();
        self.mix.snap();
        self
    }

    fn p(&self, key: &str) -> f32 {
        Self::specs(self.flavor).iter().position(|s| s.key == key).map(|i| self.v[i]).unwrap_or(0.0)
    }
}

impl Pedal for Reverb {
    fn process(&mut self, l: &mut [f32], r: &mut [f32], _ctx: &Ctx) {
        let sr = self.sr;
        let scale = sr / 48000.0;
        let sky = self.flavor == Flavor::Starfield;
        // read the controls once per block (string lookups stay off the per-sample path)
        let (decay_s, predelay, mod_depth, mod_rate, freeze);
        let (mut shimmer, mut ratio_a, mut ratio_b, mut filt, mut cutoff, mut reso, mut sweep, mut texture) = (0.0, 2.0, 2.0, 0.0, 0.0, 1.0, 0.0, 0.7);
        let (mut gravity, mut fb, mut low_db, mut high_db) = (1.0, 0.0, 0.0, 0.0);
        if sky {
            decay_s = self.v[1];
            predelay = self.v[3];
            shimmer = self.v[4] / 100.0;
            (ratio_a, ratio_b) = match self.v[5] as usize {
                0 => (2.0, 2.0),
                1 => (1.4983, 1.4983),
                2 => (2.0, 1.4983),
                _ => (0.5, 0.5),
            };
            filt = self.v[6];
            cutoff = self.v[7];
            reso = self.v[8];
            sweep = self.v[9] / 100.0;
            texture = self.v[10] / 100.0;
            mod_depth = self.v[11] / 100.0;
            mod_rate = self.v[12];
            freeze = self.v[13] >= 0.5;
        } else {
            gravity = self.v[1] / 100.0;
            decay_s = 0.4 + gravity.abs().powf(2.0) * 60.0;
            predelay = self.v[3];
            fb = self.v[4] / 100.0;
            low_db = self.v[5];
            high_db = self.v[6];
            mod_depth = self.v[7] / 100.0;
            mod_rate = self.v[8];
            freeze = self.v[9] >= 0.5;
        }
        let pre_d = ((predelay * 0.001 * sr) as usize).clamp(1, self.pre.len() - 1);
        // damping: one-pole low-pass in each line; Horizon's High knob sets it
        let damp = if sky { 0.25 - 0.2 * (1.0 - texture) } else { (0.35 - high_db / 40.0).clamp(0.02, 0.8) };
        let low_g = db_to_gain(low_db);
        let lfo_inc = mod_rate / sr;
        let env_rel = coef(250.0, sr);
        let swell_k = 1.0 - coef(900.0, sr);
        let diff_g = if sky { 0.45 + 0.3 * texture } else { 0.6 };
        // Horizon's feedback lifts the loop gain toward (and past) unity
        let extra = if sky { 0.0 } else { fb * 0.06 };

        for i in 0..l.len() {
            let size = self.size.next();
            let mix = self.mix.next();
            let dry_in = 0.5 * (l[i] + r[i]);
            self.lfo = (self.lfo + lfo_inc) % 1.0;

            // input: pre-delay then diffusion (two chains, one per side)
            self.pre[self.pre_w] = if freeze { 0.0 } else { dry_in };
            let pd = self.pre[(self.pre_w + self.pre.len() - pre_d) % self.pre.len()];
            self.pre_w = (self.pre_w + 1) % self.pre.len();
            let (mut il, mut ir) = (pd, pd);
            for k in 0..4 {
                il = self.diff[k].run(il, diff_g);
                ir = self.diff[k + 4].run(ir, diff_g);
            }

            // read the eight lines with slow modulation
            let mut o = [0.0f32; 8];
            for (k, ln) in self.lines.iter_mut().enumerate() {
                // frozen: whole-sample reads so the loop is lossless (interpolation would dull it)
                o[k] = if freeze {
                    ln.read((ln.len * size * scale).round())
                } else {
                    let m = (2.0 * PI * (self.lfo + ln.phase)).sin() * mod_depth * 18.0 * scale;
                    ln.read(ln.len * size * scale + m)
                };
            }
            // Hadamard-style mix (orthogonal, energy preserving)
            let mut h = o;
            let mut step = 1;
            while step < 8 {
                for blk in (0..8).step_by(step * 2) {
                    for j in blk..blk + step {
                        let (a, b) = (h[j], h[j + step]);
                        h[j] = a + b;
                        h[j + step] = a - b;
                    }
                }
                step *= 2;
            }
            let norm = 1.0 / (8f32).sqrt();
            let out_l = (o[0] - o[2] + o[4] - o[6]) * 0.5;
            let out_r = (o[1] - o[3] + o[5] - o[7]) * 0.5;

            // shimmer: pitch-shift part of what goes back into the tank
            let tank = (out_l + out_r) * 0.5;
            let shim = if shimmer > 0.0 { 0.5 * (self.shift_a.run(tank, ratio_a) + self.shift_b.run(tank, ratio_b)) * shimmer } else { 0.0 };

            for (k, ln) in self.lines.iter_mut().enumerate() {
                let len_s = ln.len * size * scale;
                let g = if freeze { 1.0 } else { (10f32.powf(-3.0 * len_s / (decay_s * sr)) + extra).min(1.02) };
                let mut x = h[k] * norm * g;
                if !freeze {
                    ln.lp += (x - ln.lp) * (1.0 - damp);
                    x = ln.lp;
                    // Horizon's Low shelf: keep or trim the lows in the loop
                    ln.hp += (x - ln.hp) * 0.004;
                    x = x - ln.hp * (1.0 - low_g.min(1.0)) + ln.hp * (low_g - 1.0).max(0.0) * 0.1;
                    x += shim * 0.35;
                    x += if k % 2 == 0 { il } else { ir } * 0.35;
                }
                // soft limit so feedback past 100% blooms instead of exploding
                ln.write((x * 0.8).tanh() / 0.8);
            }

            let mut wl = out_l;
            let mut wr = out_r;
            if sky && filt >= 0.5 {
                let f = cutoff * (2.0f32).powf(sweep * 2.5 * (2.0 * PI * self.lfo * 0.5).sin());
                let (lp_l, bp_l, hp_l) = self.tail_svf.run(0, wl, f, reso, sr);
                let (lp_r, bp_r, hp_r) = self.tail_svf.run(1, wr, f, reso, sr);
                (wl, wr) = match filt as usize {
                    1 => (lp_l, lp_r),
                    2 => (bp_l * (1.0 / reso).max(0.25) * 2.0, bp_r * (1.0 / reso).max(0.25) * 2.0),
                    _ => (hp_l, hp_r),
                };
            }
            // negative Gravity: the tail swells in after each note, like a reversed reverb
            if !sky && gravity < 0.0 {
                let x = dry_in.abs();
                self.env = if x > self.env { x } else { self.env * env_rel };
                let target = if self.env > 0.02 { 0.0 } else { 1.0 };
                let k = if target < self.swell { 1.0 - coef(15.0, sr) } else { swell_k };
                self.swell += (target - self.swell) * k * (0.3 + gravity.abs());
                let g = 0.15 + 0.85 * self.swell;
                wl *= g;
                wr *= g;
            }
            self.level = self.level * 0.9995 + (wl.abs() + wr.abs()) * 0.0005;
            l[i] = l[i] * (1.0 - mix) + wl * mix * 1.4;
            r[i] = r[i] * (1.0 - mix) + wr * mix * 1.4;
        }
    }

    fn set(&mut self, index: usize, v: f32) {
        if index >= self.v.len() {
            return;
        }
        self.v[index] = v;
        match index {
            0 => self.mix.target = v / 100.0,
            2 => self.size.target = v,
            _ => {}
        }
    }

    fn reset(&mut self) {
        for ln in &mut self.lines {
            ln.buf.fill(0.0);
            ln.lp = 0.0;
            ln.hp = 0.0;
        }
        for a in &mut self.diff {
            a.buf.fill(0.0);
        }
        self.pre.fill(0.0);
    }

    fn reading(&self) -> Reading {
        let frozen = self.p("freeze") >= 0.5;
        Reading { value: None, reduction_db: 0.0, activity: if frozen { 1.0 } else { (self.level * 20.0).min(1.0) } }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(flavor: Flavor, set: &[(usize, f32)], secs: f32) -> Vec<f32> {
        let sr = 48000.0;
        let mut rv = Reverb::new(sr, flavor);
        for &(i, v) in set {
            rv.set(i, v);
        }
        let ctx = Ctx::new(sr, 120.0);
        let n = (sr * secs) as usize;
        let mut out = Vec::with_capacity(n);
        let mut pos = 0;
        while pos < n {
            let mut l = vec![0.0f32; 256];
            let mut r = vec![0.0f32; 256];
            if pos == 0 {
                l[0] = 1.0;
                r[0] = 1.0;
            }
            rv.process(&mut l, &mut r, &ctx);
            out.extend_from_slice(&l);
            pos += 256;
        }
        out
    }

    fn rms(x: &[f32]) -> f32 {
        (x.iter().map(|v| v * v).sum::<f32>() / x.len() as f32).sqrt()
    }

    #[test]
    fn longer_decay_rings_longer_and_stays_finite() {
        let short = run(Flavor::Starfield, &[(0, 100.0), (1, 1.0), (4, 0.0)], 4.0);
        let long = run(Flavor::Starfield, &[(0, 100.0), (1, 20.0), (4, 0.0)], 4.0);
        let tail = |x: &Vec<f32>| rms(&x[48000 * 3..]);
        assert!(long.iter().all(|v| v.is_finite()));
        assert!(tail(&long) > 20.0 * tail(&short), "{} vs {}", tail(&long), tail(&short));
    }

    #[test]
    fn horizon_feedback_past_100_stays_bounded() {
        let out = run(Flavor::Horizon, &[(0, 100.0), (1, 100.0), (4, 110.0)], 8.0);
        let peak = out.iter().fold(0.0f32, |m, v| m.max(v.abs()));
        assert!(peak.is_finite() && peak < 4.0, "peak {peak}");
    }

    #[test]
    fn freeze_holds_the_tail() {
        let sr = 48000.0;
        let mut rv = Reverb::new(sr, Flavor::Horizon);
        rv.set(0, 100.0);
        let ctx = Ctx::new(sr, 120.0);
        let mut energy = vec![];
        for b in 0..(sr as usize * 6 / 256) {
            let mut l = vec![0.0f32; 256];
            let mut r = vec![0.0f32; 256];
            if b < 40 {
                for (i, s) in l.iter_mut().enumerate() {
                    *s = ((b * 256 + i) as f32 * 0.05).sin() * 0.3;
                }
                r.copy_from_slice(&l);
            }
            if b == 60 {
                rv.set(9, 1.0);
            }
            rv.process(&mut l, &mut r, &ctx);
            energy.push(rms(&l));
        }
        // average over a second: a frozen tank's output swings from block to block
        let at = |s: f32| {
            let a = (s * sr / 256.0) as usize;
            energy[a - 90..a + 90].iter().sum::<f32>()
        };
        assert!(at(5.5) > 0.3 * at(1.5), "frozen tail faded: {} -> {}", at(1.5), at(5.5));
    }
}

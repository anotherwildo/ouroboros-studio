//! Two delays:
//!
//! - **Rack 83**: in the spirit of BOSS's SDE-3000 rack delay. Clean 80s
//!   digital repeats with separate left and right times, a feedback phase
//!   switch, a high-cut in the loop, chorus-style modulation, and tempo sync.
//! - **Bucket Brigade**: in the spirit of Strymon's Brigadier. A bucket-brigade
//!   (BBD) delay: each repeat gets darker and grittier, the clock-limited
//!   bandwidth narrows as the time gets longer, and changing the time bends
//!   the pitch like the real chips do.

use crate::dsp::*;
use crate::pedal::{Ctx, ParamSpec, Pedal, Reading};
use std::f32::consts::PI;

const DIVS: [&str; 8] = ["Free", "1/4", "1/8 dotted", "1/8", "1/4 triplet", "1/8 triplet", "1/16", "1/2"];
const DIV_BEATS: [f64; 8] = [0.0, 1.0, 0.75, 0.5, 2.0 / 3.0, 1.0 / 3.0, 0.25, 2.0];

#[derive(Clone, Copy, PartialEq)]
pub enum Flavor {
    Rack,
    Bucket,
}

struct Ring {
    buf: Vec<f32>,
    w: usize,
}

impl Ring {
    fn new(n: usize) -> Self {
        Self { buf: vec![0.0; n], w: 0 }
    }
    fn read(&self, d: f32) -> f32 {
        let n = self.buf.len();
        let d = d.clamp(1.0, n as f32 - 3.0);
        let pos = self.w as f32 + n as f32 - d;
        let i = pos as usize;
        let f = pos - i as f32;
        // cubic (Hermite) read keeps modulated repeats clean
        let y0 = self.buf[(i + n - 1) % n];
        let y1 = self.buf[i % n];
        let y2 = self.buf[(i + 1) % n];
        let y3 = self.buf[(i + 2) % n];
        let c1 = 0.5 * (y2 - y0);
        let c2 = y0 - 2.5 * y1 + 2.0 * y2 - 0.5 * y3;
        let c3 = 0.5 * (y3 - y0) + 1.5 * (y1 - y2);
        ((c3 * f + c2) * f + c1) * f + y1
    }
    fn write(&mut self, x: f32) {
        self.buf[self.w] = x;
        self.w = (self.w + 1) % self.buf.len();
    }
    fn clear(&mut self) {
        self.buf.fill(0.0);
    }
}

pub struct Delay {
    flavor: Flavor,
    sr: f32,
    v: Vec<f32>,
    rl: Ring,
    rr: Ring,
    time_l: Smooth,
    time_r: Smooth,
    loop_lp: Biquad,
    loop_hp: Biquad,
    bbd_lp: Biquad,
    mix: Smooth,
    lfo: f32,
    noise: u32,
    level: f32,
}

impl Delay {
    pub fn specs(flavor: Flavor) -> Vec<ParamSpec> {
        match flavor {
            Flavor::Rack => vec![
                ParamSpec::knob("mix", "Mix", 0.0, 100.0, 35.0, "%"),
                ParamSpec::log_knob("time", "Time L", 10.0, 3000.0, 450.0, "ms"),
                ParamSpec::knob("ratio_r", "Time R", 25.0, 200.0, 75.0, "% of L"),
                ParamSpec::choice("sync", "Sync", &DIVS, 0),
                ParamSpec::knob("feedback", "Feedback", 0.0, 100.0, 35.0, "%"),
                ParamSpec::switch("phase", "Feedback phase invert", false),
                ParamSpec::choice("routing", "Routing", &["Stereo", "Ping-pong", "Mono"], 0),
                ParamSpec::log_knob("high_cut", "High cut", 1500.0, 20000.0, 9000.0, "Hz"),
                ParamSpec::knob("mod_depth", "Mod depth", 0.0, 100.0, 15.0, "%"),
                ParamSpec::log_knob("mod_rate", "Mod rate", 0.1, 8.0, 0.8, "Hz"),
            ],
            Flavor::Bucket => vec![
                ParamSpec::knob("mix", "Mix", 0.0, 100.0, 40.0, "%"),
                ParamSpec::log_knob("time", "Time", 20.0, 1200.0, 380.0, "ms"),
                ParamSpec::choice("sync", "Sync", &DIVS, 0),
                ParamSpec::knob("repeats", "Repeats", 0.0, 110.0, 45.0, "%"),
                ParamSpec::knob("filter", "Filter", 0.0, 10.0, 6.0, ""),
                ParamSpec::knob("grit", "Grit", 0.0, 10.0, 3.0, ""),
                ParamSpec::knob("mod_depth", "Mod depth", 0.0, 100.0, 25.0, "%"),
                ParamSpec::log_knob("mod_rate", "Mod rate", 0.1, 8.0, 1.2, "Hz"),
                ParamSpec::switch("stereo", "Stereo spread", false),
            ],
        }
    }

    pub fn new(sr: f32, flavor: Flavor) -> Self {
        let n = (sr * 6.2) as usize;
        let specs = Self::specs(flavor);
        // slow slew on the BBD clock (time changes bend the pitch), quick on the rack
        let slew = if flavor == Flavor::Bucket { 250.0 } else { 40.0 };
        let mut d = Self {
            flavor,
            sr,
            v: specs.iter().map(|s| s.default).collect(),
            rl: Ring::new(n),
            rr: Ring::new(n),
            time_l: Smooth::with_ms(0.4 * sr, sr, slew),
            time_r: Smooth::with_ms(0.3 * sr, sr, slew),
            loop_lp: Biquad::default(),
            loop_hp: Biquad::default(),
            bbd_lp: Biquad::default(),
            mix: Smooth::new(0.35, sr),
            lfo: 0.0,
            noise: 0x1234_5678,
            level: 0.0,
        };
        d.loop_hp.set(Shape::HighPass, 60.0, 0.707, sr);
        for (i, s) in specs.iter().enumerate() {
            d.set(i, s.default);
        }
        d.time_l.snap();
        d.time_r.snap();
        d.mix.snap();
        d
    }

    fn update_filters(&mut self) {
        match self.flavor {
            Flavor::Rack => self.loop_lp.set(Shape::LowPass, self.v[7], 0.707, self.sr),
            Flavor::Bucket => {
                // longer times = slower BBD clock = less bandwidth
                let t = self.v[1].max(20.0);
                let clock_limit = (5200.0 * (300.0 / t).powf(0.45)).clamp(1600.0, 9000.0);
                let f = clock_limit * (0.35 + 0.65 * self.v[4] / 10.0);
                self.loop_lp.set(Shape::LowPass, f, 0.6, self.sr);
                self.bbd_lp.set(Shape::LowPass, clock_limit * 1.3, 0.707, self.sr);
            }
        }
    }

    #[inline]
    fn rand(&mut self) -> f32 {
        self.noise ^= self.noise << 13;
        self.noise ^= self.noise >> 17;
        self.noise ^= self.noise << 5;
        (self.noise as f32 / u32::MAX as f32) * 2.0 - 1.0
    }
}

impl Pedal for Delay {
    fn process(&mut self, l: &mut [f32], r: &mut [f32], ctx: &Ctx) {
        let sr = self.sr;
        let rack = self.flavor == Flavor::Rack;
        let (sync_i, time_ms) = if rack { (self.v[3] as usize, self.v[1]) } else { (self.v[2] as usize, self.v[1]) };
        let ms = if sync_i > 0 && sync_i < DIV_BEATS.len() {
            (DIV_BEATS[sync_i] * 60_000.0 / ctx.tempo.max(20.0)) as f32
        } else {
            time_ms
        };
        let base = (ms * 0.001 * sr).min(sr * 6.0);
        self.time_l.target = base;
        self.time_r.target = if rack { (base * self.v[2] / 100.0).min(sr * 6.0) } else if self.v[8] >= 0.5 { base * 1.12 } else { base };
        // the rack glides fast; the BBD slews slowly, so time changes bend the pitch
        let fb = if rack { self.v[4] / 100.0 } else { self.v[3] / 100.0 };
        let sign = if rack && self.v[5] >= 0.5 { -1.0 } else { 1.0 };
        let routing = if rack { self.v[6] as usize } else { 0 };
        let (mod_d, mod_r) = if rack { (self.v[8] / 100.0, self.v[9]) } else { (self.v[6] / 100.0, self.v[7]) };
        let grit = if rack { 0.0 } else { self.v[5] / 10.0 };
        let mod_samples = mod_d * if rack { 0.004 } else { 0.006 } * sr;
        let inc = mod_r / sr;

        for i in 0..l.len() {
            self.lfo = (self.lfo + inc) % 1.0;
            let m = (2.0 * PI * self.lfo).sin();
            let tl = self.time_l.next() + m * mod_samples;
            let tr = self.time_r.next() - m * mod_samples;
            let mix = self.mix.next();
            let (xl, xr) = (l[i], r[i]);
            let mut dl = self.rl.read(tl);
            let mut dr = self.rr.read(tr);
            if !rack {
                // companding + clock bandwidth: soft saturation and a little hiss
                dl = self.bbd_lp.run(0, (dl * (1.0 + grit * 2.0)).tanh() / (1.0 + grit * 1.2));
                dr = self.bbd_lp.run(1, (dr * (1.0 + grit * 2.0)).tanh() / (1.0 + grit * 1.2));
                let h = self.rand() * 0.0008 * grit;
                dl += h;
                dr -= h;
            }
            let mut fl = self.loop_lp.run(0, self.loop_hp.run(0, dl)) * fb * sign;
            let mut fr = self.loop_lp.run(1, self.loop_hp.run(1, dr)) * fb * sign;
            if !rack {
                // repeats past 100% run away into self-oscillation, kept in check
                fl = (fl * 0.9).tanh() / 0.9;
                fr = (fr * 0.9).tanh() / 0.9;
            }
            let (inl, inr) = match routing {
                1 => (0.5 * (xl + xr) + fr, fl),          // ping-pong: input left, then bounce
                2 => (0.5 * (xl + xr) + fl, 0.5 * (xl + xr) + fl),
                _ => (xl + fl, xr + fr),
            };
            self.rl.write(inl);
            self.rr.write(inr);
            self.level = self.level * 0.999 + (dl.abs() + dr.abs()) * 0.0005;
            l[i] = xl * (1.0 - mix * 0.5) + dl * mix;
            r[i] = xr * (1.0 - mix * 0.5) + dr * mix;
        }
    }

    fn set(&mut self, index: usize, v: f32) {
        if index >= self.v.len() {
            return;
        }
        self.v[index] = v;
        if index == 0 {
            self.mix.target = v / 100.0;
        }
        self.update_filters();
    }

    fn reset(&mut self) {
        self.rl.clear();
        self.rr.clear();
        self.loop_lp.reset();
        self.loop_hp.reset();
        self.bbd_lp.reset();
    }

    fn reading(&self) -> Reading {
        Reading { value: None, reduction_db: 0.0, activity: (self.level * 10.0).min(1.0) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn impulse(flavor: Flavor, set: &[(usize, f32)]) -> Vec<f32> {
        let sr = 48000.0;
        let mut d = Delay::new(sr, flavor);
        for &(i, v) in set {
            d.set(i, v);
        }
        let ctx = Ctx::new(sr, 120.0);
        let mut out = vec![];
        for b in 0..(sr as usize * 2 / 128) {
            let mut l = vec![0.0f32; 128];
            let mut r = vec![0.0f32; 128];
            if b == 0 {
                l[0] = 1.0;
                r[0] = 1.0;
            }
            d.process(&mut l, &mut r, &ctx);
            out.extend_from_slice(&l);
        }
        out
    }

    fn peak_near(x: &[f32], at: usize) -> f32 {
        x[at - 200..at + 200].iter().fold(0.0f32, |m, v| m.max(v.abs()))
    }

    #[test]
    fn rack_repeat_lands_on_time() {
        let out = impulse(Flavor::Rack, &[(0, 100.0), (1, 500.0), (4, 50.0), (8, 0.0)]);
        assert!(peak_near(&out, 24000) > 0.3, "first repeat missing");
        assert!(peak_near(&out, 12000) < 0.01, "nothing should be at 250 ms");
    }

    #[test]
    fn rack_syncs_to_tempo() {
        // 1/8 at 120 BPM = 250 ms
        let out = impulse(Flavor::Rack, &[(0, 100.0), (3, 3.0), (8, 0.0)]);
        assert!(peak_near(&out, 12000) > 0.3);
    }

    #[test]
    fn bucket_repeats_get_darker() {
        let out = impulse(Flavor::Bucket, &[(0, 100.0), (1, 300.0), (3, 80.0), (6, 0.0)]);
        // brightness: energy of the first difference relative to the energy
        let sharp = |at: usize| {
            let w = &out[at - 2000..at + 2000];
            let d: f32 = w.windows(2).map(|p| (p[1] - p[0]).powi(2)).sum();
            let e: f32 = w.iter().map(|v| v * v).sum();
            d / e.max(1e-12)
        };
        assert!(sharp(14400) > sharp(43200), "later repeats should smear (darker)");
        assert!(out.iter().all(|v| v.is_finite()));
    }
}

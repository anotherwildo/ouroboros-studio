//! Cabinet pedal: convolves the signal with a cabinet impulse response (WAV),
//! using uniformly partitioned convolution so long IRs stay cheap.

use crate::dsp::*;
use crate::pedal::{Ctx, ParamSpec, Pedal};
use rustfft::num_complex::Complex32;
use rustfft::{Fft, FftPlanner};
use std::path::Path;
use std::sync::Arc;

/// Partition size: also the pedal's latency in samples (64 = 1.3 ms at 48 kHz).
const P: usize = 64;
/// Longest IR kept (cabinet IRs are 20–500 ms; room IRs are cut at 2 s).
const MAX_SECONDS: f32 = 2.0;

pub fn load_ir(path: &Path, sr: f32) -> Result<Vec<Vec<f32>>, String> {
    let mut rd = hound::WavReader::open(path).map_err(|e| format!("Can't open the IR: {e}"))?;
    let spec = rd.spec();
    let ch = spec.channels.max(1) as usize;
    let data: Vec<f32> = match spec.sample_format {
        hound::SampleFormat::Float => rd.samples::<f32>().filter_map(Result::ok).collect(),
        hound::SampleFormat::Int => {
            let scale = 1.0 / (1i64 << (spec.bits_per_sample - 1)) as f32;
            rd.samples::<i32>().filter_map(Result::ok).map(|s| s as f32 * scale).collect()
        }
    };
    if data.is_empty() {
        return Err("The IR file is empty".into());
    }
    let mut chans: Vec<Vec<f32>> = (0..ch.min(2)).map(|c| data.iter().skip(c).step_by(ch).copied().collect()).collect();
    // resample to the engine's rate if needed (linear is fine for an IR)
    let ratio = spec.sample_rate as f32 / sr;
    if (ratio - 1.0).abs() > 1e-4 {
        for c in chans.iter_mut() {
            let n = (c.len() as f32 / ratio) as usize;
            *c = (0..n)
                .map(|i| {
                    let p = i as f32 * ratio;
                    let j = p as usize;
                    let f = p - j as f32;
                    let a = c[j.min(c.len() - 1)];
                    let b = c[(j + 1).min(c.len() - 1)];
                    a + (b - a) * f
                })
                .collect();
        }
    }
    let max = (MAX_SECONDS * sr) as usize;
    for c in chans.iter_mut() {
        c.truncate(max);
        // trim trailing silence
        while c.len() > 64 && c.last().map(|v| v.abs() < 1e-6).unwrap_or(false) {
            c.pop();
        }
    }
    // normalise by energy so swapping IRs keeps the level steady
    let e: f32 = chans[0].iter().map(|v| v * v).sum::<f32>().sqrt();
    if e > 0.0 {
        for c in chans.iter_mut() {
            for v in c.iter_mut() {
                *v /= e;
            }
        }
    }
    Ok(chans)
}

struct Conv {
    parts: Vec<Vec<Complex32>>, // IR spectra, one per partition
    fdl: Vec<Vec<Complex32>>,   // input spectra, newest at `head`
    head: usize,
    last: Vec<f32>,             // previous block of input
    buf: Vec<Complex32>,
    acc: Vec<Complex32>,
    scratch: Vec<Complex32>,
}

impl Conv {
    fn new(ir: &[f32], fwd: &Arc<dyn Fft<f32>>) -> Self {
        let n = 2 * P;
        let count = ir.len().div_ceil(P).max(1);
        let mut scratch = vec![Complex32::default(); fwd.get_inplace_scratch_len().max(n)];
        let parts = (0..count)
            .map(|k| {
                let mut b = vec![Complex32::default(); n];
                for i in 0..P {
                    if let Some(&v) = ir.get(k * P + i) {
                        b[i].re = v;
                    }
                }
                fwd.process_with_scratch(&mut b, &mut scratch);
                b
            })
            .collect();
        Self { parts, fdl: vec![vec![Complex32::default(); n]; count], head: 0, last: vec![0.0; P], buf: vec![Complex32::default(); n], acc: vec![Complex32::default(); n], scratch }
    }

    /// One partition of input in, one partition of output out.
    fn run(&mut self, input: &[f32], out: &mut [f32], fwd: &Arc<dyn Fft<f32>>, inv: &Arc<dyn Fft<f32>>) {
        let n = 2 * P;
        for i in 0..P {
            self.buf[i] = Complex32::new(self.last[i], 0.0);
            self.buf[i + P] = Complex32::new(input[i], 0.0);
        }
        self.last.copy_from_slice(input);
        fwd.process_with_scratch(&mut self.buf, &mut self.scratch);
        let count = self.parts.len();
        self.head = (self.head + count - 1) % count;
        self.fdl[self.head].copy_from_slice(&self.buf);
        for a in self.acc.iter_mut() {
            *a = Complex32::default();
        }
        for k in 0..count {
            let x = &self.fdl[(self.head + k) % count];
            let h = &self.parts[k];
            for i in 0..n {
                self.acc[i] += x[i] * h[i];
            }
        }
        inv.process_with_scratch(&mut self.acc, &mut self.scratch);
        let norm = 1.0 / n as f32;
        for i in 0..P {
            out[i] = self.acc[i + P].re * norm;
        }
    }
}

pub struct Cab {
    sr: f32,
    fwd: Arc<dyn Fft<f32>>,
    inv: Arc<dyn Fft<f32>>,
    conv: [Conv; 2],
    inbuf: [[f32; P]; 2],
    outbuf: [[f32; P]; 2],
    fill: usize,
    mix: Smooth,
    level: Smooth,
    low: Biquad,
    high: Biquad,
    low_on: bool,
    high_on: bool,
}

impl Cab {
    pub fn specs() -> Vec<ParamSpec> {
        vec![
            ParamSpec::knob("mix", "Mix", 0.0, 100.0, 100.0, "%"),
            ParamSpec::knob("level", "Level", -24.0, 12.0, 0.0, "dB"),
            ParamSpec::log_knob("low_cut", "Low cut", 20.0, 300.0, 20.0, "Hz"),
            ParamSpec::log_knob("high_cut", "High cut", 2000.0, 20000.0, 20000.0, "Hz"),
        ]
    }

    pub fn new(sr: f32, ir: &[Vec<f32>]) -> Self {
        let mut planner = FftPlanner::new();
        let fwd = planner.plan_fft_forward(2 * P);
        let inv = planner.plan_fft_inverse(2 * P);
        let right = ir.get(1).unwrap_or(&ir[0]);
        Self {
            sr,
            conv: [Conv::new(&ir[0], &fwd), Conv::new(right, &fwd)],
            fwd,
            inv,
            inbuf: [[0.0; P]; 2],
            outbuf: [[0.0; P]; 2],
            fill: 0,
            mix: Smooth::new(1.0, sr),
            level: Smooth::new(1.0, sr),
            low: Biquad::default(),
            high: Biquad::default(),
            low_on: false,
            high_on: false,
        }
    }

    pub fn from_file(path: &Path, sr: f32) -> Result<Self, String> {
        Ok(Self::new(sr, &load_ir(path, sr)?))
    }
}

impl Pedal for Cab {
    fn process(&mut self, l: &mut [f32], r: &mut [f32], _ctx: &Ctx) {
        for i in 0..l.len() {
            self.inbuf[0][self.fill] = l[i];
            self.inbuf[1][self.fill] = r[i];
            let (wl, wr) = (self.outbuf[0][self.fill], self.outbuf[1][self.fill]);
            self.fill += 1;
            if self.fill == P {
                self.fill = 0;
                let (c0, c1) = self.conv.split_at_mut(1);
                c0[0].run(&self.inbuf[0], &mut self.outbuf[0], &self.fwd, &self.inv);
                c1[0].run(&self.inbuf[1], &mut self.outbuf[1], &self.fwd, &self.inv);
            }
            let (mut wl, mut wr) = (wl, wr);
            if self.low_on {
                wl = self.low.run(0, wl);
                wr = self.low.run(1, wr);
            }
            if self.high_on {
                wl = self.high.run(0, wl);
                wr = self.high.run(1, wr);
            }
            let m = self.mix.next();
            let g = self.level.next();
            // the dry path is delayed by the same P samples so the blend stays in phase
            let dl = self.inbuf[0][self.fill];
            let dr = self.inbuf[1][self.fill];
            l[i] = (wl * m + dl * (1.0 - m)) * g;
            r[i] = (wr * m + dr * (1.0 - m)) * g;
        }
    }
    fn set(&mut self, index: usize, v: f32) {
        match index {
            0 => self.mix.target = v / 100.0,
            1 => self.level.target = db_to_gain(v),
            2 => {
                self.low_on = v > 21.0;
                self.low.set(Shape::HighPass, v, 0.707, self.sr);
            }
            3 => {
                self.high_on = v < 19900.0;
                self.high.set(Shape::LowPass, v, 0.707, self.sr);
            }
            _ => {}
        }
    }
    fn latency(&self) -> usize {
        P
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_direct_convolution() {
        let sr = 48000.0;
        let ir: Vec<f32> = (0..1000).map(|i| ((i as f32 * 0.37).sin()) * (-(i as f32) / 200.0).exp()).collect();
        let e: f32 = ir.iter().map(|v| v * v).sum::<f32>().sqrt();
        let irn: Vec<f32> = ir.iter().map(|v| v / e).collect();
        let mut cab = Cab::new(sr, &[irn.clone()]);
        let x: Vec<f32> = (0..4000).map(|i| ((i * 7919) % 101) as f32 / 50.0 - 1.0).collect();
        let mut l = x.clone();
        let mut r = x.clone();
        let ctx = Ctx::new(sr, 120.0);
        for (cl, cr) in l.chunks_mut(100).zip(r.chunks_mut(100)) {
            cab.process(cl, cr, &ctx);
        }
        for n in (P + 1000)..4000 {
            let k = n - P;
            let want: f32 = (0..irn.len()).filter(|&j| j <= k).map(|j| irn[j] * x[k - j]).sum();
            assert!((l[n] - want).abs() < 1e-3, "sample {n}: {} vs {want}", l[n]);
        }
    }
}

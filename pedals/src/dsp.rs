//! Small DSP building blocks shared by the built-in pedals.

use std::f32::consts::PI;

pub fn db_to_gain(db: f32) -> f32 {
    10f32.powf(db / 20.0)
}

pub fn gain_to_db(g: f32) -> f32 {
    20.0 * g.max(1e-9).log10()
}

/// Time constant for a one-pole follower that settles in `ms`.
pub fn coef(ms: f32, sr: f32) -> f32 {
    if ms <= 0.0 {
        0.0
    } else {
        (-1.0 / (ms * 0.001 * sr)).exp()
    }
}

/// A gain that glides to its target so knob moves and switches don't click.
#[derive(Clone, Copy)]
pub struct Smooth {
    pub value: f32,
    pub target: f32,
    k: f32,
}

impl Smooth {
    pub fn new(v: f32, sr: f32) -> Self {
        Self::with_ms(v, sr, 8.0)
    }
    pub fn with_ms(v: f32, sr: f32, ms: f32) -> Self {
        Self { value: v, target: v, k: 1.0 - coef(ms, sr) }
    }
    #[inline]
    pub fn next(&mut self) -> f32 {
        self.value += (self.target - self.value) * self.k;
        self.value
    }
    pub fn snap(&mut self) {
        self.value = self.target;
    }
}

/// RBJ biquad, transposed direct form II, one state per channel.
#[derive(Clone, Copy, Default)]
pub struct Biquad {
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
    z1: [f32; 2],
    z2: [f32; 2],
}

pub enum Shape {
    LowPass,
    HighPass,
    BandPass,
    Peak(f32),
    LowShelf(f32),
    HighShelf(f32),
}

impl Biquad {
    pub fn set(&mut self, shape: Shape, f: f32, q: f32, sr: f32) {
        let f = f.clamp(10.0, sr * 0.49);
        let w = 2.0 * PI * f / sr;
        let (s, c) = w.sin_cos();
        let alpha = s / (2.0 * q.max(0.05));
        let (b0, b1, b2, a0, a1, a2) = match shape {
            Shape::LowPass => ((1.0 - c) / 2.0, 1.0 - c, (1.0 - c) / 2.0, 1.0 + alpha, -2.0 * c, 1.0 - alpha),
            Shape::HighPass => ((1.0 + c) / 2.0, -(1.0 + c), (1.0 + c) / 2.0, 1.0 + alpha, -2.0 * c, 1.0 - alpha),
            Shape::BandPass => (alpha, 0.0, -alpha, 1.0 + alpha, -2.0 * c, 1.0 - alpha),
            Shape::Peak(db) => {
                let a = 10f32.powf(db / 40.0);
                (1.0 + alpha * a, -2.0 * c, 1.0 - alpha * a, 1.0 + alpha / a, -2.0 * c, 1.0 - alpha / a)
            }
            Shape::LowShelf(db) => {
                let a = 10f32.powf(db / 40.0);
                let sq = 2.0 * a.sqrt() * alpha;
                (
                    a * ((a + 1.0) - (a - 1.0) * c + sq),
                    2.0 * a * ((a - 1.0) - (a + 1.0) * c),
                    a * ((a + 1.0) - (a - 1.0) * c - sq),
                    (a + 1.0) + (a - 1.0) * c + sq,
                    -2.0 * ((a - 1.0) + (a + 1.0) * c),
                    (a + 1.0) + (a - 1.0) * c - sq,
                )
            }
            Shape::HighShelf(db) => {
                let a = 10f32.powf(db / 40.0);
                let sq = 2.0 * a.sqrt() * alpha;
                (
                    a * ((a + 1.0) + (a - 1.0) * c + sq),
                    -2.0 * a * ((a - 1.0) + (a + 1.0) * c),
                    a * ((a + 1.0) + (a - 1.0) * c - sq),
                    (a + 1.0) - (a - 1.0) * c + sq,
                    2.0 * ((a - 1.0) - (a + 1.0) * c),
                    (a + 1.0) - (a - 1.0) * c - sq,
                )
            }
        };
        self.b0 = b0 / a0;
        self.b1 = b1 / a0;
        self.b2 = b2 / a0;
        self.a1 = a1 / a0;
        self.a2 = a2 / a0;
    }

    #[inline]
    pub fn run(&mut self, ch: usize, x: f32) -> f32 {
        let y = self.b0 * x + self.z1[ch];
        self.z1[ch] = self.b1 * x - self.a1 * y + self.z2[ch];
        self.z2[ch] = self.b2 * x - self.a2 * y;
        y
    }

    pub fn reset(&mut self) {
        self.z1 = [0.0; 2];
        self.z2 = [0.0; 2];
    }
}

/// Zavalishin state-variable filter (resonant, stable under fast sweeps; the wah uses it).
#[derive(Clone, Copy, Default)]
pub struct Svf {
    ic1: [f32; 2],
    ic2: [f32; 2],
}

impl Svf {
    /// Returns (low, band, high).
    #[inline]
    pub fn run(&mut self, ch: usize, x: f32, f: f32, q: f32, sr: f32) -> (f32, f32, f32) {
        let g = (PI * f.clamp(20.0, sr * 0.45) / sr).tan();
        let k = 1.0 / q.max(0.1);
        let a1 = 1.0 / (1.0 + g * (g + k));
        let a2 = g * a1;
        let a3 = g * a2;
        let v3 = x - self.ic2[ch];
        let v1 = a1 * self.ic1[ch] + a2 * v3;
        let v2 = self.ic2[ch] + a2 * self.ic1[ch] + a3 * v3;
        self.ic1[ch] = 2.0 * v1 - self.ic1[ch];
        self.ic2[ch] = 2.0 * v2 - self.ic2[ch];
        (v2, v1, x - k * v1 - v2)
    }
}

/// One-pole DC blocker.
#[derive(Clone, Copy, Default)]
pub struct DcBlock {
    x1: [f32; 2],
    y1: [f32; 2],
}

impl DcBlock {
    #[inline]
    pub fn run(&mut self, ch: usize, x: f32) -> f32 {
        let y = x - self.x1[ch] + 0.995 * self.y1[ch];
        self.x1[ch] = x;
        self.y1[ch] = y;
        y
    }
}

/// YIN pitch detection (de Cheveigné & Kawahara). Returns Hz or None.
pub fn yin(buf: &[f32], sr: f32, scratch: &mut Vec<f32>) -> Option<f32> {
    let n = buf.len();
    let half = n / 2;
    // A low E on a 5-string bass is ~31 Hz; stop at ~25 Hz.
    let max_tau = ((sr / 25.0) as usize).min(half - 1);
    let min_tau = (sr / 1500.0) as usize;
    let energy: f32 = buf.iter().map(|x| x * x).sum::<f32>() / n as f32;
    if energy < 1e-7 {
        return None;
    }
    scratch.clear();
    scratch.resize(max_tau + 1, 0.0);
    for tau in 1..=max_tau {
        let mut s = 0.0;
        for i in 0..half {
            let d = buf[i] - buf[i + tau];
            s += d * d;
        }
        scratch[tau] = s;
    }
    // cumulative mean normalised difference
    let mut run = 0.0;
    scratch[0] = 1.0;
    for tau in 1..=max_tau {
        run += scratch[tau];
        scratch[tau] = if run > 0.0 { scratch[tau] * tau as f32 / run } else { 1.0 };
    }
    let mut tau = min_tau.max(2);
    let mut found = None;
    while tau < max_tau {
        if scratch[tau] < 0.12 {
            while tau + 1 < max_tau && scratch[tau + 1] < scratch[tau] {
                tau += 1;
            }
            found = Some(tau);
            break;
        }
        tau += 1;
    }
    let tau = found?;
    // parabolic interpolation
    let (a, b, c) = (scratch[tau - 1], scratch[tau], scratch[tau + 1]);
    let den = a + c - 2.0 * b;
    let shift = if den.abs() > 1e-12 { 0.5 * (a - c) / den } else { 0.0 };
    Some(sr / (tau as f32 + shift))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn yin_finds_low_e_and_a() {
        let sr = 24000.0;
        let mut scratch = vec![];
        for f in [41.2f32, 82.41, 110.0, 329.63] {
            let buf: Vec<f32> = (0..4096)
                .map(|i| {
                    let t = i as f32 / sr;
                    // a string-like tone: fundamental plus harmonics
                    (2.0 * PI * f * t).sin() + 0.5 * (4.0 * PI * f * t).sin() + 0.3 * (6.0 * PI * f * t).sin()
                })
                .collect();
            let got = yin(&buf, sr, &mut scratch).expect("pitch");
            let cents = 1200.0 * (got / f).log2();
            assert!(cents.abs() < 3.0, "{f} Hz read as {got} Hz ({cents} cents)");
        }
    }

    #[test]
    fn peak_eq_boosts_at_centre() {
        let sr = 48000.0;
        let mut bq = Biquad::default();
        bq.set(Shape::Peak(12.0), 1000.0, 1.0, sr);
        let mut peak: f32 = 0.0;
        for i in 0..48000 {
            let x = (2.0 * PI * 1000.0 * i as f32 / sr).sin();
            let y = bq.run(0, x);
            if i > 24000 {
                peak = peak.max(y.abs());
            }
        }
        assert!((gain_to_db(peak) - 12.0).abs() < 0.3, "{}", gain_to_db(peak));
    }
}

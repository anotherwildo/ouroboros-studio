//! The acoustic space: where a room's instrument sounds like it was played.
//!
//! Every room has one, after its pedals and before its loop tracks. The built-in
//! spaces are modelled: early reflections from a shoebox room's walls, floor and
//! ceiling (image sources up to the second bounce), then a late tail from an
//! eight-line feedback delay network whose decay and darkness depend on the
//! room. Or load your own room IR (WAV): long IRs are convolved in two stages,
//! small pieces for the start (no latency) and big pieces for the tail (cheap).

use crate::dsp::*;
use crate::pedal::{Ctx, ParamSpec, Pedal};
use rustfft::num_complex::Complex32;
use rustfft::{Fft, FftPlanner};
use std::path::Path;
use std::sync::Arc;

pub const SPACES: [&str; 7] = ["Vocal booth", "Studio", "Live room", "Hall", "Church", "Plate", "Your IR"];
const IR: usize = 6;

/// One kind of space: its size (metres), how long it rings (RT60 at mid
/// frequencies) and how much the walls soak up the highs.
#[derive(Clone, Copy)]
struct Kind {
    dims: [f32; 3],
    rt60: f32,
    /// 0 = bright walls, 1 = very absorbent highs.
    damping: f32,
    /// How much the first reflections stand out against the tail.
    early: f32,
    /// Extra gap before the tail (big rooms).
    gap_ms: f32,
    /// Default wet level.
    mix: f32,
}

const KINDS: [Kind; 6] = [
    Kind { dims: [2.2, 1.8, 2.3], rt60: 0.18, damping: 0.75, early: 1.0, gap_ms: 0.0, mix: 22.0 },
    Kind { dims: [6.0, 4.5, 3.0], rt60: 0.45, damping: 0.5, early: 0.8, gap_ms: 2.0, mix: 22.0 },
    Kind { dims: [11.0, 8.0, 5.0], rt60: 1.0, damping: 0.35, early: 0.7, gap_ms: 6.0, mix: 25.0 },
    Kind { dims: [32.0, 22.0, 14.0], rt60: 2.1, damping: 0.4, early: 0.45, gap_ms: 18.0, mix: 22.0 },
    Kind { dims: [45.0, 18.0, 22.0], rt60: 3.6, damping: 0.3, early: 0.35, gap_ms: 30.0, mix: 22.0 },
    // a plate has no walls: no early reflections, a dense bright tail from the start
    Kind { dims: [3.0, 2.0, 1.0], rt60: 1.7, damping: 0.15, early: 0.0, gap_ms: 0.0, mix: 20.0 },
];

const LINES: usize = 8;
/// Late-line lengths for a 1 m room (scaled by size): mutually prime-ish.
const LINE_BASE: [f32; LINES] = [0.00317, 0.00371, 0.00433, 0.00499, 0.00557, 0.00619, 0.00683, 0.00751];
const MAX_TAPS: usize = 24;
const SPEED: f32 = 343.0;

#[derive(Clone, Copy, Default)]
struct Tap {
    delay: f32,
    gl: f32,
    gr: f32,
}

pub struct Space {
    sr: f32,
    /// space, mix, size, decay, tone, width, pre-delay
    v: [f32; 7],
    // early reflections
    er: Vec<f32>,
    ew: usize,
    taps: [Tap; MAX_TAPS],
    n_taps: usize,
    // late tail
    lines: [Vec<f32>; LINES],
    lw: [usize; LINES],
    len: [usize; LINES],
    gain: [f32; LINES],
    lp: [f32; LINES],
    damp: f32,
    tail_delay: f32,
    input_hp: Biquad,
    tone: Biquad,
    mix: Smooth,
    // your own IR
    conv: Option<Box<TwoStage>>,
}

impl Space {
    pub fn specs() -> Vec<ParamSpec> {
        vec![
            ParamSpec::choice("space", "Space", &SPACES, 0),
            ParamSpec::knob("mix", "Mix", 0.0, 100.0, 22.0, "%"),
            ParamSpec::knob("size", "Size", 50.0, 150.0, 100.0, "%"),
            ParamSpec::knob("decay", "Decay", 25.0, 200.0, 100.0, "%"),
            ParamSpec::knob("tone", "Tone", -100.0, 100.0, 0.0, ""),
            ParamSpec::knob("width", "Width", 0.0, 100.0, 100.0, "%"),
            ParamSpec::knob("predelay", "Pre-delay", 0.0, 100.0, 0.0, "ms"),
        ]
    }

    /// The controls when it's a pedal on a board (the modelled spaces only:
    /// a room IR is its own pedal). The indices match `specs()`.
    pub fn pedal_specs() -> Vec<ParamSpec> {
        let mut v = Self::specs();
        v[0] = ParamSpec::choice("space", "Space", &SPACES[..IR], 2);
        v[1] = ParamSpec::knob("mix", "Mix", 0.0, 100.0, 25.0, "%");
        v
    }

    /// A space, with the IR (already loaded) if there is one.
    pub fn new(sr: f32, ir: Option<&[Vec<f32>]>) -> Self {
        // the largest space at 150% (church: ~0.3 s of reflections, plus pre-delay)
        let er = vec![0.0; (0.5 * sr) as usize];
        let line_max = (LINE_BASE[LINES - 1] * 60.0 * 1.5 * sr) as usize + 8;
        let mut s = Self {
            sr, v: [0.0, 22.0, 100.0, 100.0, 0.0, 100.0, 0.0], er, ew: 0, taps: [Tap::default(); MAX_TAPS], n_taps: 0,
            lines: std::array::from_fn(|_| vec![0.0; line_max]), lw: [0; LINES], len: [1; LINES], gain: [0.0; LINES], lp: [0.0; LINES],
            damp: 0.0, tail_delay: 0.0, input_hp: Biquad::default(), tone: Biquad::default(), mix: Smooth::new(0.22, sr),
            conv: ir.map(|ir| Box::new(TwoStage::new(ir))),
        };
        s.input_hp.set(Shape::HighPass, 80.0, 0.7, sr);
        s.update();
        s
    }

    /// Build from an IR file (for "Your IR").
    pub fn with_file(path: &Path, sr: f32) -> Result<Self, String> {
        let ir = crate::cab::load_ir(path, sr)?;
        Ok(Self::new(sr, Some(&ir)))
    }

    fn kind(&self) -> Kind {
        KINDS[(self.v[0] as usize).min(KINDS.len() - 1)]
    }

    /// Work the room out again (no allocation: fixed tap and line arrays).
    fn update(&mut self) {
        let k = self.kind();
        let scale = self.v[2] / 100.0;
        let [w, d, h] = k.dims.map(|x| x * scale);
        // the singer a third of the way in, the listener nearer the middle, ears and mouth at 1.5 m
        let src = [w * 0.35, d * 0.3, 1.5f32.min(h * 0.6)];
        let lis = [w * 0.55, d * 0.6, 1.5f32.min(h * 0.6)];
        let direct = dist(src, lis);
        let absorb = 1.0 - 0.4 * k.damping; // reflection per bounce
        let pre = self.v[6] * 0.001 * self.sr;
        let mut n = 0;
        if k.early > 0.0 {
            // image sources: each wall once, and pairs of walls (second bounce)
            for ix in -2i32..=2 {
                for iy in -2i32..=2 {
                    for iz in -1i32..=1 {
                        let order = ix.abs() + iy.abs() + iz.abs();
                        if order == 0 || order > 2 || n >= MAX_TAPS {
                            continue;
                        }
                        // along each axis: even images keep the source's side, odd ones mirror it
                        let img = |c: f32, size: f32, i: i32| if i % 2 == 0 { c + i as f32 * size } else { (i as f32 + 1.0) * size - c };
                        let p = [img(src[0], w, ix), img(src[1], d, iy), img(src[2], h, iz)];
                        let r = dist(p, lis);
                        let delay = (r - direct) / SPEED * self.sr + pre;
                        if delay >= self.er.len() as f32 - 2.0 {
                            continue;
                        }
                        let g = k.early * absorb.powi(order) * direct / r;
                        // left or right of the listener
                        let pan = ((p[0] - lis[0]) / r).clamp(-1.0, 1.0);
                        self.taps[n] = Tap { delay: delay.max(1.0), gl: g * (0.5 - 0.5 * pan).sqrt() * 1.41, gr: g * (0.5 + 0.5 * pan).sqrt() * 1.41 };
                        n += 1;
                    }
                }
            }
        }
        self.n_taps = n;
        // the tail starts where the reflections thin out
        let mean_free = 4.0 * (w * d * h) / (2.0 * (w * d + w * h + d * h));
        self.tail_delay = (pre + (mean_free / SPEED + k.gap_ms * 0.001) * self.sr).min(self.er.len() as f32 - 2.0);
        let rt = k.rt60 * self.v[3] / 100.0;
        let size = (w * d * h).cbrt().max(1.0);
        for i in 0..LINES {
            let l = ((LINE_BASE[i] * size * 8.0 * self.sr) as usize).clamp(16, self.lines[i].len() - 1);
            self.len[i] = l;
            // each pass round a line loses this much, so the tail falls 60 dB in rt seconds
            self.gain[i] = 10f32.powf(-3.0 * l as f32 / (rt * self.sr));
        }
        // darker walls damp more on every pass; tone tilts it
        let tone = self.v[4] / 100.0;
        self.damp = (k.damping * 0.6 - tone * 0.3).clamp(0.0, 0.92);
        let (shape, f) = if tone >= 0.0 { (Shape::HighShelf(tone * 6.0), 5000.0) } else { (Shape::HighShelf(tone * 9.0), 3500.0) };
        self.tone.set(shape, f, 0.7, self.sr);
        self.mix.target = self.v[1] / 100.0;
    }
}

fn dist(a: [f32; 3], b: [f32; 3]) -> f32 {
    ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt().max(0.3)
}

impl Pedal for Space {
    fn process(&mut self, l: &mut [f32], r: &mut [f32], _ctx: &Ctx) {
        let n = l.len();
        if self.v[0] as usize == IR {
            if let Some(c) = self.conv.as_mut() {
                for i in 0..n {
                    let (a, b) = c.run(l[i], r[i]);
                    let m = self.mix.next();
                    l[i] += m * a;
                    r[i] += m * b;
                }
            }
            return;
        }
        let width = self.v[5] / 100.0;
        let len = self.er.len();
        for i in 0..n {
            let x = self.input_hp.run(0, 0.5 * (l[i] + r[i]));
            self.er[self.ew] = x;
            // early reflections
            let (mut el, mut erv) = (0.0, 0.0);
            for t in &self.taps[..self.n_taps] {
                let v = read(&self.er, self.ew, len, t.delay);
                el += v * t.gl;
                erv += v * t.gr;
            }
            // late tail: Householder feedback between the eight lines
            let inp = read(&self.er, self.ew, len, self.tail_delay) * 0.35;
            let mut outs = [0.0f32; LINES];
            let mut sum = 0.0;
            for k in 0..LINES {
                let ln = self.lines[k].len();
                let y = self.lines[k][(self.lw[k] + ln - self.len[k]) % ln];
                self.lp[k] = y + self.damp * (self.lp[k] - y);
                outs[k] = self.lp[k] * self.gain[k];
                sum += outs[k];
            }
            let hh = sum * (2.0 / LINES as f32);
            let (mut tl, mut tr) = (0.0, 0.0);
            for k in 0..LINES {
                let ln = self.lines[k].len();
                let fb = outs[k] - hh;
                self.lines[k][self.lw[k]] = fb + inp;
                self.lw[k] = (self.lw[k] + 1) % ln;
                if k % 2 == 0 { tl += outs[k] } else { tr += outs[k] }
            }
            self.ew = (self.ew + 1) % len;
            let wl = el + tl * 0.5;
            let wr = erv + tr * 0.5;
            // width: from mono (0) to fully spread (1)
            let mid = 0.5 * (wl + wr);
            let (wl, wr) = (mid + (wl - mid) * width, mid + (wr - mid) * width);
            let m = self.mix.next();
            l[i] += m * self.tone.run(0, wl);
            r[i] += m * self.tone.run(1, wr);
        }
    }
    fn set(&mut self, index: usize, value: f32) {
        if let Some(x) = self.v.get_mut(index) {
            *x = value;
        }
        self.update();
    }
    fn reset(&mut self) {
        self.er.fill(0.0);
        for l in self.lines.iter_mut() {
            l.fill(0.0);
        }
        self.lp = [0.0; LINES];
        if let Some(c) = self.conv.as_mut() {
            c.reset();
        }
    }
}

#[inline]
fn read(buf: &[f32], w: usize, len: usize, d: f32) -> f32 {
    let p = w as f32 + len as f32 - d;
    let i = p as usize;
    let f = p - i as f32;
    let a = buf[i % len];
    a + (buf[(i + 1) % len] - a) * f
}

/// A room IR as a pedal: the IR, with mix and width.
pub struct RoomIr(Space);

impl RoomIr {
    pub fn specs() -> Vec<ParamSpec> {
        vec![ParamSpec::knob("mix", "Mix", 0.0, 100.0, 25.0, "%")]
    }
    pub fn from_file(path: &Path, sr: f32) -> Result<Self, String> {
        let mut s = Space::with_file(path, sr)?;
        s.set(0, IR as f32);
        s.set(1, 25.0);
        Ok(Self(s))
    }
}

impl Pedal for RoomIr {
    fn process(&mut self, l: &mut [f32], r: &mut [f32], ctx: &Ctx) {
        self.0.process(l, r, ctx)
    }
    fn set(&mut self, index: usize, value: f32) {
        if index == 0 {
            self.0.set(1, value);
        }
    }
    fn reset(&mut self) {
        self.0.reset()
    }
}

/// The default mix for a space (the studio sets it when the space changes).
pub fn default_mix(space: usize) -> f32 {
    KINDS.get(space).map(|k| k.mix).unwrap_or(22.0)
}

// ---------------------------------------------------------------- convolution

/// Uniformly partitioned convolution with partitions of `p` samples: one block
/// of `p` in, one out, `p` samples late.
struct Conv {
    p: usize,
    parts: Vec<Vec<Complex32>>,
    fdl: Vec<Vec<Complex32>>,
    head: usize,
    last: Vec<f32>,
    buf: Vec<Complex32>,
    acc: Vec<Complex32>,
    scratch: Vec<Complex32>,
    fwd: Arc<dyn Fft<f32>>,
    inv: Arc<dyn Fft<f32>>,
}

impl Conv {
    fn new(ir: &[f32], p: usize) -> Self {
        let n = 2 * p;
        let mut planner = FftPlanner::new();
        let fwd = planner.plan_fft_forward(n);
        let inv = planner.plan_fft_inverse(n);
        let count = ir.len().div_ceil(p).max(1);
        let mut scratch = vec![Complex32::default(); fwd.get_inplace_scratch_len().max(inv.get_inplace_scratch_len()).max(n)];
        let parts = (0..count)
            .map(|k| {
                let mut b = vec![Complex32::default(); n];
                for i in 0..p {
                    if let Some(&v) = ir.get(k * p + i) {
                        b[i].re = v;
                    }
                }
                fwd.process_with_scratch(&mut b, &mut scratch);
                b
            })
            .collect();
        Self { p, parts, fdl: vec![vec![Complex32::default(); n]; count], head: 0, last: vec![0.0; p], buf: vec![Complex32::default(); n], acc: vec![Complex32::default(); n], scratch, fwd, inv }
    }

    fn run(&mut self, input: &[f32], out: &mut [f32]) {
        let (p, n) = (self.p, 2 * self.p);
        for i in 0..p {
            self.buf[i] = Complex32::new(self.last[i], 0.0);
            self.buf[i + p] = Complex32::new(input[i], 0.0);
        }
        self.last.copy_from_slice(input);
        self.fwd.process_with_scratch(&mut self.buf, &mut self.scratch);
        let count = self.parts.len();
        self.head = (self.head + count - 1) % count;
        self.fdl[self.head].copy_from_slice(&self.buf);
        self.acc.fill(Complex32::default());
        for k in 0..count {
            let x = &self.fdl[(self.head + k) % count];
            let h = &self.parts[k];
            for i in 0..n {
                self.acc[i] += x[i] * h[i];
            }
        }
        self.inv.process_with_scratch(&mut self.acc, &mut self.scratch);
        let norm = 1.0 / n as f32;
        for i in 0..p {
            out[i] = self.acc[i + p].re * norm;
        }
    }

    fn reset(&mut self) {
        for f in self.fdl.iter_mut() {
            f.fill(Complex32::default());
        }
        self.last.fill(0.0);
    }
}

/// Small partitions for the first part of the IR.
const HEAD_P: usize = 64;
const HEAD_LEN: usize = 2048;
/// Big partitions for the rest: their latency is hidden behind the head.
const TAIL_P: usize = 1024;

/// A room IR in two stages, per channel. The head's 64-sample latency is the
/// only delay; everything is otherwise sample-aligned with the IR.
struct TwoStage {
    head: [Conv; 2],
    tail: Option<[Conv; 2]>,
    hin: [[f32; HEAD_P]; 2],
    hout: [[f32; HEAD_P]; 2],
    hpos: usize,
    tin: [Vec<f32>; 2],
    tout: [Vec<f32>; 2],
    tpos: usize,
}

impl TwoStage {
    fn new(ir: &[Vec<f32>]) -> Self {
        let ch = |c: usize| ir.get(c).or(ir.first()).cloned().unwrap_or_default();
        let (a, b) = (ch(0), ch(1));
        let head_of = |x: &[f32]| x[..x.len().min(HEAD_LEN)].to_vec();
        let tail_of = |x: &[f32]| {
            if x.len() <= HEAD_LEN {
                return None;
            }
            // head output is HEAD_P late; tail output is TAIL_P late. To put IR sample
            // HEAD_LEN at overall delay HEAD_LEN + HEAD_P, the tail's own IR starts
            // with HEAD_LEN + HEAD_P - TAIL_P zeros.
            let mut t = vec![0.0; HEAD_LEN + HEAD_P - TAIL_P];
            t.extend_from_slice(&x[HEAD_LEN..]);
            Some(t)
        };
        let tail = match (tail_of(&a), tail_of(&b)) {
            (Some(ta), Some(tb)) => Some([Conv::new(&ta, TAIL_P), Conv::new(&tb, TAIL_P)]),
            _ => None,
        };
        Self {
            head: [Conv::new(&head_of(&a), HEAD_P), Conv::new(&head_of(&b), HEAD_P)],
            tail,
            hin: [[0.0; HEAD_P]; 2],
            hout: [[0.0; HEAD_P]; 2],
            hpos: 0,
            tin: [vec![0.0; TAIL_P], vec![0.0; TAIL_P]],
            tout: [vec![0.0; TAIL_P], vec![0.0; TAIL_P]],
            tpos: 0,
        }
    }

    fn run(&mut self, l: f32, r: f32) -> (f32, f32) {
        let x = [l, r];
        let mut y = [0.0; 2];
        for c in 0..2 {
            self.hin[c][self.hpos] = x[c];
            y[c] = self.hout[c][self.hpos];
            if self.tail.is_some() {
                self.tin[c][self.tpos] = x[c];
                y[c] += self.tout[c][self.tpos];
            }
        }
        self.hpos += 1;
        if self.hpos == HEAD_P {
            self.hpos = 0;
            for c in 0..2 {
                let inp = self.hin[c];
                self.head[c].run(&inp, &mut self.hout[c]);
            }
        }
        if let Some(t) = self.tail.as_mut() {
            self.tpos += 1;
            if self.tpos == TAIL_P {
                self.tpos = 0;
                for c in 0..2 {
                    t[c].run(&self.tin[c], &mut self.tout[c]);
                }
            }
        }
        (y[0], y[1])
    }

    fn reset(&mut self) {
        for c in self.head.iter_mut() {
            c.reset();
        }
        if let Some(t) = self.tail.as_mut() {
            for c in t.iter_mut() {
                c.reset();
            }
        }
        self.hout = [[0.0; HEAD_P]; 2];
        for v in self.tout.iter_mut() {
            v.fill(0.0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SR: f32 = 48000.0;

    /// The wet response to a click, `secs` long.
    fn response(s: &mut Space, secs: f32) -> Vec<f32> {
        let ctx = Ctx::new(SR, 120.0);
        let n = (secs * SR) as usize;
        let mut out = Vec::with_capacity(n);
        let mut first = true;
        for _ in 0..n / 256 {
            let mut l = vec![0.0; 256];
            let mut r = vec![0.0; 256];
            if first {
                l[0] = 1.0;
                r[0] = 1.0;
                first = false;
            }
            let dry = l.clone();
            s.process(&mut l, &mut r, &ctx);
            out.extend(l.iter().zip(&dry).map(|(a, d)| a - d));
        }
        out
    }

    /// Seconds until the response has fallen 30 dB below its loudest (T30-ish).
    fn decay_time(x: &[f32]) -> f32 {
        // energy in 10 ms windows
        let w = (0.01 * SR) as usize;
        let e: Vec<f32> = x.chunks(w).map(|c| c.iter().map(|v| v * v).sum::<f32>()).collect();
        let peak = e.iter().cloned().fold(0.0, f32::max);
        let i = e.iter().rposition(|v| *v > peak * 1e-3).unwrap_or(0);
        i as f32 * 0.01
    }

    #[test]
    fn bigger_spaces_ring_longer() {
        let mut times = vec![];
        for space in [0usize, 1, 2, 3, 4] {
            let mut s = Space::new(SR, None);
            s.set(0, space as f32);
            s.set(1, 100.0);
            let x = response(&mut s, 5.0);
            assert!(x.iter().all(|v| v.is_finite()), "{} stays finite", SPACES[space]);
            times.push(decay_time(&x));
        }
        for w in times.windows(2) {
            assert!(w[1] > w[0], "each space rings longer than the last: {times:?}");
        }
        // a booth is tight, a church is long
        assert!(times[0] < 0.25, "{times:?}");
        assert!(times[4] > 1.2, "{times:?}");
    }

    #[test]
    fn decay_knob_lengthens_the_tail() {
        let mut a = Space::new(SR, None);
        a.set(0, 3.0);
        a.set(1, 100.0);
        let mut b = Space::new(SR, None);
        b.set(0, 3.0);
        b.set(1, 100.0);
        b.set(3, 200.0);
        assert!(decay_time(&response(&mut b, 6.0)) > decay_time(&response(&mut a, 6.0)) * 1.4);
    }

    #[test]
    fn mix_zero_is_dry() {
        let mut s = Space::new(SR, None);
        s.set(0, 3.0);
        s.set(1, 0.0);
        // let the mix smoothing settle
        response(&mut s, 0.2);
        let x = response(&mut s, 0.5);
        assert!(x.iter().all(|v| v.abs() < 1e-6));
    }

    #[test]
    fn your_ir_is_convolved_in_place() {
        // an IR with clicks at 0, 1000 (in the head) and 5000 and 30000 samples (in the tail)
        let mut ir = vec![0.0f32; 40000];
        ir[0] = 1.0;
        ir[1000] = 0.5;
        ir[5000] = 0.25;
        ir[30000] = 0.125;
        let mut s = Space::new(SR, Some(&[ir.clone(), ir]));
        s.set(0, IR as f32);
        s.set(1, 100.0);
        response(&mut s, 0.1); // settle the mix
        s.reset();
        let x = response(&mut s, 1.0);
        let lat = HEAD_P;
        for (at, g) in [(0usize, 1.0f32), (1000, 0.5), (5000, 0.25), (30000, 0.125)] {
            let v = x[at + lat];
            assert!((v - g).abs() < 0.01, "IR sample {at}: {v} (want {g})");
        }
        // and nothing much in between
        assert!(x[3000 + lat].abs() < 0.01 && x[20000 + lat].abs() < 0.01);
    }
}

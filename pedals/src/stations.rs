//! Three big-box "workstation" pedals, in the spirit of Strymon's TimeLine,
//! BigSky and Mobius and BOSS's 500 series: one pedal holds many machines, a
//! full panel of knobs, and extra footswitches (tap, hold or freeze, fast).
//!
//! - **Chronos** (delay): Digital, Dual, Ping-pong, Analog, Tape, Lo-Fi,
//!   Reverse, Swell, Pattern and Filter machines.
//! - **Aether** (reverb): Room, Hall, Plate, Spring, Bloom, Cloud, Shimmer,
//!   Swell, Reverse and Lo-Fi machines on one modulated 8-line tank.
//! - **Mercury** (modulation): every modulation pedal plus a swept filter,
//!   with a second speed you ramp to from a footswitch.
//!
//! Every machine is allocated up front, so changing machines never rebuilds
//! the pedal and never allocates on the audio thread. Each machine has two
//! controls of its own (Tweak and Tweez); the web UI names them per machine
//! from `machines()`.

use crate::dsp::*;
use crate::modulation::{self, ModKind, Modulation};
use crate::pedal::{Ctx, ParamSpec, Pedal, Reading};
use serde::Serialize;
use std::f32::consts::PI;

/// A machine and what its own controls are called.
#[derive(Clone, Debug, Serialize)]
pub struct Machine {
    pub name: &'static str,
    /// Labels for the Tweak and Tweez knobs (and Mercury's Extra).
    pub tweak: &'static str,
    pub tweez: &'static str,
    #[serde(skip_serializing_if = "str::is_empty")]
    pub extra: &'static str,
}

const fn m(name: &'static str, tweak: &'static str, tweez: &'static str) -> Machine {
    Machine { name, tweak, tweez, extra: "" }
}
const fn m3(name: &'static str, tweak: &'static str, tweez: &'static str, extra: &'static str) -> Machine {
    Machine { name, tweak, tweez, extra }
}

const DIVS: [&str; 9] = ["Free", "1/4", "1/8 dotted", "1/8", "1/4 triplet", "1/8 triplet", "1/16", "1/2", "Whole"];
const DIV_BEATS: [f64; 9] = [0.0, 1.0, 0.75, 0.5, 2.0 / 3.0, 1.0 / 3.0, 0.25, 2.0, 4.0];

// ------------------------------------------------------------------ shared parts

/// Dry/wet law: both at full level in the middle, like the big boxes.
#[inline]
fn mix_law(m: f32) -> (f32, f32) {
    let m = m.clamp(0.0, 1.0);
    (if m <= 0.5 { 1.0 } else { 2.0 * (1.0 - m) }, if m >= 0.5 { 1.0 } else { 2.0 * m })
}

struct Ring {
    buf: Vec<f32>,
    w: usize,
}

impl Ring {
    fn new(n: usize) -> Self {
        Self { buf: vec![0.0; n.max(8)], w: 0 }
    }
    #[inline]
    fn write(&mut self, x: f32) {
        self.buf[self.w] = x;
        self.w += 1;
        if self.w == self.buf.len() {
            self.w = 0;
        }
    }
    /// Cubic read `d` samples back.
    #[inline]
    fn read(&self, d: f32) -> f32 {
        let n = self.buf.len();
        let d = d.clamp(1.0, n as f32 - 4.0);
        let pos = self.w as f32 + n as f32 - d;
        let i = pos as usize;
        let f = pos - i as f32;
        let y0 = self.buf[(i + n - 1) % n];
        let y1 = self.buf[i % n];
        let y2 = self.buf[(i + 1) % n];
        let y3 = self.buf[(i + 2) % n];
        let c1 = 0.5 * (y2 - y0);
        let c2 = y0 - 2.5 * y1 + 2.0 * y2 - 0.5 * y3;
        let c3 = 0.5 * (y3 - y0) + 1.5 * (y1 - y2);
        ((c3 * f + c2) * f + c1) * f + y1
    }
    fn clear(&mut self) {
        self.buf.fill(0.0);
    }
}

/// Plays the last `len` samples backwards, in overlapping windowed chunks.
struct Reverser {
    ring: Ring,
    c: f32,
}

impl Reverser {
    fn new(max_len: usize) -> Self {
        Self { ring: Ring::new(max_len * 2 + 16), c: 0.0 }
    }
    #[inline]
    fn run(&mut self, x: f32, len: f32) -> f32 {
        self.ring.write(x);
        let len = len.clamp(64.0, (self.ring.buf.len() / 2 - 8) as f32);
        self.c += 1.0;
        if self.c >= len {
            self.c -= len;
        }
        let mut y = 0.0;
        for k in 0..2 {
            let c = (self.c + k as f32 * 0.5 * len) % len;
            let p = c / len;
            let g = (PI * p).sin().powi(2);
            y += self.ring.read(2.0 * c + 2.0) * g;
        }
        y
    }
    fn clear(&mut self) {
        self.ring.clear();
        self.c = 0.0;
    }
}

/// Delay-line pitch shifter: two crossfaded taps sliding through a short window.
struct Shifter {
    ring: Ring,
    phase: f32,
    win: f32,
}

impl Shifter {
    fn new(sr: f32) -> Self {
        let win = 0.06 * sr;
        Self { ring: Ring::new(win as usize + 16), phase: 0.0, win }
    }
    #[inline]
    fn run(&mut self, x: f32, ratio: f32) -> f32 {
        self.ring.write(x);
        self.phase = (self.phase + (1.0 - ratio) / self.win).rem_euclid(1.0);
        let p2 = (self.phase + 0.5) % 1.0;
        let a = self.ring.read(2.0 + self.phase * self.win) * (PI * self.phase).sin().powi(2);
        let b = self.ring.read(2.0 + p2 * self.win) * (PI * p2).sin().powi(2);
        a + b
    }
    fn clear(&mut self) {
        self.ring.clear();
    }
}

/// A Schroeder allpass (diffuser).
struct Allpass {
    ring: Ring,
    d: f32,
}

impl Allpass {
    fn new(max: usize) -> Self {
        Self { ring: Ring::new(max + 8), d: max as f32 }
    }
    #[inline]
    fn run(&mut self, x: f32, g: f32) -> f32 {
        let v = self.ring.read(self.d);
        let w = x + g * v;
        self.ring.write(w);
        v - g * w
    }
}

/// Retriggers a volume swell each time you play a new note.
struct Swell {
    env: f32,
    gain: f32,
    armed: bool,
}

impl Swell {
    #[inline]
    fn run(&mut self, x: f32, rise_s: f32, sens: f32, sr: f32) -> f32 {
        let a = x.abs();
        self.env = if a > self.env { a } else { self.env * (1.0 - 1.0 / (0.08 * sr)) };
        let thr = 0.002 + (1.0 - sens) * 0.08;
        if self.env < thr * 0.5 {
            self.armed = true;
        }
        if self.armed && self.env > thr {
            self.armed = false;
            self.gain = 0.0;
        }
        self.gain = (self.gain + 1.0 / (rise_s.max(0.02) * sr)).min(1.0);
        // an equal-power curve sounds like a hand on a volume knob
        (self.gain * PI * 0.5).sin()
    }
}

/// The output stage every station shares: ducking, stereo width, mix and level.
struct Post {
    duck_env: f32,
    atk: f32,
    rel: f32,
    lowcut: Biquad,
    level: Smooth,
    mix: Smooth,
}

impl Post {
    fn new(sr: f32) -> Self {
        Self { duck_env: 0.0, atk: 1.0 - coef(5.0, sr), rel: 1.0 - coef(250.0, sr), lowcut: Biquad::default(), level: Smooth::new(1.0, sr), mix: Smooth::new(0.4, sr) }
    }
    /// `x` is the dry input (for ducking), `w` the wet. Returns the output.
    #[inline]
    fn run(&mut self, x: [f32; 2], w: [f32; 2], duck: f32, width: f32) -> [f32; 2] {
        let a = 0.5 * (x[0].abs() + x[1].abs());
        let k = if a > self.duck_env { self.atk } else { self.rel };
        self.duck_env += (a - self.duck_env) * k;
        let dg = 1.0 - (duck * self.duck_env * 8.0).min(0.92);
        let wl = self.lowcut.run(0, w[0]) * dg;
        let wr = self.lowcut.run(1, w[1]) * dg;
        let mid = 0.5 * (wl + wr);
        let side = 0.5 * (wl - wr) * width;
        let (dry, wet) = mix_law(self.mix.next());
        let g = self.level.next();
        [(x[0] * dry + (mid + side) * wet) * g, (x[1] * dry + (mid - side) * wet) * g]
    }
}

#[inline]
fn bits(x: f32, b: f32) -> f32 {
    let q = 2f32.powf(b - 1.0);
    (x * q).round() / q
}

fn rand(seed: &mut u32) -> f32 {
    *seed ^= *seed << 13;
    *seed ^= *seed >> 17;
    *seed ^= *seed << 5;
    (*seed as f32 / u32::MAX as f32) * 2.0 - 1.0
}

// ======================================================================= CHRONOS

pub fn chronos_machines() -> Vec<Machine> {
    vec![
        m("Digital", "Smear", "Offset"),
        m("Dual", "Time 2", "Tap 2 level"),
        m("Ping-pong", "Offset", "Smear"),
        m("Analog", "Age", "Noise"),
        m("Tape", "Wow & flutter", "Tape age"),
        m("Lo-Fi", "Bits", "Sample rate"),
        m("Reverse", "Smoothing", "Forward blend"),
        m("Swell", "Rise time", "Sensitivity"),
        m("Pattern", "Pattern", "Tap fade"),
        m("Filter", "Sweep speed", "Resonance"),
    ]
}

mod cx {
    pub const MACHINE: usize = 0;
    pub const TIME: usize = 1;
    pub const REPEATS: usize = 2;
    pub const MIX: usize = 3;
    pub const FILTER: usize = 4;
    pub const GRIT: usize = 5;
    pub const MOD_SPEED: usize = 6;
    pub const MOD_DEPTH: usize = 7;
    pub const TWEAK: usize = 8;
    pub const TWEEZ: usize = 9;
    pub const LOW_CUT: usize = 10;
    pub const SPREAD: usize = 11;
    pub const DUCK: usize = 12;
    pub const LEVEL: usize = 13;
    pub const SYNC: usize = 14;
    pub const HOLD: usize = 15;
}

/// Four taps per pattern: (fraction of the time, level).
const PATTERNS: [[(f32, f32); 4]; 8] = [
    [(0.25, 0.7), (0.5, 0.8), (0.75, 0.9), (1.0, 1.0)],
    [(0.375, 0.8), (0.75, 0.9), (1.0, 1.0), (1.0, 0.0)],
    [(1.0 / 3.0, 0.8), (2.0 / 3.0, 0.9), (1.0, 1.0), (1.0, 0.0)],
    [(0.25, 0.9), (0.75, 0.8), (1.0, 1.0), (1.0, 0.0)],
    [(0.5, 1.0), (0.625, 0.6), (1.0, 1.0), (1.0, 0.0)],
    [(0.125, 0.5), (0.25, 0.6), (0.5, 0.8), (1.0, 1.0)],
    [(0.1875, 0.7), (0.375, 0.7), (0.75, 0.9), (1.0, 1.0)],
    [(0.6, 0.9), (0.8, 0.7), (0.9, 0.5), (1.0, 1.0)],
];

pub struct Chronos {
    sr: f32,
    v: Vec<f32>,
    rl: Ring,
    rr: Ring,
    rev: [Reverser; 2],
    smear: [[Allpass; 2]; 2],
    time: Smooth,
    lp: Biquad,
    hp: Biquad,
    age: Biquad,
    svf: Svf,
    post: Post,
    swell: Swell,
    lfo: f32,
    wow: f32,
    flutter: f32,
    sweep: f32,
    hold_s: [f32; 2],
    hold_c: f32,
    fb: [f32; 2],
    seed: u32,
    level: f32,
}

impl Chronos {
    pub fn specs() -> Vec<ParamSpec> {
        let names: Vec<&str> = chronos_machines().iter().map(|m| m.name).collect();
        vec![
            ParamSpec::choice("machine", "Machine", &names, 0),
            ParamSpec::log_knob("time", "Time", 20.0, 3000.0, 450.0, "ms"),
            ParamSpec::knob("repeats", "Repeats", 0.0, 110.0, 40.0, "%"),
            ParamSpec::knob("mix", "Mix", 0.0, 100.0, 35.0, "%"),
            ParamSpec::knob("filter", "Filter", 0.0, 10.0, 7.0, ""),
            ParamSpec::knob("grit", "Grit", 0.0, 10.0, 1.0, ""),
            ParamSpec::log_knob("mod_speed", "Mod speed", 0.05, 10.0, 0.8, "Hz"),
            ParamSpec::knob("mod_depth", "Mod depth", 0.0, 100.0, 15.0, "%"),
            ParamSpec::knob("tweak", "Tweak", 0.0, 100.0, 50.0, "%"),
            ParamSpec::knob("tweez", "Tweez", 0.0, 100.0, 50.0, "%"),
            ParamSpec::log_knob("low_cut", "Low cut", 20.0, 1000.0, 60.0, "Hz"),
            ParamSpec::knob("spread", "Spread", 0.0, 100.0, 50.0, "%"),
            ParamSpec::knob("ducking", "Ducking", 0.0, 100.0, 0.0, "%"),
            ParamSpec::knob("level", "Level", -12.0, 12.0, 0.0, "dB"),
            ParamSpec::choice("sync", "Sync", &DIVS, 0),
            ParamSpec::switch("hold", "Hold", false),
        ]
    }

    pub fn new(sr: f32) -> Self {
        let n = (sr * 3.3) as usize;
        let sp = Self::specs();
        let ap = |ms: f32| Allpass::new((ms * 0.001 * sr) as usize);
        let mut c = Self {
            sr,
            v: sp.iter().map(|s| s.default).collect(),
            rl: Ring::new(n),
            rr: Ring::new(n),
            rev: [Reverser::new(n), Reverser::new(n)],
            smear: [[ap(7.3), ap(11.9)], [ap(8.1), ap(13.3)]],
            time: Smooth::with_ms(0.45 * sr, sr, 60.0),
            lp: Biquad::default(),
            hp: Biquad::default(),
            age: Biquad::default(),
            svf: Svf::default(),
            post: Post::new(sr),
            swell: Swell { env: 0.0, gain: 1.0, armed: true },
            lfo: 0.0,
            wow: 0.0,
            flutter: 0.0,
            sweep: 0.0,
            hold_s: [0.0; 2],
            hold_c: 0.0,
            fb: [0.0; 2],
            seed: 0x2545_f491,
            level: 0.0,
        };
        c.hp.set(Shape::HighPass, 40.0, 0.707, sr);
        for (i, s) in sp.iter().enumerate() {
            c.set(i, s.default);
        }
        c.time.snap();
        c.post.mix.snap();
        c.post.level.snap();
        c
    }

    fn update(&mut self) {
        let sr = self.sr;
        let machine = self.v[cx::MACHINE] as usize;
        let f = self.v[cx::FILTER] / 10.0;
        let mut cut = 800.0 * 25f32.powf(f); // 800 Hz .. 20 kHz
        if machine == 3 {
            // analog: the bucket-brigade clock limits the bandwidth on long times
            let clock = (5200.0 * (300.0 / self.v[cx::TIME].max(20.0)).powf(0.45)).clamp(1600.0, 9000.0);
            cut = cut.min(clock);
        }
        self.lp.set(Shape::LowPass, cut, 0.6, sr);
        let age = match machine {
            3 => 9000.0 - 7000.0 * self.v[cx::TWEAK] / 100.0,
            4 => 12000.0 - 9500.0 * self.v[cx::TWEEZ] / 100.0,
            5 => 1500.0 + 9000.0 * self.v[cx::TWEEZ] / 100.0,
            _ => 20000.0,
        };
        self.age.set(Shape::LowPass, age, 0.707, sr);
        self.post.lowcut.set(Shape::HighPass, self.v[cx::LOW_CUT], 0.707, sr);
        self.post.mix.target = self.v[cx::MIX] / 100.0;
        self.post.level.target = db_to_gain(self.v[cx::LEVEL]);
    }
}

impl Pedal for Chronos {
    fn process(&mut self, l: &mut [f32], r: &mut [f32], ctx: &Ctx) {
        let sr = self.sr;
        let machine = self.v[cx::MACHINE] as usize;
        let sync = self.v[cx::SYNC] as usize;
        let ms = if sync > 0 && sync < DIV_BEATS.len() { (DIV_BEATS[sync] * 60_000.0 / ctx.tempo.max(20.0)) as f32 } else { self.v[cx::TIME] };
        self.time.target = (ms * 0.001 * sr).clamp(8.0, sr * 3.0);
        let hold = self.v[cx::HOLD] >= 0.5;
        let fb = if hold { 1.0 } else { self.v[cx::REPEATS] / 100.0 };
        let grit = self.v[cx::GRIT] / 10.0;
        let tweak = self.v[cx::TWEAK] / 100.0;
        let tweez = self.v[cx::TWEEZ] / 100.0;
        let mod_inc = self.v[cx::MOD_SPEED] / sr;
        let mod_amt = self.v[cx::MOD_DEPTH] / 100.0 * 0.004 * sr;
        let spread = self.v[cx::SPREAD] / 50.0;
        let duck = self.v[cx::DUCK] / 100.0;
        // the time glides: slow on analog and tape so moving it bends the pitch
        let slew = if machine == 3 || machine == 4 { 0.00015 } else { 0.0015 };
        for i in 0..l.len() {
            let mut x = [l[i], r[i]];
            if machine == 7 {
                let g = self.swell.run(0.5 * (x[0] + x[1]), 0.05 + tweak * 3.0, tweez, sr);
                x = [x[0] * g, x[1] * g];
            }
            self.time.value += (self.time.target - self.time.value) * slew;
            let t = self.time.value;
            self.lfo = (self.lfo + mod_inc) % 1.0;
            let mut m = (2.0 * PI * self.lfo).sin() * mod_amt;
            if machine == 4 {
                // tape transport: slow wow plus fast flutter
                self.wow = (self.wow + 0.6 / sr) % 1.0;
                self.flutter = (self.flutter + 6.3 / sr) % 1.0;
                m += tweak * sr * (0.003 * (2.0 * PI * self.wow).sin() + 0.0004 * (2.0 * PI * self.flutter).sin());
            }
            let offset = match machine {
                0 => tweez,
                2 => tweak,
                _ => 0.5,
            };
            let tr = t * (0.75 + 0.5 * offset);
            let mut wet;
            let into = if hold { [0.0, 0.0] } else { x };
            match machine {
                1 => {
                    // dual: two delays from one line; time 2 is a ratio of time 1
                    let t2 = t * (0.25 + 1.75 * tweak);
                    let a = [self.rl.read(t + m), self.rr.read(t - m)];
                    let b = [self.rl.read(t2 - m), self.rr.read(t2 + m)];
                    let g2 = tweez;
                    wet = [a[0] + b[0] * g2 * 0.5, a[1] * 0.5 + b[1] * g2];
                    let f = [0.5 * (a[0] + b[0] * g2), 0.5 * (a[1] + b[1] * g2)];
                    self.fb = f;
                }
                6 => {
                    // reverse: the repeats play backwards; feedback goes round again
                    let len = t;
                    let fwd = [self.rl.read(t + m), self.rr.read(tr - m)];
                    let rv = [self.rev[0].run(into[0] + self.fb[0] * fb, len), self.rev[1].run(into[1] + self.fb[1] * fb, len)];
                    let s = 0.2 + 0.8 * tweak;
                    wet = [rv[0] * s + fwd[0] * tweez * 0.5, rv[1] * s + fwd[1] * tweez * 0.5];
                    self.fb = rv;
                }
                8 => {
                    let pat = &PATTERNS[((tweak * 7.99) as usize).min(7)];
                    wet = [0.0; 2];
                    let mut last = [0.0; 2];
                    for (k, &(frac, g)) in pat.iter().enumerate() {
                        if g == 0.0 {
                            continue;
                        }
                        let fade = 1.0 - tweez * (3 - k.min(3)) as f32 * 0.25;
                        let d = t * frac;
                        let s = [self.rl.read(d + m), self.rr.read(d - m)];
                        let pan = if k % 2 == 0 { [1.0, 0.6] } else { [0.6, 1.0] };
                        wet[0] += s[0] * g * fade * pan[0];
                        wet[1] += s[1] * g * fade * pan[1];
                        if frac >= 0.999 {
                            last = s;
                        }
                    }
                    self.fb = last;
                }
                _ => {
                    wet = [self.rl.read(t + m), self.rr.read(tr - m)];
                    self.fb = wet;
                }
            }
            // colour the repeats
            for c in 0..2 {
                let mut y = wet[c];
                match machine {
                    3 => {
                        y = self.age.run(c, y);
                        y += rand(&mut self.seed) * 0.0015 * tweez;
                    }
                    4 => y = (self.age.run(c, y) * (1.0 + tweez)).tanh() / (1.0 + 0.6 * tweez),
                    5 => {
                        y = bits(self.age.run(c, y), 16.0 - 12.0 * tweak);
                    }
                    _ => {}
                }
                wet[c] = y;
            }
            if machine == 5 {
                // sample-rate reduction: hold each sample for a while
                let step = 1.0 + (1.0 - tweez) * 14.0;
                self.hold_c += 1.0;
                if self.hold_c >= step {
                    self.hold_c -= step;
                    self.hold_s = wet;
                }
                wet = self.hold_s;
            }
            if machine == 9 {
                self.sweep = (self.sweep + (0.05 + 4.0 * tweak * tweak) / sr) % 1.0;
                let f = 300.0 * 2f32.powf(4.5 * (0.5 - 0.5 * (2.0 * PI * self.sweep).cos()));
                let q = 0.7 + 9.0 * tweez;
                wet[0] = self.svf.run(0, wet[0], f, q, sr).1 * 1.5;
                wet[1] = self.svf.run(1, wet[1], f * 1.1, q, sr).1 * 1.5;
            }
            // the feedback path: filter, smear, grit
            let mut loopv = self.fb;
            for c in 0..2 {
                let mut y = loopv[c];
                if !hold {
                    y = self.lp.run(c, self.hp.run(c, y));
                    if grit > 0.0 {
                        y = (y * (1.0 + grit * 3.0)).tanh() / (1.0 + grit * 1.5);
                    }
                }
                if machine == 0 || machine == 2 {
                    let g = 0.65 * if machine == 0 { tweak } else { tweez };
                    if g > 0.01 {
                        let s0 = self.smear[c][0].run(y, g);
                        y = self.smear[c][1].run(s0, g);
                    }
                }
                loopv[c] = y * fb;
                if fb > 1.0 {
                    loopv[c] = (loopv[c] * 0.9).tanh() / 0.9;
                }
            }
            if machine != 6 {
                let (il, ir) = if machine == 2 {
                    (0.5 * (into[0] + into[1]) + loopv[1], loopv[0])
                } else {
                    (into[0] + loopv[0], into[1] + loopv[1])
                };
                self.rl.write(il);
                self.rr.write(ir);
            }
            self.level = self.level * 0.999 + (wet[0].abs() + wet[1].abs()) * 0.0005;
            let y = self.post.run(x, wet, duck, spread);
            l[i] = y[0];
            r[i] = y[1];
        }
    }

    fn set(&mut self, index: usize, v: f32) {
        if index >= self.v.len() {
            return;
        }
        let was = self.v[index];
        self.v[index] = v;
        if index == cx::MACHINE && (was as usize) != (v as usize) {
            self.svf = Svf::default();
        }
        self.update();
    }

    fn reset(&mut self) {
        self.rl.clear();
        self.rr.clear();
        self.rev[0].clear();
        self.rev[1].clear();
        self.lp.reset();
        self.hp.reset();
        self.age.reset();
        self.fb = [0.0; 2];
    }

    fn reading(&self) -> Reading {
        Reading { value: None, reduction_db: 0.0, activity: (self.level * 10.0).min(1.0) }
    }
}

// ======================================================================== AETHER

pub fn aether_machines() -> Vec<Machine> {
    vec![
        m("Room", "Early/late", "Walls"),
        m("Hall", "Early/late", "Walls"),
        m("Plate", "Brightness", "Density"),
        m("Spring", "Dwell", "Drip"),
        m("Bloom", "Length", "Feedback"),
        m("Cloud", "Density", "Smear"),
        m("Shimmer", "Shimmer", "Interval"),
        m("Swell", "Rise time", "Sensitivity"),
        m("Reverse", "Length", "Forward blend"),
        m("Lo-Fi", "Bits", "Sample rate"),
    ]
}

mod ax {
    pub const MACHINE: usize = 0;
    pub const DECAY: usize = 1;
    pub const PREDELAY: usize = 2;
    pub const MIX: usize = 3;
    pub const TONE: usize = 4;
    pub const MOD: usize = 5;
    pub const MOD_SPEED: usize = 6;
    pub const TWEAK: usize = 7;
    pub const TWEEZ: usize = 8;
    pub const SIZE: usize = 9;
    pub const DIFFUSION: usize = 10;
    pub const LOW_END: usize = 11;
    pub const HIGH_DAMP: usize = 12;
    pub const EARLY: usize = 13;
    pub const LOW_CUT: usize = 14;
    pub const WIDTH: usize = 15;
    pub const LEVEL: usize = 16;
    pub const FREEZE: usize = 17;
}

const TANK: usize = 8;
const TANK_BASE: [f32; TANK] = [0.0297, 0.0371, 0.0411, 0.0437, 0.0533, 0.0577, 0.0631, 0.0719];
/// Machine sizes (multiplies the tank) and how much early reflection they have.
const AETHER_SIZE: [f32; 10] = [0.45, 1.3, 0.8, 0.35, 1.2, 2.2, 1.4, 1.1, 1.0, 0.9];
const EARLY_TAPS: [(f32, f32, f32); 10] = [
    (0.0043, 0.8, 0.3),
    (0.0071, 0.3, 0.75),
    (0.0109, 0.65, 0.5),
    (0.0137, 0.4, 0.7),
    (0.0173, 0.55, 0.45),
    (0.0211, 0.3, 0.6),
    (0.0257, 0.45, 0.4),
    (0.0293, 0.35, 0.45),
    (0.0337, 0.3, 0.25),
    (0.0389, 0.2, 0.3),
];

pub struct Aether {
    sr: f32,
    v: Vec<f32>,
    pre: [Ring; 2],
    diff: [[Allpass; 4]; 2],
    bloom: [[Allpass; 3]; 2],
    spring: [[Allpass; 12]; 2],
    lines: Vec<Ring>,
    lens: [f32; TANK],
    g_hi: [f32; TANK],
    g_lo: [f32; TANK],
    lp: [f32; TANK],
    low: [f32; TANK],
    damp: f32,
    low_k: f32,
    out: [f32; TANK],
    phases: [f32; TANK],
    shift: [Shifter; 2],
    rev: [Reverser; 2],
    swell: Swell,
    tone: Biquad,
    walls: Biquad,
    spring_bp: Biquad,
    post: Post,
    hold_s: [f32; 2],
    hold_c: f32,
    level: f32,
}

impl Aether {
    pub fn specs() -> Vec<ParamSpec> {
        let names: Vec<&str> = aether_machines().iter().map(|m| m.name).collect();
        vec![
            ParamSpec::choice("machine", "Machine", &names, 1),
            ParamSpec::log_knob("decay", "Decay", 0.2, 20.0, 3.0, "s"),
            ParamSpec::log_knob("predelay", "Pre-delay", 1.0, 500.0, 20.0, "ms"),
            ParamSpec::knob("mix", "Mix", 0.0, 100.0, 35.0, "%"),
            ParamSpec::knob("tone", "Tone", 0.0, 10.0, 6.0, ""),
            ParamSpec::knob("mod", "Mod", 0.0, 100.0, 30.0, "%"),
            ParamSpec::log_knob("mod_speed", "Mod speed", 0.05, 5.0, 0.5, "Hz"),
            ParamSpec::knob("tweak", "Tweak", 0.0, 100.0, 50.0, "%"),
            ParamSpec::knob("tweez", "Tweez", 0.0, 100.0, 50.0, "%"),
            ParamSpec::knob("size", "Size", 0.0, 100.0, 50.0, "%"),
            ParamSpec::knob("diffusion", "Diffusion", 0.0, 100.0, 70.0, "%"),
            ParamSpec::knob("low_end", "Low end", -10.0, 10.0, 0.0, ""),
            ParamSpec::knob("high_damp", "High damp", 0.0, 10.0, 4.0, ""),
            ParamSpec::knob("early", "Early", 0.0, 100.0, 40.0, "%"),
            ParamSpec::log_knob("low_cut", "Low cut", 20.0, 1000.0, 80.0, "Hz"),
            ParamSpec::knob("width", "Width", 0.0, 100.0, 70.0, "%"),
            ParamSpec::knob("level", "Level", -12.0, 12.0, 0.0, "dB"),
            ParamSpec::switch("freeze", "Freeze", false),
        ]
    }

    pub fn new(sr: f32) -> Self {
        let sp = Self::specs();
        let k = sr / 48000.0;
        let ap = |n: f32| Allpass::new((n * k) as usize);
        let max_line = (TANK_BASE[TANK - 1] * 2.2 * 1.6 * sr) as usize + (0.004 * sr) as usize + 16;
        let mut a = Self {
            sr,
            v: sp.iter().map(|s| s.default).collect(),
            pre: [Ring::new((0.55 * sr) as usize), Ring::new((0.55 * sr) as usize)],
            diff: [[ap(142.0), ap(107.0), ap(379.0), ap(277.0)], [ap(151.0), ap(113.0), ap(397.0), ap(263.0)]],
            bloom: [[ap(4271.0), ap(6143.0), ap(8317.0)], [ap(4519.0), ap(6359.0), ap(8641.0)]],
            spring: std::array::from_fn(|c| std::array::from_fn(|i| ap(2.0 + i as f32 + c as f32))),
            lines: (0..TANK).map(|_| Ring::new(max_line)).collect(),
            lens: [1.0; TANK],
            g_hi: [0.0; TANK],
            g_lo: [0.0; TANK],
            lp: [0.0; TANK],
            low: [0.0; TANK],
            damp: 0.0,
            low_k: 1.0 - coef(1.0 / (2.0 * PI * 250.0) * 1000.0, sr),
            out: [0.0; TANK],
            phases: std::array::from_fn(|i| i as f32 / TANK as f32),
            shift: [Shifter::new(sr), Shifter::new(sr)],
            rev: [Reverser::new((2.1 * sr) as usize), Reverser::new((2.1 * sr) as usize)],
            swell: Swell { env: 0.0, gain: 1.0, armed: true },
            tone: Biquad::default(),
            walls: Biquad::default(),
            spring_bp: Biquad::default(),
            post: Post::new(sr),
            hold_s: [0.0; 2],
            hold_c: 0.0,
            level: 0.0,
        };
        a.spring_bp.set(Shape::BandPass, 1400.0, 0.5, sr);
        for (i, s) in sp.iter().enumerate() {
            a.set(i, s.default);
        }
        a.post.mix.snap();
        a.post.level.snap();
        a
    }

    fn machine(&self) -> usize {
        (self.v[ax::MACHINE] as usize).min(9)
    }

    fn update(&mut self) {
        let sr = self.sr;
        let mac = self.machine();
        let size = AETHER_SIZE[mac] * (0.4 + 1.2 * self.v[ax::SIZE] / 100.0);
        let rt = self.v[ax::DECAY];
        let low_mult = 2f32.powf(self.v[ax::LOW_END] / 10.0);
        for i in 0..TANK {
            self.lens[i] = (TANK_BASE[i] * size * sr).max(8.0);
            self.g_hi[i] = 10f32.powf(-3.0 * self.lens[i] / (rt * sr));
            self.g_lo[i] = 10f32.powf(-3.0 * self.lens[i] / (rt * low_mult * sr));
        }
        let hd = self.v[ax::HIGH_DAMP] / 10.0;
        let bright = if mac == 2 { 0.5 } else { 1.0 };
        let cut = 18000.0 * (1.0 - 0.9 * hd * bright).max(0.05);
        self.damp = 1.0 - (-2.0 * PI * cut / sr).exp();
        let t = self.v[ax::TONE] / 10.0;
        let shelf = -12.0 + 18.0 * t + if mac == 2 { 6.0 * self.v[ax::TWEAK] / 100.0 } else { 0.0 };
        self.tone.set(Shape::HighShelf(shelf), 2500.0, 0.707, sr);
        let w = self.v[ax::TWEEZ] / 100.0;
        self.walls.set(Shape::LowPass, 1500.0 + 14000.0 * w, 0.707, sr);
        self.post.lowcut.set(Shape::HighPass, self.v[ax::LOW_CUT], 0.707, sr);
        self.post.mix.target = self.v[ax::MIX] / 100.0;
        self.post.level.target = db_to_gain(self.v[ax::LEVEL]);
    }
}

impl Pedal for Aether {
    fn process(&mut self, l: &mut [f32], r: &mut [f32], _ctx: &Ctx) {
        let sr = self.sr;
        let mac = self.machine();
        let freeze = self.v[ax::FREEZE] >= 0.5;
        let tweak = self.v[ax::TWEAK] / 100.0;
        let tweez = self.v[ax::TWEEZ] / 100.0;
        let diff = 0.75 * self.v[ax::DIFFUSION] / 100.0;
        let pre = (self.v[ax::PREDELAY] * 0.001 * sr).max(1.0);
        let early_amt = self.v[ax::EARLY] / 100.0 * if mac == 2 || mac >= 4 { 0.0 } else { 1.0 };
        let (early_mix, late_mix) = if mac <= 1 { (0.4 + 1.2 * (1.0 - tweak), 0.4 + 1.2 * tweak) } else { (1.0, 1.0) };
        let mod_amt = self.v[ax::MOD] / 100.0 * 0.0025 * sr;
        let mod_inc = self.v[ax::MOD_SPEED] / sr;
        let width = self.v[ax::WIDTH] / 50.0;
        let ratio = match ((tweez * 3.99) as usize).min(3) {
            0 => 0.5,
            1 => 1.5,
            2 => 2.0,
            _ => 3.0,
        };
        let size = AETHER_SIZE[mac] * (0.4 + 1.2 * self.v[ax::SIZE] / 100.0);
        for i in 0..l.len() {
            let mut x = [l[i], r[i]];
            if mac == 7 {
                let g = self.swell.run(0.5 * (x[0] + x[1]), 0.1 + tweak * 4.0, tweez, sr);
                x = [x[0] * g, x[1] * g];
            }
            let into = if freeze { [0.0; 2] } else { x };
            // pre-delay, early reflections and diffusion
            let mut tank_in = [0.0f32; 2];
            let mut early = [0.0f32; 2];
            for c in 0..2 {
                let mut s = into[c];
                if mac == 3 {
                    // spring: drive into the tank, then the dispersive chirp of the spring
                    s = (s * (1.0 + 4.0 * tweak)).tanh() / (1.0 + 2.0 * tweak);
                    let g = 0.5 + 0.4 * tweez;
                    for ap in self.spring[c].iter_mut() {
                        s = ap.run(s, g);
                    }
                    s = self.spring_bp.run(c, s) * 2.0;
                }
                self.pre[c].write(s);
                let p = self.pre[c].read(pre);
                if early_amt > 0.0 {
                    let mut e = 0.0;
                    for (k, &(t, gl, gr)) in EARLY_TAPS.iter().enumerate() {
                        let g = if c == 0 { gl } else { gr } * (1.0 - k as f32 * 0.06);
                        e += self.pre[c].read(pre + t * size * sr) * g;
                    }
                    early[c] = self.walls.run(c, e) * early_amt * 0.5 * early_mix;
                }
                let mut d = p;
                for ap in self.diff[c].iter_mut() {
                    d = ap.run(d, diff);
                }
                if mac == 4 || mac == 5 {
                    // bloom builds slowly through long diffusers; cloud smears everything
                    let g = if mac == 4 { 0.45 + 0.4 * tweez } else { 0.5 + 0.35 * tweak };
                    let n = if mac == 4 { 1 + (tweak * 2.99) as usize } else { 3 };
                    for ap in self.bloom[c].iter_mut().take(n) {
                        d = ap.run(d, g);
                    }
                }
                tank_in[c] = d;
            }
            // the tank: 8 modulated lines mixed by a Hadamard matrix
            let mut y = [0.0f32; TANK];
            for k in 0..TANK {
                self.phases[k] = (self.phases[k] + mod_inc * (1.0 + 0.13 * k as f32)) % 1.0;
                let mo = (2.0 * PI * self.phases[k]).sin() * mod_amt;
                let mut s = self.lines[k].read(self.lens[k] + mo + 2.0);
                if freeze {
                    y[k] = s;
                    continue;
                }
                self.lp[k] += (s - self.lp[k]) * self.damp;
                s = self.lp[k];
                self.low[k] += (s - self.low[k]) * self.low_k;
                y[k] = self.low[k] * self.g_lo[k] + (s - self.low[k]) * self.g_hi[k];
            }
            // fast Walsh-Hadamard
            let mut h = 1;
            while h < TANK {
                let mut j = 0;
                while j < TANK {
                    for q in j..j + h {
                        let (a, b) = (y[q], y[q + h]);
                        y[q] = a + b;
                        y[q + h] = a - b;
                    }
                    j += h * 2;
                }
                h *= 2;
            }
            let norm = 1.0 / (TANK as f32).sqrt();
            let mut wet = [0.0f32; 2];
            for k in 0..TANK {
                self.out[k] = y[k] * norm;
                wet[k % 2] += self.out[k];
            }
            wet = [wet[0] * 0.5, wet[1] * 0.5];
            let mut feed = tank_in;
            if mac == 6 {
                // shimmer: the tail, pitched up, goes back in
                let amt = tweak * 0.7;
                feed[0] += self.shift[0].run(wet[0], ratio) * amt;
                feed[1] += self.shift[1].run(wet[1], ratio) * amt;
            }
            for k in 0..TANK {
                let inj = if freeze { 0.0 } else { feed[k % 2] };
                self.lines[k].write(self.out[k] + inj);
            }
            wet = [wet[0] * late_mix + early[0], wet[1] * late_mix + early[1]];
            if mac == 8 {
                let len = (0.2 + 1.8 * tweak) * sr;
                let rv = [self.rev[0].run(wet[0], len), self.rev[1].run(wet[1], len)];
                wet = [rv[0] * 1.4 + wet[0] * tweez * 0.6, rv[1] * 1.4 + wet[1] * tweez * 0.6];
            }
            if mac == 9 {
                let step = 1.0 + (1.0 - tweez) * 14.0;
                self.hold_c += 1.0;
                if self.hold_c >= step {
                    self.hold_c -= step;
                    self.hold_s = [bits(wet[0], 16.0 - 12.0 * tweak), bits(wet[1], 16.0 - 12.0 * tweak)];
                }
                wet = self.hold_s;
            }
            wet = [self.tone.run(0, wet[0]), self.tone.run(1, wet[1])];
            self.level = self.level * 0.999 + (wet[0].abs() + wet[1].abs()) * 0.0005;
            let o = self.post.run(x, wet, 0.0, width);
            l[i] = o[0];
            r[i] = o[1];
        }
    }

    fn set(&mut self, index: usize, v: f32) {
        if index >= self.v.len() {
            return;
        }
        self.v[index] = v;
        self.update();
    }

    fn reset(&mut self) {
        for line in self.lines.iter_mut() {
            line.clear();
        }
        self.pre[0].clear();
        self.pre[1].clear();
        self.shift[0].clear();
        self.shift[1].clear();
        self.rev[0].clear();
        self.rev[1].clear();
        self.lp = [0.0; TANK];
        self.low = [0.0; TANK];
    }

    fn reading(&self) -> Reading {
        Reading { value: None, reduction_db: 0.0, activity: (self.level * 10.0).min(1.0) }
    }
}

// ======================================================================= MERCURY

/// Mercury's machines: the modulation pedals (by `ModKind`) plus a swept filter.
const MERCURY: [Option<ModKind>; 12] = [
    Some(ModKind::Chorus),
    Some(ModKind::Dimension),
    Some(ModKind::Flanger),
    Some(ModKind::TzFlanger),
    Some(ModKind::Phaser),
    Some(ModKind::UniVibe),
    Some(ModKind::Vibrato),
    Some(ModKind::Tremolo),
    Some(ModKind::HarmonicTrem),
    Some(ModKind::Rotary),
    Some(ModKind::RingMod),
    None,
];

pub fn mercury_machines() -> Vec<Machine> {
    vec![
        m3("Chorus", "Voices", "Wet tone", "Voice width"),
        m3("Dimension", "Voices", "Wet tone", "Voice width"),
        m3("Flanger", "Regen", "Manual", "Voice width"),
        m3("Through-zero", "Regen", "Manual", "Voice width"),
        m3("Phaser", "Stages", "Resonance", "Centre"),
        m3("Vibe", "Mode", "Intensity", ""),
        m3("Vibrato", "", "", ""),
        m3("Tremolo", "Smoothing", "", ""),
        m3("Harmonic trem", "Smoothing", "", ""),
        m3("Rotary", "Fast speed", "Drive", "Horn / drum"),
        m3("Ring mod", "Follow pitch", "", ""),
        m3("Filter", "Resonance", "Range", "Mode"),
    ]
}

mod mx {
    pub const MACHINE: usize = 0;
    pub const SPEED: usize = 1;
    pub const DEPTH: usize = 2;
    pub const MIX: usize = 3;
    pub const TWEAK: usize = 4;
    pub const TWEEZ: usize = 5;
    pub const EXTRA: usize = 6;
    pub const SPEED2: usize = 7;
    pub const RAMP: usize = 8;
    pub const TONE: usize = 9;
    pub const WIDTH: usize = 10;
    pub const LEVEL: usize = 11;
    pub const WAVE: usize = 12;
    pub const SYNC: usize = 13;
    pub const FAST: usize = 14;
}

const WAVES: [&str; 6] = ["Sine", "Triangle", "Square", "Ramp up", "Ramp down", "Random"];
const SYNCS: [&str; 8] = ["Free", "1 bar", "1/2", "1/4", "1/8", "1/8 triplet", "1/16", "2 bars"];
const SYNC_BEATS: [f64; 8] = [0.0, 4.0, 2.0, 1.0, 0.5, 1.0 / 3.0, 0.25, 8.0];

pub struct Mercury {
    sr: f32,
    v: Vec<f32>,
    engines: Vec<Modulation>,
    specs: Vec<Vec<ParamSpec>>,
    speed_u: f32,
    active: usize,
    svf: Svf,
    phase: f32,
    tone: Biquad,
    level: Smooth,
    lfo_now: f32,
}

impl Mercury {
    pub fn specs() -> Vec<ParamSpec> {
        let names: Vec<&str> = mercury_machines().iter().map(|m| m.name).collect();
        vec![
            ParamSpec::choice("machine", "Machine", &names, 0),
            ParamSpec::knob("speed", "Speed", 0.0, 100.0, 35.0, "%"),
            ParamSpec::knob("depth", "Depth", 0.0, 100.0, 60.0, "%"),
            ParamSpec::knob("mix", "Mix", 0.0, 100.0, 50.0, "%"),
            ParamSpec::knob("tweak", "Tweak", 0.0, 100.0, 50.0, "%"),
            ParamSpec::knob("tweez", "Tweez", 0.0, 100.0, 50.0, "%"),
            ParamSpec::knob("extra", "Extra", 0.0, 100.0, 50.0, "%"),
            ParamSpec::knob("speed2", "Speed 2", 0.0, 100.0, 75.0, "%"),
            ParamSpec::log_knob("ramp", "Ramp", 0.01, 8.0, 1.2, "s"),
            ParamSpec::knob("tone", "Out EQ", -10.0, 10.0, 0.0, ""),
            ParamSpec::knob("width", "Stereo", 0.0, 100.0, 50.0, "%"),
            ParamSpec::knob("level", "Level", -12.0, 12.0, 0.0, "dB"),
            ParamSpec::choice("wave", "Wave", &WAVES, 0),
            ParamSpec::choice("sync", "Sync", &SYNCS, 0),
            ParamSpec::switch("fast", "Fast", false),
        ]
    }

    pub fn new(sr: f32) -> Self {
        let sp = Self::specs();
        let kinds: Vec<ModKind> = MERCURY.iter().map(|k| k.unwrap_or(ModKind::Vibrato)).collect();
        let mut me = Self {
            sr,
            v: sp.iter().map(|s| s.default).collect(),
            engines: kinds.iter().map(|&k| Modulation::new(sr, k)).collect(),
            specs: kinds.iter().map(|&k| modulation::specs(k)).collect(),
            speed_u: 0.35,
            active: 0,
            svf: Svf::default(),
            phase: 0.0,
            tone: Biquad::default(),
            level: Smooth::new(1.0, sr),
            lfo_now: 0.0,
        };
        for (i, s) in sp.iter().enumerate() {
            me.set(i, s.default);
        }
        me.level.snap();
        me
    }

    /// Push the panel onto the active engine.
    fn sync_engine(&mut self) {
        let a = self.active;
        if MERCURY[a].is_none() {
            return;
        }
        let rotary = MERCURY[a] == Some(ModKind::Rotary);
        let sp = &self.specs[a];
        let e = &mut self.engines[a];
        let unit = |sp: &ParamSpec, u: f32| sp.clamp(sp.from_unit(u));
        e.set(0, unit(&sp[0], self.speed_u));
        e.set(1, self.v[mx::DEPTH]);
        e.set(2, self.v[mx::WAVE]);
        e.set(3, self.v[mx::SYNC]);
        e.set(4, self.v[mx::MIX]);
        let fast = self.v[mx::FAST] >= 0.5;
        // the panel's Tweak/Tweez/Extra go to the machine's own controls
        let own: &[(usize, usize)] = if rotary { &[(mx::TWEAK, 6), (mx::TWEEZ, 7), (mx::EXTRA, 8)] } else { &[(mx::TWEAK, 5), (mx::TWEEZ, 6), (mx::EXTRA, 7)] };
        for &(panel, idx) in own {
            if let Some(s) = sp.get(idx) {
                e.set(idx, unit(s, self.v[panel] / 100.0));
            }
        }
        if rotary {
            e.set(5, if fast { 1.0 } else { 0.0 });
        }
    }
}

impl Pedal for Mercury {
    fn process(&mut self, l: &mut [f32], r: &mut [f32], ctx: &Ctx) {
        let sr = self.sr;
        let a = self.active;
        let n = l.len();
        let rotary = MERCURY[a] == Some(ModKind::Rotary);
        // ramp toward Speed or Speed 2 (the rotary ramps itself)
        let target = if self.v[mx::FAST] >= 0.5 && !rotary { self.v[mx::SPEED2] } else { self.v[mx::SPEED] } / 100.0;
        let k = 1.0 - coef(self.v[mx::RAMP] * 250.0, sr / n as f32);
        let before = self.speed_u;
        self.speed_u += (target - self.speed_u) * k;
        if (self.speed_u - before).abs() > 1e-5 {
            self.sync_engine();
        }
        if MERCURY[a].is_some() {
            self.engines[a].process(l, r, ctx);
            self.lfo_now = self.engines[a].reading().activity;
        } else {
            // the swept filter
            let sync = self.v[mx::SYNC] as usize;
            let hz = if sync > 0 { (ctx.tempo / 60.0 / SYNC_BEATS[sync]) as f32 } else { 0.05 * 240f32.powf(self.speed_u) };
            let depth = self.v[mx::DEPTH] / 100.0;
            let q = 0.6 + 12.0 * self.v[mx::TWEAK] / 100.0;
            let base = 150.0 * 2f32.powf(3.0 * self.v[mx::TWEEZ] / 100.0);
            let mode = ((self.v[mx::EXTRA] / 100.0 * 2.99) as usize).min(2);
            let (dry, wet) = mix_law(self.v[mx::MIX] / 100.0);
            let wave = self.v[mx::WAVE] as usize;
            for i in 0..n {
                self.phase = (self.phase + hz / sr) % 1.0;
                let p = self.phase;
                let u = match wave {
                    1 => 1.0 - (2.0 * p - 1.0).abs(),
                    2 => if p < 0.5 { 1.0 } else { 0.0 },
                    3 => p,
                    4 => 1.0 - p,
                    _ => 0.5 - 0.5 * (2.0 * PI * p).cos(),
                };
                self.lfo_now = u;
                let f = base * 2f32.powf(depth * 6.0 * u);
                for (c, s) in [&mut l[i], &mut r[i]].into_iter().enumerate() {
                    let (lo, bp, hi) = self.svf.run(c, *s, f, q, sr);
                    let y = match mode {
                        0 => lo,
                        1 => bp * 1.6,
                        _ => hi,
                    };
                    *s = *s * dry + y * wet;
                }
            }
        }
        // output: tone tilt, width, level
        let width = self.v[mx::WIDTH] / 50.0;
        for i in 0..n {
            let g = self.level.next();
            let (a, b) = (self.tone.run(0, l[i]), self.tone.run(1, r[i]));
            let mid = 0.5 * (a + b);
            let side = 0.5 * (a - b) * width;
            l[i] = (mid + side) * g;
            r[i] = (mid - side) * g;
        }
    }

    fn set(&mut self, index: usize, v: f32) {
        if index >= self.v.len() {
            return;
        }
        self.v[index] = v;
        match index {
            mx::MACHINE => {
                let a = (v as usize).min(MERCURY.len() - 1);
                if a != self.active {
                    self.active = a;
                    self.engines[a].reset();
                    self.svf = Svf::default();
                }
                self.sync_engine();
            }
            mx::TONE => self.tone.set(Shape::HighShelf(v * 1.2), 1800.0, 0.707, self.sr),
            mx::LEVEL => self.level.target = db_to_gain(v),
            mx::SPEED | mx::SPEED2 | mx::RAMP => {}
            _ => self.sync_engine(),
        }
    }

    fn reset(&mut self) {
        for e in self.engines.iter_mut() {
            e.reset();
        }
        self.svf = Svf::default();
    }

    fn reading(&self) -> Reading {
        Reading { value: None, reduction_db: 0.0, activity: self.lfo_now }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SR: f32 = 48000.0;

    fn run(p: &mut dyn Pedal, secs: f32, impulse: bool) -> (Vec<f32>, Vec<f32>) {
        let ctx = Ctx::new(SR, 120.0);
        let (mut ol, mut or) = (vec![], vec![]);
        for b in 0..(SR * secs / 128.0) as usize {
            let mut l: Vec<f32> = (0..128).map(|i| if impulse { if b == 0 && i == 0 { 1.0 } else { 0.0 } } else { ((b * 128 + i) as f32 * 0.03).sin() * 0.3 }).collect();
            let mut r = l.clone();
            p.process(&mut l, &mut r, &ctx);
            ol.extend(l);
            or.extend(r);
        }
        (ol, or)
    }

    fn peak(x: &[f32], at: usize, w: usize) -> f32 {
        x[at.saturating_sub(w)..(at + w).min(x.len())].iter().fold(0.0f32, |m, v| m.max(v.abs()))
    }

    #[test]
    fn every_machine_stays_finite_and_makes_sound() {
        for machine in 0..chronos_machines().len() {
            let mut c = Chronos::new(SR);
            c.set(cx::MACHINE, machine as f32);
            c.set(cx::MIX, 100.0);
            let (l, r) = run(&mut c, 1.5, false);
            assert!(l.iter().chain(&r).all(|v| v.is_finite()), "chronos {machine}");
            assert!(l.iter().skip(30000).any(|v| v.abs() > 1e-3), "chronos {machine} is silent");
        }
        for machine in 0..aether_machines().len() {
            let mut a = Aether::new(SR);
            a.set(ax::MACHINE, machine as f32);
            let (l, r) = run(&mut a, 1.5, false);
            assert!(l.iter().chain(&r).all(|v| v.is_finite() && v.abs() < 20.0), "aether {machine}");
            assert!(l.iter().skip(30000).any(|v| v.abs() > 1e-3), "aether {machine} is silent");
        }
        for machine in 0..mercury_machines().len() {
            let mut m = Mercury::new(SR);
            m.set(mx::MACHINE, machine as f32);
            let (l, r) = run(&mut m, 1.0, false);
            assert!(l.iter().chain(&r).all(|v| v.is_finite() && v.abs() < 20.0), "mercury {machine}");
        }
    }

    #[test]
    fn chronos_digital_repeat_lands_on_time() {
        let mut c = Chronos::new(SR);
        c.set(cx::MIX, 100.0);
        c.set(cx::TIME, 500.0);
        c.set(cx::MOD_DEPTH, 0.0);
        c.set(cx::TWEAK, 0.0);
        let (l, _) = run(&mut c, 1.0, true);
        assert!(peak(&l, 24000, 200) > 0.3, "the first repeat should be at 500 ms");
        assert!(peak(&l, 12000, 200) < 0.01);
    }

    #[test]
    fn chronos_hold_keeps_repeating() {
        let mut c = Chronos::new(SR);
        c.set(cx::MIX, 100.0);
        c.set(cx::TIME, 250.0);
        c.set(cx::REPEATS, 60.0);
        c.set(cx::HOLD, 1.0);
        // feed a note, then hold: it should still be there seconds later
        let mut c2 = Chronos::new(SR);
        c2.set(cx::MIX, 100.0);
        c2.set(cx::TIME, 250.0);
        c2.set(cx::MOD_DEPTH, 0.0);
        c2.set(cx::TWEAK, 0.0);
        let ctx = Ctx::new(SR, 120.0);
        let mut l = vec![0.0f32; 128];
        let mut r = l.clone();
        l[0] = 1.0;
        r[0] = 1.0;
        c2.process(&mut l, &mut r, &ctx);
        c2.set(cx::HOLD, 1.0);
        let mut late = 0.0f32;
        for b in 0..(SR * 3.0 / 128.0) as usize {
            let mut l = vec![0.0f32; 128];
            let mut r = l.clone();
            c2.process(&mut l, &mut r, &ctx);
            if b as f32 * 128.0 > SR * 2.5 {
                late = late.max(l.iter().fold(0.0, |m, v| m.max(v.abs())));
            }
        }
        assert!(late > 0.2, "held repeats faded to {late}");
        let _ = c;
    }

    #[test]
    fn chronos_reverse_plays_backwards() {
        let mut c = Chronos::new(SR);
        c.set(cx::MACHINE, 6.0);
        c.set(cx::MIX, 100.0);
        c.set(cx::REPEATS, 0.0);
        c.set(cx::TWEEZ, 0.0);
        let (l, _) = run(&mut c, 2.0, true);
        assert!(l.iter().any(|v| v.abs() > 0.05), "reverse made no sound");
    }

    #[test]
    fn aether_decay_follows_the_knob() {
        let tail = |decay: f32| {
            let mut a = Aether::new(SR);
            a.set(ax::MIX, 100.0);
            a.set(ax::DECAY, decay);
            let (l, _) = run(&mut a, 2.0, true);
            l[SR as usize..].iter().map(|v| v * v).sum::<f32>()
        };
        assert!(tail(8.0) > tail(0.5) * 10.0, "a long decay should leave more tail");
    }

    #[test]
    fn aether_freeze_holds_the_tail() {
        let mut a = Aether::new(SR);
        a.set(ax::MIX, 100.0);
        a.set(ax::DECAY, 1.0);
        let ctx = Ctx::new(SR, 120.0);
        for b in 0..40 {
            let mut l: Vec<f32> = (0..128).map(|i| ((b * 128 + i) as f32 * 0.05).sin() * 0.5).collect();
            let mut r = l.clone();
            a.process(&mut l, &mut r, &ctx);
        }
        a.set(ax::FREEZE, 1.0);
        let mut e = 0.0f32;
        for b in 0..(SR * 4.0 / 128.0) as usize {
            let mut l = vec![0.0f32; 128];
            let mut r = l.clone();
            a.process(&mut l, &mut r, &ctx);
            if b as f32 * 128.0 > SR * 3.5 {
                e += l.iter().map(|v| v * v).sum::<f32>();
            }
        }
        assert!(e > 1e-3, "frozen tail died away ({e})");
    }

    #[test]
    fn mercury_fast_ramps_the_speed() {
        let mut m = Mercury::new(SR);
        m.set(mx::RAMP, 1.0);
        m.set(mx::FAST, 1.0);
        let _ = run(&mut m, 0.2, false);
        let mid = m.speed_u;
        let _ = run(&mut m, 3.0, false);
        assert!(mid > 0.35 && mid < 0.74, "it should still be ramping ({mid})");
        assert!((m.speed_u - 0.75).abs() < 0.01, "it should reach Speed 2");
    }
}

#[cfg(test)]
mod bench {
    use super::*;
    #[test]
    #[ignore]
    fn cost() {
        let sr = 48000.0;
        let ctx = Ctx::new(sr, 120.0);
        let mut ps: Vec<(&str, Box<dyn Pedal>)> = vec![("chronos", Box::new(Chronos::new(sr))), ("aether", Box::new(Aether::new(sr))), ("mercury", Box::new(Mercury::new(sr)))];
        for (n, p) in ps.iter_mut() {
            let t = std::time::Instant::now();
            for b in 0..(sr as usize * 10 / 128) {
                let mut l: Vec<f32> = (0..128).map(|i| ((b * 128 + i) as f32 * 0.03).sin() * 0.3).collect();
                let mut r = l.clone();
                p.process(&mut l, &mut r, &ctx);
            }
            println!("{n}: {:.2}% of one core", t.elapsed().as_secs_f32() / 10.0 * 100.0);
        }
    }
}

//! Outboard pedal: a hardware insert through the audio interface. The board's
//! signal goes out of an interface output (the insert's send) into real gear
//! (a pedal, a rack unit, the TAE) and comes back on an input (the return).
//! "Measure" sends a click and times its return, so the dry blend lines up.

use crate::dsp::*;
use crate::pedal::{Ctx, ParamSpec, Pedal, Reading, INSERTS};

pub struct Outboard {
    sr: f32,
    insert: usize,
    send: Smooth,
    ret: Smooth,
    mix: Smooth,
    invert: bool,
    mono_send: bool,
    delay_samples: usize,
    dry: [Vec<f32>; 2],
    dry_w: usize,
    measuring: bool,
    measure_t: usize,
    measured: Option<f32>,
}

impl Outboard {
    pub fn specs() -> Vec<ParamSpec> {
        vec![
            ParamSpec::choice("insert", "Insert", &["Insert 1", "Insert 2", "Insert 3", "Insert 4"], 0),
            ParamSpec::knob("send", "Send level", -24.0, 12.0, 0.0, "dB"),
            ParamSpec::knob("return", "Return level", -24.0, 24.0, 0.0, "dB"),
            ParamSpec::knob("mix", "Mix", 0.0, 100.0, 100.0, "%"),
            ParamSpec::knob("latency", "Round trip", 0.0, 50.0, 0.0, "ms"),
            ParamSpec::switch("invert", "Invert return phase", false),
            ParamSpec::switch("mono", "Mono send (one cable)", true),
            ParamSpec::switch("measure", "Measure round trip", false),
        ]
    }
    pub fn new(sr: f32) -> Self {
        let n = (0.06 * sr) as usize;
        Self {
            sr,
            insert: 0,
            send: Smooth::new(1.0, sr),
            ret: Smooth::new(1.0, sr),
            mix: Smooth::new(1.0, sr),
            invert: false,
            mono_send: true,
            delay_samples: 0,
            dry: [vec![0.0; n], vec![0.0; n]],
            dry_w: 0,
            measuring: false,
            measure_t: 0,
            measured: None,
        }
    }
}

impl Pedal for Outboard {
    fn process(&mut self, l: &mut [f32], r: &mut [f32], ctx: &Ctx) {
        if ctx.inserts.is_null() {
            return; // no interface inserts here (a DAW or offline): pass through
        }
        // Safety: the backend owns the bank for the whole callback and the audio
        // thread is the only one touching it.
        let io = unsafe { &mut *ctx.inserts };
        let k = self.insert.min(INSERTS - 1);
        io.used[k] = true;
        let n = l.len().min(io.send[k][0].len());
        let dn = self.dry[0].len();
        for i in 0..n {
            let sg = self.send.next();
            let (mut sl, mut sr_) = (l[i] * sg, r[i] * sg);
            if self.mono_send {
                sl = 0.5 * (sl + sr_);
                sr_ = sl;
            }
            if self.measuring {
                // a single click, then silence while we listen for it
                let click = if self.measure_t == 0 { 0.5 } else { 0.0 };
                sl = click;
                sr_ = click;
            }
            // sends mix, in case two pedals share an insert
            io.send[k][0][i] += sl;
            io.send[k][1][i] += sr_;
            let rg = self.ret.next() * if self.invert { -1.0 } else { 1.0 };
            let (rl, rr) = (io.ret[k][0][i] * rg, io.ret[k][1][i] * rg);
            if self.measuring {
                let heard = io.ret[k][0][i].abs().max(io.ret[k][1][i].abs());
                if self.measure_t > 8 && heard > 0.05 {
                    self.measured = Some(self.measure_t as f32);
                    self.measuring = false;
                } else if self.measure_t as f32 > self.sr * 0.25 {
                    self.measured = Some(-1.0); // nothing came back
                    self.measuring = false;
                }
                self.measure_t += 1;
                l[i] = 0.0;
                r[i] = 0.0;
                continue;
            }
            // delay the dry by the round trip so the blend stays in phase
            self.dry[0][self.dry_w] = l[i];
            self.dry[1][self.dry_w] = r[i];
            let rd = (self.dry_w + dn - self.delay_samples.min(dn - 1)) % dn;
            self.dry_w = (self.dry_w + 1) % dn;
            let m = self.mix.next();
            let ret_r = if self.mono_send && rr == 0.0 { rl } else { rr };
            l[i] = self.dry[0][rd] * (1.0 - m) + rl * m;
            r[i] = self.dry[1][rd] * (1.0 - m) + ret_r * m;
        }
    }
    fn set(&mut self, index: usize, v: f32) {
        match index {
            0 => self.insert = v as usize,
            1 => self.send.target = db_to_gain(v),
            2 => self.ret.target = db_to_gain(v),
            3 => self.mix.target = v / 100.0,
            4 => self.delay_samples = (v * 0.001 * self.sr) as usize,
            5 => self.invert = v >= 0.5,
            6 => self.mono_send = v >= 0.5,
            7 => {
                if v >= 0.5 && !self.measuring {
                    self.measuring = true;
                    self.measure_t = 0;
                    self.measured = None;
                }
            }
            _ => {}
        }
    }
    fn reading(&self) -> Reading {
        Reading { value: self.measured, reduction_db: 0.0, activity: if self.measuring { 1.0 } else { 0.0 } }
    }
    fn latency(&self) -> usize {
        self.delay_samples
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pedal::Inserts;

    /// A fake interface: what was sent comes back `rt` samples later, through "gear" that halves it.
    #[test]
    fn measures_and_returns_through_gear() {
        let sr = 48000.0;
        let block = 128;
        let rt = 300;
        let mut io = Inserts::new(block);
        let mut ctx = Ctx::new(sr, 120.0);
        ctx.inserts = &mut io;
        let mut ob = Outboard::new(sr);
        ob.set(7, 1.0);
        let mut line = vec![0.0f32; 4096];
        let mut t = 0usize;
        for _ in 0..20 {
            // the return for this block is what was sent rt samples ago
            for i in 0..block {
                let v = line[(t + i + 4096 - rt) % 4096] * 0.5;
                io.ret[0][0][i] = v;
                io.ret[0][1][i] = v;
            }
            for c in 0..2 {
                io.send[0][c].fill(0.0);
            }
            let mut l = vec![0.1f32; block];
            let mut r = l.clone();
            ob.process(&mut l, &mut r, &ctx);
            for i in 0..block {
                line[(t + i) % 4096] = io.send[0][0][i];
            }
            t += block;
        }
        let got = ob.reading().value.expect("measured");
        assert!((got - rt as f32).abs() <= 1.0, "measured {got}, want {rt}");
    }
}

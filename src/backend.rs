//! Where the audio comes from and goes to.
//!
//! - **JACK** (PipeWire's JACK, inside or outside the container): 16 inputs and
//!   16 outputs (the master on a pair of them, rooms straight out to others),
//!   four stereo insert sends/returns for outboard gear, and a MIDI input for
//!   the expression pedal and footswitches.
//! - **Demo**: no audio device; a built-in player strums a guitar and a bass
//!   into the Guitar and Bass rooms so you can try the board and see it move.
//!
//! Windows, macOS and ALSA are in [`crate::native`].

use crate::board::Engine;
use crate::pedal::{Inserts, INSERTS};
#[cfg(feature = "jack")]
use ouroboros_pedals::clock as board_clock;

pub const INPUTS: usize = crate::board::HW_INPUTS;
pub const OUTPUTS: usize = crate::board::OUTPUTS;
/// The largest block the engine accepts (JACK's period can change while running).
pub const MAX_BLOCK: usize = 8192;

#[cfg(feature = "jack")]
pub mod jack_io {
    use super::*;
    use crate::midi::{Router, OUTS};
    use jack::{AudioIn, AudioOut, Client, ClientOptions, Control, MidiIn, MidiOut, Port, PortFlags, ProcessHandler, ProcessScope, RawMidi};
    use parking_lot::Mutex;
    use std::sync::Arc;

    pub struct Io {
        engine: Engine,
        inputs: Vec<Port<AudioIn>>,
        outs: Vec<Port<AudioOut>>,
        /// the master mix, before it goes to its pair of outputs
        ml: Vec<f32>,
        mr: Vec<f32>,
        sends: Vec<[Port<AudioOut>; 2]>,
        rets: Vec<[Port<AudioIn>; 2]>,
        midi: Port<MidiIn>,
        midi_outs: Vec<Port<MidiOut>>,
        router: Arc<Mutex<Router>>,
        /// Messages routed to the studio this block (no allocation in the callback).
        routed: Vec<([u8; 3], u8)>,
        /// Short messages routed to the outputs this block: (time, output, bytes, length).
        routed_out: Vec<(u32, usize, [u8; 3], u8)>,
        /// Which outputs get clock (copied from the router while it's locked).
        clock_outs: [bool; OUTS],
        /// …and which did last block (an output turned off gets a Stop).
        clock_was: [bool; OUTS],
        inserts: Box<Inserts>,
    }

    impl ProcessHandler for Io {
        fn process(&mut self, _c: &Client, ps: &ProcessScope) -> Control {
            let n = ps.n_frames() as usize;
            if n > MAX_BLOCK {
                return Control::Continue;
            }
            for k in 0..INSERTS {
                for c in 0..2 {
                    self.inserts.ret[k][c][..n].copy_from_slice(self.rets[k][c].as_slice(ps));
                }
            }
            let ins: [&[f32]; INPUTS] = std::array::from_fn(|i| self.inputs[i].as_slice(ps));
            // MIDI through the MIDI page's routes: to the studio, or out to synths
            self.routed.clear();
            self.routed_out.clear();
            {
                let routed = &mut self.routed;
                let routed_out = &mut self.routed_out;
                let (a, b) = self.midi_outs.split_at_mut(1);
                let mut writers = [a[0].writer(ps), b[0].writer(ps)];
                match self.router.try_lock() {
                    Some(mut r) => {
                        self.clock_outs = r.clock_outs;
                        for ev in self.midi.iter(ps) {
                            let t = ev.time;
                            r.route(
                                ev.bytes,
                                &mut |m| {
                                    if m.len() <= 3 && routed.len() < routed.capacity() {
                                        let mut x = [0u8; 3];
                                        x[..m.len()].copy_from_slice(m);
                                        routed.push((x, m.len() as u8));
                                    }
                                },
                                &mut |n, m| {
                                    if m.len() <= 3 {
                                        if routed_out.len() < routed_out.capacity() {
                                            let mut x = [0u8; 3];
                                            x[..m.len()].copy_from_slice(m);
                                            routed_out.push((t, n, x, m.len() as u8));
                                        }
                                    } else if let Some(w) = writers.get_mut(n) {
                                        // SysEx goes straight out
                                        let _ = w.write(&RawMidi { time: t, bytes: m });
                                    }
                                },
                            );
                        }
                    }
                    // the routes are being changed this instant: everything goes to the studio
                    None => {
                        for ev in self.midi.iter(ps) {
                            if ev.bytes.len() <= 3 && routed.len() < routed.capacity() {
                                let mut x = [0u8; 3];
                                x[..ev.bytes.len()].copy_from_slice(ev.bytes);
                                routed.push((x, ev.bytes.len() as u8));
                            }
                        }
                    }
                }
            }
            let midi = self.routed.iter().map(|(m, n)| &m[..*n as usize]);
            let ip: *mut Inserts = &mut *self.inserts;
            self.engine.process(&ins, &mut self.ml[..n], &mut self.mr[..n], midi, ip);
            // every output: the rooms sent straight there, plus the master on its pair
            let mo = self.engine.master_out();
            for (ch, port) in self.outs.iter_mut().enumerate() {
                let o = port.as_mut_slice(ps);
                let d = self.engine.direct(ch);
                if d.len() >= n {
                    o[..n].copy_from_slice(&d[..n]);
                } else {
                    o[..n].fill(0.0);
                }
                if ch == mo {
                    o[..n].iter_mut().zip(&self.ml[..n]).for_each(|(a, b)| *a += b);
                } else if ch == mo + 1 {
                    o[..n].iter_mut().zip(&self.mr[..n]).for_each(|(a, b)| *a += b);
                }
            }
            // what goes out of each MIDI output, in time order: routed messages, the composer and the clock
            let last_frame = n.saturating_sub(1) as u32;
            for (t, port, m) in self.engine.seq_out() {
                if self.routed_out.len() < self.routed_out.capacity() {
                    self.routed_out.push(((*t).min(last_frame), *port as usize, *m, 3));
                }
            }
            self.routed_out.sort_unstable_by_key(|e| e.0);
            {
                let clock = self.engine.clock_events();
                let (a, b) = self.midi_outs.split_at_mut(1);
                let mut writers = [a[0].writer(ps), b[0].writer(ps)];
                for (n, w) in writers.iter_mut().enumerate() {
                    let mut ri = self.routed_out.iter().filter(|e| e.1 == n).peekable();
                    if self.clock_was[n] && !self.clock_outs[n] {
                        let _ = w.write(&RawMidi { time: 0, bytes: &[board_clock::STOP] });
                    }
                    let mut ci = clock.iter().filter(|_| self.clock_outs[n]).peekable();
                    loop {
                        let take_routed = match (ri.peek(), ci.peek()) {
                            (Some(r), Some(c)) => r.0 <= c.0,
                            (Some(_), None) => true,
                            (None, Some(_)) => false,
                            (None, None) => break,
                        };
                        if take_routed {
                            let (t, _, m, len) = ri.next().unwrap();
                            let _ = w.write(&RawMidi { time: *t, bytes: &m[..*len as usize] });
                        } else {
                            let (t, st) = ci.next().unwrap();
                            let _ = w.write(&RawMidi { time: (*t).min(last_frame), bytes: std::slice::from_ref(st) });
                        }
                    }
                }
            }
            self.clock_was = self.clock_outs;
            for k in 0..INSERTS {
                for c in 0..2 {
                    self.sends[k][c].as_mut_slice(ps).copy_from_slice(&self.inserts.send[k][c][..n]);
                }
            }
            Control::Continue
        }
    }

    pub struct Running {
        pub client: jack::AsyncClient<(), Io>,
        /// the interface's inputs and outputs (physical ports)
        pub io: (usize, usize),
    }

    /// Open the JACK client. Returns the sample rate so the engine can be built first.
    pub fn open(name: &str) -> Result<Client, String> {
        let (client, _status) = Client::new(name, ClientOptions::NO_START_SERVER).map_err(|e| {
            format!("Couldn't reach PipeWire/JACK ({e}). Is PipeWire running, and is its socket shared with the container?")
        })?;
        Ok(client)
    }

    pub fn start(client: Client, engine: Engine, autoconnect: bool, router: Arc<Mutex<Router>>) -> Result<Running, String> {
        let reg_in = |c: &Client, n: &str| c.register_port(n, AudioIn::default()).map_err(|e| e.to_string());
        let reg_out = |c: &Client, n: &str| c.register_port(n, AudioOut::default()).map_err(|e| e.to_string());
        let mut inputs = vec![];
        for i in 1..=INPUTS {
            inputs.push(reg_in(&client, &format!("in_{i}"))?);
        }
        let mut outs = vec![];
        for i in 1..=OUTPUTS {
            outs.push(reg_out(&client, &format!("out_{i}"))?);
        }
        let mut sends = vec![];
        let mut rets = vec![];
        for k in 1..=INSERTS {
            sends.push([reg_out(&client, &format!("insert{k}_send_L"))?, reg_out(&client, &format!("insert{k}_send_R"))?]);
            rets.push([reg_in(&client, &format!("insert{k}_return_L"))?, reg_in(&client, &format!("insert{k}_return_R"))?]);
        }
        let midi = client.register_port("midi_in", MidiIn::default()).map_err(|e| e.to_string())?;
        let mut midi_outs = vec![];
        for n in 1..=OUTS {
            midi_outs.push(client.register_port(&format!("midi_out_{n}"), MidiOut::default()).map_err(|e| e.to_string())?);
        }
        let me = client.name().to_string();
        let io = Io { engine, inputs, outs, ml: vec![0.0; MAX_BLOCK], mr: vec![0.0; MAX_BLOCK], sends, rets, midi, midi_outs, router, routed: Vec::with_capacity(512), routed_out: Vec::with_capacity(512), clock_outs: [false; OUTS], clock_was: [false; OUTS], inserts: Box::new(Inserts::new(MAX_BLOCK)) };
        let active = client.activate_async((), io).map_err(|e| e.to_string())?;
        let c = active.as_client();
        let capture = c.ports(None, Some("audio"), PortFlags::IS_OUTPUT | PortFlags::IS_PHYSICAL);
        let playback = c.ports(None, Some("audio"), PortFlags::IS_INPUT | PortFlags::IS_PHYSICAL);
        let hw = (capture.len().clamp(2, INPUTS), playback.len().clamp(2, OUTPUTS));
        if autoconnect {
            // every interface channel to the studio's channel of the same number
            for (i, p) in capture.iter().take(INPUTS).enumerate() {
                let _ = c.connect_ports_by_name(p, &format!("{me}:in_{}", i + 1));
            }
            for (i, p) in playback.iter().take(OUTPUTS).enumerate() {
                let _ = c.connect_ports_by_name(&format!("{me}:out_{}", i + 1), p);
            }
            for p in c.ports(None, Some("midi"), PortFlags::IS_OUTPUT | PortFlags::IS_PHYSICAL) {
                let _ = c.connect_ports_by_name(&p, &format!("{me}:midi_in"));
            }
        }
        Ok(Running { client: active, io: hw })
    }
}

/// The demo player: plucked strings (Karplus-Strong) into the first two inputs,
/// processed at real-time pace on its own thread.
pub fn start_demo(mut engine: Engine, sr: f32) -> std::thread::JoinHandle<()> {
    std::thread::Builder::new()
        .name("demo-audio".into())
        .spawn(move || {
            let block = 256;
            let mut gtr = Pluck::new(sr);
            let mut bass = Pluck::new(sr);
            let mut ins: Vec<Vec<f32>> = (0..INPUTS).map(|_| vec![0.0f32; block]).collect();
            let mut l = vec![0.0f32; block];
            let mut r = vec![0.0f32; block];
            let mut inserts = Box::new(Inserts::new(block));
            // a little riff in A minor pentatonic over a bass line
            let riff = [57, 60, 62, 64, 67, 64, 62, 60, 57, 55, 57, 60];
            let bassline = [33, 33, 36, 38];
            let mut t = 0usize;
            let step = (sr * 0.3) as usize;
            let start = std::time::Instant::now();
            let mut done = 0u64;
            loop {
                for i in 0..block {
                    if (t + i) % step == 0 {
                        let k = (t + i) / step;
                        gtr.pluck(midi_hz(riff[k % riff.len()]), 0.35);
                        if k % 4 == 0 {
                            bass.pluck(midi_hz(bassline[(k / 4) % bassline.len()]), 0.5);
                        }
                    }
                    ins[0][i] = gtr.next();
                    ins[1][i] = bass.next();
                }
                // what goes out of an insert comes straight back (a cable loop)
                for k in 0..INSERTS {
                    for c in 0..2 {
                        let s = inserts.send[k][c].clone();
                        inserts.ret[k][c].copy_from_slice(&s);
                    }
                }
                let refs: [&[f32]; INPUTS] = std::array::from_fn(|i| ins[i].as_slice());
                engine.process(&refs, &mut l, &mut r, std::iter::empty(), &mut *inserts);
                t += block;
                done += block as u64;
                let due = std::time::Duration::from_secs_f64(done as f64 / sr as f64);
                let el = start.elapsed();
                if due > el {
                    std::thread::sleep(due - el);
                }
            }
        })
        .expect("demo thread")
}

fn midi_hz(n: i32) -> f32 {
    440.0 * 2f32.powf((n - 69) as f32 / 12.0)
}

struct Pluck {
    buf: Vec<f32>,
    len: usize,
    i: usize,
    seed: u32,
    sr: f32,
}

impl Pluck {
    fn new(sr: f32) -> Self {
        Self { buf: vec![0.0; 4096], len: 100, i: 0, seed: 1, sr }
    }
    fn pluck(&mut self, hz: f32, amp: f32) {
        self.len = ((self.sr / hz) as usize).clamp(2, 4095);
        for k in 0..self.len {
            self.seed = self.seed.wrapping_mul(1664525).wrapping_add(1013904223);
            self.buf[k] = ((self.seed >> 9) as f32 / (1u32 << 23) as f32 * 2.0 - 1.0) * amp;
        }
        self.i = 0;
    }
    fn next(&mut self) -> f32 {
        let a = self.buf[self.i];
        let b = self.buf[(self.i + 1) % self.len];
        self.buf[self.i] = 0.4985 * (a + b);
        self.i = (self.i + 1) % self.len;
        a
    }
}

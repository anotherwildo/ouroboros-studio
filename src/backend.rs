//! Where the audio comes from and goes to.
//!
//! - **JACK** (PipeWire's JACK, inside or outside the container): four inputs,
//!   a stereo main out, four stereo insert sends/returns for outboard gear, and
//!   a MIDI input for the expression pedal and footswitches.
//! - **Demo**: no audio device; a built-in player strums a guitar and a bass
//!   into the Guitar and Bass rooms so you can try the board and see it move.

use crate::board::Engine;
use crate::pedal::{Inserts, INSERTS};

pub const INPUTS: usize = 4;
/// The largest block the engine accepts (JACK's period can change while running).
pub const MAX_BLOCK: usize = 8192;

#[cfg(feature = "jack")]
pub mod jack_io {
    use super::*;
    use jack::{AudioIn, AudioOut, Client, ClientOptions, Control, MidiIn, Port, PortFlags, ProcessHandler, ProcessScope};

    pub struct Io {
        engine: Engine,
        inputs: Vec<Port<AudioIn>>,
        out_l: Port<AudioOut>,
        out_r: Port<AudioOut>,
        sends: Vec<[Port<AudioOut>; 2]>,
        rets: Vec<[Port<AudioIn>; 2]>,
        midi: Port<MidiIn>,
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
            let ins: [&[f32]; INPUTS] = [self.inputs[0].as_slice(ps), self.inputs[1].as_slice(ps), self.inputs[2].as_slice(ps), self.inputs[3].as_slice(ps)];
            let midi = self.midi.iter(ps).map(|m| m.bytes);
            let ip: *mut Inserts = &mut *self.inserts;
            let (ol, or) = (self.out_l.as_mut_slice(ps), self.out_r.as_mut_slice(ps));
            self.engine.process(&ins, ol, or, midi, ip);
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
    }

    /// Open the JACK client. Returns the sample rate so the engine can be built first.
    pub fn open(name: &str) -> Result<Client, String> {
        let (client, _status) = Client::new(name, ClientOptions::NO_START_SERVER).map_err(|e| {
            format!("Couldn't reach PipeWire/JACK ({e}). Is PipeWire running, and is its socket shared with the container?")
        })?;
        Ok(client)
    }

    pub fn start(client: Client, engine: Engine, autoconnect: bool) -> Result<Running, String> {
        let reg_in = |c: &Client, n: &str| c.register_port(n, AudioIn::default()).map_err(|e| e.to_string());
        let reg_out = |c: &Client, n: &str| c.register_port(n, AudioOut::default()).map_err(|e| e.to_string());
        let mut inputs = vec![];
        for i in 1..=INPUTS {
            inputs.push(reg_in(&client, &format!("in_{i}"))?);
        }
        let out_l = reg_out(&client, "out_L")?;
        let out_r = reg_out(&client, "out_R")?;
        let mut sends = vec![];
        let mut rets = vec![];
        for k in 1..=INSERTS {
            sends.push([reg_out(&client, &format!("insert{k}_send_L"))?, reg_out(&client, &format!("insert{k}_send_R"))?]);
            rets.push([reg_in(&client, &format!("insert{k}_return_L"))?, reg_in(&client, &format!("insert{k}_return_R"))?]);
        }
        let midi = client.register_port("midi_in", MidiIn::default()).map_err(|e| e.to_string())?;
        let me = client.name().to_string();
        let io = Io { engine, inputs, out_l, out_r, sends, rets, midi, inserts: Box::new(Inserts::new(MAX_BLOCK)) };
        let active = client.activate_async((), io).map_err(|e| e.to_string())?;
        if autoconnect {
            let c = active.as_client();
            let capture = c.ports(None, Some("audio"), PortFlags::IS_OUTPUT | PortFlags::IS_PHYSICAL);
            for (i, p) in capture.iter().take(INPUTS).enumerate() {
                let _ = c.connect_ports_by_name(p, &format!("{me}:in_{}", i + 1));
            }
            let playback = c.ports(None, Some("audio"), PortFlags::IS_INPUT | PortFlags::IS_PHYSICAL);
            if let Some(p) = playback.first() {
                let _ = c.connect_ports_by_name(&format!("{me}:out_L"), p);
            }
            if let Some(p) = playback.get(1) {
                let _ = c.connect_ports_by_name(&format!("{me}:out_R"), p);
            }
            for p in c.ports(None, Some("midi"), PortFlags::IS_OUTPUT | PortFlags::IS_PHYSICAL) {
                let _ = c.connect_ports_by_name(&p, &format!("{me}:midi_in"));
            }
        }
        Ok(Running { client: active })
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
            let mut ins = [vec![0.0f32; block], vec![0.0f32; block], vec![0.0f32; block], vec![0.0f32; block]];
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
                let refs: [&[f32]; INPUTS] = [&ins[0], &ins[1], &ins[2], &ins[3]];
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

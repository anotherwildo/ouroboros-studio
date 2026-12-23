//! Where the audio comes from and goes to.
//!
//! - **JACK** (PipeWire's JACK, inside or outside the container): 16 inputs and
//!   16 outputs (the master on a pair of them, rooms straight out to others),
//!   four stereo insert sends/returns for outboard gear, and a MIDI input for
//!   the expression pedal and footswitches.
//! - **Demo**: no audio device; a built-in player strums a guitar and a bass
//!   into the Guitar and Bass rooms so you can try the board and see it move.

use crate::board::Engine;
use crate::pedal::{Inserts, INSERTS};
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

/// The native backend: CoreAudio and CoreMIDI on macOS, ALSA on Linux (through
/// cpal and midir). The default audio input and output, and every MIDI input.
/// No insert sends and returns: the outboard pedal passes the sound through.
pub mod native {
    use super::*;
    use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
    use cpal::{FromSample, Sample, SampleFormat, SizedSample};

    pub struct Running {
        _input: Option<cpal::Stream>,
        _output: cpal::Stream,
        _midi: Vec<midir::MidiInputConnection<()>>,
        pub sr: f32,
        pub info: String,
        /// the interface's inputs and outputs
        pub io: (usize, usize),
    }

    /// The sample rate the default output runs at (build the engine with it).
    pub fn sample_rate() -> Result<f32, String> {
        let host = cpal::default_host();
        let out = host.default_output_device().ok_or("No audio output device")?;
        let cfg = out.default_output_config().map_err(|e| e.to_string())?;
        Ok(cfg.sample_rate().0 as f32)
    }

    pub fn start(mut engine: Engine, router: std::sync::Arc<parking_lot::Mutex<crate::midi::Router>>) -> Result<Running, String> {
        let host = cpal::default_host();
        let out_dev = host.default_output_device().ok_or("No audio output device")?;
        let out_cfg = out_dev.default_output_config().map_err(|e| e.to_string())?;
        let sr = out_cfg.sample_rate();
        let out_ch = out_cfg.channels() as usize;

        // input → audio callback, through a ring (the output callback does the work)
        let (mut in_tx, mut in_rx) = rtrb::RingBuffer::<f32>::new(MAX_BLOCK * INPUTS * 4);
        let mut in_ch = 0usize;
        let input = match host.default_input_device() {
            Some(dev) => {
                let mut cfg = dev.default_input_config().map_err(|e| e.to_string())?;
                // ask for the output's rate if the input runs at another one
                if cfg.sample_rate() != sr {
                    if let Ok(mut it) = dev.supported_input_configs() {
                        if let Some(c) = it.find(|c| c.min_sample_rate() <= sr && c.max_sample_rate() >= sr) {
                            cfg = c.with_sample_rate(sr);
                        }
                    }
                }
                in_ch = cfg.channels() as usize;
                let n = in_ch.min(INPUTS);
                let fmt = cfg.sample_format();
                let config: cpal::StreamConfig = cfg.into();
                let err = |e| eprintln!("audio input: {e}");
                fn feed<T: Sample>(data: &[T], ch: usize, n: usize, tx: &mut rtrb::Producer<f32>)
                where
                    f32: FromSample<T>,
                {
                    for frame in data.chunks(ch) {
                        if tx.slots() < INPUTS {
                            return; // the output side stalled: drop rather than block
                        }
                        for i in 0..INPUTS {
                            let _ = tx.push(if i < n { f32::from_sample(frame[i]) } else { 0.0 });
                        }
                    }
                }
                let stream = match fmt {
                    SampleFormat::F32 => dev.build_input_stream(&config, move |d: &[f32], _: &_| feed(d, in_ch, n, &mut in_tx), err, None),
                    SampleFormat::I16 => dev.build_input_stream(&config, move |d: &[i16], _: &_| feed(d, in_ch, n, &mut in_tx), err, None),
                    SampleFormat::I32 => dev.build_input_stream(&config, move |d: &[i32], _: &_| feed(d, in_ch, n, &mut in_tx), err, None),
                    other => return Err(format!("Unsupported input format {other}")),
                }
                .map_err(|e| e.to_string())?;
                Some(stream)
            }
            None => None,
        };

        // MIDI: every input port, into the audio callback
        let (midi_tx, mut midi_rx) = rtrb::RingBuffer::<[u8; 3]>::new(1024);
        let midi_tx = std::sync::Arc::new(parking_lot::Mutex::new(midi_tx));
        let mut midi = vec![];
        if let Ok(m) = midir::MidiInput::new("Ouroboros Studio") {
            for port in m.ports() {
                let Ok(mut mi) = midir::MidiInput::new("Ouroboros Studio") else { continue };
                // keep MIDI clock (to follow it); SysEx and active sensing aren't needed
                mi.ignore(midir::Ignore::SysexAndActiveSense);
                let name = mi.port_name(&port).unwrap_or_default();
                if name.contains("Ouroboros Studio") {
                    continue;
                }
                let tx = midi_tx.clone();
                let router = router.clone();
                // MIDI arrives on midir's thread, so the routes run here, not in the audio callback
                if let Ok(c) = mi.connect(&port, "Ouroboros Studio in", move |_, msg, _| {
                    let mut outs: Vec<(usize, Vec<u8>)> = vec![];
                    let mut r = router.lock();
                    r.route(
                        msg,
                        &mut |m| {
                            if m.len() <= 3 {
                                let mut x = [0u8; 3];
                                x[..m.len()].copy_from_slice(m);
                                let _ = tx.lock().push(x);
                            }
                        },
                        &mut |n, m| outs.push((n, m.to_vec())),
                    );
                    for (n, m) in outs {
                        r.send_out(n, &m);
                    }
                }, ()) {
                    midi.push(c);
                }
            }
        }

        // MIDI clock out: the audio callback hands each tick over with the time it's
        // due, and this thread sends it then, so ticks don't bunch up per buffer
        // (when, output or 255 for the clock outputs, message, its length)
        let (mut clock_tx, mut clock_rx) = rtrb::RingBuffer::<(std::time::Instant, u8, [u8; 3], u8)>::new(8192);
        {
            let router = router.clone();
            std::thread::Builder::new()
                .name("midi-clock".into())
                .spawn(move || {
                    let mut was = [false; crate::midi::OUTS];
                    loop {
                    // an output whose clock was turned off gets a Stop
                    {
                        let mut r = router.lock();
                        let now = r.clock_outs;
                        for n in 0..now.len() {
                            if was[n] && !now[n] {
                                r.send_out(n, &[board_clock::STOP]);
                            }
                        }
                        was = now;
                    }
                    match clock_rx.pop() {
                        Ok((due, port, msg, len)) => {
                            let now = std::time::Instant::now();
                            if due > now {
                                let wait = due - now;
                                if wait > std::time::Duration::from_micros(800) {
                                    std::thread::sleep(wait - std::time::Duration::from_micros(500));
                                }
                                while std::time::Instant::now() < due {
                                    std::hint::spin_loop();
                                }
                            }
                            let mut r = router.lock();
                            if port == 255 {
                                let outs = r.clock_outs;
                                for (n, on) in outs.iter().enumerate() {
                                    if *on {
                                        r.send_out(n, &msg[..1]);
                                    }
                                }
                            } else {
                                r.send_out(port as usize, &msg[..len as usize]);
                            }
                        }
                        Err(_) => std::thread::sleep(std::time::Duration::from_millis(1)),
                    }
                    }
                })
                .map_err(|e| e.to_string())?;
        }
        let fsr = sr.0 as f64;

        let fmt = out_cfg.sample_format();
        let config: cpal::StreamConfig = out_cfg.into();
        let mut ins: Vec<Vec<f32>> = (0..INPUTS).map(|_| vec![0.0f32; MAX_BLOCK]).collect();
        let mut frame = [0.0f32; OUTPUTS];
        let mut l = vec![0.0f32; MAX_BLOCK];
        let mut r = vec![0.0f32; MAX_BLOCK];
        let mut msgs: Vec<[u8; 3]> = Vec::with_capacity(1024);
        let render = move |frames: usize, write: &mut dyn FnMut(usize, &[f32])| {
            msgs.clear();
            while let Ok(m) = midi_rx.pop() {
                msgs.push(m);
            }
            let now = std::time::Instant::now();
            let mut done = 0;
            while done < frames {
                let n = (frames - done).min(MAX_BLOCK);
                for i in 0..n {
                    for c in 0..INPUTS {
                        ins[c][i] = in_rx.pop().unwrap_or(0.0);
                    }
                }
                let refs: [&[f32]; INPUTS] = std::array::from_fn(|i| &ins[i][..n]);
                let m: &[[u8; 3]] = if done == 0 { &msgs } else { &[] };
                engine.process(&refs, &mut l[..n], &mut r[..n], m.iter().map(|x| &x[..]), std::ptr::null_mut());
                for (off, st) in engine.clock_events() {
                    let due = now + std::time::Duration::from_secs_f64((done as f64 + *off as f64) / fsr);
                    let _ = clock_tx.push((due, 255, [*st, 0, 0], 1));
                }
                for (off, port, m) in engine.seq_out() {
                    let due = now + std::time::Duration::from_secs_f64((done as f64 + *off as f64) / fsr);
                    let _ = clock_tx.push((due, *port, *m, 3));
                }
                let mo = engine.master_out();
                for i in 0..n {
                    for (ch, v) in frame.iter_mut().enumerate() {
                        let d = engine.direct(ch);
                        *v = if d.len() > i { d[i] } else { 0.0 };
                    }
                    frame[mo] += l[i];
                    frame[mo + 1] += r[i];
                    write(done + i, &frame);
                }
                done += n;
            }
        };
        fn out_stream<T: SizedSample + FromSample<f32>>(
            dev: &cpal::Device,
            config: &cpal::StreamConfig,
            ch: usize,
            mut render: impl FnMut(usize, &mut dyn FnMut(usize, &[f32])) + Send + 'static,
        ) -> Result<cpal::Stream, cpal::BuildStreamError> {
            dev.build_output_stream(
                config,
                move |data: &mut [T], _: &_| {
                    let frames = data.len() / ch;
                    render(frames, &mut |i, v| {
                        let f = &mut data[i * ch..(i + 1) * ch];
                        for (c, x) in f.iter_mut().enumerate() {
                            *x = T::from_sample(v.get(c).copied().unwrap_or(0.0));
                        }
                    });
                },
                |e| eprintln!("audio output: {e}"),
                None,
            )
        }
        let output = match fmt {
            SampleFormat::F32 => out_stream::<f32>(&out_dev, &config, out_ch, render),
            SampleFormat::I16 => out_stream::<i16>(&out_dev, &config, out_ch, render),
            SampleFormat::I32 => out_stream::<i32>(&out_dev, &config, out_ch, render),
            other => return Err(format!("Unsupported output format {other}")),
        }
        .map_err(|e| e.to_string())?;
        if let Some(i) = &input {
            i.play().map_err(|e| e.to_string())?;
        }
        output.play().map_err(|e| e.to_string())?;
        let info = format!(
            "Audio: {} Hz, out \"{}\", in \"{}\" ({} ch), {} MIDI input(s)",
            sr.0,
            out_dev.name().unwrap_or_default(),
            host.default_input_device().and_then(|d| d.name().ok()).unwrap_or_else(|| "none".into()),
            in_ch,
            midi.len()
        );
        let io = (in_ch.clamp(2, INPUTS), out_ch.clamp(2, OUTPUTS));
        Ok(Running { _input: input, _output: output, _midi: midi, sr: sr.0 as f32, info, io })
    }
}

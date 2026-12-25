//! The native backend: WASAPI and Windows' MIDI, CoreAudio and CoreMIDI on macOS,
//! ALSA on Linux (through cpal and midir).
//!
//! You choose the audio input and output on the page (the system's defaults
//! until then), and every MIDI input is used, plugged in before or after the
//! studio starts. No insert sends and returns: the outboard pedal passes the
//! sound through.
//!
//! A supervisor thread owns the streams. When you choose another device, or the
//! one in use is unplugged or comes back, it stops the audio, builds the studio
//! again at the new sample rate from its saved session and loops, and carries on.
//! On Windows the output can be an interface's own ASIO driver instead ([`ouroboros_asio`]),
//! which has the least delay: input and output come together, on one clock.
//!
//! With no output at all the studio still runs, silently, so the page can say so.

use crate::backend::{INPUTS, MAX_BLOCK, OUTPUTS};
use crate::board::Engine;
use crate::studio::Studio;
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, Sample, SampleFormat, SizedSample};
use ouroboros_pedals::clock as board_clock;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};

type SharedRouter = Arc<Mutex<crate::midi::Router>>;

/// `input` when you want none.
pub const NO_INPUT: &str = "(none)";

/// The devices you chose, by name; empty for the system's default. Kept in
/// `audio.json` beside the session.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Choice {
    pub input: String,
    pub output: String,
    /// an ASIO driver, used instead of both
    pub asio: String,
    /// its block size; 0 for the one set in its own settings
    pub block: usize,
}

impl Choice {
    fn load(home: &Path) -> Self {
        std::fs::read_to_string(home.join("audio.json")).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
    }
    fn save(&self, home: &Path) {
        if let Ok(t) = serde_json::to_string_pretty(self) {
            if let Err(e) = std::fs::write(home.join("audio.json"), t) {
                eprintln!("Couldn't save the audio devices: {e}");
            }
        }
    }
}

/// What the page's Audio panel shows.
#[derive(Clone, Debug, Default, Serialize)]
pub struct View {
    pub choice: Choice,
    pub inputs: Vec<String>,
    pub outputs: Vec<String>,
    /// what's playing now; empty for none
    pub using_input: String,
    pub using_output: String,
    pub midi_inputs: Vec<String>,
    /// the installed ASIO drivers
    pub asio_drivers: Vec<String>,
    /// the one that's running
    pub asio: Option<AsioView>,
    /// why it isn't what you chose, if it isn't
    pub problem: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct AsioView {
    pub block: usize,
    pub blocks: Vec<usize>,
    /// what the driver says it takes, in and back out
    pub delay_ms: f32,
}

pub enum Req {
    Use(Choice),
    /// open the ASIO driver's own settings
    AsioSettings,
    /// look for devices again
    Refresh,
}

/// The studio's handle on the supervisor.
#[derive(Clone)]
pub struct Control {
    tx: mpsc::Sender<Req>,
    pub view: Arc<Mutex<View>>,
}

impl Control {
    pub fn send(&self, r: Req) {
        let _ = self.tx.send(r);
    }
}

/// How often to look for MIDI gear, and for a missing audio device.
const TICK: Duration = Duration::from_secs(2);

/// Start the audio and the studio. Returns once the studio is there.
pub fn launch(home: PathBuf) -> Arc<Mutex<Studio>> {
    let (ready_tx, ready_rx) = mpsc::channel();
    std::thread::Builder::new()
        .name("audio-supervisor".into())
        // the streams live and die on this thread
        .spawn(move || supervise(home, ready_tx))
        .expect("audio supervisor thread");
    ready_rx.recv().expect("the audio supervisor started")
}

fn supervise(home: PathBuf, ready: mpsc::Sender<Arc<Mutex<Studio>>>) {
    let (tx, rx) = mpsc::channel();
    let ctl = Control { tx, view: Arc::new(Mutex::new(View { choice: Choice::load(&home), ..Default::default() })) };
    let (studio, mut run) = boot(&home, &ctl);
    let shared = Arc::new(Mutex::new(studio));
    let _ = ready.send(shared.clone());
    let mut beats = u64::MAX;
    let mut still = 0;
    loop {
        let restart = match rx.recv_timeout(TICK) {
            Ok(Req::Use(c)) => {
                c.save(&home);
                ctl.view.lock().choice = c;
                true
            }
            Ok(Req::AsioSettings) => {
                if let Some(d) = &run.asio {
                    d.settings();
                }
                false
            }
            Ok(Req::Refresh) => {
                let (i, o) = names();
                let mut v = ctl.view.lock();
                v.asio_drivers = ouroboros_asio::drivers();
                (v.inputs, v.outputs) = (i, o);
                drop(v);
                shared.lock().version += 1;
                false
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                if run.midi.rescan() {
                    ctl.view.lock().midi_inputs = run.midi.names();
                    shared.lock().version += 1;
                }
                shared.lock().check_midi_outs();
                // the driver said the device has gone, or it stopped calling
                let now = run.beats.load(Ordering::Relaxed);
                still = if now == beats { still + 1 } else { 0 };
                beats = now;
                let gone = run.failed.load(Ordering::Relaxed) || still >= 2 || run.asio.as_ref().is_some_and(|d| d.needs_restart());
                // something you chose is missing: has anything been plugged in?
                gone || (run.incomplete && {
                    let (i, o) = names();
                    let v = ctl.view.lock();
                    (&i, &o) != (&v.inputs, &v.outputs)
                })
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => return,
        };
        if restart {
            still = 0;
            run.finish(&shared);
            // nothing may change the session while it's being read back
            let mut st = shared.lock();
            st.close();
            let (mut new, r) = boot(&home, &ctl);
            new.version = st.version + 1;
            *st = new;
            run = r;
        }
    }
}

/// Build the studio at the output's sample rate and start the audio.
fn boot(home: &Path, ctl: &Control) -> (Studio, Running) {
    let choice = ctl.view.lock().choice.clone();
    let mut plan = Plan::new(&choice);
    loop {
        let (engine, remote) = Engine::new(plan.sr, MAX_BLOCK);
        let mut st = Studio::new(plan.sr, MAX_BLOCK, home.to_path_buf(), remote, true);
        st.set_backend("native");
        let silent = plan.out.is_none() && plan.asio.is_none();
        match start(engine, st.router.clone(), &mut plan) {
            Ok(run) => {
                st.io = run.io;
                st.audio = Some(ctl.clone());
                if !plan.problem.is_empty() {
                    st.message = Some(plan.problem.clone());
                }
                let (inputs, outputs) = names();
                let v = View {
                    choice,
                    inputs,
                    outputs,
                    using_input: run.input.clone(),
                    using_output: run.output.clone(),
                    midi_inputs: run.midi.names(),
                    asio_drivers: ouroboros_asio::drivers(),
                    asio: run.asio_view.clone(),
                    problem: plan.problem,
                };
                eprintln!(
                    "Audio: {} Hz, out \"{}\", in \"{}\", {} MIDI input(s){}{}",
                    st.sr,
                    if v.using_output.is_empty() { "none" } else { &v.using_output },
                    if v.using_input.is_empty() { "none" } else { &v.using_input },
                    v.midi_inputs.len(),
                    if v.problem.is_empty() { "" } else { ". " },
                    v.problem
                );
                *ctl.view.lock() = v;
                return (st, run);
            }
            // the silent one can't fail for want of a device
            Err(e) if silent => panic!("the audio thread didn't start: {e}"),
            // an ASIO driver that won't start: Windows' own audio instead
            Err(e) if !choice.asio.is_empty() && plan.windows_after_asio => {
                st.close();
                plan = Plan::windows(&choice);
                plan.asio_problem(&choice.asio, &e);
            }
            Err(e) => {
                st.close();
                plan = Plan::silent(format!("Couldn't start {} ({e}). Choose another one with the Audio button.", plan.out_name()));
            }
        }
    }
}

fn names() -> (Vec<String>, Vec<String>) {
    let host = cpal::default_host();
    let list = |d: Vec<cpal::Device>| {
        let mut n: Vec<String> = d.iter().filter_map(|d| d.name().ok()).collect();
        n.sort();
        n.dedup();
        n
    };
    (
        list(host.input_devices().map(|d| d.collect()).unwrap_or_default()),
        list(host.output_devices().map(|d| d.collect()).unwrap_or_default()),
    )
}

type Picked = (cpal::Device, cpal::SupportedStreamConfig);

struct Plan {
    /// takes the place of `out` and `input`
    asio: Option<ouroboros_asio::Driver>,
    block: usize,
    /// `asio` was chosen and opened, so Windows' audio hasn't been tried
    windows_after_asio: bool,
    out: Option<Picked>,
    input: Option<Picked>,
    sr: f32,
    problem: String,
}

impl Plan {
    fn silent(problem: String) -> Self {
        Self { asio: None, block: 0, windows_after_asio: false, out: None, input: None, sr: 48000.0, problem }
    }

    fn out_name(&self) -> String {
        self.out.as_ref().and_then(|(d, _)| d.name().ok()).unwrap_or_else(|| "the audio output".into())
    }

    fn new(c: &Choice) -> Self {
        if c.asio.is_empty() {
            return Self::windows(c);
        }
        match ouroboros_asio::Driver::open(&c.asio) {
            Ok(d) => Self { sr: d.info.sample_rate as f32, asio: Some(d), block: c.block, windows_after_asio: true, out: None, input: None, problem: String::new() },
            Err(e) => {
                let mut p = Self::windows(c);
                p.asio_problem(&c.asio, &e);
                p
            }
        }
    }

    fn asio_problem(&mut self, name: &str, e: &str) {
        self.problem = format!("Couldn't use {name}: {e}. Using Windows' own audio for now{}{}", if self.problem.is_empty() { "" } else { ". " }, self.problem);
    }

    /// The system's own audio.
    fn windows(c: &Choice) -> Self {
        let host = cpal::default_host();
        let mut problem = vec![];
        let named = |list: Option<Vec<cpal::Device>>, name: &str| list.and_then(|l| l.into_iter().find(|d| d.name().is_ok_and(|n| n == name)));
        let mut out = None;
        if !c.output.is_empty() {
            out = named(host.output_devices().ok().map(|d| d.collect()), &c.output);
            if out.is_none() {
                problem.push(format!("{} isn't connected, so the sound goes to the usual output", c.output));
            }
        }
        let Some(out) = out.or_else(|| host.default_output_device()) else {
            return Self::silent("This computer has no audio output, so the studio is silent. Connect one and it starts by itself.".into());
        };
        let out_cfg = match out.default_output_config() {
            Ok(c) => c,
            // ALSA has a default output even with nothing connected
            Err(cpal::DefaultStreamConfigError::DeviceNotAvailable) if names().1.is_empty() => {
                return Self::silent("This computer has no audio output, so the studio is silent. Connect one and it starts by itself.".into())
            }
            Err(e) => return Self::silent(format!("Couldn't use {} ({e}). Choose another one with the Audio button.", out.name().unwrap_or_default())),
        };
        let sr = out_cfg.sample_rate();

        let mut input = None;
        if c.input != NO_INPUT {
            if !c.input.is_empty() {
                input = named(host.input_devices().ok().map(|d| d.collect()), &c.input);
                if input.is_none() {
                    problem.push(format!("{} isn't connected, so the usual input is used", c.input));
                }
            }
            input = input.or_else(|| host.default_input_device());
        }
        let input = input.and_then(|dev| match dev.default_input_config() {
            Ok(mut cfg) => {
                // the output's rate if the input has it; otherwise it's resampled
                if cfg.sample_rate() != sr {
                    if let Ok(mut it) = dev.supported_input_configs() {
                        if let Some(c) = it.find(|c| {
                            c.min_sample_rate() <= sr && c.max_sample_rate() >= sr && c.channels() == cfg.channels() && c.sample_format() == cfg.sample_format()
                        }) {
                            cfg = c.with_sample_rate(sr);
                        }
                    }
                }
                Some((dev, cfg))
            }
            Err(e) => {
                problem.push(format!("Couldn't use the input {}: {e}", dev.name().unwrap_or_default()));
                None
            }
        });
        Self { asio: None, block: 0, windows_after_asio: false, out: Some((out, out_cfg)), input, sr: sr.0 as f32, problem: problem.join(". ") }
    }
}

struct Running {
    // dropped in this order: the streams (with the engine), then MIDI
    asio: Option<ouroboros_asio::Driver>,
    asio_view: Option<AsioView>,
    _input: Option<cpal::Stream>,
    _output: Option<cpal::Stream>,
    _silent: Option<Silent>,
    midi: MidiIns,
    /// the engine, for `finish`
    render: Arc<Mutex<Render>>,
    failed: Arc<AtomicBool>,
    /// counts output blocks: a sign of life
    beats: Arc<AtomicU64>,
    /// something chosen, or any output, is missing
    incomplete: bool,
    input: String,
    output: String,
    /// the interface's inputs and outputs
    io: (usize, usize),
}

/// Runs the engine for this many frames, giving each to the function.
/// ASIO brings the input along; the others' comes through the ring.
type Render = Box<dyn FnMut(usize, Option<&[Vec<f32>]>, &mut dyn FnMut(usize, &[f32])) + Send>;

impl Running {
    /// Stop the sound and end what's being recorded, so every loop gets saved.
    /// The engine is run from here for that: the device may have been unplugged.
    fn finish(self, shared: &Mutex<Studio>) {
        let Self { asio, _input, _output, _silent, midi, render, .. } = self;
        drop((asio, _input, _output, _silent, midi));
        let mut render = render.lock();
        shared.lock().stop_loops();
        let until = Instant::now() + Duration::from_secs(5);
        let mut blocks = 0;
        // a few blocks for the stop to arrive and be reported
        while blocks < 20 || (!shared.lock().loops_saved() && Instant::now() < until) {
            render(480, None, &mut |_, _| {});
            shared.lock().poll();
            blocks += 1;
            std::thread::sleep(Duration::from_millis(1));
        }
    }
}

/// Runs the engine with no device, in real time.
struct Silent(Arc<AtomicBool>, Option<std::thread::JoinHandle<()>>);

impl Drop for Silent {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
        if let Some(t) = self.1.take() {
            let _ = t.join();
        }
    }
}

fn start(mut engine: Engine, router: SharedRouter, plan: &mut Plan) -> Result<Running, String> {
    let failed = Arc::new(AtomicBool::new(false));
    let beats = Arc::new(AtomicU64::new(0));
    let on_error = |what: &'static str| {
        let failed = failed.clone();
        move |e: cpal::StreamError| {
            eprintln!("audio {what}: {e}");
            // Windows ends the stream on any error; ALSA goes on after a glitch
            if cfg!(windows) || matches!(e, cpal::StreamError::DeviceNotAvailable) {
                failed.store(true, Ordering::Relaxed);
            }
        }
    };

    // input → audio callback, through a ring (the output callback does the work)
    let (mut in_tx, in_rx) = rtrb::RingBuffer::<f32>::new(MAX_BLOCK * INPUTS * 4);
    let mut in_ch = 0usize;
    let mut bridge = None;
    let mut input = None;
    let mut problem = String::new();
    if let Some((dev, cfg)) = &plan.input {
        in_ch = cfg.channels() as usize;
        let ch = in_ch;
        let fmt = cfg.sample_format();
        let config: cpal::StreamConfig = cfg.clone().into();
        let err = on_error("input");
        let built = match fmt {
            SampleFormat::F32 => dev.build_input_stream(&config, move |d: &[f32], _: &_| feed(d, ch, &mut in_tx), err, None),
            SampleFormat::I16 => dev.build_input_stream(&config, move |d: &[i16], _: &_| feed(d, ch, &mut in_tx), err, None),
            SampleFormat::I32 => dev.build_input_stream(&config, move |d: &[i32], _: &_| feed(d, ch, &mut in_tx), err, None),
            _ => Err(cpal::BuildStreamError::StreamConfigNotSupported),
        };
        // without its input the studio still plays loops, keys and drums
        match built {
            Ok(s) => {
                bridge = Some(InBridge::new(in_rx, cfg.sample_rate().0 as f64 / plan.sr as f64));
                input = Some(s);
            }
            Err(e) => {
                in_ch = 0;
                problem = format!("audio input {}: {e}", dev.name().unwrap_or_default());
            }
        }
    }
    if !problem.is_empty() {
        eprintln!("{problem}");
    }

    // MIDI: every input port, into the audio callback
    let (midi_tx, mut midi_rx) = rtrb::RingBuffer::<[u8; 3]>::new(1024);
    let mut midi = MidiIns { tx: Arc::new(Mutex::new(midi_tx)), router: router.clone(), open: vec![] };
    midi.rescan();

    let mut clock_tx = clock_thread(router)?;
    let fsr = plan.sr as f64;
    let mut ins: Vec<Vec<f32>> = (0..INPUTS).map(|_| vec![0.0f32; MAX_BLOCK]).collect();
    let mut frame = [0.0f32; OUTPUTS];
    let mut l = vec![0.0f32; MAX_BLOCK];
    let mut r = vec![0.0f32; MAX_BLOCK];
    let mut msgs: Vec<[u8; 3]> = Vec::with_capacity(1024);
    let alive = beats.clone();
    let render: Render = Box::new(move |frames: usize, brought: Option<&[Vec<f32>]>, write: &mut dyn FnMut(usize, &[f32])| {
        alive.fetch_add(1, Ordering::Relaxed);
        msgs.clear();
        while let Ok(m) = midi_rx.pop() {
            msgs.push(m);
        }
        let now = Instant::now();
        let mut done = 0;
        while done < frames {
            let n = (frames - done).min(MAX_BLOCK);
            if let Some(x) = brought {
                for (i, x) in ins.iter_mut().zip(x) {
                    i[..n].copy_from_slice(&x[done..done + n]);
                }
            } else if let Some(b) = bridge.as_mut() {
                b.read(n, &mut ins);
            }
            let refs: [&[f32]; INPUTS] = std::array::from_fn(|i| &ins[i][..n]);
            let m: &[[u8; 3]] = if done == 0 { &msgs } else { &[] };
            engine.process(&refs, &mut l[..n], &mut r[..n], m.iter().map(|x| &x[..]), std::ptr::null_mut());
            for (off, st) in engine.clock_events() {
                let due = now + Duration::from_secs_f64((done as f64 + *off as f64) / fsr);
                let _ = clock_tx.push((due, 255, [*st, 0, 0], 1));
            }
            for (off, port, m) in engine.seq_out() {
                let due = now + Duration::from_secs_f64((done as f64 + *off as f64) / fsr);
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
    });
    let render = Arc::new(Mutex::new(render));

    let name = |p: &Option<Picked>| p.as_ref().and_then(|(d, _)| d.name().ok()).unwrap_or_default();
    let incomplete = !plan.problem.is_empty();
    if let Some(mut d) = plan.asio.take() {
        let engine = render.clone();
        let process = move |i: &[Vec<f32>], o: &mut [Vec<f32>], n: usize| {
            engine.lock()(n, Some(i), &mut |k, frame| {
                for (o, x) in o.iter_mut().zip(frame) {
                    o[k] = *x;
                }
            });
        };
        let r = d.start(ouroboros_asio::Setup { block: plan.block, inputs: INPUTS, outputs: OUTPUTS, ..Default::default() }, Box::new(process))?;
        let info = d.info.clone();
        return Ok(Running {
            asio_view: Some(AsioView { block: r.block, blocks: info.blocks, delay_ms: ((r.input_delay + r.output_delay) as f64 / info.sample_rate * 1000.0) as f32 }),
            asio: Some(d),
            _input: None, _output: None, _silent: None, midi, render, failed, beats, incomplete,
            input: if info.inputs > 0 { info.name.clone() } else { String::new() },
            output: info.name,
            io: (info.inputs.clamp(2, INPUTS), info.outputs.clamp(2, OUTPUTS)),
        });
    }

    let input_name = if input.is_some() { name(&plan.input) } else { String::new() };
    let Some((dev, cfg)) = &plan.out else {
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = stop.clone();
        let engine = render.clone();
        let t = std::thread::Builder::new()
            .name("silent-audio".into())
            .spawn(move || {
                let block = (fsr / 100.0) as usize;
                let begin = Instant::now();
                let mut blocks = 0u32;
                while !stopped.load(Ordering::Relaxed) {
                    engine.lock()(block, None, &mut |_, _| {});
                    blocks += 1;
                    let (due, now) = (Duration::from_millis(10) * blocks, begin.elapsed());
                    if due > now {
                        std::thread::sleep(due - now);
                    }
                }
            })
            .map_err(|e| e.to_string())?;
        return Ok(Running {
            asio: None, asio_view: None, _input: None, _output: None, _silent: Some(Silent(stop, Some(t))), midi, render, failed, beats, incomplete,
            input: String::new(), output: String::new(), io: (2, 2),
        });
    };

    let out_ch = cfg.channels() as usize;
    let config: cpal::StreamConfig = cfg.clone().into();
    let err = on_error("output");
    let output = match cfg.sample_format() {
        SampleFormat::F32 => out_stream::<f32>(dev, &config, out_ch, render.clone(), err),
        SampleFormat::I16 => out_stream::<i16>(dev, &config, out_ch, render.clone(), err),
        SampleFormat::I32 => out_stream::<i32>(dev, &config, out_ch, render.clone(), err),
        other => return Err(format!("unsupported output format {other}")),
    }
    .map_err(|e| e.to_string())?;
    if let Some(i) = &input {
        i.play().map_err(|e| e.to_string())?;
    }
    output.play().map_err(|e| e.to_string())?;
    Ok(Running {
        asio: None, asio_view: None, _input: input, _output: Some(output), _silent: None, midi, render, failed, beats, incomplete,
        input: input_name,
        output: name(&plan.out),
        io: (in_ch.clamp(2, INPUTS), out_ch.clamp(2, OUTPUTS)),
    })
}

fn feed<T: Sample>(data: &[T], ch: usize, tx: &mut rtrb::Producer<f32>)
where
    f32: FromSample<T>,
{
    for frame in data.chunks_exact(ch) {
        if tx.slots() < INPUTS {
            return; // the output side stalled: drop rather than block
        }
        for i in 0..INPUTS {
            let _ = tx.push(if i < ch { f32::from_sample(frame[i]) } else { 0.0 });
        }
    }
}

fn out_stream<T: SizedSample + FromSample<f32>>(
    dev: &cpal::Device,
    config: &cpal::StreamConfig,
    ch: usize,
    render: Arc<Mutex<Render>>,
    err: impl FnMut(cpal::StreamError) + Send + 'static,
) -> Result<cpal::Stream, cpal::BuildStreamError> {
    dev.build_output_stream(
        config,
        move |data: &mut [T], _: &_| {
            let frames = data.len() / ch;
            // nobody else has it while the stream runs, so this never waits
            render.lock()(frames, None, &mut |i, v| {
                let f = &mut data[i * ch..(i + 1) * ch];
                for (c, x) in f.iter_mut().enumerate() {
                    *x = T::from_sample(v.get(c).copied().unwrap_or(0.0));
                }
            });
        },
        err,
        None,
    )
}

// ------------------------------------------------------------------- input

/// Reads the input's ring at the output's pace.
///
/// The input and the output can be two devices, each with its own clock and even
/// its own sample rate, so what's waiting in the ring would slowly grow (delay)
/// or run out (clicks). This keeps it at a few milliseconds by reading a hair
/// faster or slower when it has to. One device at one rate passes through
/// untouched.
struct InBridge {
    rx: rtrb::Consumer<f32>,
    /// input frames per output frame
    ratio: f64,
    /// a small change to `ratio` while correcting
    nudge: f64,
    frac: f64,
    /// the frames around the reading point: before it, at it, and two after
    h: [[f32; INPUTS]; 4],
    running: bool,
    /// frames to keep waiting at the lowest point (grows if it runs out)
    spare: usize,
    /// the fewest left over in this window, and the frames read in it
    least: usize,
    seen: usize,
    /// the first window gets rid of what piled up while starting
    fresh: bool,
}

const WINDOW: usize = 24000;

impl InBridge {
    fn new(rx: rtrb::Consumer<f32>, ratio: f64) -> Self {
        Self { rx, ratio, nudge: 0.0, frac: 0.0, h: [[0.0; INPUTS]; 4], running: false, spare: 96, least: usize::MAX, seen: 0, fresh: true }
    }

    fn skip(&mut self, frames: usize) {
        if let Ok(c) = self.rx.read_chunk((frames * INPUTS).min(self.rx.slots() / INPUTS * INPUTS)) {
            c.commit_all();
        }
    }

    fn advance(&mut self) {
        self.h.rotate_left(1);
        for c in 0..INPUTS {
            self.h[3][c] = self.rx.pop().unwrap_or(0.0);
        }
    }

    fn read(&mut self, n: usize, out: &mut [Vec<f32>]) {
        let need = |s: &Self| (s.frac + n as f64 * (s.ratio + s.nudge)).ceil() as usize + 1;
        let mut have = self.rx.slots() / INPUTS;
        if !self.running && have >= need(self) + self.spare {
            self.running = true;
            self.fresh = true;
            (self.least, self.seen) = (usize::MAX, 0);
        }
        if self.running && have < need(self) {
            // it ran out: wait until there's a little more in hand
            self.running = false;
            self.spare = (self.spare * 3 / 2).min(2048);
        }
        if !self.running {
            for o in out.iter_mut() {
                o[..n].fill(0.0);
            }
            return;
        }
        let step = self.ratio + self.nudge;
        if step == 1.0 && self.frac == 0.0 {
            for i in 0..n {
                self.advance();
                for (c, o) in out.iter_mut().enumerate() {
                    o[i] = self.h[1][c];
                }
            }
        } else {
            for i in 0..n {
                self.frac += step;
                while self.frac >= 1.0 {
                    self.advance();
                    self.frac -= 1.0;
                }
                let t = self.frac as f32;
                for (c, o) in out.iter_mut().enumerate() {
                    let [a, b, d, e] = [self.h[0][c], self.h[1][c], self.h[2][c], self.h[3][c]];
                    // Catmull-Rom
                    o[i] = b + 0.5 * t * (d - a + t * (2.0 * a - 5.0 * b + 4.0 * d - e + t * (3.0 * (b - d) + e - a)));
                }
            }
            // back on an exact frame: one clock again, nothing to interpolate
            if self.ratio == 1.0 && self.nudge == 0.0 {
                self.frac = 0.0;
            }
        }
        have = self.rx.slots() / INPUTS;
        self.least = self.least.min(have);
        self.seen += n;
        if self.seen >= WINDOW {
            let (least, spare) = (self.least, self.spare);
            if least > spare + 2400 || (self.fresh && least > spare * 2) {
                self.skip(least - spare);
                self.nudge = 0.0;
            } else if least > spare * 3 {
                self.nudge = self.ratio * 0.001;
            } else if least < spare / 3 {
                self.nudge = -self.ratio * 0.001;
            } else if (self.nudge > 0.0 && least <= spare) || (self.nudge < 0.0 && least >= spare) {
                self.nudge = 0.0;
            }
            self.fresh = false;
            (self.least, self.seen) = (usize::MAX, 0);
        }
    }
}

// -------------------------------------------------------------------- MIDI

/// Every MIDI input on the computer.
struct MidiIns {
    tx: Arc<Mutex<rtrb::Producer<[u8; 3]>>>,
    router: SharedRouter,
    open: Vec<((String, usize), midir::MidiInputConnection<()>)>,
}

impl MidiIns {
    fn names(&self) -> Vec<String> {
        self.open.iter().map(|((n, _), _)| n.clone()).collect()
    }

    /// Open what's been plugged in and drop what's gone. Whether anything changed.
    fn rescan(&mut self) -> bool {
        let Ok(m) = midir::MidiInput::new("Ouroboros Studio") else { return false };
        // two of the same controller have the same name: count them
        let mut ports: Vec<((String, usize), midir::MidiInputPort)> = vec![];
        for p in m.ports() {
            let Ok(name) = m.port_name(&p) else { continue };
            if name.contains("Ouroboros Studio") {
                continue;
            }
            let nth = ports.iter().filter(|((n, _), _)| *n == name).count();
            ports.push(((name, nth), p));
        }
        let before = self.open.len();
        self.open.retain(|(k, _)| ports.iter().any(|(p, _)| p == k));
        let mut changed = self.open.len() != before;
        for (key, port) in ports {
            if self.open.iter().any(|(k, _)| *k == key) {
                continue;
            }
            let Ok(mut mi) = midir::MidiInput::new("Ouroboros Studio") else { continue };
            // keep MIDI clock (to follow it); SysEx and active sensing aren't needed
            mi.ignore(midir::Ignore::SysexAndActiveSense);
            let (tx, router) = (self.tx.clone(), self.router.clone());
            // MIDI arrives on midir's thread, so the routes run here, not in the audio callback
            let c = mi.connect(
                &port,
                "Ouroboros Studio in",
                move |_, msg, _| {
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
                },
                (),
            );
            // Windows lets one program at a time use a MIDI port: try again next time
            if let Ok(c) = c {
                self.open.push((key, c));
                changed = true;
            }
        }
        changed
    }
}

/// when, output (255 for the clock outputs), message, its length
type Due = (Instant, u8, [u8; 3], u8);

/// MIDI clock out: the audio callback hands each tick over with the time it's
/// due, and this thread sends it then, so ticks don't bunch up per buffer. It
/// ends with the audio.
fn clock_thread(router: SharedRouter) -> Result<rtrb::Producer<Due>, String> {
    let (tx, mut rx) = rtrb::RingBuffer::<Due>::new(8192);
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
                match rx.pop() {
                    Ok((due, port, msg, len)) => {
                        let now = Instant::now();
                        if due > now {
                            let wait = due - now;
                            if wait > Duration::from_micros(800) {
                                std::thread::sleep(wait - Duration::from_micros(500));
                            }
                            while Instant::now() < due {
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
                    Err(_) if rx.is_abandoned() => return,
                    Err(_) => std::thread::sleep(Duration::from_millis(1)),
                }
            }
        })
        .map_err(|e| e.to_string())?;
    Ok(tx)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An input at `in_sr` in blocks of `ib` and an output at 48 kHz in blocks of
    /// `ob`, for `secs`. A sine goes in; returns what comes out and the most that
    /// was left waiting in the last half (frames).
    fn run(in_sr: f64, ib: usize, ob: usize, secs: f64) -> (Vec<f32>, usize) {
        let (mut tx, rx) = rtrb::RingBuffer::<f32>::new(MAX_BLOCK * INPUTS * 4);
        let nominal = if (in_sr - 48000.0).abs() < 100.0 { 48000.0 } else { 44100.0 };
        let mut b = InBridge::new(rx, nominal / 48000.0);
        let mut ins: Vec<Vec<f32>> = (0..INPUTS).map(|_| vec![0.0; MAX_BLOCK]).collect();
        let (mut fed, mut out, mut most) = (0usize, vec![], 0);
        // the input has been running for a while before the output starts
        let head = 3000.0;
        let blocks = (secs * 48000.0) as usize / ob;
        for k in 0..blocks {
            let upto = head + k as f64 * ob as f64 / 48000.0 * in_sr;
            while (fed + ib) as f64 <= upto {
                let d: Vec<f32> = (0..ib).map(|i| (((fed + i) as f64 / in_sr * 440.0 * std::f64::consts::TAU).sin()) as f32).collect();
                feed(&d, 1, &mut tx);
                fed += ib;
            }
            b.read(ob, &mut ins);
            out.extend_from_slice(&ins[0][..ob]);
            if k > blocks / 2 {
                most = most.max(b.rx.slots() / INPUTS);
            }
        }
        (out, most)
    }

    /// The loudest jump between samples in the last half: a click if it's bigger
    /// than a 440 Hz sine makes.
    fn jump(x: &[f32]) -> f32 {
        x[x.len() / 2..].windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0, f32::max)
    }
    const SMOOTH: f32 = 0.0605;

    #[test]
    fn one_clock_passes_through_untouched() {
        let (out, most) = run(48000.0, 480, 480, 10.0);
        assert!(jump(&out) < SMOOTH, "{}", jump(&out));
        assert!(most < 48 * 15, "{most} frames of delay");
        // exact samples of the sine that went in
        let i = out.len() - 1;
        let at = (0..200000).find(|&k| {
            (0..64).all(|j| (((k + j) as f64 / 48000.0 * 440.0 * std::f64::consts::TAU).sin() as f32 - out[i - 63 + j]).abs() < 1e-5)
        });
        assert!(at.is_some());
    }

    #[test]
    fn clocks_that_drift_stay_together() {
        for sr in [48005.0, 47995.0] {
            let (out, most) = run(sr, 441, 512, 120.0);
            assert!(jump(&out) < SMOOTH, "{sr}: {}", jump(&out));
            assert!(most < 48 * 40, "{sr}: {most} frames of delay");
        }
    }

    #[test]
    fn another_sample_rate_keeps_its_pitch() {
        let (out, most) = run(44100.0, 441, 480, 20.0);
        assert!(jump(&out) < SMOOTH, "{}", jump(&out));
        assert!(most < 48 * 25, "{most}");
        let half = &out[out.len() / 2..];
        let crossings = half.windows(2).filter(|w| w[0] <= 0.0 && w[1] > 0.0).count() as f32;
        let hz = crossings / (half.len() as f32 / 48000.0);
        assert!((hz - 440.0).abs() < 0.5, "{hz} Hz");
    }

    #[test]
    fn runs_silently_without_an_output_and_changes_over() {
        let home = std::env::temp_dir().join(format!("ob-native-{}", std::process::id()));
        std::fs::create_dir_all(&home).unwrap();
        let (tx, _rx) = mpsc::channel();
        let ctl = Control { tx, view: Default::default() };
        let (engine, remote) = Engine::new(48000.0, MAX_BLOCK);
        let mut st = Studio::new(48000.0, MAX_BLOCK, home.clone(), remote, true);
        st.audio = Some(ctl);
        let run = start(engine, st.router.clone(), &mut Plan::silent("nothing here".into())).unwrap();
        std::thread::sleep(Duration::from_millis(300));
        let n = run.beats.load(Ordering::Relaxed);
        assert!((15..60).contains(&n), "{n} blocks in 0.3 s");
        assert!(run.incomplete);
        assert_eq!(st.state_json()["audio"]["using_output"], "");
        drop(run);
        let _ = std::fs::remove_dir_all(home);
    }
}

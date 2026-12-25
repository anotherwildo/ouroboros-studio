//! Loop tracks: six Ouroboros tracks in every room, after its pedalboard.
//!
//! Each room's looper runs on the audio thread as the room's stage
//! ([`board::RoomStage`]) and follows the studio's clock, so loops in every room
//! stay in time with each other. MIDI footswitches are handled right there on
//! the audio thread, so a press lands exactly where it was played.
//!
//! The control side ([`LoopRemote`]) sends actions and settings over a lock-free
//! queue and reads back a small snapshot about 30 times a second.
//!
//! Loops are saved as you go: when a track changes (a recording or dub ends,
//! an undo, a clear), the control side asks the audio thread for its audio one
//! chunk at a time (a quick copy each, no allocation there) and writes
//! `loops/<room>/trackN.wav` from another thread. They're loaded back when the
//! studio starts.

use crate::board::RoomStage;
use crate::pedal::Ctx;
use ouroboros_pedals::engine::looper::{new_chunk, Action, Chunk, Config, ExtClock, Looper, Pool, TState, Track, TrackSettings, CHUNK, N_TRACKS};
use std::path::{Path, PathBuf};
use rtrb::{Consumer, Producer, RingBuffer};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

pub use ouroboros_pedals::engine::looper::{Action as LoopAction, Quantize};
/// Tracks per room.
pub const N: usize = N_TRACKS;

/// Footswitch learn: CC number → what it does.
pub type CcMap = [Option<Action>; 128];

/// What the studio saves for a room's loop tracks.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct LoopCfg {
    pub quantize: Quantize,
    /// Hear the room while it plays (off: only the loops are heard).
    pub monitor: bool,
    pub levels: [f32; N_TRACKS],
    pub pans: [f32; N_TRACKS],
    /// MIDI footswitches: CC → action (a press is a value of 64 or more).
    pub footswitches: Vec<(u8, Action)>,
}

impl Default for LoopCfg {
    fn default() -> Self {
        Self { quantize: Quantize::Measure, monitor: true, levels: [0.8; N_TRACKS], pans: [0.0; N_TRACKS], footswitches: vec![] }
    }
}

impl LoopCfg {
    fn config(&self) -> Config {
        Config {
            quantize: self.quantize,
            monitor_input: self.monitor,
            // the studio's clock drives every room
            clock: ouroboros_pedals::engine::looper::ClockSource::Host,
            follow_transport: true,
            ..Config::default()
        }
    }

    fn cc_map(&self) -> CcMap {
        let mut m = [None; 128];
        for (cc, a) in &self.footswitches {
            if let Some(x) = m.get_mut(*cc as usize) {
                *x = Some(*a);
            }
        }
        m
    }
}

enum LoopCmd {
    Action(Action),
    Level(usize, f32),
    Pan(usize, f32),
    Config(Box<Config>),
    Map(Box<CcMap>),
    /// Copy chunk `i` of track `t` into `buf` and send it back.
    Copy { t: usize, i: usize, buf: Chunk },
    /// A loop loaded from disk (built off the audio thread).
    Install(Box<Installed>),
}

struct Installed {
    t: usize,
    chunks: Vec<Chunk>,
    len: usize,
    len_beats: f64,
    s: TrackSettings,
}

/// A chunk copied out by the audio thread.
struct Copied {
    t: usize,
    i: usize,
    version: u32,
    buf: Chunk,
    ok: bool,
}

/// What the screen needs, sent from the audio thread.
#[derive(Clone, Copy, Debug, Default)]
pub struct LoopSnap {
    pub states: [TState; N_TRACKS],
    pub waiting: [bool; N_TRACKS],
    pub has_loop: [bool; N_TRACKS],
    pub phase: [f32; N_TRACKS],
    pub can_undo: [bool; N_TRACKS],
    pub can_redo: [bool; N_TRACKS],
    pub peak: [f32; N_TRACKS],
    pub version: [u32; N_TRACKS],
    pub len: [usize; N_TRACKS],
    pub len_beats: [f64; N_TRACKS],
    pub beat: f64,
    pub beats_per_measure: u32,
    pub pressed: Option<Action>,
}

/// The audio-thread side: one room's looper.
pub struct LoopStage {
    looper: Box<Looper>,
    rx: Consumer<LoopCmd>,
    tx: Producer<LoopSnap>,
    back: Producer<Box<dyn std::any::Any + Send>>,
    copied: Producer<Copied>,
    map: Box<CcMap>,
    pressed: Option<Action>,
    since: f32,
    /// Overdubs finished on each track: with the track's own version, this
    /// says when its audio changed (dubs don't bump the version).
    dubs: [u32; N_TRACKS],
    was_dubbing: [bool; N_TRACKS],
}

impl LoopStage {
    /// Changes whenever a track's audio does.
    fn edits(&self, t: usize) -> u32 {
        self.looper.tracks[t].version.wrapping_add(self.dubs[t].wrapping_mul(0x1000))
    }
}

impl LoopStage {
    fn apply(&mut self, c: LoopCmd) {
        match c {
            LoopCmd::Action(a) => self.looper.action(a),
            LoopCmd::Level(t, v) => {
                if let Some(tr) = self.looper.tracks.get_mut(t) {
                    tr.s.level = v;
                }
            }
            LoopCmd::Pan(t, v) => {
                if let Some(tr) = self.looper.tracks.get_mut(t) {
                    tr.s.pan = v;
                }
            }
            LoopCmd::Config(c) => {
                self.looper.cfg = (*c).clone();
                let _ = self.back.push(c);
            }
            LoopCmd::Map(mut m) => {
                std::mem::swap(&mut self.map, &mut m);
                let _ = self.back.push(m);
            }
            LoopCmd::Copy { t, i, mut buf } => {
                let ok = match self.looper.tracks[t.min(N_TRACKS - 1)].chunk(i) {
                    Some(c) => {
                        buf.copy_from_slice(c);
                        true
                    }
                    None => false,
                };
                let t = t.min(N_TRACKS - 1);
                let version = self.edits(t);
                let _ = self.copied.push(Copied { t, i, version, buf, ok });
            }
            LoopCmd::Install(x) => {
                let Installed { t, chunks, len, len_beats, s } = *x;
                self.looper.install(t, chunks, len, len_beats, s);
            }
        }
    }
}

impl RoomStage for LoopStage {
    fn process(&mut self, l: &mut [f32], r: &mut [f32], ctx: &Ctx) {
        while let Ok(c) = self.rx.pop() {
            self.apply(c);
        }
        let ext = ExtClock { playing: true, ppq: Some(ctx.beat), tempo: Some(ctx.tempo) };
        self.looper.process(l, r, ext);
        for t in 0..N_TRACKS {
            let dubbing = self.looper.tracks[t].state == TState::Overdubbing;
            if self.was_dubbing[t] && !dubbing {
                self.dubs[t] = self.dubs[t].wrapping_add(1);
            }
            self.was_dubbing[t] = dubbing;
        }
        self.since += l.len() as f32;
        if self.since > ctx.sr / 30.0 {
            self.since = 0.0;
            let views = self.looper.views();
            let (peak, _, _) = self.looper.take_peaks();
            let mut s = LoopSnap { peak, beat: self.looper.ppq, beats_per_measure: self.looper.cfg.beats_per_measure, pressed: self.pressed.take(), ..Default::default() };
            for (i, v) in views.iter().enumerate() {
                s.states[i] = v.state;
                s.waiting[i] = v.waiting;
                s.has_loop[i] = v.has_loop;
                s.phase[i] = v.phase;
                s.can_undo[i] = v.can_undo;
                s.can_redo[i] = v.can_redo;
                let tr = &self.looper.tracks[i];
                s.version[i] = self.edits(i);
                s.len[i] = tr.len;
                s.len_beats[i] = tr.len_beats;
            }
            let _ = self.tx.push(s);
        }
    }

    fn midi(&mut self, m: &[u8]) {
        if m.len() < 3 || m[0] & 0xF0 != 0xB0 {
            return;
        }
        let Some(a) = self.map[(m[1] & 0x7F) as usize] else { return };
        if a.is_continuous() {
            self.looper.control(a, m[2]);
        } else if m[2] >= 64 {
            self.looper.action(a);
            self.pressed = Some(a);
        }
    }
}

/// The control side of one room's looper.
pub struct LoopRemote {
    tx: Producer<LoopCmd>,
    rx: Consumer<LoopSnap>,
    back: Consumer<Box<dyn std::any::Any + Send>>,
    copied: Consumer<Copied>,
    pub snap: LoopSnap,
    /// Where this room's loops are saved (none: not saved, as in tests).
    dir: Option<PathBuf>,
    sr: f32,
    /// The version of each track that's on disk (None until the first snapshot).
    saved: Option<[u32; N_TRACKS]>,
    job: Option<SaveJob>,
    /// Each track's audio as last copied out (interleaved stereo), and the
    /// track version it belongs to: what the waveform editor works on.
    audio: [Option<(u32, std::sync::Arc<Vec<f32>>)>; N_TRACKS],
    /// Loops loaded from disk, until the first snapshot tells their version.
    loaded: [Option<std::sync::Arc<Vec<f32>>>; N_TRACKS],
    /// The tracks' level and pan, kept for edits (an edit reinstalls the track).
    settings: [TrackSettings; N_TRACKS],
    /// loops being written to the disk right now
    writing: std::sync::Arc<std::sync::atomic::AtomicUsize>,
}

/// A track being copied out to be saved.
struct SaveJob {
    t: usize,
    version: u32,
    len: usize,
    len_beats: f64,
    chunks: Vec<Option<Chunk>>,
    next: usize,
    out: usize,
}

/// Chunks asked for at once while saving (each is a quick copy on the audio thread).
const COPIES_IN_FLIGHT: usize = 4;

/// Make a room's looper: the stage for the audio thread, and the studio's handle.
pub fn new(sr: f32, max_block: usize, cfg: &LoopCfg) -> (Box<LoopStage>, LoopRemote) {
    with_dir(sr, max_block, cfg, None)
}

/// Like [`new`], saving the loops in `dir` (and loading what's there).
pub fn with_dir(sr: f32, max_block: usize, cfg: &LoopCfg, dir: Option<PathBuf>) -> (Box<LoopStage>, LoopRemote) {
    // a background thread keeps zeroed audio ready, so recording never allocates
    let mut looper = Box::new(Looper::new(sr as f64, Pool::start(4)));
    looper.set_sample_rate(sr as f64, max_block);
    looper.cfg = cfg.config();
    for t in 0..N_TRACKS {
        looper.tracks[t].s.level = cfg.levels[t];
        looper.tracks[t].s.pan = cfg.pans[t];
    }
    let (ctx, crx) = RingBuffer::new(256);
    let (stx, srx) = RingBuffer::new(64);
    let (btx, brx) = RingBuffer::new(64);
    let (cptx, cprx) = RingBuffer::new(COPIES_IN_FLIGHT * 2);
    let stage = Box::new(LoopStage { looper, rx: crx, tx: stx, back: btx, copied: cptx, map: Box::new(cfg.cc_map()), pressed: None, since: 0.0, dubs: [0; N_TRACKS], was_dubbing: [false; N_TRACKS] });
    let mut remote = LoopRemote {
        tx: ctx, rx: srx, back: brx, copied: cprx, snap: LoopSnap { beats_per_measure: 4, ..Default::default() },
        dir, sr, writing: Default::default(), saved: None, job: None, audio: Default::default(), loaded: Default::default(),
        settings: std::array::from_fn(|t| TrackSettings { level: cfg.levels[t], pan: cfg.pans[t], ..TrackSettings::default() }),
    };
    remote.load(cfg);
    (stage, remote)
}

#[derive(Serialize, Deserialize)]
struct TrackFile {
    len_beats: f64,
}

fn track_path(dir: &Path, t: usize) -> PathBuf {
    dir.join(format!("track{}.wav", t + 1))
}

impl LoopRemote {
    fn send(&mut self, c: LoopCmd) {
        let _ = self.tx.push(c);
    }
    pub fn action(&mut self, a: Action) {
        self.send(LoopCmd::Action(a));
    }
    pub fn level(&mut self, t: usize, v: f32) {
        if let Some(x) = self.settings.get_mut(t) {
            x.level = v;
        }
        self.send(LoopCmd::Level(t, v));
    }
    pub fn pan(&mut self, t: usize, v: f32) {
        if let Some(x) = self.settings.get_mut(t) {
            x.pan = v;
        }
        self.send(LoopCmd::Pan(t, v));
    }
    pub fn configure(&mut self, cfg: &LoopCfg) {
        self.send(LoopCmd::Config(Box::new(cfg.config())));
        self.send(LoopCmd::Map(Box::new(cfg.cc_map())));
    }

    /// Read the newest snapshot, and keep saving. Returns the footswitch
    /// action pressed since last time, if any.
    pub fn poll(&mut self) -> Option<Action> {
        while self.back.pop().is_ok() {}
        let mut pressed = None;
        let mut fresh = false;
        while let Ok(s) = self.rx.pop() {
            pressed = s.pressed.or(pressed);
            self.snap = s;
            fresh = true;
        }
        if fresh && self.saved.is_none() {
            // what's loaded (or nothing) is what's on disk
            self.saved = Some(self.snap.version);
            for t in 0..N_TRACKS {
                if let Some(a) = self.loaded[t].take() {
                    self.audio[t] = Some((self.snap.version[t], a));
                }
            }
        }
        self.save_step();
        pressed
    }

    /// True while every change has been written (or nothing needs saving).
    pub fn all_saved(&self) -> bool {
        self.dir.is_none() || (self.job.is_none() && self.saved == Some(self.snap.version) && self.writing.load(std::sync::atomic::Ordering::SeqCst) == 0)
    }

    fn save_step(&mut self) {
        let Some(saved) = self.saved else { return };
        let dir = self.dir.clone();
        // chunks that came back
        while let Ok(c) = self.copied.pop() {
            let Some(job) = self.job.as_mut() else { continue };
            job.out = job.out.saturating_sub(1);
            if c.t != job.t || c.version != job.version || !c.ok {
                self.job = None; // it changed while we copied: start again later
                continue;
            }
            if let Some(slot) = job.chunks.get_mut(c.i) {
                *slot = Some(c.buf);
            }
        }
        if self.job.is_none() {
            // the first track whose saved copy is out of date and that isn't being recorded
            let s = self.snap;
            let busy = |t: usize| matches!(s.states[t], TState::Recording | TState::Overdubbing | TState::Armed) || s.waiting[t];
            let Some(t) = (0..N_TRACKS).find(|&t| s.version[t] != saved[t] && !busy(t)) else { return };
            if s.len[t] == 0 {
                if let Some(dir) = &dir {
                    let _ = std::fs::remove_file(track_path(dir, t));
                    let _ = std::fs::remove_file(track_path(dir, t).with_extension("json"));
                }
                self.audio[t] = None;
                self.mark_saved(t, s.version[t]);
                return;
            }
            let n = s.len[t].div_ceil(CHUNK);
            self.job = Some(SaveJob { t, version: s.version[t], len: s.len[t], len_beats: s.len_beats[t], chunks: (0..n).map(|_| None).collect(), next: 0, out: 0 });
        }
        let Some(job) = self.job.as_mut() else { return };
        // ask for more
        while job.out < COPIES_IN_FLIGHT && job.next < job.chunks.len() {
            if self.tx.push(LoopCmd::Copy { t: job.t, i: job.next, buf: new_chunk() }).is_err() {
                break;
            }
            job.next += 1;
            job.out += 1;
        }
        if job.out == 0 && job.chunks.iter().all(|c| c.is_some()) {
            let job = self.job.take().unwrap();
            let (t, version) = (job.t, job.version);
            let sr = self.sr;
            let audio = std::sync::Arc::new(job_audio(&job));
            self.audio[t] = Some((version, audio.clone()));
            // write it off the control thread: it can take a moment for long loops
            if let Some(dir) = dir {
                let len_beats = job.len_beats;
                let writing = self.writing.clone();
                writing.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                std::thread::spawn(move || {
                    if let Err(e) = write_track(&dir, t, sr, &audio, len_beats) {
                        eprintln!("Couldn't save loop track {}: {e}", t + 1);
                    }
                    writing.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
                });
            }
            self.mark_saved(t, version);
        }
    }

    fn mark_saved(&mut self, t: usize, v: u32) {
        if let Some(s) = self.saved.as_mut() {
            s[t] = v;
        }
    }

    /// Load the saved loops (off the audio thread) and hand them over.
    fn load(&mut self, cfg: &LoopCfg) {
        let Some(dir) = self.dir.clone() else { return };
        for t in 0..N_TRACKS {
            let p = track_path(&dir, t);
            let Ok((data, file_sr)) = read_wav(&p) else { continue };
            let data = if (file_sr - self.sr as f64).abs() > 0.5 { resample(&data, file_sr, self.sr as f64) } else { data };
            let len = data.len() / 2;
            if len == 0 {
                continue;
            }
            let meta: Option<TrackFile> = std::fs::read_to_string(p.with_extension("json")).ok().and_then(|x| serde_json::from_str(&x).ok());
            let s = TrackSettings { level: cfg.levels[t], pan: cfg.pans[t], ..TrackSettings::default() };
            let chunks = Track::build_chunks(&data[..len * 2]);
            let len_beats = meta.map(|m| m.len_beats).unwrap_or(0.0);
            self.loaded[t] = Some(std::sync::Arc::new(data[..len * 2].to_vec()));
            let _ = self.tx.push(LoopCmd::Install(Box::new(Installed { t, chunks, len, len_beats, s })));
        }
    }

    /// A track's audio for the waveform editor, if it's up to date (not
    /// recording, and copied out since its last change). With its length in beats.
    pub fn audio(&self, t: usize) -> Option<(std::sync::Arc<Vec<f32>>, f64)> {
        let s = &self.snap;
        if t >= N_TRACKS || matches!(s.states[t], TState::Recording | TState::Overdubbing | TState::Armed) {
            return None;
        }
        match &self.audio[t] {
            Some((v, a)) if *v == s.version[t] => Some((a.clone(), s.len_beats[t])),
            _ => None,
        }
    }

    pub fn sample_rate(&self) -> f32 {
        self.sr
    }

    /// Put new audio on a track (an edit or an imported WAV). It keeps playing
    /// if it was playing; it's saved like any other change.
    pub fn replace(&mut self, t: usize, audio: Vec<f32>, len_beats: f64) {
        if t >= N_TRACKS {
            return;
        }
        let len = audio.len() / 2;
        let playing = self.snap.states[t] == TState::Playing;
        let chunks = Track::build_chunks(&audio[..len * 2]);
        let s = self.settings[t].clone();
        self.send(LoopCmd::Install(Box::new(Installed { t, chunks, len, len_beats, s })));
        if playing {
            self.send(LoopCmd::Action(Action::RecPlay(t)));
        }
        // the installed track is one version on: keep the copy for the next edit
        self.audio[t] = Some((self.snap.version[t].wrapping_add(1), std::sync::Arc::new(audio)));
        self.snap.version[t] = self.snap.version[t].wrapping_add(1);
        self.snap.len[t] = len;
        self.snap.len_beats[t] = len_beats;
        self.snap.states[t] = if playing { TState::Playing } else { TState::Stopped };
    }

    pub fn json(&self) -> Value {
        let s = &self.snap;
        let tracks: Vec<Value> = (0..N_TRACKS)
            .map(|i| {
                json!({
                    "state": state_name(s.states[i]),
                    "waiting": s.waiting[i],
                    "has_loop": s.has_loop[i],
                    "phase": s.phase[i],
                    "can_undo": s.can_undo[i],
                    "can_redo": s.can_redo[i],
                    "peak": s.peak[i],
                })
            })
            .collect();
        json!({"tracks": tracks, "beat": s.beat, "bpm": s.beats_per_measure})
    }
}

/// A finished copy, as one block of interleaved stereo.
fn job_audio(job: &SaveJob) -> Vec<f32> {
    let mut out = Vec::with_capacity(job.len * 2);
    let mut left = job.len;
    for c in job.chunks.iter().flatten() {
        let n = left.min(CHUNK);
        out.extend_from_slice(&c[..n * 2]);
        left -= n;
    }
    out
}

fn write_track(dir: &Path, t: usize, sr: f32, audio: &[f32], len_beats: f64) -> Result<(), String> {
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let p = track_path(dir, t);
    let tmp = p.with_extension("wav.tmp");
    let spec = hound::WavSpec { channels: 2, sample_rate: sr as u32, bits_per_sample: 32, sample_format: hound::SampleFormat::Float };
    let mut w = hound::WavWriter::create(&tmp, spec).map_err(|e| e.to_string())?;
    for x in audio {
        w.write_sample(*x).map_err(|e| e.to_string())?;
    }
    w.finalize().map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, &p).map_err(|e| e.to_string())?;
    let meta = serde_json::to_string(&TrackFile { len_beats }).map_err(|e| e.to_string())?;
    std::fs::write(p.with_extension("json"), meta).map_err(|e| e.to_string())
}

fn read_wav(p: &Path) -> Result<(Vec<f32>, f64), String> {
    let mut r = hound::WavReader::open(p).map_err(|e| e.to_string())?;
    let spec = r.spec();
    let ch = spec.channels.max(1) as usize;
    let raw: Vec<f32> = match spec.sample_format {
        hound::SampleFormat::Float => r.samples::<f32>().filter_map(Result::ok).collect(),
        hound::SampleFormat::Int => {
            let scale = 1.0 / (1u64 << (spec.bits_per_sample - 1)) as f32;
            r.samples::<i32>().filter_map(Result::ok).map(|s| s as f32 * scale).collect()
        }
    };
    let mut out = Vec::with_capacity(raw.len() / ch * 2);
    for f in raw.chunks(ch) {
        out.push(f[0]);
        out.push(if ch > 1 { f[1] } else { f[0] });
    }
    Ok((out, spec.sample_rate as f64))
}

fn resample(data: &[f32], from: f64, to: f64) -> Vec<f32> {
    let n = data.len() / 2;
    if n == 0 {
        return vec![];
    }
    let m = ((n as f64) * to / from).round() as usize;
    let mut out = Vec::with_capacity(m * 2);
    for j in 0..m {
        let x = j as f64 * from / to;
        let i = x as usize;
        let fr = (x - i as f64) as f32;
        for c in 0..2 {
            let a = data[i.min(n - 1) * 2 + c];
            let b = data[(i + 1).min(n - 1) * 2 + c];
            out.push(a + (b - a) * fr);
        }
    }
    out
}

fn state_name(s: TState) -> &'static str {
    match s {
        TState::Empty => "empty",
        TState::Armed => "armed",
        TState::Recording => "recording",
        TState::Overdubbing => "overdubbing",
        TState::Playing => "playing",
        TState::Stopped => "stopped",
    }
}

/// An action from the web UI: `{"do": "rec_play", "track": 0}` and so on.
pub fn parse_action(name: &str, track: usize) -> Option<Action> {
    let t = track.min(N_TRACKS - 1);
    Some(match name {
        "rec_play" => Action::RecPlay(t),
        "stop_clear" => Action::StopClear(t),
        "stop" => Action::Stop(t),
        "clear" => Action::Clear(t),
        "undo_redo" => Action::UndoRedo(t),
        "reverse" => Action::Reverse(t),
        "undo_redo_last" => Action::UndoRedoLast,
        "all_start_stop" => Action::AllStartStop,
        "stop_all" => Action::StopAll,
        "clear_all" => Action::ClearAll,
        "single" => Action::TogglePlayMode,
        "rec_action" => Action::ToggleRecAction,
        _ => return None,
    })
}

/// The actions a footswitch can be given, for the learn menu.
pub fn learnable() -> Vec<Value> {
    let mut v = vec![];
    for t in 0..N_TRACKS {
        for (k, a) in [("rec_play", Action::RecPlay(t)), ("stop_clear", Action::StopClear(t)), ("undo_redo", Action::UndoRedo(t))] {
            v.push(json!({"do": k, "track": t, "label": a.label()}));
        }
    }
    for k in ["undo_redo_last", "all_start_stop", "stop_all", "clear_all"] {
        let a = parse_action(k, 0).unwrap();
        v.push(json!({"do": k, "track": 0, "label": a.label()}));
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(stage: &mut LoopStage, ctx: &mut Ctx, blocks: usize, input: f32) -> f32 {
        let mut peak = 0.0f32;
        for _ in 0..blocks {
            let mut l = vec![input; 256];
            let mut r = vec![input; 256];
            stage.process(&mut l, &mut r, ctx);
            ctx.beat += 256.0 * ctx.tempo / 60.0 / ctx.sr as f64;
            peak = peak.max(l.iter().fold(0.0f32, |m, v| m.max(v.abs())));
        }
        peak
    }

    #[test]
    fn records_and_plays_a_loop_on_the_studio_clock() {
        let sr = 48000.0;
        let cfg = LoopCfg { monitor: false, quantize: Quantize::Measure, ..Default::default() };
        let (mut st, mut remote) = new(sr, 512, &cfg);
        let mut ctx = Ctx::new(sr, 120.0);
        run(&mut st, &mut ctx, 4, 0.0);
        remote.action(Action::RecPlay(0));
        // at 120 BPM a measure is 2 s: the press waits for the next measure, then records one
        let block_s = 256.0 / sr;
        let measure = (2.0 / block_s) as usize;
        run(&mut st, &mut ctx, measure + 10, 0.5);
        remote.poll();
        assert_eq!(remote.snap.states[0], TState::Recording, "recording after the first measure");
        remote.action(Action::RecPlay(0)); // end the recording at the next measure (then dub)
        run(&mut st, &mut ctx, measure + 10, 0.5);
        remote.poll();
        remote.action(Action::RecPlay(0)); // dub → play
        run(&mut st, &mut ctx, measure + 10, 0.5);
        // silence in: what comes out is the loop
        let out = run(&mut st, &mut ctx, measure, 0.0);
        remote.poll();
        assert!(remote.snap.has_loop[0], "track 1 has a loop");
        assert_eq!(remote.snap.states[0], TState::Playing);
        assert!(out > 0.2, "the loop plays back ({out})");
    }

    #[test]
    fn the_editor_gets_a_loop_and_puts_an_edit_back() {
        let sr = 48000.0;
        let cfg = LoopCfg { monitor: false, quantize: Quantize::Off, ..Default::default() };
        let (mut st, mut remote) = new(sr, 512, &cfg);
        let mut ctx = Ctx::new(sr, 120.0);
        run(&mut st, &mut ctx, 8, 0.0);
        remote.poll();
        remote.action(Action::RecPlay(0));
        run(&mut st, &mut ctx, 200, 0.4);
        remote.action(Action::RecPlay(0)); // dub
        run(&mut st, &mut ctx, 4, 0.0);
        remote.action(Action::RecPlay(0)); // play
        let mut got = None;
        for _ in 0..300 {
            run(&mut st, &mut ctx, 2, 0.0);
            remote.poll();
            if let Some(x) = remote.audio(0) {
                got = Some(x);
                break;
            }
        }
        let (audio, beats) = got.expect("the loop's audio reaches the editor");
        let n = audio.len() / 2;
        assert!(n > 40_000 && audio[n] > 0.3, "{n} frames");
        assert_eq!(remote.snap.states[0], TState::Playing);
        // keep the first half: the track gets shorter, keeps playing, and the editor sees it at once
        let half = crate::wavedit::apply(&audio, crate::wavedit::Op::Trim, 0, n / 2, None).unwrap().audio.unwrap();
        remote.replace(0, half, beats / 2.0);
        assert_eq!(remote.audio(0).unwrap().0.len() / 2, n / 2);
        for _ in 0..20 {
            run(&mut st, &mut ctx, 2, 0.0);
            remote.poll();
        }
        assert_eq!(remote.snap.len[0], n / 2);
        assert_eq!(remote.snap.states[0], TState::Playing, "an edit doesn't stop the loop");
        assert!(remote.audio(0).is_some(), "the editor can keep going");
    }

    #[test]
    fn loops_are_saved_and_loaded_back() {
        let sr = 48000.0;
        let dir = std::env::temp_dir().join(format!("studio-loops-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let cfg = LoopCfg { monitor: false, quantize: Quantize::Off, ..Default::default() };
        let (mut st, mut remote) = with_dir(sr, 512, &cfg, Some(dir.clone()));
        let mut ctx = Ctx::new(sr, 120.0);
        run(&mut st, &mut ctx, 8, 0.0);
        remote.poll();
        // record about 1.7 s (more than two chunks), then play
        remote.action(Action::RecPlay(1));
        run(&mut st, &mut ctx, 320, 0.4);
        remote.action(Action::RecPlay(1)); // end the recording: dub
        run(&mut st, &mut ctx, 40, 0.0);
        remote.action(Action::RecPlay(1)); // play
        // keep polling while it plays, as the web server does
        for _ in 0..200 {
            run(&mut st, &mut ctx, 4, 0.0);
            remote.poll();
            std::thread::sleep(std::time::Duration::from_millis(10)); // the disk
            if remote.all_saved() && remote.snap.has_loop[1] {
                break;
            }
        }
        assert!(remote.all_saved(), "saved");
        std::thread::sleep(std::time::Duration::from_millis(300)); // the writer thread
        let wav = dir.join("track2.wav");
        assert!(wav.exists());
        let len = remote.snap.len[1];
        // an overdub is saved too
        let before = std::fs::metadata(&wav).unwrap().modified().unwrap();
        let saved_version = remote.snap.version[1];
        std::thread::sleep(std::time::Duration::from_millis(20));
        remote.action(Action::RecPlay(1)); // playing → dub
        run(&mut st, &mut ctx, 60, 0.2);
        remote.action(Action::RecPlay(1)); // dub → play
        for _ in 0..200 {
            run(&mut st, &mut ctx, 4, 0.0);
            remote.poll();
            std::thread::sleep(std::time::Duration::from_millis(10)); // the disk
            if remote.all_saved() && remote.snap.version[1] != saved_version {
                break;
            }
        }
        assert_ne!(remote.snap.version[1], saved_version, "the dub counts as a change");
        assert!(remote.all_saved());
        std::thread::sleep(std::time::Duration::from_millis(300));
        assert!(std::fs::metadata(&wav).unwrap().modified().unwrap() > before, "written again after the dub");
        // a new studio loads it back
        let (mut st2, mut r2) = with_dir(sr, 512, &cfg, Some(dir.clone()));
        run(&mut st2, &mut ctx, 20, 0.0);
        r2.poll();
        assert!(r2.snap.has_loop[1], "loaded");
        assert_eq!(r2.snap.len[1], len);
        assert_eq!(r2.snap.states[1], TState::Stopped);
        // clearing deletes the file
        r2.action(Action::Clear(1));
        for _ in 0..20 {
            run(&mut st2, &mut ctx, 4, 0.0);
            r2.poll();
        }
        assert!(!wav.exists(), "cleared");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn footswitch_cc_presses_rec() {
        let sr = 48000.0;
        let cfg = LoopCfg { quantize: Quantize::Off, footswitches: vec![(80, Action::RecPlay(2))], ..Default::default() };
        let (mut st, mut remote) = new(sr, 512, &cfg);
        let mut ctx = Ctx::new(sr, 120.0);
        run(&mut st, &mut ctx, 2, 0.0);
        st.midi(&[0xB0, 80, 0]); // a release does nothing
        st.midi(&[0xB0, 80, 127]);
        run(&mut st, &mut ctx, 200, 0.3);
        let pressed = remote.poll();
        assert_eq!(pressed, Some(Action::RecPlay(2)));
        assert_eq!(remote.snap.states[2], TState::Recording);
    }
}

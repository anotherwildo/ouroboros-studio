//! Loop tracks: six Ouroboros tracks in every room, after its pedalboard.
//!
//! Each room's looper runs on the audio thread as the room's stage
//! ([`board::RoomStage`]) and follows the studio's clock, so loops in every room
//! stay in time with each other. MIDI footswitches are handled right there on
//! the audio thread, so a press lands exactly where it was played.
//!
//! The control side ([`LoopRemote`]) sends actions and settings over a lock-free
//! queue and reads back a small snapshot about 30 times a second.

use crate::board::RoomStage;
use crate::pedal::Ctx;
use ouroboros_pedals::engine::looper::{Action, Config, ExtClock, Looper, Pool, TState, N_TRACKS};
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
    map: Box<CcMap>,
    pressed: Option<Action>,
    since: f32,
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
    pub snap: LoopSnap,
}

/// Make a room's looper: the stage for the audio thread, and the studio's handle.
pub fn new(sr: f32, max_block: usize, cfg: &LoopCfg) -> (Box<LoopStage>, LoopRemote) {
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
    let stage = Box::new(LoopStage { looper, rx: crx, tx: stx, back: btx, map: Box::new(cfg.cc_map()), pressed: None, since: 0.0 });
    (stage, LoopRemote { tx: ctx, rx: srx, back: brx, snap: LoopSnap { beats_per_measure: 4, ..Default::default() } })
}

impl LoopRemote {
    fn send(&mut self, c: LoopCmd) {
        let _ = self.tx.push(c);
    }
    pub fn action(&mut self, a: Action) {
        self.send(LoopCmd::Action(a));
    }
    pub fn level(&mut self, t: usize, v: f32) {
        self.send(LoopCmd::Level(t, v));
    }
    pub fn pan(&mut self, t: usize, v: f32) {
        self.send(LoopCmd::Pan(t, v));
    }
    pub fn configure(&mut self, cfg: &LoopCfg) {
        self.send(LoopCmd::Config(Box::new(cfg.config())));
        self.send(LoopCmd::Map(Box::new(cfg.cc_map())));
    }

    /// Read the newest snapshot. Returns the footswitch action pressed since last time, if any.
    pub fn poll(&mut self) -> Option<Action> {
        while self.back.pop().is_ok() {}
        let mut pressed = None;
        while let Ok(s) = self.rx.pop() {
            pressed = s.pressed.or(pressed);
            self.snap = s;
        }
        pressed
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

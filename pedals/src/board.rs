//! The audio side of the studio: rooms, each with a pedalboard, run on the
//! real-time thread. The control thread changes it only through `Cmd`s on a
//! lock-free queue and gets readings back as `Msg`s; anything removed goes back
//! as `Trash` so it's freed off the audio thread. The same `Engine` runs inside
//! the CLAP/VST3 plugin with one room.

use crate::clock::Clock;
use crate::dsp::Smooth;
use crate::pedal::{Ctx, Inserts, ParamSpec, Pedal, Reading};
use rtrb::{Consumer, Producer, RingBuffer};

pub const MAX_SLOTS: usize = 64;
/// Expression pedals the studio can have.
pub const PEDALS: usize = 4;
/// Control sources: 0 is the first expression pedal, 1–8 are macros (the
/// plugin's automatable knobs), and 9 on are the other expression pedals.
pub const SOURCES: usize = 9 + PEDALS - 1;

/// The control source of expression pedal `k` (0-based).
pub fn pedal_source(k: usize) -> usize {
    if k == 0 {
        0
    } else {
        (8 + k).min(SOURCES - 1)
    }
}
pub const MAX_ROOMS: usize = 16;
/// Interface inputs a room can take (the backends open this many).
pub const HW_INPUTS: usize = 16;
/// Interface outputs (the master goes to a pair of them, rooms can go straight out).
pub const OUTPUTS: usize = 16;
/// Jam partners, each a stereo input.
pub const JAM_SLOTS: usize = 8;
/// The longest block the direct outputs hold (the backends' MAX_BLOCK).
pub const DIRECT_LEN: usize = 8192;

pub struct Slot {
    pub id: u32,
    on: bool,
    fade: f32,
    pedal: Box<dyn Pedal>,
    dry: [Vec<f32>; 2],
}

impl Slot {
    pub fn new(id: u32, on: bool, pedal: Box<dyn Pedal>, max_block: usize) -> Box<Self> {
        Box::new(Self { id, on, fade: if on { 1.0 } else { 0.0 }, pedal, dry: [vec![0.0; max_block], vec![0.0; max_block]] })
    }
    pub fn pedal_mut(&mut self) -> &mut dyn Pedal {
        self.pedal.as_mut()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind", content = "input", rename_all = "snake_case")]
pub enum InputSel {
    /// One interface input, copied to both sides.
    Mono(usize),
    /// Two inputs starting here (1+2, 3+4).
    Stereo(usize),
    /// No input (a drum room fed internally, later).
    None,
    /// A jam partner (stereo), by slot.
    Jam(usize),
}

/// Where a room's sound goes.
#[derive(Clone, Copy, Debug, PartialEq, Default, serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind", content = "output", rename_all = "snake_case")]
pub enum OutputSel {
    /// Into the master mix (and the master's output pair).
    #[default]
    Master,
    /// Straight to one interface output (left and right summed).
    Mono(usize),
    /// Straight to two interface outputs starting here.
    Stereo(usize),
}

/// The jam, as the audio thread sees it: each partner's sound comes in, the
/// studio's master mix goes out.
pub trait JamIo: Send {
    fn partner(&mut self, slot: usize, l: &mut [f32], r: &mut [f32]);
    fn send(&mut self, l: &[f32], r: &[f32], sr: f32);
}

/// Something that runs after a room's pedals: Ouroboros Studio puts its loop
/// tracks here. It also sees every MIDI message, on the audio thread.
pub trait RoomStage: Send {
    fn process(&mut self, l: &mut [f32], r: &mut [f32], ctx: &Ctx);
    fn midi(&mut self, _m: &[u8]) {}
}

pub struct Room {
    pub id: u32,
    slots: Vec<Box<Slot>>,
    /// The acoustic space, after the pedals (switched and set like a pedal).
    space: Option<Box<Slot>>,
    stage: Option<Box<dyn RoomStage>>,
    input: InputSel,
    output: OutputSel,
    level: Smooth,
    pan: f32,
    mute: bool,
    buf: [Vec<f32>; 2],
    peak_in: f32,
    peak_out: f32,
}

impl Room {
    /// A slot by id: one of the pedals, or the space.
    fn slot_mut(&mut self, id: u32) -> Option<&mut Box<Slot>> {
        if let Some(s) = self.space.as_mut().filter(|s| s.id == id) {
            return Some(s);
        }
        self.slots.iter_mut().find(|s| s.id == id)
    }

    pub fn new(id: u32, input: InputSel, sr: f32, max_block: usize) -> Box<Self> {
        Box::new(Self {
            id,
            slots: Vec::with_capacity(MAX_SLOTS),
            space: None,
            stage: None,
            input,
            output: OutputSel::Master,
            level: Smooth::new(1.0, sr),
            pan: 0.0,
            mute: false,
            buf: [vec![0.0; max_block], vec![0.0; max_block]],
            peak_in: 0.0,
            peak_out: 0.0,
        })
    }
}

#[derive(Clone, Debug)]
pub struct ExprAssign {
    /// 0 = the expression pedal, 1–8 = a macro.
    pub src: usize,
    pub room: u32,
    pub slot: u32,
    pub param: usize,
    /// Heel and toe, as 0..1 of the control's range.
    pub heel: f32,
    pub toe: f32,
    pub spec: ParamSpec,
    last: f32,
}

impl ExprAssign {
    pub fn new(room: u32, slot: u32, param: usize, heel: f32, toe: f32, spec: ParamSpec) -> Self {
        Self { src: 0, room, slot, param, heel, toe, spec, last: f32::NAN }
    }

    /// The same, driven by macro `src` (1–8) instead of the expression pedal.
    pub fn from_source(mut self, src: usize) -> Self {
        self.src = src.min(SOURCES - 1);
        self
    }
}

/// Run one slot: skip it when bypassed, crossfade while it switches so it never clicks.
fn run_slot(slot: &mut Slot, bl: &mut [f32], br: &mut [f32], ctx: &Ctx, n: usize, fade_step: f32) {
    let target = if slot.on { 1.0 } else { 0.0 };
    if slot.fade == 0.0 && target == 0.0 {
        return; // fully bypassed: skip it
    }
    if slot.fade == 1.0 && target == 1.0 {
        slot.pedal.process(bl, br, ctx);
        return;
    }
    slot.dry[0][..n].copy_from_slice(bl);
    slot.dry[1][..n].copy_from_slice(br);
    slot.pedal.process(bl, br, ctx);
    let start = slot.fade;
    let end = if target > start { (start + fade_step).min(1.0) } else { (start - fade_step).max(0.0) };
    for i in 0..n {
        let w = start + (end - start) * (i as f32 / n as f32);
        bl[i] = slot.dry[0][i] * (1.0 - w) + bl[i] * w;
        br[i] = slot.dry[1][i] * (1.0 - w) + br[i] * w;
    }
    slot.fade = end;
    if slot.fade == 0.0 {
        slot.pedal.reset();
    }
}

#[derive(Clone, Copy, Debug)]
pub struct SwitchAssign {
    pub cc: u8,
    pub room: u32,
    pub slot: u32,
}

pub enum Cmd {
    AddRoom(Box<Room>),
    RemoveRoom(u32),
    RoomCfg { room: u32, input: InputSel, output: OutputSel, level: f32, pan: f32, mute: bool },
    /// The first of the two interface outputs the master goes to.
    MasterOut(usize),
    /// Join (Some) or leave (None) a jam.
    Jam(Option<Box<dyn JamIo>>),
    Insert { room: u32, at: usize, slot: Box<Slot> },
    Remove { room: u32, id: u32 },
    /// Swap a slot's pedal for a new one (a different capture, IR or plugin), keeping its place.
    Replace { room: u32, slot: Box<Slot> },
    Move { room: u32, id: u32, to: usize },
    SetOn { room: u32, id: u32, on: bool },
    Set { room: u32, id: u32, index: usize, value: f32 },
    ReplaceBoard { room: u32, slots: Box<Vec<Box<Slot>>> },
    Expr(Box<Vec<ExprAssign>>),
    /// The first expression pedal's CC.
    ExprCc(Option<u8>),
    /// The first expression pedal's position.
    ExprValue(f32),
    /// Expression pedal k's CC.
    PedalCc(usize, Option<u8>),
    /// A macro (1–8) or the expression pedal (0) moved.
    Source(usize, f32),
    Switches(Box<Vec<SwitchAssign>>),
    Tempo(f64),
    /// MIDI clock out: Start on the next bar, or Stop.
    ClockRun(bool),
    /// Take the tempo from incoming MIDI clock.
    Follow(bool),
    /// A footswitch CC that taps the tempo.
    TapCc(Option<u8>),
    Master(f32),
    /// A room's acoustic space (or none).
    Space { room: u32, slot: Option<Box<Slot>> },
    /// What runs after a room's pedals (its loop tracks), or none.
    Stage { room: u32, stage: Option<Box<dyn RoomStage>> },
    /// A MIDI message from the page (the on-screen keyboard, the composer).
    Midi([u8; 3]),
    /// The composer's song, flattened for playing.
    Song(Box<crate::seq::SeqSong>),
    /// Play or stop, optionally from a beat.
    Transport { play: bool, from: Option<f64> },
    /// Record what comes in while playing; click a metronome.
    SeqOpts { recording: bool, metronome: bool },
}

pub enum Msg {
    Reading { room: u32, id: u32, reading: Reading },
    Meter { room: u32, input: f32, output: f32 },
    Master { left: f32, right: f32 },
    /// A control moved by the expression pedal.
    Param { room: u32, id: u32, index: usize, value: f32 },
    /// A pedal switched by a MIDI footswitch.
    On { room: u32, id: u32, on: bool },
    /// Any CC that came in (for MIDI learn).
    Cc { channel: u8, cc: u8, value: u8 },
    /// Expression pedal k moved.
    Expr(usize, f32),
    /// The tempo changed here (a tapped footswitch, or following MIDI clock).
    Tempo(f64),
    /// A note played while the composer records: where (beats) and what.
    Rec { beat: f64, msg: [u8; 3] },
    /// The composer's transport: playing, and the position in beats.
    Seq { playing: bool, pos: f64 },
}

pub enum Trash {
    Slot(Box<Slot>),
    Room(Box<Room>),
    Board(Box<Vec<Box<Slot>>>),
    Expr(Box<Vec<ExprAssign>>),
    Switches(Box<Vec<SwitchAssign>>),
    Stage(Box<dyn RoomStage>),
    Jam(Box<dyn JamIo>),
    Song(Box<crate::seq::SeqSong>),
}

/// The control thread's end of the engine.
pub struct Remote {
    pub tx: Producer<Cmd>,
    pub rx: Consumer<Msg>,
    pub trash: Consumer<Trash>,
}

impl Remote {
    pub fn send(&mut self, c: Cmd) {
        // The queue is large; if the audio thread has stalled, drop the command rather than block.
        if self.tx.push(c).is_err() {
            eprintln!("audio command queue is full");
        }
    }
    /// Free whatever the audio thread handed back.
    pub fn empty_trash(&mut self) {
        while self.trash.pop().is_ok() {}
    }
}

pub struct Engine {
    pub sr: f32,
    pub max_block: usize,
    rooms: Vec<Box<Room>>,
    rx: Consumer<Cmd>,
    tx: Producer<Msg>,
    trash: Producer<Trash>,
    expr: Box<Vec<ExprAssign>>,
    pedal_ccs: [Option<u8>; PEDALS],
    pedal_sent: [f32; PEDALS],
    sources: [f32; SOURCES],
    expr_dirty: bool,
    switches: Box<Vec<SwitchAssign>>,
    clock: Clock,
    tempo_reported: f64,
    master: Smooth,
    since_report: usize,
    peak_master: [f32; 2],
    master_out: usize,
    /// rooms sent straight to an output, per output
    direct: Vec<Vec<f32>>,
    jam: Option<Box<dyn JamIo>>,
    /// each jam partner's sound this block (left, right per slot)
    jam_in: Vec<Vec<f32>>,
    /// what goes out to the jam: the master mix minus the jam partners' own
    /// rooms (they hear each other from the server, and themselves never)
    jam_send: [Vec<f32>; 2],
    /// The composer's sequencer, and its metronome's sound this block.
    seq: crate::seq::Sequencer,
    click: Vec<f32>,
    /// Notes the sequencer sent to MIDI outputs during the last `process` call:
    /// (sample offset, output, message).
    seq_out: Vec<(u32, u8, [u8; 3])>,
    seq_reported: (bool, f64),
}

impl Engine {
    /// Sequencer notes for the MIDI outputs from the last `process` call.
    pub fn seq_out(&self) -> &[(u32, u8, [u8; 3])] {
        &self.seq_out
    }

    /// Output `ch` this block: the rooms sent straight there (add the master
    /// on top for [`Engine::master_out`] and the one after it).
    pub fn direct(&self, ch: usize) -> &[f32] {
        self.direct.get(ch).map(|v| v.as_slice()).unwrap_or(&[])
    }

    /// The first of the two outputs the master goes to.
    pub fn master_out(&self) -> usize {
        self.master_out
    }

    pub fn new(sr: f32, max_block: usize) -> (Self, Remote) {
        let (ctx, crx) = RingBuffer::new(1024);
        let (mtx, mrx) = RingBuffer::new(8192);
        let (ttx, trx) = RingBuffer::new(1024);
        let e = Self {
            sr,
            max_block,
            rooms: Vec::with_capacity(MAX_ROOMS),
            rx: crx,
            tx: mtx,
            trash: ttx,
            expr: Box::new(Vec::new()),
            pedal_ccs: [Some(11), None, None, None],
            pedal_sent: [-1.0; PEDALS],
            sources: [0.0; SOURCES],
            expr_dirty: false,
            switches: Box::new(Vec::new()),
            clock: Clock::new(sr as f64),
            tempo_reported: 120.0,
            master: Smooth::new(1.0, sr),
            since_report: 0,
            peak_master: [0.0; 2],
            master_out: 0,
            direct: (0..OUTPUTS).map(|_| vec![0.0; DIRECT_LEN]).collect(),
            jam: None,
            jam_in: (0..JAM_SLOTS * 2).map(|_| vec![0.0; max_block]).collect(),
            jam_send: [vec![0.0; max_block], vec![0.0; max_block]],
            seq: crate::seq::Sequencer::new(sr),
            click: vec![0.0; max_block],
            seq_out: Vec::with_capacity(4096),
            seq_reported: (false, -1.0),
        };
        (e, Remote { tx: ctx, rx: mrx, trash: trx })
    }

    fn room(&mut self, id: u32) -> Option<&mut Box<Room>> {
        self.rooms.iter_mut().find(|r| r.id == id)
    }

    fn apply(&mut self, c: Cmd) {
        match c {
            Cmd::AddRoom(r) => {
                if self.rooms.len() < MAX_ROOMS {
                    self.rooms.push(r);
                } else {
                    let _ = self.trash.push(Trash::Room(r));
                }
            }
            Cmd::RemoveRoom(id) => {
                if let Some(i) = self.rooms.iter().position(|r| r.id == id) {
                    let r = self.rooms.remove(i);
                    let _ = self.trash.push(Trash::Room(r));
                }
            }
            Cmd::MasterOut(ch) => self.master_out = ch.min(OUTPUTS - 2),
            Cmd::Jam(j) => {
                if let Some(old) = std::mem::replace(&mut self.jam, j) {
                    let _ = self.trash.push(Trash::Jam(old));
                }
            }
            Cmd::RoomCfg { room, input, output, level, pan, mute } => {
                if let Some(r) = self.room(room) {
                    r.input = input;
                    r.output = output;
                    r.level.target = level;
                    r.pan = pan;
                    r.mute = mute;
                }
            }
            Cmd::Insert { room, at, slot } => {
                let mut slot = Some(slot);
                if let Some(r) = self.room(room) {
                    if r.slots.len() < MAX_SLOTS {
                        let at = at.min(r.slots.len());
                        r.slots.insert(at, slot.take().unwrap());
                    }
                }
                if let Some(s) = slot {
                    let _ = self.trash.push(Trash::Slot(s));
                }
            }
            Cmd::Remove { room, id } => {
                let mut out = None;
                if let Some(r) = self.room(room) {
                    if let Some(i) = r.slots.iter().position(|s| s.id == id) {
                        out = Some(r.slots.remove(i));
                    }
                }
                if let Some(s) = out {
                    let _ = self.trash.push(Trash::Slot(s));
                }
            }
            Cmd::Replace { room, slot } => {
                let mut slot = Some(slot);
                let mut old = None;
                if let Some(r) = self.room(room) {
                    let id = slot.as_ref().unwrap().id;
                    if let Some(x) = r.slot_mut(id) {
                        old = Some(std::mem::replace(x, slot.take().unwrap()));
                    }
                }
                for s in [slot, old].into_iter().flatten() {
                    let _ = self.trash.push(Trash::Slot(s));
                }
            }
            Cmd::Move { room, id, to } => {
                if let Some(r) = self.room(room) {
                    if let Some(i) = r.slots.iter().position(|s| s.id == id) {
                        let s = r.slots.remove(i);
                        let to = to.min(r.slots.len());
                        r.slots.insert(to, s);
                    }
                }
            }
            Cmd::SetOn { room, id, on } => {
                if let Some(r) = self.room(room) {
                    if let Some(s) = r.slot_mut(id) {
                        s.on = on;
                    }
                }
            }
            Cmd::Set { room, id, index, value } => {
                if let Some(r) = self.room(room) {
                    if let Some(s) = r.slot_mut(id) {
                        s.pedal.set(index, value);
                    }
                }
            }
            Cmd::Space { room, mut slot } => {
                if let Some(r) = self.room(room) {
                    std::mem::swap(&mut r.space, &mut slot);
                }
                if let Some(s) = slot {
                    let _ = self.trash.push(Trash::Slot(s));
                }
            }
            Cmd::ReplaceBoard { room, mut slots } => {
                if let Some(r) = self.room(room) {
                    std::mem::swap(&mut r.slots, &mut *slots);
                }
                let _ = self.trash.push(Trash::Board(slots));
            }
            Cmd::Expr(mut e) => {
                std::mem::swap(&mut self.expr, &mut e);
                self.expr_dirty = true;
                let _ = self.trash.push(Trash::Expr(e));
            }
            Cmd::ExprCc(cc) => self.pedal_ccs[0] = cc,
            Cmd::PedalCc(k, cc) => {
                if let Some(x) = self.pedal_ccs.get_mut(k) {
                    *x = cc;
                }
            }
            Cmd::ExprValue(v) => self.set_source(0, v),
            Cmd::Source(src, v) => self.set_source(src, v),
            Cmd::Switches(mut s) => {
                std::mem::swap(&mut self.switches, &mut s);
                let _ = self.trash.push(Trash::Switches(s));
            }
            Cmd::Tempo(t) => {
                self.clock.set_tempo(t);
                self.tempo_reported = self.clock.tempo;
            }
            Cmd::ClockRun(on) => {
                if on {
                    self.clock.start()
                } else {
                    self.clock.stop()
                }
            }
            Cmd::Follow(on) => self.clock.follow = on,
            Cmd::TapCc(cc) => self.clock.tap_cc = cc,
            Cmd::Master(v) => self.master.target = v,
            Cmd::Song(song) => {
                let old = self.seq.set_song(song);
                let _ = self.trash.push(Trash::Song(old));
            }
            Cmd::Transport { play, from } => self.seq.transport(play, from),
            Cmd::SeqOpts { recording, metronome } => {
                self.seq.recording = recording;
                self.seq.metronome = metronome;
            }
            Cmd::Midi(m) => {
                let n = if m[0] & 0xF0 == 0xC0 || m[0] & 0xF0 == 0xD0 { 2 } else { 3 };
                self.midi(&m[..n]);
            }
            Cmd::Stage { room, mut stage } => {
                if let Some(r) = self.room(room) {
                    std::mem::swap(&mut r.stage, &mut stage);
                }
                if let Some(s) = stage {
                    let _ = self.trash.push(Trash::Stage(s));
                }
            }
        }
    }

    /// A note (or bend, controller) for the instruments on the boards, `at` samples into the block.
    fn deliver(&mut self, m: &[u8], at: u32) {
        for r in self.rooms.iter_mut() {
            for s in r.slots.iter_mut() {
                s.pedal.midi_at(m, at);
            }
        }
    }

    fn midi(&mut self, m: &[u8]) {
        self.clock.midi(m);
        let voice = !m.is_empty() && (0x80..0xF0).contains(&m[0]);
        // recording: notes and the sustain pedal, where the song is now
        if voice && self.seq.recording && self.seq.playing && m.len() >= 3 && matches!(m[0] & 0xF0, 0x80 | 0x90 | 0xB0) {
            let _ = self.tx.push(Msg::Rec { beat: self.seq.pos, msg: [m[0], m[1], m[2]] });
        }
        for r in self.rooms.iter_mut() {
            if let Some(st) = r.stage.as_mut() {
                st.midi(m);
            }
        }
        // notes, bends and controllers go to instruments on the boards
        if voice {
            self.deliver(m, 0);
        }
        if m.len() < 3 || m[0] & 0xF0 != 0xB0 {
            return;
        }
        let (ch, cc, val) = (m[0] & 0x0F, m[1], m[2]);
        let _ = self.tx.push(Msg::Cc { channel: ch, cc, value: val });
        for k in 0..PEDALS {
            if Some(cc) == self.pedal_ccs[k] {
                self.set_source(pedal_source(k), val as f32 / 127.0);
            }
        }
        for i in 0..self.switches.len() {
            let sw = self.switches[i];
            if sw.cc == cc {
                let on = val >= 64;
                if let Some(r) = self.rooms.iter_mut().find(|r| r.id == sw.room) {
                    if let Some(s) = r.slot_mut(sw.slot) {
                        s.on = on;
                        let _ = self.tx.push(Msg::On { room: sw.room, id: sw.slot, on });
                    }
                }
            }
        }
    }

    /// Move the expression pedal (0) or a macro (1–8), 0..1. For hosts that own
    /// the engine directly (the plugin reads its DAW parameters each block).
    pub fn set_source(&mut self, src: usize, v: f32) {
        let v = v.clamp(0.0, 1.0);
        if let Some(s) = self.sources.get_mut(src) {
            if *s != v {
                *s = v;
                self.expr_dirty = true;
            }
        }
    }

    /// The tempo the delays and modulation sync to.
    pub fn set_tempo(&mut self, bpm: f64) {
        self.clock.set_tempo(bpm);
    }

    pub fn tempo(&self) -> f64 {
        self.clock.tempo
    }

    /// MIDI clock to send for the last `process` call: (sample offset, status byte).
    pub fn clock_events(&self) -> &[(u32, u8)] {
        &self.clock.events
    }

    fn run_expression(&mut self) {
        if !self.expr_dirty {
            return;
        }
        self.expr_dirty = false;
        for k in 0..PEDALS {
            let v = self.sources[pedal_source(k)];
            if v != self.pedal_sent[k] {
                self.pedal_sent[k] = v;
                let _ = self.tx.push(Msg::Expr(k, v));
            }
        }
        for a in self.expr.iter_mut() {
            let e = self.sources[a.src];
            let v = a.spec.from_unit(a.heel + (a.toe - a.heel) * e);
            if v == a.last {
                continue;
            }
            a.last = v;
            if let Some(r) = self.rooms.iter_mut().find(|r| r.id == a.room) {
                if let Some(s) = r.slot_mut(a.slot) {
                    s.pedal.set(a.param, v);
                    let _ = self.tx.push(Msg::Param { room: a.room, id: a.slot, index: a.param, value: v });
                }
            }
        }
    }

    /// Process one block. `inputs` are the interface inputs; MIDI messages are
    /// raw bytes. A block longer than the engine's `max_block` is processed in pieces.
    pub fn process<'a>(&mut self, inputs: &[&[f32]], out_l: &mut [f32], out_r: &mut [f32], midi: impl Iterator<Item = &'a [u8]>, inserts: *mut Inserts) {
        let total = out_l.len().min(out_r.len());
        for d in self.direct.iter_mut() {
            let k = total.min(d.len());
            d[..k].fill(0.0);
        }
        self.clock.begin();
        self.seq.begin();
        self.seq_out.clear();
        if total <= self.max_block {
            return self.process_block(inputs, out_l, out_r, midi, inserts, 0);
        }
        let mut midi = Some(midi);
        let mut start = 0;
        while start < total {
            let n = (total - start).min(self.max_block);
            let mut parts: [&[f32]; HW_INPUTS] = [&[]; HW_INPUTS];
            for (k, x) in inputs.iter().take(HW_INPUTS).enumerate() {
                parts[k] = &x[start.min(x.len())..(start + n).min(x.len())];
            }
            let ins = &parts[..inputs.len().min(HW_INPUTS)];
            let (l, r) = (&mut out_l[start..start + n], &mut out_r[start..start + n]);
            match midi.take() {
                Some(m) => self.process_block(ins, l, r, m, inserts, start as u32),
                None => self.process_block(ins, l, r, std::iter::empty(), inserts, start as u32),
            }
            start += n;
        }
    }

    fn process_block<'a>(&mut self, inputs: &[&[f32]], out_l: &mut [f32], out_r: &mut [f32], midi: impl Iterator<Item = &'a [u8]>, inserts: *mut Inserts, off: u32) {
        while let Ok(c) = self.rx.pop() {
            self.apply(c);
        }
        for m in midi {
            self.midi(m);
        }
        self.run_expression();
        let n = out_l.len().min(self.max_block);
        // the composer: notes to the boards' instruments (on the sample) and to MIDI outs
        let first = self.seq.events.len();
        self.click[..n].fill(0.0);
        self.seq.run(n, self.clock.tempo, off, &mut self.click[..n]);
        for k in first..self.seq.events.len() {
            let e = self.seq.events[k];
            match e.dest {
                crate::seq::SeqDest::Studio { .. } => self.deliver(&e.msg, e.offset.saturating_sub(off)),
                crate::seq::SeqDest::Out { port, .. } => {
                    if self.seq_out.len() < self.seq_out.capacity() {
                        self.seq_out.push((e.offset, port, e.msg));
                    }
                }
            }
        }
        out_l[..n].fill(0.0);
        out_r[..n].fill(0.0);
        if !inserts.is_null() {
            // outboard pedals add into the sends, so start each block silent
            let io = unsafe { &mut *inserts };
            io.used = [false; crate::pedal::INSERTS];
            for k in 0..crate::pedal::INSERTS {
                io.send[k][0][..n].fill(0.0);
                io.send[k][1][..n].fill(0.0);
            }
        }
        // each jam partner's sound for this block
        if let Some(j) = self.jam.as_mut() {
            for k in 0..JAM_SLOTS {
                let (a, b) = self.jam_in.split_at_mut(2 * k + 1);
                j.partner(k, &mut a[2 * k][..n], &mut b[0][..n]);
            }
        }
        let sending = self.jam.is_some();
        if sending {
            self.jam_send[0][..n].fill(0.0);
            self.jam_send[1][..n].fill(0.0);
        }
        let off = off as usize;
        let ctx = Ctx { sr: self.sr, tempo: self.clock.tempo, beat: self.clock.beat, inserts };
        let fade_step = n as f32 / (0.006 * self.sr);
        for room in self.rooms.iter_mut() {
            if room.buf[0].len() < n || room.slots.iter().chain(room.space.iter()).any(|s| s.dry[0].len() < n) {
                continue; // built for smaller blocks than the host sends: stay silent, never crash
            }
            let [bl, br] = &mut room.buf;
            let (bl, br) = (&mut bl[..n], &mut br[..n]);
            let get = |i: usize| inputs.get(i).filter(|b| b.len() >= n).map(|b| &b[..n]);
            match room.input {
                InputSel::Mono(i) => match get(i) {
                    Some(x) => {
                        bl.copy_from_slice(x);
                        br.copy_from_slice(x);
                    }
                    None => {
                        bl.fill(0.0);
                        br.fill(0.0);
                    }
                },
                InputSel::Stereo(i) => match (get(i), get(i + 1)) {
                    (Some(a), Some(b)) => {
                        bl.copy_from_slice(a);
                        br.copy_from_slice(b);
                    }
                    (Some(a), None) => {
                        bl.copy_from_slice(a);
                        br.copy_from_slice(a);
                    }
                    _ => {
                        bl.fill(0.0);
                        br.fill(0.0);
                    }
                },
                InputSel::Jam(k) if self.jam.is_some() && k < JAM_SLOTS => {
                    bl.copy_from_slice(&self.jam_in[2 * k][..n]);
                    br.copy_from_slice(&self.jam_in[2 * k + 1][..n]);
                }
                InputSel::None | InputSel::Jam(_) => {
                    bl.fill(0.0);
                    br.fill(0.0);
                }
            }
            room.peak_in = room.peak_in.max(bl.iter().chain(br.iter()).fold(0.0f32, |m, v| m.max(v.abs())));
            for slot in room.slots.iter_mut().chain(room.space.as_mut()) {
                run_slot(slot, bl, br, &ctx, n, fade_step);
            }
            if let Some(st) = room.stage.as_mut() {
                st.process(bl, br, &ctx);
            }
            let pan = room.pan.clamp(-1.0, 1.0);
            let (pl, pr) = ((1.0 - pan).min(1.0), (1.0 + pan).min(1.0));
            let mut peak: f32 = 0.0;
            // straight out: the outputs it goes to (they're cleared once per call)
            let (dl, dr) = match room.output {
                OutputSel::Master => (usize::MAX, usize::MAX),
                OutputSel::Mono(c) => (c, c),
                OutputSel::Stereo(c) => (c, c + 1),
            };
            let direct = off + n <= DIRECT_LEN && dl < OUTPUTS && dr < OUTPUTS;
            let to_jam = sending && !matches!(room.input, InputSel::Jam(_));
            for i in 0..n {
                let g = room.level.next() * if room.mute { 0.0 } else { 1.0 };
                let (a, b) = (bl[i] * g * pl, br[i] * g * pr);
                peak = peak.max(a.abs()).max(b.abs());
                match room.output {
                    OutputSel::Master => {
                        out_l[i] += a;
                        out_r[i] += b;
                        if to_jam {
                            self.jam_send[0][i] += a;
                            self.jam_send[1][i] += b;
                        }
                    }
                    OutputSel::Mono(_) if direct => self.direct[dl][off + i] += (a + b) * 0.5,
                    OutputSel::Stereo(_) if direct => {
                        self.direct[dl][off + i] += a;
                        self.direct[dr][off + i] += b;
                    }
                    _ => {}
                }
            }
            room.peak_out = room.peak_out.max(peak);
        }
        for i in 0..n {
            let g = self.master.next();
            out_l[i] *= g;
            out_r[i] *= g;
            // the metronome is for you, not the jam
            out_l[i] += self.click[i];
            out_r[i] += self.click[i];
            if sending {
                self.jam_send[0][i] *= g;
                self.jam_send[1][i] *= g;
            }
            self.peak_master[0] = self.peak_master[0].max(out_l[i].abs());
            self.peak_master[1] = self.peak_master[1].max(out_r[i].abs());
        }
        // the master mix, minus the partners' own rooms, goes to the jam
        if let Some(j) = self.jam.as_mut() {
            j.send(&self.jam_send[0][..n], &self.jam_send[1][..n], self.sr);
        }
        self.clock.advance(n, off as u32);
        self.since_report += n;
        if self.since_report as f32 > self.sr / 30.0 {
            self.since_report = 0;
            for room in self.rooms.iter_mut() {
                let _ = self.tx.push(Msg::Meter { room: room.id, input: room.peak_in, output: room.peak_out });
                room.peak_in = 0.0;
                room.peak_out = 0.0;
                for s in room.slots.iter().chain(room.space.iter()) {
                    let _ = self.tx.push(Msg::Reading { room: room.id, id: s.id, reading: s.pedal.reading() });
                }
            }
            let _ = self.tx.push(Msg::Master { left: self.peak_master[0], right: self.peak_master[1] });
            if self.seq.playing || self.seq_reported.0 {
                let _ = self.tx.push(Msg::Seq { playing: self.seq.playing, pos: self.seq.pos });
                self.seq_reported = (self.seq.playing, self.seq.pos);
            }
            // a tapped or followed tempo: tell the control side (not every tiny change)
            if self.clock.tempo_changed && (self.clock.tempo - self.tempo_reported).abs() >= 0.05 {
                self.clock.tempo_changed = false;
                self.tempo_reported = self.clock.tempo;
                let _ = self.tx.push(Msg::Tempo(self.clock.tempo));
            }
            self.peak_master = [0.0; 2];
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::builtin::{Overdrive, Volume};

    struct FakeJam;
    impl JamIo for FakeJam {
        fn partner(&mut self, slot: usize, l: &mut [f32], r: &mut [f32]) {
            l.fill(0.1 * (slot + 1) as f32);
            r.fill(-0.1 * (slot + 1) as f32);
        }
        fn send(&mut self, _l: &[f32], _r: &[f32], _sr: f32) {}
    }

    #[test]
    fn rooms_go_straight_out_and_take_jam_partners() {
        let sr = 48000.0;
        let (mut e, mut remote) = Engine::new(sr, 256);
        remote.send(Cmd::AddRoom(Room::new(1, InputSel::Mono(0), sr, 256)));
        remote.send(Cmd::AddRoom(Room::new(2, InputSel::Jam(2), sr, 256)));
        remote.send(Cmd::RoomCfg { room: 1, input: InputSel::Mono(5), output: OutputSel::Stereo(4), level: 1.0, pan: 0.0, mute: false });
        remote.send(Cmd::Jam(Some(Box::new(FakeJam))));
        remote.send(Cmd::MasterOut(2));
        let mut ins: Vec<Vec<f32>> = (0..HW_INPUTS).map(|_| vec![0.0; 256]).collect();
        ins[5].fill(0.5);
        let refs: Vec<&[f32]> = ins.iter().map(|v| v.as_slice()).collect();
        let (mut l, mut r) = (vec![0.0; 256], vec![0.0; 256]);
        for _ in 0..20 {
            e.process(&refs, &mut l, &mut r, std::iter::empty(), std::ptr::null_mut());
        }
        // room 1: input 6, straight to outputs 5/6, not in the master
        assert!((e.direct(4)[100] - 0.5).abs() < 1e-3 && (e.direct(5)[100] - 0.5).abs() < 1e-3);
        // room 2: jam partner 3 in the master (which goes to outputs 3/4)
        assert!((l[100] - 0.3).abs() < 1e-3 && (r[100] + 0.3).abs() < 1e-3, "{} {}", l[100], r[100]);
        assert_eq!(e.master_out(), 2);
        // a partner input with no jam is silent
        remote.send(Cmd::Jam(None));
        e.process(&refs, &mut l, &mut r, std::iter::empty(), std::ptr::null_mut());
        e.process(&refs, &mut l, &mut r, std::iter::empty(), std::ptr::null_mut());
        assert!(l[200].abs() < 1e-3);
    }

    /// Records what the studio sends to the jam.
    struct SentJam(std::sync::Arc<std::sync::Mutex<f32>>);
    impl JamIo for SentJam {
        fn partner(&mut self, _slot: usize, l: &mut [f32], r: &mut [f32]) {
            l.fill(0.25);
            r.fill(0.25);
        }
        fn send(&mut self, l: &[f32], _r: &[f32], _sr: f32) {
            *self.0.lock().unwrap() = l[l.len() / 2];
        }
    }

    #[test]
    fn partners_never_hear_themselves_back() {
        let sr = 48000.0;
        let (mut e, mut remote) = Engine::new(sr, 256);
        // your guitar on input 1, and a room playing jam partner 1, both in the master
        remote.send(Cmd::AddRoom(Room::new(1, InputSel::Mono(0), sr, 256)));
        remote.send(Cmd::AddRoom(Room::new(2, InputSel::Jam(0), sr, 256)));
        let sent = std::sync::Arc::new(std::sync::Mutex::new(0.0));
        remote.send(Cmd::Jam(Some(Box::new(SentJam(sent.clone())))));
        let x = vec![0.5; 256];
        let (mut l, mut r) = (vec![0.0; 256], vec![0.0; 256]);
        for _ in 0..20 {
            e.process(&[&x], &mut l, &mut r, std::iter::empty(), std::ptr::null_mut());
        }
        // you hear both (0.5 + 0.25); the jam gets only your guitar
        assert!((l[128] - 0.75).abs() < 1e-3, "{}", l[128]);
        assert!((*sent.lock().unwrap() - 0.5).abs() < 1e-3, "{}", *sent.lock().unwrap());
    }

    fn run(e: &mut Engine, x: &[f32]) -> Vec<f32> {
        let mut l = vec![0.0; x.len()];
        let mut r = vec![0.0; x.len()];
        e.process(&[x], &mut l, &mut r, std::iter::empty(), std::ptr::null_mut());
        l
    }

    #[test]
    fn reorder_bypass_and_expression() {
        let sr = 48000.0;
        let (mut e, mut remote) = Engine::new(sr, 256);
        remote.send(Cmd::AddRoom(Room::new(1, InputSel::Mono(0), sr, 256)));
        remote.send(Cmd::Insert { room: 1, at: 0, slot: Slot::new(10, true, Box::new(Volume::new(sr)), 256) });
        remote.send(Cmd::Insert { room: 1, at: 1, slot: Slot::new(11, true, Box::new(Overdrive::new(sr)), 256) });
        let x: Vec<f32> = (0..256).map(|i| (i as f32 * 0.2).sin() * 0.25).collect();
        for _ in 0..50 {
            run(&mut e, &x);
        }
        // expression pedal on the volume's position: heel = silent
        let spec = Volume::specs()[0].clone();
        remote.send(Cmd::Expr(Box::new(vec![ExprAssign::new(1, 10, 0, 0.0, 1.0, spec)])));
        remote.send(Cmd::ExprValue(0.0));
        for _ in 0..100 {
            run(&mut e, &x);
        }
        let quiet = run(&mut e, &x);
        assert!(quiet.iter().all(|v| v.abs() < 1e-3), "volume at heel should be silent: {}", quiet[100]);
        // a footswitch on CC 80 bypasses the volume pedal
        remote.send(Cmd::Switches(Box::new(vec![SwitchAssign { cc: 80, room: 1, slot: 10 }])));
        run(&mut e, &x);
        let off = [0xB0u8, 80, 0];
        let mut l = vec![0.0; 256];
        let mut r = vec![0.0; 256];
        e.process(&[&x], &mut l, &mut r, std::iter::once(&off[..]), std::ptr::null_mut());
        for _ in 0..20 {
            run(&mut e, &x);
        }
        let loud = run(&mut e, &x);
        assert!(loud.iter().any(|v| v.abs() > 0.05), "bypassed volume should pass signal");
        // move the overdrive first and remove the volume
        remote.send(Cmd::Move { room: 1, id: 11, to: 0 });
        remote.send(Cmd::Remove { room: 1, id: 10 });
        run(&mut e, &x);
        assert_eq!(e.rooms[0].slots.iter().map(|s| s.id).collect::<Vec<_>>(), vec![11]);
        let mut freed = 0;
        while remote.trash.pop().is_ok() {
            freed += 1;
        }
        assert!(freed >= 1);
        let mut got_param = false;
        while let Ok(m) = remote.rx.pop() {
            if let Msg::Param { id: 10, .. } = m {
                got_param = true;
            }
        }
        assert!(got_param);
    }
}

#[cfg(test)]
mod block_tests {
    use super::*;
    use crate::builtin::Overdrive;

    /// A host block bigger than the engine's maximum is split, not a crash.
    #[test]
    fn long_blocks_are_split() {
        let sr = 48000.0;
        let (mut e, mut remote) = Engine::new(sr, 256);
        remote.send(Cmd::AddRoom(Room::new(1, InputSel::Mono(0), sr, 256)));
        remote.send(Cmd::Insert { room: 1, at: 0, slot: Slot::new(1, true, Box::new(Overdrive::new(sr)), 256) });
        let x: Vec<f32> = (0..4410).map(|i| (i as f32 * 0.05).sin() * 0.3).collect();
        let mut l = vec![0.0; 4410];
        let mut r = vec![0.0; 4410];
        e.process(&[&x], &mut l, &mut r, std::iter::empty(), std::ptr::null_mut());
        assert!(l[4000..].iter().any(|v| v.abs() > 0.01));
        // a room built for smaller blocks than the engine's stays silent instead of crashing
        let (mut e2, mut r2) = Engine::new(sr, 1024);
        r2.send(Cmd::AddRoom(Room::new(1, InputSel::Mono(0), sr, 256)));
        let x2 = vec![0.1f32; 1024];
        let (mut a, mut b) = (vec![0.0; 1024], vec![0.0; 1024]);
        e2.process(&[&x2], &mut a, &mut b, std::iter::empty(), std::ptr::null_mut());
    }
}

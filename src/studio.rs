//! The control side: what's on every room's board, presets, the expression
//! pedal and MIDI learn, the library of captures/IRs/plugins, and the TAE.
//! Owns the `Remote` end of the audio engine; the web UI talks to this.

use crate::board::{self, Cmd, ExprAssign, InputSel, Msg, OutputSel, Remote, Room, Slot, SwitchAssign};
use crate::builtin::{TunerReading, TunerTap};
use crate::catalog::{self, Entry, Env};
use crate::pedal::Reading;
pub use ouroboros_pedals::preset::{self, BoardPreset, SlotState};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RoomState {
    pub id: u32,
    pub name: String,
    /// What the room was made as ("guitar", "bass", "jam"…); its starting board and icon.
    #[serde(default)]
    pub kind: String,
    pub input: InputSel,
    /// Where it goes: the master mix, or straight to interface outputs.
    #[serde(default)]
    pub output: OutputSel,
    pub level: f32,
    pub pan: f32,
    pub mute: bool,
    pub slots: Vec<SlotState>,
    /// The acoustic space, after the pedals (every room has one; off unless chosen).
    #[serde(default)]
    pub space: Option<SlotState>,
    /// The room's six loop tracks.
    #[serde(default)]
    pub loops: crate::loops::LoopCfg,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct JamCfg {
    pub server: String,
    pub name: String,
    /// kept in the session file on this computer only; never sent to the page
    #[serde(default)]
    pub code: String,
    /// rejoin when the studio starts
    #[serde(default)]
    pub on: bool,
}

/// Room types: what "Add room" offers, with their starting boards.
pub const ROOM_KINDS: [(&str, &str); 8] = [
    ("guitar", "Guitar"),
    ("bass", "Bass"),
    ("keys", "Keys"),
    ("vocals", "Vocals"),
    ("drums", "Drums"),
    ("acoustic", "Acoustic"),
    ("jam", "Jam partner"),
    ("empty", "Empty room"),
];

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ExprTarget {
    pub room: u32,
    pub slot: u32,
    pub key: String,
    pub heel: f32,
    pub toe: f32,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ExprState {
    #[serde(default)]
    pub name: String,
    pub cc: Option<u8>,
    pub value: f32,
    pub targets: Vec<ExprTarget>,
}

/// MIDI clock and tap tempo.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ClockCfg {
    /// Which MIDI outputs get the studio's clock.
    pub outs: [bool; crate::midi::OUTS],
    /// Take the tempo from incoming MIDI clock.
    pub follow: bool,
    /// A footswitch CC that taps the tempo.
    pub tap_cc: Option<u8>,
}

fn new_pedal(n: usize) -> ExprState {
    ExprState { name: format!("Pedal {}", n + 1), cc: if n == 0 { Some(11) } else { None }, value: 0.0, targets: vec![] }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SwitchState {
    pub cc: u8,
    pub room: u32,
    pub slot: u32,
}

/// What a saved session or board preset holds.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Session {
    pub rooms: Vec<RoomState>,
    /// The first of the two interface outputs the master goes to.
    #[serde(default)]
    pub master_out: usize,
    /// The jam the studio joins (partners become room inputs).
    #[serde(default)]
    pub jam: JamCfg,
    /// The MIDI page's routes (MIDI Bridge processing).
    #[serde(default = "crate::midi::default_routes")]
    pub midi_routes: Vec<crate::midi::MidiRoute>,
    /// Native backend: the device for each MIDI output.
    #[serde(default)]
    pub midi_outs: Vec<String>,
    /// Sessions from before there were several pedals had just this one.
    #[serde(default, skip_serializing)]
    pub expr: Option<ExprState>,
    /// The expression pedals (up to four), each with its own CC and knobs.
    #[serde(default)]
    pub pedals: Vec<ExprState>,
    #[serde(default)]
    pub clock: ClockCfg,
    pub switches: Vec<SwitchState>,
    /// The room a Morningstar MC6 Pro (programmed from the MIDI page) controls.
    #[serde(default)]
    pub mc6_room: Option<u32>,
    pub tempo: f64,
    pub master: f32,
    pub next_id: u32,
    /// The composer's song.
    #[serde(default)]
    pub song: crate::compose::Song,
}


#[derive(Clone, Debug, Serialize)]
#[serde(tag = "what", rename_all = "snake_case")]
pub enum Learn {
    Expression { pedal: usize },
    /// A footswitch for tap tempo.
    Tap,
    Switch { room: u32, slot: u32 },
    /// A footswitch for a loop action in a room.
    Loop { room: u32, action: crate::loops::LoopAction },
}

#[derive(Default, Serialize)]
pub struct Live {
    pub meters: BTreeMap<u32, (f32, f32)>,
    pub master: (f32, f32),
    pub readings: BTreeMap<String, Reading>,
    pub tuners: BTreeMap<String, TunerReading>,
    pub pedals: [f32; board::PEDALS],
    pub last_cc: Option<(u8, u8, u8)>,
}

pub struct Studio {
    pub s: Session,
    /// Shared with the audio backend, which routes incoming MIDI through it.
    pub router: std::sync::Arc<parking_lot::Mutex<crate::midi::Router>>,
    /// "jack", "native" or "demo".
    pub backend: &'static str,
    pub sr: f32,
    pub max_block: usize,
    pub home: PathBuf,
    remote: Remote,
    tuners: HashMap<(u32, u32), TunerTap>,
    loops: HashMap<u32, crate::loops::LoopRemote>,
    #[cfg(feature = "lv2")]
    pub lv2: Option<crate::lv2host::Lv2Host>,
    #[cfg(feature = "tae")]
    tae: Option<tae_core::Controller>,
    pub learn: Option<Learn>,
    pub live: Live,
    pub version: u64,
    pub message: Option<String>,
    autosave: bool,
    /// The interface's inputs and outputs (from the backend).
    pub io: (usize, usize),
    /// The native backend's devices, for the page's Audio panel.
    pub audio: Option<crate::native::Control>,
    #[cfg(feature = "jam")]
    jam: Option<ouroboros_jam::client::Client>,
    /// The waveform editor's clipboard (shared by every loop in every room).
    clip: Option<Vec<f32>>,
    /// Each loop's earlier versions, newest last, for the editor's Undo.
    wave_undo: HashMap<(u32, usize), Vec<(std::sync::Arc<Vec<f32>>, f64)>>,
    /// The composer: recording, notes being held while recording, and where the song is.
    pub recording: bool,
    rec_open: HashMap<(u8, u8), (f64, u8)>,
    preview_off: Vec<(std::time::Instant, u8, u8)>,
    pub seq: (bool, f64),
}

/// Undo steps kept per loop.
const WAVE_UNDO: usize = 10;

fn key(room: u32, id: u32) -> String {
    format!("{room}:{id}")
}

impl Studio {
    pub fn new(sr: f32, max_block: usize, home: PathBuf, remote: Remote, autosave: bool) -> Self {
        for d in ["nam", "irs", "sounds", "songs", "presets/boards", "presets/pedals"] {
            let _ = std::fs::create_dir_all(home.join(d));
        }
        let mut st = Self {
            router: std::sync::Arc::new(parking_lot::Mutex::new(crate::midi::Router::new(&crate::midi::default_routes()))),
            backend: "demo",
            s: Session {
                rooms: vec![],
                master_out: 0,
                jam: JamCfg::default(),
                midi_routes: crate::midi::default_routes(),
                midi_outs: vec![],
                expr: None,
                pedals: vec![new_pedal(0)],
                clock: ClockCfg::default(),
                switches: vec![],
                mc6_room: None,
                tempo: 120.0,
                master: 1.0,
                next_id: 1,
                song: Default::default(),
            },
            sr,
            max_block,
            home,
            remote,
            tuners: HashMap::new(),
            loops: HashMap::new(),
            #[cfg(feature = "lv2")]
            lv2: Some(crate::lv2host::Lv2Host::new(max_block)),
            #[cfg(feature = "tae")]
            tae: None,
            learn: None,
            live: Live::default(),
            version: 1,
            message: None,
            autosave,
            io: (board::HW_INPUTS, board::OUTPUTS),
            audio: None,
            #[cfg(feature = "jam")]
            jam: None,
            clip: None,
            wave_undo: HashMap::new(),
            recording: false,
            rec_open: HashMap::new(),
            preview_off: vec![],
            seq: (false, 0.0),
        };
        let saved = st.home.join("session.json");
        let text = std::fs::read_to_string(&saved).ok();
        let session = text.as_deref().and_then(|t| match serde_json::from_str::<Session>(t) {
            Ok(s) => Some(s),
            Err(e) => {
                // keep what couldn't be read rather than saving over it
                let keep = st.home.join(format!("session.unreadable-{}.json", std::process::id()));
                let _ = std::fs::copy(&saved, &keep);
                eprintln!("Couldn't read {} ({e}); kept a copy as {}", saved.display(), keep.display());
                st.message = Some(format!("Your last session couldn't be read, so the studio started fresh. A copy is in {}", keep.display()));
                None
            }
        });
        match session {
            Some(s) if autosave => st.restore(s),
            _ => st.default_rooms(),
        }
        st
    }

    fn default_rooms(&mut self) {
        for k in ["guitar", "bass", "keys", "vocals", "drums"] {
            self.add_room_of(k, None);
        }
    }

    /// Add a room of a type (see [`ROOM_KINDS`]) with its starting board.
    /// A second room of the same type gets a number ("Guitar 2").
    pub fn add_room_of(&mut self, kind: &str, name: Option<String>) -> u32 {
        let kind = if ROOM_KINDS.iter().any(|(k, _)| *k == kind) { kind } else { "empty" };
        let label = ROOM_KINDS.iter().find(|(k, _)| *k == kind).map(|(_, l)| *l).unwrap_or("Room");
        let base = if kind == "empty" { "Room" } else { label };
        let name = name.filter(|n| !n.trim().is_empty()).unwrap_or_else(|| {
            let mut n = base.to_string();
            let mut k = 2;
            while self.s.rooms.iter().any(|r| r.name == n) {
                n = format!("{base} {k}");
                k += 1;
            }
            n
        });
        // the first free jam partner for a jam room
        let jam_slot = (0..board::JAM_SLOTS).find(|k| !self.s.rooms.iter().any(|r| r.input == InputSel::Jam(*k))).unwrap_or(0);
        let input = match kind {
            "guitar" | "acoustic" => InputSel::Mono(0),
            "bass" | "vocals" => InputSel::Mono(1),
            "keys" => InputSel::Stereo(2),
            "jam" => InputSel::Jam(jam_slot),
            _ => InputSel::None,
        };
        let id = self.add_room(&name, input);
        if let Some(r) = self.s.rooms.iter_mut().find(|r| r.id == id) {
            r.kind = kind.into();
        }
        let board: &[&str] = match kind {
            "guitar" => &["tuner", "gate", "drive:green_drive", "mod:chorus", "rack83", "starfield"],
            "bass" => &["tuner", "rack_comp"],
            "acoustic" => &["tuner", "compressor", "starfield"],
            "vocals" => &["vocal_booth"],
            "drums" => &["drums", "rack_comp", "starfield"],
            _ => &[],
        };
        for k in board {
            let _ = self.add_pedal(id, k, None, None);
        }
        if let Some(r) = self.s.rooms.iter_mut().find(|r| r.id == id) {
            for sl in r.slots.iter_mut() {
                match sl.kind.as_str() {
                    "tuner" => sl.on = false,
                    "drums" => {
                        sl.params.insert("play".into(), 0.0);
                    }
                    "starfield" if kind == "drums" => {
                        sl.params.insert("mix".into(), 15.0);
                        sl.params.insert("shimmer".into(), 0.0);
                        sl.params.insert("decay".into(), 1.2);
                    }
                    _ => {}
                }
            }
        }
        if !board.is_empty() {
            self.resend_room(id);
        }
        id
    }

    fn env(&self) -> Env<'_> {
        Env {
            sr: self.sr,
            max_block: self.max_block,
            library: &self.home,
            #[cfg(feature = "lv2")]
            lv2: self.lv2.as_ref(),
        }
    }

    fn id(&mut self) -> u32 {
        self.s.next_id += 1;
        self.s.next_id
    }

    fn changed(&mut self) {
        self.version += 1;
        if self.autosave {
            if let Ok(t) = serde_json::to_string_pretty(&self.s) {
                let tmp = self.home.join("session.json.tmp");
                if std::fs::write(&tmp, t).is_ok() {
                    let _ = std::fs::rename(tmp, self.home.join("session.json"));
                }
            }
        }
    }

    // ------------------------------------------------------------ building

    /// Build the audio side of a slot from its state.
    fn build_slot(&mut self, room: u32, st: &mut SlotState) -> Box<Slot> {
        let built = preset::build_slot(st, &self.env(), self.max_block);
        if let Some(tap) = built.tuner {
            self.tuners.insert((room, st.id), tap);
        }
        if st.kind == "tae" {
            self.ensure_tae();
        }
        built.slot
    }

    fn resend_room(&mut self, room: u32) {
        let Some(ri) = self.s.rooms.iter().position(|r| r.id == room) else { return };
        let mut slots = std::mem::take(&mut self.s.rooms[ri].slots);
        let mut built = Vec::with_capacity(board::MAX_SLOTS);
        self.tuners.retain(|(r, _), _| *r != room);
        for st in slots.iter_mut() {
            built.push(self.build_slot(room, st));
        }
        self.s.rooms[ri].slots = slots;
        self.remote.send(Cmd::ReplaceBoard { room, slots: Box::new(built) });
        self.resend_space(room);
        self.send_expr();
        self.send_switches();
    }

    /// Build a room's acoustic space and hand it to the audio thread (rooms from
    /// older sessions get one, switched off).
    fn resend_space(&mut self, room: u32) {
        let Some(ri) = self.s.rooms.iter().position(|r| r.id == room) else { return };
        if self.s.rooms[ri].space.is_none() {
            let id = self.id();
            let mut sp = SlotState::new(id, "space", None);
            sp.on = false;
            self.s.rooms[ri].space = Some(sp);
        }
        let mut sp = self.s.rooms[ri].space.take().unwrap();
        let slot = self.build_slot(room, &mut sp);
        self.s.rooms[ri].space = Some(sp);
        self.remote.send(Cmd::Space { room, slot: Some(slot) });
    }

    fn restore(&mut self, s: Session) {
        for r in &s.rooms {
            self.remote.send(Cmd::AddRoom(Room::new(r.id, r.input, self.sr, self.max_block)));
        }
        for r in &s.rooms {
            self.start_loops(r.id, &r.loops.clone());
        }
        self.s = s;
        let ids: Vec<u32> = self.s.rooms.iter().map(|r| r.id).collect();
        for id in ids {
            self.send_room_cfg(id);
            self.resend_room(id);
        }
        self.router.lock().set_routes(&self.s.midi_routes);
        self.remote.send(Cmd::Tempo(self.s.tempo));
        self.remote.send(Cmd::Master(self.s.master));
        self.remote.send(Cmd::MasterOut(self.s.master_out));
        // an older session: its one pedal becomes the first
        if let Some(e) = self.s.expr.take() {
            if self.s.pedals.is_empty() {
                self.s.pedals.push(ExprState { name: "Pedal 1".into(), ..e });
            }
        }
        if self.s.pedals.is_empty() {
            self.s.pedals.push(new_pedal(0));
        }
        self.s.pedals.truncate(board::PEDALS);
        self.send_pedals();
        self.send_clock();
        self.send_song();
        // back into the jam the studio was in
        if self.s.jam.on && self.autosave {
            if let Err(e) = self.jam_join() {
                self.message = Some(format!("Couldn't rejoin the jam: {e}"));
            }
        }
    }

    fn send_room_cfg(&mut self, room: u32) {
        if let Some(r) = self.s.rooms.iter().find(|r| r.id == room) {
            let c = Cmd::RoomCfg { room, input: r.input, output: r.output, level: r.level, pan: r.pan, mute: r.mute };
            self.remote.send(c);
        }
    }

    fn send_expr(&mut self) {
        let mut v = Vec::new();
        for (k, p) in self.s.pedals.iter().enumerate() {
            for t in &p.targets {
                let Some(r) = self.s.rooms.iter().find(|r| r.id == t.room) else { continue };
                let Some(sl) = r.slots.iter().chain(r.space.iter()).find(|s| s.id == t.slot) else { continue };
                let Some(i) = sl.specs.iter().position(|p| p.key == t.key) else { continue };
                v.push(ExprAssign::new(t.room, t.slot, i, t.heel, t.toe, sl.specs[i].clone()).from_source(board::pedal_source(k)));
            }
        }
        self.remote.send(Cmd::Expr(Box::new(v)));
        for (k, p) in self.s.pedals.iter().enumerate() {
            self.remote.send(Cmd::Source(board::pedal_source(k), p.value));
        }
    }

    /// Every pedal's CC (pedals that were removed stop listening).
    fn send_pedals(&mut self) {
        for k in 0..board::PEDALS {
            let cc = self.s.pedals.get(k).and_then(|p| p.cc);
            self.remote.send(Cmd::PedalCc(k, cc));
        }
        self.send_expr();
    }

    fn send_clock(&mut self) {
        let c = self.s.clock.clone();
        self.router.lock().clock_outs = c.outs;
        self.remote.send(Cmd::Follow(c.follow));
        self.remote.send(Cmd::TapCc(c.tap_cc));
        // clock runs while any output gets it (Start lands on the next bar)
        self.remote.send(Cmd::ClockRun(c.outs.iter().any(|x| *x)));
    }

    /// After a CC changed jobs: tell the audio thread about every control.
    fn resend_controls(&mut self) {
        self.send_pedals();
        self.send_switches();
        self.send_clock();
        for id in self.s.rooms.iter().map(|r| r.id).collect::<Vec<_>>() {
            self.loop_cfg_changed(id);
        }
    }

    /// A MIDImix fader or knob moved (for the room the controllers control).
    fn mix_cc(&mut self, room: u32, m: crate::midimix::Mix, value: u8) {
        use crate::midimix::Mix;
        let v = value as f32 / 127.0;
        match m {
            Mix::Master => {
                self.s.master = v;
                self.remote.send(Cmd::Master(v));
            }
            Mix::RoomLevel => {
                if let Some(r) = self.s.rooms.iter_mut().find(|r| r.id == room) {
                    r.level = v;
                    self.send_room_cfg(room);
                }
            }
            Mix::LoopLevel(t) | Mix::LoopPan(t) => {
                let Some(r) = self.s.rooms.iter_mut().find(|r| r.id == room) else { return };
                let Some(l) = self.loops.get_mut(&room) else { return };
                if let Mix::LoopLevel(_) = m {
                    r.loops.levels[t] = v;
                    l.level(t, v);
                } else {
                    r.loops.pans[t] = v * 2.0 - 1.0;
                    l.pan(t, r.loops.pans[t]);
                }
            }
        }
    }

    /// Join the session's jam: every partner becomes a possible room input,
    /// and the master mix goes out to them.
    #[cfg(feature = "jam")]
    pub fn jam_join(&mut self) -> Result<(), String> {
        let j = self.s.jam.clone();
        if j.server.trim().is_empty() {
            return Err("Enter the jam server's address".into());
        }
        if self.sr as u32 != ouroboros_jam::RATE {
            return Err(format!("Jam needs the audio at 48 kHz (the studio runs at {} Hz)", self.sr as u32));
        }
        self.jam_leave();
        let name = if j.name.trim().is_empty() { "Studio".to_string() } else { j.name.clone() };
        let (client, ends) = ouroboros_jam::client::join_separate(&j.server, &j.code, &name);
        self.remote.send(Cmd::Jam(Some(Box::new(crate::jamio::Ends(ends)))));
        self.jam = Some(client);
        self.s.jam.on = true;
        Ok(())
    }

    #[cfg(not(feature = "jam"))]
    pub fn jam_join(&mut self) -> Result<(), String> {
        Err("This build of the studio has no jam".into())
    }

    fn jam_leave(&mut self) {
        #[cfg(feature = "jam")]
        if let Some(c) = self.jam.take() {
            c.leave();
        }
        self.remote.send(Cmd::Jam(None));
    }

    /// The jam for the page: who's in, and which partner is in which slot.
    pub fn jam_json(&self) -> Value {
        #[cfg(feature = "jam")]
        if let Some(c) = &self.jam {
            let st = c.status.lock().clone();
            let name_of = |id: u8| st.players.iter().find(|p| p.id == id).map(|p| p.name.clone());
            let slots: Vec<Value> = st.partner_slots.iter().map(|&id| if id == 0 { Value::Null } else { json!(name_of(id).unwrap_or_else(|| format!("Player {id}"))) }).collect();
            return json!({
                "available": true, "on": true, "connecting": st.connecting, "connected": st.connected,
                "error": st.error, "players": st.players.iter().filter(|p| p.id != st.my_id).map(|p| p.name.clone()).collect::<Vec<_>>(),
                "slots": slots, "delay_ms": st.delay_ms(self.max_block as u32).round(),
            });
        }
        json!({"available": cfg!(feature = "jam"), "on": false})
    }

    fn room_name(&self, id: u32) -> String {
        self.s.rooms.iter().find(|r| r.id == id).map(|r| r.name.clone()).unwrap_or_default()
    }

    /// Point the MC6 Pro's bank at a room: its loops, its first six pedals,
    /// and tap tempo. The CCs leave whatever room had them before.
    fn mc6_follow(&mut self, room: u32) {
        for cc in crate::mc6::all_ccs() {
            self.free_cc(cc, false);
        }
        self.s.mc6_room = Some(room);
        self.s.clock.tap_cc = Some(crate::mc6::TAP);
        if let Some(r) = self.s.rooms.iter_mut().find(|r| r.id == room) {
            r.loops.footswitches.extend(crate::mc6::loop_ccs());
            for (k, sl) in r.slots.iter().take(6).enumerate() {
                self.s.switches.push(SwitchState { cc: crate::mc6::PEDAL + k as u8, room, slot: sl.id });
            }
        }
        self.resend_controls();
    }

    /// Take a footswitch CC away from whatever else had it. A switch can still
    /// turn several pedals on and off together (`keep_switches`).
    fn free_cc(&mut self, cc: u8, keep_switches: bool) {
        if self.s.clock.tap_cc == Some(cc) {
            self.s.clock.tap_cc = None;
        }
        if !keep_switches {
            self.s.switches.retain(|t| t.cc != cc);
        }
        for r in self.s.rooms.iter_mut() {
            r.loops.footswitches.retain(|(c, _)| *c != cc);
        }
        for p in self.s.pedals.iter_mut() {
            if p.cc == Some(cc) {
                p.cc = None;
            }
        }
    }

    fn retain_targets(&mut self, keep: impl Fn(&ExprTarget) -> bool) {
        for p in self.s.pedals.iter_mut() {
            p.targets.retain(|t| keep(t));
        }
    }

    fn send_switches(&mut self) {
        let v = self.s.switches.iter().map(|s| SwitchAssign { cc: s.cc, room: s.room, slot: s.slot }).collect();
        self.remote.send(Cmd::Switches(Box::new(v)));
    }

    // -------------------------------------------------------------- rooms

    /// Tell the studio which backend it's on, and open the native backend's MIDI outputs.
    pub fn set_backend(&mut self, b: &'static str) {
        self.backend = b;
        if b == "native" {
            let outs = self.s.midi_outs.clone();
            let mut r = self.router.lock();
            for (n, name) in outs.iter().enumerate() {
                if let Err(e) = crate::midi::open_output(&mut r, n, name) {
                    self.message = Some(e);
                }
            }
        }
        self.version += 1;
    }

    /// Native backend: open the MIDI outputs you chose when they're plugged in,
    /// and let go of the ones that aren't any more.
    pub fn check_midi_outs(&mut self) {
        if self.s.midi_outs.iter().all(|n| n.is_empty()) {
            return;
        }
        let there = crate::midi::output_devices();
        let mut r = self.router.lock();
        for (n, name) in self.s.midi_outs.iter().enumerate().filter(|(_, x)| !x.is_empty()) {
            let (here, open) = (there.contains(name), r.is_open(n));
            if here && !open {
                let _ = crate::midi::open_output(&mut r, n, name);
            } else if open && !here {
                let _ = crate::midi::open_output(&mut r, n, "");
            }
        }
    }

    /// Stop every loop, ending what's being recorded.
    pub fn stop_loops(&mut self) {
        for l in self.loops.values_mut() {
            l.action(crate::loops::parse_action("stop_all", 0).unwrap());
        }
    }

    /// Every loop is on the disk.
    pub fn loops_saved(&self) -> bool {
        self.loops.values().all(|l| l.all_saved())
    }

    /// Let go of the MIDI ports, the TAE and the jam, so another studio can have
    /// them (the native backend builds a new one when the audio device changes).
    pub fn close(&mut self) {
        {
            let mut r = self.router.lock();
            for n in 0..crate::midi::OUTS {
                let _ = crate::midi::open_output(&mut r, n, "");
            }
        }
        #[cfg(feature = "tae")]
        {
            self.tae = None;
        }
        #[cfg(feature = "jam")]
        {
            self.jam = None;
        }
    }

    pub fn add_room(&mut self, name: &str, input: InputSel) -> u32 {
        let id = self.id();
        let loops = crate::loops::LoopCfg::default();
        let mut space = SlotState::new(self.id(), "space", None);
        space.on = false;
        self.s.rooms.push(RoomState { id, name: name.into(), kind: String::new(), input, output: OutputSel::Master, level: 1.0, pan: 0.0, mute: false, slots: vec![], space: Some(space), loops: loops.clone() });
        self.remote.send(Cmd::AddRoom(Room::new(id, input, self.sr, self.max_block)));
        self.resend_space(id);
        self.start_loops(id, &loops);
        self.changed();
        id
    }

    /// Give a room its six loop tracks (they run after its pedals).
    fn start_loops(&mut self, room: u32, cfg: &crate::loops::LoopCfg) {
        // loops are saved with the session (not in tests or offline renders)
        let dir = self.autosave.then(|| self.home.join("loops").join(room.to_string()));
        let (stage, remote) = crate::loops::with_dir(self.sr, self.max_block, cfg, dir);
        self.remote.send(Cmd::Stage { room, stage: Some(stage) });
        self.loops.insert(room, remote);
    }

    fn loop_cfg_changed(&mut self, room: u32) {
        let Some(cfg) = self.s.rooms.iter().find(|r| r.id == room).map(|r| r.loops.clone()) else { return };
        if let Some(l) = self.loops.get_mut(&room) {
            l.configure(&cfg);
        }
        self.changed();
    }

    // ------------------------------------------------------------- pedals

    pub fn add_pedal(&mut self, room: u32, kind: &str, file: Option<String>, at: Option<usize>) -> Result<u32, String> {
        let id = self.id();
        let mut st = SlotState::new(id, kind, file);
        let slot = self.build_slot(room, &mut st);
        if st.specs.is_empty() && st.note.is_some() && st.kind != "tae" {
            return Err(st.note.unwrap());
        }
        // volume and wah follow the expression pedal from the start
        let auto_expr = matches!(kind, "volume" | "wah" | "pitch:whammy");
        let r = self.s.rooms.iter_mut().find(|r| r.id == room).ok_or("No such room")?;
        let at = at.unwrap_or(r.slots.len()).min(r.slots.len());
        r.slots.insert(at, st);
        self.remote.send(Cmd::Insert { room, at, slot });
        if auto_expr {
            if let Some(p) = self.s.pedals.first_mut() {
                p.targets.push(ExprTarget { room, slot: id, key: "position".into(), heel: 0.0, toe: 1.0 });
            }
            self.send_expr();
        }
        self.changed();
        Ok(id)
    }

    fn slot_mut(&mut self, room: u32, id: u32) -> Option<&mut SlotState> {
        let r = self.s.rooms.iter_mut().find(|r| r.id == room)?;
        if r.space.as_ref().map(|s| s.id) == Some(id) {
            return r.space.as_mut();
        }
        r.slots.iter_mut().find(|s| s.id == id)
    }

    pub fn set(&mut self, room: u32, id: u32, index: usize, value: f32) {
        let Some(sl) = self.slot_mut(room, id) else { return };
        let Some(spec) = sl.specs.get(index).cloned() else { return };
        let v = spec.clamp(value);
        sl.params.insert(spec.key.clone(), v);
        if spec.rebuild {
            // this control decides what gets built (a drum kit): rebuild the pedal here
            self.rebuild_slot(room, id);
            self.changed();
            return;
        }
        let Some(sl) = self.slot_mut(room, id) else { return };
        let is_tae = sl.kind == "tae";
        self.remote.send(Cmd::Set { room, id, index, value: v });
        if is_tae {
            self.tae_set(index, v);
        }
        self.changed();
    }

    /// Build a pedal again from its state and swap it in, keeping its place.
    fn rebuild_slot(&mut self, room: u32, id: u32) {
        let Some(mut st) = self.slot_mut(room, id).cloned() else { return };
        if st.kind == "sampler" {
            st.name.clear(); // a SoundFont's preset names the pedal
        }
        let slot = self.build_slot(room, &mut st);
        if let Some(x) = self.slot_mut(room, id) {
            *x = st;
        }
        self.remote.send(Cmd::Replace { room, slot });
        self.send_expr();
    }

    // ---------------------------------------------------------------- TAE

    #[cfg(feature = "tae")]
    fn ensure_tae(&mut self) {
        if self.tae.is_none() {
            self.tae = Some(if std::env::var("TAE_DEMO").is_ok() {
                tae_core::Controller::start_demo()
            } else {
                tae_core::Controller::start_native("Ouroboros Studio")
            });
        }
    }
    #[cfg(not(feature = "tae"))]
    fn ensure_tae(&mut self) {}

    #[cfg(feature = "tae")]
    fn tae_set(&mut self, index: usize, v: f32) {
        let Some(t) = &self.tae else { return };
        if index == 0 {
            if v >= 1.0 {
                t.send(tae_core::Cmd::SelectRig(v as usize - 1));
            }
        } else if let Some((p, val)) = catalog::tae_value(index, v) {
            t.send(tae_core::Cmd::Set(p, val));
        }
    }
    #[cfg(not(feature = "tae"))]
    fn tae_set(&mut self, _index: usize, _v: f32) {}

    fn tae_json(&self) -> Value {
        #[cfg(feature = "tae")]
        if let Some(t) = &self.tae {
            let s = t.snapshot();
            return json!({"state": format!("{:?}", s.state), "message": s.message, "rigs": s.rig_names, "rig": s.current_rig});
        }
        Value::Null
    }

    // ------------------------------------------------------- waveform editor

    fn wave(&self, room: u32, t: usize) -> Result<(std::sync::Arc<Vec<f32>>, f64), String> {
        let l = self.loops.get(&room).ok_or("No such room")?;
        if l.snap.len.get(t).copied().unwrap_or(0) == 0 {
            return Err("That loop is empty".into());
        }
        l.audio(t).ok_or_else(|| "The loop is still being recorded or saved; try again in a moment".into())
    }

    /// The waveform of a loop for the editor: `n` columns, its length and rate.
    pub fn wave_json(&self, room: u32, t: usize, n: usize) -> Result<Value, String> {
        let (a, beats) = self.wave(room, t)?;
        let sr = self.loops.get(&room).map(|l| l.sample_rate()).unwrap_or(self.sr);
        let undo = self.wave_undo.get(&(room, t)).map(|v| v.len()).unwrap_or(0);
        Ok(json!({
            "frames": crate::wavedit::frames(&a), "sr": sr, "beats": beats,
            "peaks": crate::wavedit::peaks(&a, n), "undo": undo,
            "clip": self.clip.as_ref().map(|c| crate::wavedit::frames(c)).unwrap_or(0),
        }))
    }

    /// A loop (or the selected part) as a WAV file.
    pub fn wave_wav(&self, room: u32, t: usize, a: usize, b: usize) -> Result<Vec<u8>, String> {
        let (audio, _) = self.wave(room, t)?;
        let sr = self.loops.get(&room).map(|l| l.sample_rate()).unwrap_or(self.sr);
        crate::wavedit::to_wav(&audio, sr, a, b)
    }

    fn wave_put(&mut self, room: u32, t: usize, old: (std::sync::Arc<Vec<f32>>, f64), new: Vec<f32>, beats: f64) {
        let u = self.wave_undo.entry((room, t)).or_default();
        u.push(old);
        if u.len() > WAVE_UNDO {
            u.remove(0);
        }
        if let Some(l) = self.loops.get_mut(&room) {
            l.replace(t, new, beats);
        }
        self.changed();
    }

    /// Edit a loop (frames `a..b` selected).
    pub fn wave_edit(&mut self, room: u32, t: usize, op: crate::wavedit::Op, a: usize, b: usize) -> Result<(), String> {
        let (audio, beats) = self.wave(room, t)?;
        let ed = crate::wavedit::apply(&audio, op, a, b, self.clip.as_deref())?;
        if let Some(c) = ed.clip {
            self.clip = Some(c);
        }
        if let Some(new) = ed.audio {
            // the loop's length in beats follows its length, so it stays in time
            let ratio = crate::wavedit::frames(&new) as f64 / crate::wavedit::frames(&audio).max(1) as f64;
            let nb = if beats > 0.0 { beats * ratio } else { 0.0 };
            self.wave_put(room, t, (audio, beats), new, nb);
        } else {
            self.changed();
        }
        Ok(())
    }

    pub fn wave_undo(&mut self, room: u32, t: usize) -> Result<(), String> {
        let (audio, beats) = self.wave_undo.get_mut(&(room, t)).and_then(|v| v.pop()).ok_or("Nothing to undo")?;
        if let Some(l) = self.loops.get_mut(&room) {
            l.replace(t, audio.to_vec(), beats);
        }
        self.changed();
        Ok(())
    }

    /// Load a WAV file into a loop (replacing what's there; Undo brings it back).
    pub fn wave_import(&mut self, room: u32, t: usize, bytes: &[u8]) -> Result<(), String> {
        let l = self.loops.get(&room).ok_or("No such room")?;
        let sr = l.sample_rate();
        let audio = crate::wavedit::from_wav(bytes, sr)?;
        // a whole number of beats at the studio's tempo plays in time; anything else plays free
        let fpb = sr as f64 * 60.0 / self.s.tempo.max(1.0) as f64;
        let b = crate::wavedit::frames(&audio) as f64 / fpb;
        let beats = if (b - b.round()).abs() < 0.02 * b.max(1.0) && b.round() >= 1.0 { b.round() } else { 0.0 };
        let old = if l.snap.len.get(t).copied().unwrap_or(0) > 0 { self.wave(room, t).ok() } else { None };
        match old {
            Some(o) => self.wave_put(room, t, o, audio, beats),
            None => {
                if let Some(l) = self.loops.get_mut(&room) {
                    l.replace(t, audio, beats);
                }
                self.changed();
            }
        }
        Ok(())
    }

    // ------------------------------------------------------------- presets

    pub fn save_board(&mut self, room: u32, name: &str) -> Result<(), String> {
        let r = self.s.rooms.iter().find(|r| r.id == room).ok_or("No such room")?;
        // every expression pedal's knobs on this board: pedal 1 where the plugin
        // reads it, the others beside it
        let mut expr = vec![];
        let mut others = vec![];
        let mut names = vec![];
        for (k, pd) in self.s.pedals.iter().enumerate() {
            let mine: Vec<_> = pd
                .targets
                .iter()
                .filter(|t| t.room == room)
                .filter_map(|t| {
                    let i = r.slots.iter().position(|s| s.id == t.slot).or_else(|| (r.space.as_ref().map(|s| s.id) == Some(t.slot)).then_some(r.slots.len()))?;
                    Some((i, t.key.clone(), t.heel, t.toe))
                })
                .collect();
            if !mine.is_empty() {
                names.resize(k + 1, String::new());
                names[k] = pd.name.clone();
            }
            for (i, key, heel, toe) in mine {
                if k == 0 {
                    expr.push((i, key, heel, toe));
                } else {
                    others.push((k, i, key, heel, toe));
                }
            }
        }
        let p = BoardPreset { slots: r.slots.clone(), expr, macros: vec![], pedals: others, pedal_names: names, space: r.space.clone() };
        let n = preset::save_board(&self.home, name, &p)?;
        self.message = Some(format!("Saved board preset “{n}”"));
        self.changed();
        Ok(())
    }

    pub fn load_board(&mut self, room: u32, name: &str) -> Result<(), String> {
        let p = preset::load_board(&self.home, name)?;
        // fresh ids so footswitches and expression on other rooms never collide
        let mut slots = p.slots;
        for s in slots.iter_mut() {
            s.id = self.id();
        }
        // the board's space comes with it (a board saved without one keeps the room's)
        let space = match p.space {
            Some(mut sp) => {
                sp.id = self.id();
                Some(sp)
            }
            None => self.s.rooms.iter().find(|r| r.id == room).and_then(|r| r.space.clone()),
        };
        self.retain_targets(|t| t.room != room);
        self.s.switches.retain(|t| t.room != room);
        let all = p.expr.into_iter().map(|(i, k, h, t)| (0, i, k, h, t)).chain(p.pedals);
        let mut added = vec![];
        for (pedal, i, key, heel, toe) in all {
            let Some(target) = slots.get(i).map(|s| s.id).or_else(|| (i == slots.len()).then(|| space.as_ref().map(|s| s.id)).flatten()) else { continue };
            if pedal >= board::PEDALS {
                continue;
            }
            // a pedal the studio doesn't have yet: add it (its CC is learnt here)
            while self.s.pedals.len() <= pedal {
                let n = self.s.pedals.len();
                let mut np = new_pedal(n);
                if let Some(name) = p.pedal_names.get(n).filter(|x| !x.is_empty()) {
                    np.name = name.clone();
                }
                added.push(np.name.clone());
                self.s.pedals.push(np);
            }
            self.s.pedals[pedal].targets.push(ExprTarget { room, slot: target, key, heel, toe });
        }
        if !added.is_empty() {
            self.send_pedals();
        }
        let r = self.s.rooms.iter_mut().find(|r| r.id == room).ok_or("No such room")?;
        r.slots = slots;
        r.space = space;
        self.resend_room(room);
        self.message = Some(if added.is_empty() {
            format!("Loaded “{name}”")
        } else {
            format!("Loaded “{name}”. It uses {}: learn its CC in the dock", added.join(" and "))
        });
        self.changed();
        Ok(())
    }

    pub fn save_pedal_preset(&mut self, room: u32, id: u32, name: &str) -> Result<(), String> {
        let sl = self.slot_mut(room, id).ok_or("No such pedal")?.clone();
        let n = preset::save_pedal(&self.home, &sl.kind, name, &sl.params)?;
        self.message = Some(format!("Saved {} preset “{n}”", sl.name));
        self.changed();
        Ok(())
    }

    pub fn load_pedal_preset(&mut self, room: u32, id: u32, name: &str) -> Result<(), String> {
        let sl = self.slot_mut(room, id).ok_or("No such pedal")?.clone();
        let params = preset::load_pedal(&self.home, &sl.kind, name)?;
        for (i, spec) in sl.specs.iter().enumerate() {
            if let Some(v) = params.get(&spec.key) {
                self.set(room, id, i, *v);
            }
        }
        Ok(())
    }

    fn pedal_presets(&self) -> BTreeMap<String, Vec<String>> {
        let mut m = BTreeMap::new();
        if let Ok(rd) = std::fs::read_dir(self.home.join("presets/pedals")) {
            for e in rd.flatten() {
                let kind = e.file_name().to_string_lossy().replacen('_', ":", 1);
                m.insert(kind.clone(), preset::pedal_preset_names(&self.home, &kind));
            }
        }
        m
    }

    // -------------------------------------------------------- actions (UI)

    /// Apply one action from the web UI. Returns an error message for the UI to show.
    pub fn action(&mut self, a: &Value) -> Result<(), String> {
        self.action_inner(a)?;
        // the MC6 Pro's PDL switches follow the pedals on its room's board
        let typ = a.get("type").and_then(|v| v.as_str()).unwrap_or("");
        let room = a.get("room").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
        if self.s.mc6_room == Some(room) && matches!(typ, "add_pedal" | "remove" | "move" | "load_board") {
            self.mc6_follow(room);
            self.changed();
        }
        Ok(())
    }

    fn action_inner(&mut self, a: &Value) -> Result<(), String> {
        let s = |k: &str| a.get(k).and_then(|v| v.as_str()).map(|s| s.to_string());
        let u = |k: &str| a.get(k).and_then(|v| v.as_u64()).map(|v| v as u32);
        let f = |k: &str| a.get(k).and_then(|v| v.as_f64()).map(|v| v as f32);
        let room = u("room").unwrap_or(0);
        let id = u("id").unwrap_or(0);
        match s("type").as_deref().unwrap_or("") {
            "add_pedal" => {
                let kind = s("kind").ok_or("Which pedal?")?;
                self.add_pedal(room, &kind, s("file"), u("at").map(|v| v as usize))?;
            }
            "remove" => {
                let r = self.s.rooms.iter_mut().find(|r| r.id == room).ok_or("No such room")?;
                r.slots.retain(|x| x.id != id);
                self.tuners.remove(&(room, id));
                self.retain_targets(|t| !(t.room == room && t.slot == id));
                self.s.switches.retain(|t| !(t.room == room && t.slot == id));
                self.remote.send(Cmd::Remove { room, id });
                self.send_expr();
                self.send_switches();
                self.changed();
            }
            "move" => {
                let to = u("to").unwrap_or(0) as usize;
                let r = self.s.rooms.iter_mut().find(|r| r.id == room).ok_or("No such room")?;
                if let Some(i) = r.slots.iter().position(|x| x.id == id) {
                    let sl = r.slots.remove(i);
                    let to = to.min(r.slots.len());
                    r.slots.insert(to, sl);
                    self.remote.send(Cmd::Move { room, id, to });
                    self.changed();
                }
            }
            "toggle" => {
                let on = a.get("on").and_then(|v| v.as_bool()).unwrap_or(true);
                if let Some(sl) = self.slot_mut(room, id) {
                    sl.on = on;
                    self.remote.send(Cmd::SetOn { room, id, on });
                    self.changed();
                }
            }
            "set" => self.set(room, id, u("index").unwrap_or(0) as usize, f("value").unwrap_or(0.0)),
            "set_file" => {
                let file = s("file");
                let mut st = self.slot_mut(room, id).ok_or("No such pedal")?.clone();
                st.file = file;
                st.name.clear();
                let slot = self.build_slot(room, &mut st);
                if let Some(e) = st.specs.is_empty().then(|| st.note.clone()).flatten() {
                    return Err(e);
                }
                *self.slot_mut(room, id).unwrap() = st;
                self.remote.send(Cmd::Replace { room, slot });
                self.changed();
            }
            "rename" => {
                if let Some(sl) = self.slot_mut(room, id) {
                    sl.name = s("name").unwrap_or_default();
                    self.changed();
                }
            }
            "add_room" => {
                let kind = s("kind").unwrap_or_else(|| "empty".into());
                let id = self.add_room_of(&kind, s("name"));
                self.send_room_cfg(id);
                self.changed();
            }
            "master_out" => {
                let ch = (f("value").unwrap_or(0.0) as usize).min(board::OUTPUTS - 2);
                self.s.master_out = ch;
                self.remote.send(Cmd::MasterOut(ch));
                self.changed();
            }
            "jam_join" => {
                if let Some(v) = s("server") {
                    self.s.jam.server = v;
                }
                if let Some(v) = s("name") {
                    self.s.jam.name = v;
                }
                // a blank code box keeps the saved code
                if let Some(v) = s("code").filter(|c| !c.is_empty()) {
                    self.s.jam.code = v;
                }
                self.jam_join()?;
                self.changed();
            }
            "jam_leave" => {
                self.s.jam.on = false;
                self.jam_leave();
                self.changed();
            }
            "remove_room" => {
                self.s.rooms.retain(|r| r.id != room);
                self.loops.remove(&room);
                let _ = std::fs::remove_dir_all(self.home.join("loops").join(room.to_string()));
                self.retain_targets(|t| t.room != room);
                self.s.switches.retain(|t| t.room != room);
                self.remote.send(Cmd::RemoveRoom(room));
                self.changed();
            }
            "room" => {
                let r = self.s.rooms.iter_mut().find(|r| r.id == room).ok_or("No such room")?;
                if let Some(n) = s("name") {
                    r.name = n;
                }
                if let Some(v) = f("level") {
                    r.level = v.clamp(0.0, 2.0);
                }
                if let Some(v) = f("pan") {
                    r.pan = v.clamp(-1.0, 1.0);
                }
                if let Some(v) = a.get("mute").and_then(|v| v.as_bool()) {
                    r.mute = v;
                }
                if let Some(v) = a.get("input") {
                    if let Ok(i) = serde_json::from_value::<InputSel>(v.clone()) {
                        r.input = i;
                    }
                }
                if let Some(v) = a.get("output") {
                    if let Ok(o) = serde_json::from_value::<OutputSel>(v.clone()) {
                        r.output = o;
                    }
                }
                self.send_room_cfg(room);
                self.changed();
            }
            "expr_value" => {
                let k = u("pedal").unwrap_or(0) as usize;
                let p = self.s.pedals.get_mut(k).ok_or("No such pedal")?;
                p.value = f("value").unwrap_or(0.0).clamp(0.0, 1.0);
                self.remote.send(Cmd::Source(board::pedal_source(k), p.value));
            }
            "expr_learn" => self.learn = Some(Learn::Expression { pedal: u("pedal").unwrap_or(0) as usize }),
            "expr_assign" => {
                let k = u("pedal").unwrap_or(0) as usize;
                let key = s("key").ok_or("Which control?")?;
                // a knob follows one pedal at a time
                self.retain_targets(|t| !(t.room == room && t.slot == id && t.key == key));
                if !a.get("remove").and_then(|v| v.as_bool()).unwrap_or(false) {
                    let p = self.s.pedals.get_mut(k).ok_or("No such pedal")?;
                    p.targets.push(ExprTarget { room, slot: id, key, heel: f("heel").unwrap_or(0.0), toe: f("toe").unwrap_or(1.0) });
                }
                self.send_expr();
                self.changed();
            }
            "pedal_add" => {
                if self.s.pedals.len() >= board::PEDALS {
                    return Err(format!("The studio has room for {} expression pedals", board::PEDALS));
                }
                let n = self.s.pedals.len();
                self.s.pedals.push(new_pedal(n));
                self.send_pedals();
                self.changed();
            }
            "pedal_remove" => {
                let k = u("pedal").unwrap_or(0) as usize;
                if self.s.pedals.len() <= 1 || k >= self.s.pedals.len() {
                    return Err("The first pedal stays".into());
                }
                self.s.pedals.remove(k);
                self.send_pedals();
                self.changed();
            }
            "pedal_rename" => {
                let k = u("pedal").unwrap_or(0) as usize;
                if let Some(p) = self.s.pedals.get_mut(k) {
                    p.name = s("name").unwrap_or_default();
                    self.changed();
                }
            }
            "clock" => {
                let before = self.s.clock.outs;
                if let Some(o) = a.get("outs").and_then(|v| v.as_array()) {
                    for (n, x) in o.iter().enumerate().take(crate::midi::OUTS) {
                        self.s.clock.outs[n] = x.as_bool().unwrap_or(false);
                    }
                }
                if let Some(v) = a.get("follow").and_then(|v| v.as_bool()) {
                    self.s.clock.follow = v;
                }
                // an output newly getting clock while it runs: restart on the next bar so it gets a Start
                if before.iter().any(|x| *x) && (0..crate::midi::OUTS).any(|n| self.s.clock.outs[n] && !before[n]) {
                    self.remote.send(Cmd::ClockRun(false));
                }
                self.send_clock();
                self.changed();
            }
            "clock_restart" => {
                // Stop now, Start again on the next bar (gear that drifted lines up again)
                self.remote.send(Cmd::ClockRun(false));
                if self.s.clock.outs.iter().any(|x| *x) {
                    self.remote.send(Cmd::ClockRun(true));
                }
            }
            "tap_learn" => self.learn = Some(Learn::Tap),
            "tap_forget" => {
                self.s.clock.tap_cc = None;
                self.send_clock();
                self.changed();
            }
            "switch_learn" => self.learn = Some(Learn::Switch { room, slot: id }),
            "switch_clear" => {
                self.s.switches.retain(|t| !(t.room == room && t.slot == id));
                self.send_switches();
                self.changed();
            }
            "cancel_learn" => self.learn = None,
            "mc6_program" => {
                let name = crate::mc6::write()?;
                let target = if self.s.rooms.iter().any(|r| r.id == room) { room } else { self.s.rooms.first().map(|r| r.id).ok_or("No rooms yet")? };
                self.mc6_follow(target);
                self.message = Some(format!("The MC6 Pro ({name}) now has the studio bank. It controls {}; ROOM -/+ moves it.", self.room_name(target)));
                self.changed();
            }
            "midimix_program" => {
                let name = crate::midimix::write()?;
                let target = if self.s.rooms.iter().any(|r| r.id == room) { room } else { self.s.rooms.first().map(|r| r.id).ok_or("No rooms yet")? };
                self.mc6_follow(target);
                self.message = Some(format!("The MIDImix ({name}) now has the studio layout. It controls {}; Solo + Rec Arm 7/8 moves it.", self.room_name(target)));
                self.changed();
            }
            "mc6_room" => {
                if self.s.rooms.iter().any(|r| r.id == room) {
                    self.mc6_follow(room);
                    self.changed();
                }
            }
            "mc6_forget" => {
                for cc in crate::mc6::all_ccs() {
                    self.free_cc(cc, false);
                }
                self.s.mc6_room = None;
                self.resend_controls();
                self.changed();
            }
            "loop" => {
                let t = u("track").unwrap_or(0) as usize;
                let a = crate::loops::parse_action(&s("do").unwrap_or_default(), t).ok_or("Unknown loop action")?;
                self.loops.get_mut(&room).ok_or("No such room")?.action(a);
                return Ok(()); // the state comes back with the live readings
            }
            "wave_edit" => {
                let t = (u("track").unwrap_or(0) as usize).min(crate::loops::N - 1);
                let op = s("op").and_then(|o| crate::wavedit::Op::parse(&o, f("db").unwrap_or(0.0))).ok_or("Unknown edit")?;
                let n = |k: &str| a.get(k).and_then(|v| v.as_u64()).unwrap_or(0) as usize;
                self.wave_edit(room, t, op, n("start"), n("end"))?;
            }
            "wave_undo" => {
                let t = (u("track").unwrap_or(0) as usize).min(crate::loops::N - 1);
                self.wave_undo(room, t)?;
            }
            "loop_track" => {
                let t = (u("track").unwrap_or(0) as usize).min(crate::loops::N - 1);
                let r = self.s.rooms.iter_mut().find(|r| r.id == room).ok_or("No such room")?;
                let l = self.loops.get_mut(&room).ok_or("No such room")?;
                if let Some(v) = f("level") {
                    r.loops.levels[t] = v.clamp(0.0, 1.25);
                    l.level(t, r.loops.levels[t]);
                }
                if let Some(v) = f("pan") {
                    r.loops.pans[t] = v.clamp(-1.0, 1.0);
                    l.pan(t, r.loops.pans[t]);
                }
                self.changed();
            }
            "loop_cfg" => {
                let r = self.s.rooms.iter_mut().find(|r| r.id == room).ok_or("No such room")?;
                if let Some(q) = s("quantize") {
                    r.loops.quantize = match q.as_str() {
                        "off" => crate::loops::Quantize::Off,
                        "beat" => crate::loops::Quantize::Beat,
                        _ => crate::loops::Quantize::Measure,
                    };
                }
                if let Some(m) = a.get("monitor").and_then(|v| v.as_bool()) {
                    r.loops.monitor = m;
                }
                self.loop_cfg_changed(room);
            }
            "loop_learn" => {
                let t = u("track").unwrap_or(0) as usize;
                let action = crate::loops::parse_action(&s("do").unwrap_or_default(), t).ok_or("Unknown loop action")?;
                self.learn = Some(Learn::Loop { room, action });
            }
            "loop_forget" => {
                let cc = u("cc").unwrap_or(0) as u8;
                let r = self.s.rooms.iter_mut().find(|r| r.id == room).ok_or("No such room")?;
                r.loops.footswitches.retain(|(c, _)| *c != cc);
                self.loop_cfg_changed(room);
            }
            "midi_route" => {
                let r: crate::midi::MidiRoute = serde_json::from_value(a.get("route").cloned().unwrap_or_default()).map_err(|e| e.to_string())?;
                match self.s.midi_routes.iter_mut().find(|x| x.id == r.id) {
                    Some(x) => *x = r,
                    None => self.s.midi_routes.push(r),
                }
                self.router.lock().set_routes(&self.s.midi_routes);
                self.changed();
            }
            "midi_route_add" => {
                let id = self.id();
                let dest = if a.get("out").is_some() { crate::midi::Dest::Out(u("out").unwrap_or(0) as usize) } else { crate::midi::Dest::Studio };
                let name = match dest {
                    crate::midi::Dest::Studio => "Controllers → studio".to_string(),
                    crate::midi::Dest::Out(n) => format!("Controllers → MIDI out {}", n + 1),
                };
                self.s.midi_routes.push(crate::midi::MidiRoute { id, name, dest, enabled: true, processing: Default::default() });
                self.router.lock().set_routes(&self.s.midi_routes);
                self.changed();
            }
            "midi_route_remove" => {
                self.s.midi_routes.retain(|r| r.id != id);
                self.router.lock().set_routes(&self.s.midi_routes);
                self.changed();
            }
            // the native backend's Audio panel
            "audio_refresh" => {
                if let Some(c) = &self.audio {
                    c.send(crate::native::Req::Refresh);
                }
            }
            "audio_device" => {
                let c = self.audio.as_ref().ok_or("The audio devices are chosen outside the studio here")?;
                let mut choice = c.view.lock().choice.clone();
                if let Some(x) = s("input") {
                    choice.input = x;
                }
                if let Some(x) = s("output") {
                    choice.output = x;
                }
                if let Some(x) = s("asio") {
                    // another driver, with its own block size
                    choice.asio = x;
                    choice.block = 0;
                }
                if let Some(x) = u("block") {
                    choice.block = x as usize;
                }
                c.send(crate::native::Req::Use(choice));
            }
            "asio_settings" => {
                if let Some(c) = &self.audio {
                    c.send(crate::native::Req::AsioSettings);
                }
            }
            "midi_out_device" => {
                let n = u("n").unwrap_or(0) as usize;
                let name = s("name").unwrap_or_default();
                crate::midi::open_output(&mut self.router.lock(), n, &name)?;
                self.s.midi_outs.resize(crate::midi::OUTS, String::new());
                self.s.midi_outs[n] = name;
                self.changed();
            }
            "save_board" => self.save_board(room, &s("name").unwrap_or_default())?,
            "load_board" => self.load_board(room, &s("name").unwrap_or_default())?,
            "save_pedal_preset" => self.save_pedal_preset(room, id, &s("name").unwrap_or_default())?,
            "load_pedal_preset" => self.load_pedal_preset(room, id, &s("name").unwrap_or_default())?,
            // the composer: the page sends the whole song after each edit
            "song" => {
                let mut song: crate::compose::Song = serde_json::from_value(a.get("song").cloned().unwrap_or(Value::Null)).map_err(|e| format!("Bad song: {e}"))?;
                song.rev = song.rev.max(self.s.song.rev) + 1;
                self.s.song = song;
                self.send_song();
                self.changed();
            }
            "transport" => {
                let play = a.get("play").and_then(|v| v.as_bool()).unwrap_or(false);
                let from = a.get("from").and_then(|v| v.as_f64());
                if !play && self.seq.0 {
                    self.close_takes(self.seq.1);
                }
                self.remote.send(Cmd::Transport { play, from });
                if let Some(b) = from {
                    self.seq.1 = b;
                }
            }
            "record" => {
                self.recording = a.get("on").and_then(|v| v.as_bool()).unwrap_or(false);
                if !self.recording && !self.rec_open.is_empty() {
                    self.close_takes(self.seq.1);
                }
                self.remote.send(Cmd::SeqOpts { recording: self.recording, metronome: self.s.song.metronome });
                self.changed();
            }
            "song_new" => {
                let rev = self.s.song.rev + 1;
                self.s.song = crate::compose::Song { rev, ..Default::default() };
                self.remote.send(Cmd::Transport { play: false, from: Some(0.0) });
                self.send_song();
                self.changed();
            }
            "song_save" => {
                let name: String = s("name").unwrap_or_default().chars().filter(|c| c.is_alphanumeric() || " -_".contains(*c)).collect::<String>().trim().to_string();
                if name.is_empty() {
                    return Err("Name the song".into());
                }
                self.s.song.name = name.clone();
                let t = serde_json::to_string_pretty(&self.s.song).map_err(|e| e.to_string())?;
                std::fs::write(self.home.join("songs").join(format!("{name}.json")), t).map_err(|e| e.to_string())?;
                self.changed();
            }
            "song_open" => {
                let name = s("name").unwrap_or_default();
                if name.contains('/') || name.contains("..") {
                    return Err("Bad name".into());
                }
                let t = std::fs::read_to_string(self.home.join("songs").join(format!("{name}.json"))).map_err(|e| format!("Couldn't open {name}: {e}"))?;
                let mut song: crate::compose::Song = serde_json::from_str(&t).map_err(|e| e.to_string())?;
                song.rev = self.s.song.rev + 1;
                self.s.song = song;
                self.remote.send(Cmd::Transport { play: false, from: Some(0.0) });
                self.send_song();
                self.changed();
            }
            // hear a note as you draw it: on the track's channel in the studio
            "preview_note" => {
                let ch = (f("channel").unwrap_or(1.0).clamp(1.0, 16.0) as u8) - 1;
                let note = f("note").unwrap_or(60.0).clamp(0.0, 127.0) as u8;
                self.remote.send(Cmd::Midi([0x90 | ch, note, 100]));
                self.preview_off.push((std::time::Instant::now() + std::time::Duration::from_millis(300), ch, note));
            }
            // a note from the page's keyboard (or the composer): channel 1 unless given
            "note" => {
                let note = f("note").unwrap_or(60.0).clamp(0.0, 127.0) as u8;
                let vel = f("vel").unwrap_or(100.0).clamp(0.0, 127.0) as u8;
                let ch = (f("channel").unwrap_or(1.0).clamp(1.0, 16.0) as u8) - 1;
                let on = a.get("on").and_then(|v| v.as_bool()).unwrap_or(true);
                self.remote.send(Cmd::Midi(if on && vel > 0 { [0x90 | ch, note, vel] } else { [0x80 | ch, note, 0] }));
            }
            "all_notes_off" => {
                for ch in 0..16u8 {
                    self.remote.send(Cmd::Midi([0xB0 | ch, 64, 0]));
                    self.remote.send(Cmd::Midi([0xB0 | ch, 123, 0]));
                }
            }
            "tempo" => {
                self.s.tempo = f("bpm").unwrap_or(120.0).clamp(20.0, 300.0) as f64;
                self.remote.send(Cmd::Tempo(self.s.tempo));
                self.changed();
            }
            "master" => {
                self.s.master = f("value").unwrap_or(1.0).clamp(0.0, 2.0);
                self.remote.send(Cmd::Master(self.s.master));
                self.changed();
            }
            other => return Err(format!("Unknown action {other}")),
        }
        self.version += 1;
        Ok(())
    }

    // ------------------------------------------------------------ polling

    /// Read what the audio thread reported. Returns true if the board state changed
    /// (a footswitch or the expression pedal moved something).
    pub fn poll(&mut self) -> bool {
        self.remote.empty_trash();
        let now = std::time::Instant::now();
        let due: Vec<(u8, u8)> = self.preview_off.iter().filter(|p| p.0 <= now).map(|p| (p.1, p.2)).collect();
        self.preview_off.retain(|p| p.0 > now);
        for (ch, n) in due {
            self.remote.send(Cmd::Midi([0x80 | ch, n, 0]));
        }
        let mut changed = false;
        while let Ok(m) = self.remote.rx.pop() {
            match m {
                Msg::Reading { room, id, reading } => {
                    self.live.readings.insert(key(room, id), reading);
                }
                Msg::Meter { room, input, output } => {
                    self.live.meters.insert(room, (input, output));
                }
                Msg::Master { left, right } => self.live.master = (left, right),
                Msg::Param { room, id, index, value } => {
                    if let Some(sl) = self.slot_mut(room, id) {
                        if let Some(k) = sl.specs.get(index).map(|s| s.key.clone()) {
                            sl.params.insert(k, value);
                            let tae = sl.kind == "tae";
                            if tae {
                                self.tae_set(index, value);
                            }
                            changed = true;
                        }
                    }
                }
                Msg::On { room, id, on } => {
                    if let Some(sl) = self.slot_mut(room, id) {
                        sl.on = on;
                        changed = true;
                    }
                }
                Msg::Cc { channel, cc, value } => {
                    self.live.last_cc = Some((channel, cc, value));
                    if self.learn.is_none() && value >= 64 && (cc == crate::mc6::ROOM_PREV || cc == crate::mc6::ROOM_NEXT) {
                        if let Some(cur) = self.s.mc6_room {
                            let n = self.s.rooms.len();
                            if let Some(i) = self.s.rooms.iter().position(|r| r.id == cur) {
                                let j = if cc == crate::mc6::ROOM_NEXT { (i + 1) % n } else { (i + n - 1) % n };
                                let to = self.s.rooms[j].id;
                                self.mc6_follow(to);
                                self.message = Some(format!("The MC6 Pro now controls {}", self.room_name(to)));
                                changed = true;
                            }
                        }
                    }
                    if self.learn.is_none() {
                        if let (Some(r), Some(m)) = (self.s.mc6_room, crate::midimix::mix(cc)) {
                            self.mix_cc(r, m, value);
                            changed = true;
                        }
                    }
                    match self.learn.take() {
                        Some(Learn::Expression { pedal }) => {
                            if pedal < self.s.pedals.len() {
                                self.free_cc(cc, false);
                                self.s.pedals[pedal].cc = Some(cc);
                                self.message = Some(format!("{} is now CC {cc}", self.s.pedals[pedal].name));
                                self.resend_controls();
                                changed = true;
                            }
                        }
                        Some(Learn::Tap) => {
                            self.free_cc(cc, false);
                            self.s.clock.tap_cc = Some(cc);
                            self.message = Some(format!("Footswitch CC {cc} now taps the tempo"));
                            self.resend_controls();
                            changed = true;
                        }
                        Some(Learn::Switch { room, slot }) => {
                            self.free_cc(cc, true);
                            self.s.switches.retain(|t| !(t.room == room && t.slot == slot));
                            self.s.switches.push(SwitchState { cc, room, slot });
                            self.resend_controls();
                            self.message = Some(format!("Footswitch CC {cc} now turns that pedal on and off"));
                            changed = true;
                        }
                        Some(Learn::Loop { room, action }) => {
                            // one job per CC across the studio
                            self.free_cc(cc, false);
                            if let Some(r) = self.s.rooms.iter_mut().find(|r| r.id == room) {
                                r.loops.footswitches.push((cc, action));
                                self.message = Some(format!("Footswitch CC {cc}: {} in {}", action.label(), r.name));
                            }
                            self.resend_controls();
                            changed = true;
                        }
                        None => {}
                    }
                }
                Msg::Expr(k, v) => {
                    if let Some(x) = self.live.pedals.get_mut(k) {
                        *x = v;
                    }
                    if let Some(p) = self.s.pedals.get_mut(k) {
                        p.value = v;
                    }
                }
                Msg::Tempo(t) => {
                    // a tapped footswitch, or following MIDI clock
                    self.s.tempo = (t * 10.0).round() / 10.0;
                    changed = true;
                }
                Msg::Seq { playing, pos } => {
                    if self.seq.0 && !playing {
                        self.close_takes(pos);
                        changed = true;
                    }
                    self.seq = (playing, pos);
                }
                Msg::Rec { beat, msg } => {
                    if self.take(beat, msg) {
                        changed = true;
                    }
                }
            }
        }
        let mut readings = BTreeMap::new();
        for ((r, i), tap) in self.tuners.iter_mut() {
            readings.insert(key(*r, *i), tap.poll());
        }
        // the tuner reference follows its A4 knob
        for room in &self.s.rooms {
            for sl in room.slots.iter().filter(|s| s.kind == "tuner") {
                if let Some(t) = self.tuners.get_mut(&(room.id, sl.id)) {
                    t.reference = *sl.params.get("reference").unwrap_or(&440.0);
                }
            }
        }
        self.live.tuners = readings;
        for l in self.loops.values_mut() {
            l.poll();
        }
        if changed {
            self.changed();
        }
        changed
    }

    // ---------------------------------------------------------- snapshots

    pub fn state_json(&self) -> Value {
        let rooms: Vec<Value> = self
            .s
            .rooms
            .iter()
            .map(|r| {
                let slots: Vec<Value> = r
                    .slots
                    .iter()
                    .map(|s| {
                        let values: Vec<f32> = (0..s.specs.len()).map(|i| s.value(i)).collect();
                        json!({"id": s.id, "kind": s.kind, "name": s.name, "file": s.file, "on": s.on, "specs": s.specs, "values": values, "note": s.note})
                    })
                    .collect();
                let fs: Vec<Value> = r.loops.footswitches.iter().map(|(cc, a)| json!({"cc": cc, "label": a.label()})).collect();
                let q = match r.loops.quantize {
                    crate::loops::Quantize::Off => "off",
                    crate::loops::Quantize::Beat => "beat",
                    crate::loops::Quantize::Measure => "measure",
                };
                let loops = json!({"quantize": q, "monitor": r.loops.monitor, "levels": r.loops.levels, "pans": r.loops.pans, "footswitches": fs});
                let space = r.space.as_ref().map(|s| {
                    let values: Vec<f32> = (0..s.specs.len()).map(|i| s.value(i)).collect();
                    json!({"id": s.id, "kind": s.kind, "name": s.name, "file": s.file, "on": s.on, "specs": s.specs, "values": values, "note": s.note})
                });
                json!({"id": r.id, "name": r.name, "kind": r.kind, "input": r.input, "output": r.output, "level": r.level, "pan": r.pan, "mute": r.mute, "slots": slots, "space": space, "loops": loops})
            })
            .collect();
        let catalog: Vec<Entry> = catalog::entries();
        #[cfg(feature = "lv2")]
        let lv2 = self.lv2.as_ref().map(|h| h.list()).unwrap_or_default();
        #[cfg(not(feature = "lv2"))]
        let lv2: Vec<Value> = vec![];
        json!({
            "version": self.version,
            "sr": self.sr,
            "rooms": rooms,
            "pedals": self.s.pedals,
            "max_pedals": board::PEDALS,
            "clock": self.s.clock,
            "switches": self.s.switches,
            "mc6_room": self.s.mc6_room,
            "tempo": self.s.tempo,
            "song": self.s.song,
            "songs": self.song_names(),
            "master": self.s.master,
            "catalog": catalog,
            "library": {
                "nam": preset::list(&self.home, &["nam"]),
                "irs": preset::list(&self.home, &["wav"]).into_iter().filter(|p| !p.starts_with("sounds/")).collect::<Vec<_>>(),
                "sounds": ouroboros_pedals::sampler::list_sounds(&self.home),
                "lv2": lv2,
                "boards": preset::board_names(&self.home),
                "pedal_presets": self.pedal_presets(),
                "home": self.home,
            },
            "learn": self.learn,
            "loop_actions": crate::loops::learnable(),
            "midi": {
                "routes": self.s.midi_routes,
                "outs": self.s.midi_outs,
                "backend": self.backend,
                "devices": if self.backend == "native" { crate::midi::output_devices() } else { vec![] },
            },
            "message": self.message,
            "audio": self.audio.as_ref().map(|c| c.view.lock().clone()),
            "tae": self.tae_json(),
            "io": {"inputs": self.io.0, "outputs": self.io.1, "jam_slots": board::JAM_SLOTS},
            "room_kinds": ROOM_KINDS.iter().map(|(k, l)| json!({"kind": k, "label": l})).collect::<Vec<_>>(),
            "master_out": self.s.master_out,
            "jam_cfg": {"server": self.s.jam.server, "name": self.s.jam.name, "has_code": !self.s.jam.code.is_empty()},
        })
    }

    pub fn live_json(&self) -> Value {
        let loops: BTreeMap<String, Value> = self.loops.iter().map(|(id, l)| (id.to_string(), l.json())).collect();
        json!({"live": self.live, "loops": loops, "jam": self.jam_json(), "seq": {"playing": self.seq.0, "pos": self.seq.1, "recording": self.recording}})
    }

    // ------------------------------------------------------------ the composer

    /// Hand the song to the sequencer.
    pub fn send_song(&mut self) {
        self.s.song.tidy();
        let c = self.s.song.compile();
        self.remote.send(Cmd::Song(Box::new(c)));
        self.remote.send(Cmd::SeqOpts { recording: self.recording, metronome: self.s.song.metronome });
    }

    /// A note played while recording. Returns whether the song changed.
    fn take(&mut self, beat: f64, m: [u8; 3]) -> bool {
        let (st, n, v) = (m[0] & 0xF0, m[1], m[2]);
        let ch = m[0] & 0x0F;
        match st {
            0x90 if v > 0 => {
                self.rec_open.insert((ch, n), (beat, v));
                false
            }
            0x80 | 0x90 => match self.rec_open.remove(&(ch, n)) {
                Some((start, vel)) => {
                    // round the loop: the note ran to the loop's end
                    let end = if beat < start { self.s.song.loop_end.max(start + 0.0625) } else { beat };
                    self.s.song.record(start, end, n, vel);
                    self.send_song();
                    self.changed();
                    true
                }
                None => false,
            },
            _ => false,
        }
    }

    /// Notes still held when the song stops end there.
    fn close_takes(&mut self, at: f64) {
        let open: Vec<((u8, u8), (f64, u8))> = self.rec_open.drain().collect();
        for ((_, n), (start, vel)) in open {
            self.s.song.record(start, at.max(start + 0.0625), n, vel);
        }
        self.send_song();
        self.changed();
    }

    pub fn song_names(&self) -> Vec<String> {
        preset::list(&self.home.join("songs"), &["json"]).into_iter().map(|n| n.trim_end_matches(".json").to_string()).collect()
    }

    pub fn song_midi(&self) -> Vec<u8> {
        crate::compose::to_midi(&self.s.song, self.s.tempo)
    }

    /// A MIDI file becomes the song (the old one is kept if it was saved).
    pub fn import_midi(&mut self, bytes: &[u8], name: &str) -> Result<(), String> {
        let (mut song, tempo) = crate::compose::from_midi(bytes, name)?;
        song.rev = self.s.song.rev + 1;
        self.s.song = song;
        if let Some(t) = tempo {
            self.s.tempo = t.clamp(20.0, 300.0);
            self.remote.send(Cmd::Tempo(self.s.tempo));
        }
        self.send_song();
        self.changed();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn studio(home: &std::path::Path) -> Studio {
        let (_engine, remote) = board::Engine::new(48000.0, 256);
        Studio::new(48000.0, 256, home.to_path_buf(), remote, false)
    }

    #[test]
    fn rooms_by_type_none_or_many() {
        let home = std::env::temp_dir().join(format!("studio-kinds-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let mut st = studio(&home);
        // every room can go, down to none
        for id in st.s.rooms.iter().map(|r| r.id).collect::<Vec<_>>() {
            st.action(&json!({"type": "remove_room", "room": id})).unwrap();
        }
        assert!(st.s.rooms.is_empty());
        for _ in 0..3 {
            st.action(&json!({"type": "add_room", "kind": "bass"})).unwrap();
        }
        st.action(&json!({"type": "add_room", "kind": "jam"})).unwrap();
        st.action(&json!({"type": "add_room", "kind": "jam"})).unwrap();
        let names: Vec<&str> = st.s.rooms.iter().map(|r| r.name.as_str()).collect();
        assert_eq!(names, ["Bass", "Bass 2", "Bass 3", "Jam partner", "Jam partner 2"]);
        assert!(st.s.rooms[0].slots.iter().any(|s| s.kind == "rack_comp"));
        // each jam room takes the next partner
        assert_eq!(st.s.rooms[3].input, InputSel::Jam(0));
        assert_eq!(st.s.rooms[4].input, InputSel::Jam(1));
        // any input channel, straight out to any output pair, the master to another pair
        let b = st.s.rooms[1].id;
        st.action(&json!({"type": "room", "room": b, "input": {"kind": "mono", "input": 11}, "output": {"kind": "stereo", "output": 6}})).unwrap();
        st.action(&json!({"type": "master_out", "value": 2})).unwrap();
        assert_eq!(st.s.rooms[1].input, InputSel::Mono(11));
        assert_eq!(st.s.rooms[1].output, OutputSel::Stereo(6));
        assert_eq!(st.s.master_out, 2);
        let v = st.state_json();
        assert_eq!(v["io"]["inputs"], 16);
        assert!(v["jam_cfg"].get("code").is_none(), "the jam code never goes to the page");
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn mc6_follows_a_room_and_its_pedals() {
        let home = std::env::temp_dir().join(format!("studio-mc6-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let mut st = studio(&home);
        let guitar = st.s.rooms[0].id;
        let bass = st.s.rooms[1].id;
        st.action(&json!({"type": "mc6_room", "room": guitar})).unwrap();
        let fs = |st: &Studio, room: u32| st.s.rooms.iter().find(|r| r.id == room).unwrap().loops.footswitches.clone();
        assert!(fs(&st, guitar).contains(&(20, crate::loops::LoopAction::RecPlay(0))));
        assert!(fs(&st, guitar).contains(&(86, crate::loops::LoopAction::Clear(0))));
        assert_eq!(st.s.clock.tap_cc, Some(crate::mc6::TAP));
        let first = st.s.rooms[0].slots[0].id;
        assert!(st.s.switches.iter().any(|t| t.cc == crate::mc6::PEDAL && t.room == guitar && t.slot == first));
        // over to the bass room: the guitar room lets go of every CC
        st.action(&json!({"type": "mc6_room", "room": bass})).unwrap();
        assert!(fs(&st, guitar).is_empty());
        assert!(fs(&st, bass).contains(&(20, crate::loops::LoopAction::RecPlay(0))));
        assert!(st.s.switches.iter().all(|t| t.room != guitar || t.cc < 50 || t.cc > 55));
        // pedals added to the bass board get PDL switches; remove one and PDL 1 moves on
        st.action(&json!({"type": "add_pedal", "room": bass, "kind": "mod:chorus"})).unwrap();
        st.action(&json!({"type": "add_pedal", "room": bass, "kind": "rack83"})).unwrap();
        let b0 = st.s.rooms[1].slots[0].id;
        st.action(&json!({"type": "remove", "room": bass, "id": b0})).unwrap();
        let b1 = st.s.rooms[1].slots[0].id;
        assert!(st.s.switches.iter().any(|t| t.cc == crate::mc6::PEDAL && t.slot == b1));
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn midimix_faders_move_the_controlled_room() {
        let home = std::env::temp_dir().join(format!("studio-midimix-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let mut st = studio(&home);
        let bass = st.s.rooms[1].id;
        st.action(&json!({"type": "mc6_room", "room": bass})).unwrap();
        let mm = crate::midimix::mix;
        st.mix_cc(bass, mm(crate::midimix::LOOP_LEVEL + 2).unwrap(), 127);
        st.mix_cc(bass, mm(crate::midimix::LOOP_PAN).unwrap(), 0);
        st.mix_cc(bass, mm(crate::midimix::ROOM_LEVEL).unwrap(), 0);
        st.mix_cc(bass, mm(crate::midimix::MASTER).unwrap(), 127);
        let r = &st.s.rooms[1];
        assert_eq!(r.loops.levels[2], 1.0);
        assert_eq!(r.loops.pans[0], -1.0);
        assert_eq!(r.level, 0.0);
        assert_eq!(st.s.master, 1.0);
        // the Rec Arm buttons' stop/clear CCs reach the room's loops
        assert!(r.loops.footswitches.contains(&(30, crate::loops::LoopAction::StopClear(0))));
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn board_presets_keep_every_expression_pedal() {
        let home = std::env::temp_dir().join(format!("studio-presets-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let mut st = studio(&home);
        let guitar = st.s.rooms[0].id;
        let bass = st.s.rooms[1].id;
        let slot = |st: &Studio, room: u32, kind: &str| st.s.rooms.iter().find(|r| r.id == room).unwrap().slots.iter().find(|s| s.kind == kind).unwrap().id;
        let chorus = slot(&st, guitar, "mod:chorus");
        let delay = slot(&st, guitar, "rack83");
        st.action(&json!({"type": "pedal_add"})).unwrap();
        st.action(&json!({"type": "pedal_rename", "pedal": 1, "name": "Delay feet"})).unwrap();
        st.action(&json!({"type": "expr_assign", "pedal": 0, "room": guitar, "id": chorus, "key": "rate", "heel": 0.2, "toe": 0.9})).unwrap();
        st.action(&json!({"type": "expr_assign", "pedal": 1, "room": guitar, "id": delay, "key": "mix", "heel": 0.0, "toe": 0.6})).unwrap();
        // the guitar room in a hall, on
        let sp = st.s.rooms[0].space.as_ref().unwrap().id;
        st.action(&json!({"type": "set", "room": guitar, "id": sp, "index": 0, "value": 3.0})).unwrap();
        st.action(&json!({"type": "toggle", "room": guitar, "id": sp, "on": true})).unwrap();
        st.action(&json!({"type": "expr_assign", "pedal": 0, "room": guitar, "id": sp, "key": "mix", "heel": 0.0, "toe": 0.5})).unwrap();
        st.save_board(guitar, "Two pedals").unwrap();

        // into another room of the same studio: both pedals get their knobs
        st.load_board(bass, "Two pedals").unwrap();
        let on = |st: &Studio, k: usize, room: u32| st.s.pedals[k].targets.iter().filter(|t| t.room == room).map(|t| (t.key.clone(), t.heel, t.toe)).collect::<Vec<_>>();
        assert_eq!(on(&st, 0, bass).iter().filter(|t| t.0 == "rate").cloned().collect::<Vec<_>>(), vec![("rate".to_string(), 0.2, 0.9)]);
        assert_eq!(on(&st, 1, bass), vec![("mix".to_string(), 0.0, 0.6)]);
        // the guitar room keeps its own
        assert_eq!(on(&st, 1, guitar).len(), 1);
        // the space came with the board, with its knob on the pedal
        let bsp = st.s.rooms[1].space.as_ref().unwrap();
        assert!(bsp.on);
        assert_eq!(bsp.params.get("space"), Some(&3.0));
        assert!(st.s.pedals[0].targets.iter().any(|t| t.room == bass && t.slot == bsp.id && t.key == "mix"));

        // into a studio with only one pedal: the second is added, with its name
        let home2 = home.join("other");
        let mut st2 = studio(&home2);
        std::fs::create_dir_all(home2.join("presets/boards")).unwrap();
        for e in std::fs::read_dir(home.join("presets/boards")).unwrap().flatten() {
            std::fs::copy(e.path(), home2.join("presets/boards").join(e.file_name())).unwrap();
        }
        assert_eq!(st2.s.pedals.len(), 1);
        let g2 = st2.s.rooms[0].id;
        st2.load_board(g2, "Two pedals").unwrap();
        assert_eq!(st2.s.pedals.len(), 2);
        assert_eq!(st2.s.pedals[1].name, "Delay feet");
        assert_eq!(st2.s.pedals[1].cc, None, "its CC is learnt in this studio");
        assert_eq!(on(&st2, 1, g2), vec![("mix".to_string(), 0.0, 0.6)]);
        assert!(st2.message.as_deref().unwrap_or("").contains("Delay feet"));
        let _ = std::fs::remove_dir_all(&home);
    }
}

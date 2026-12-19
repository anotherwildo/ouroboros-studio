//! The control side: what's on every room's board, presets, the expression
//! pedal and MIDI learn, the library of captures/IRs/plugins, and the TAE.
//! Owns the `Remote` end of the audio engine; the web UI talks to this.

use crate::board::{self, Cmd, ExprAssign, InputSel, Msg, Remote, Room, Slot, SwitchAssign};
use crate::builtin::{TunerReading, TunerTap};
use crate::catalog::{self, Entry, Env};
use crate::pedal::{ParamSpec, Reading};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SlotState {
    pub id: u32,
    pub kind: String,
    pub name: String,
    #[serde(default)]
    pub file: Option<String>,
    pub on: bool,
    /// Values by control key, so presets survive new controls being added.
    pub params: BTreeMap<String, f32>,
    #[serde(skip)]
    pub specs: Vec<ParamSpec>,
    #[serde(skip)]
    pub note: Option<String>,
}

impl SlotState {
    pub fn value(&self, i: usize) -> f32 {
        let s = &self.specs[i];
        s.clamp(*self.params.get(&s.key).unwrap_or(&s.default))
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RoomState {
    pub id: u32,
    pub name: String,
    pub input: InputSel,
    pub level: f32,
    pub pan: f32,
    pub mute: bool,
    pub slots: Vec<SlotState>,
}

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
    pub cc: Option<u8>,
    pub value: f32,
    pub targets: Vec<ExprTarget>,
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
    pub expr: ExprState,
    pub switches: Vec<SwitchState>,
    pub tempo: f64,
    pub master: f32,
    pub next_id: u32,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BoardPreset {
    pub slots: Vec<SlotState>,
    /// Expression targets on this board, by position in `slots`.
    #[serde(default)]
    pub expr: Vec<(usize, String, f32, f32)>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(tag = "what", rename_all = "snake_case")]
pub enum Learn {
    Expression,
    Switch { room: u32, slot: u32 },
}

#[derive(Default, Serialize)]
pub struct Live {
    pub meters: BTreeMap<u32, (f32, f32)>,
    pub master: (f32, f32),
    pub readings: BTreeMap<String, Reading>,
    pub tuners: BTreeMap<String, TunerReading>,
    pub expr: f32,
    pub last_cc: Option<(u8, u8, u8)>,
}

pub struct Studio {
    pub s: Session,
    pub sr: f32,
    pub max_block: usize,
    pub home: PathBuf,
    remote: Remote,
    tuners: HashMap<(u32, u32), TunerTap>,
    #[cfg(feature = "lv2")]
    pub lv2: Option<crate::lv2host::Lv2Host>,
    #[cfg(feature = "tae")]
    tae: Option<tae_core::Controller>,
    pub learn: Option<Learn>,
    pub live: Live,
    pub version: u64,
    pub message: Option<String>,
    autosave: bool,
}

fn key(room: u32, id: u32) -> String {
    format!("{room}:{id}")
}

impl Studio {
    pub fn new(sr: f32, max_block: usize, home: PathBuf, remote: Remote, autosave: bool) -> Self {
        for d in ["nam", "irs", "presets/boards", "presets/pedals"] {
            let _ = std::fs::create_dir_all(home.join(d));
        }
        let mut st = Self {
            s: Session {
                rooms: vec![],
                expr: ExprState { cc: Some(11), value: 0.0, targets: vec![] },
                switches: vec![],
                tempo: 120.0,
                master: 1.0,
                next_id: 1,
            },
            sr,
            max_block,
            home,
            remote,
            tuners: HashMap::new(),
            #[cfg(feature = "lv2")]
            lv2: Some(crate::lv2host::Lv2Host::new(max_block)),
            #[cfg(feature = "tae")]
            tae: None,
            learn: None,
            live: Live::default(),
            version: 1,
            message: None,
            autosave,
        };
        let saved = st.home.join("session.json");
        let session = std::fs::read_to_string(&saved).ok().and_then(|t| serde_json::from_str::<Session>(&t).ok());
        match session {
            Some(s) if autosave => st.restore(s),
            _ => st.default_rooms(),
        }
        st
    }

    fn default_rooms(&mut self) {
        let rooms = [("Guitar", InputSel::Mono(0)), ("Bass", InputSel::Mono(1)), ("Keys", InputSel::Stereo(2)), ("Vocals", InputSel::Mono(1))];
        for (name, input) in rooms {
            self.add_room(name, input);
        }
        // a starter guitar board
        let g = self.s.rooms[0].id;
        for k in ["tuner", "gate", "drive:green_drive", "mod:chorus", "rack83", "starfield"] {
            let _ = self.add_pedal(g, k, None, None);
        }
        if let Some(t) = self.s.rooms[0].slots.iter_mut().find(|s| s.kind == "tuner") {
            t.on = false;
        }
        self.resend_room(g);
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
        let built = catalog::build(&st.kind, st.file.as_deref(), &self.env());
        let pedal: Box<dyn crate::pedal::Pedal> = match built {
            Ok(mut b) => {
                st.specs = b.specs;
                if st.name.is_empty() {
                    st.name = b.name;
                }
                st.note = b.note;
                if let Some(tap) = b.tuner.take() {
                    self.tuners.insert((room, st.id), tap);
                }
                b.pedal
            }
            Err(e) => {
                // keep its place on the board so the preset isn't lost
                st.note = Some(e);
                st.specs = vec![];
                Box::new(crate::pedal::Thru)
            }
        };
        let mut slot = Slot::new(st.id, st.on, pedal, self.max_block);
        for i in 0..st.specs.len() {
            let v = st.value(i);
            slot.pedal_mut().set(i, v);
        }
        if st.kind == "tae" {
            self.ensure_tae();
        }
        slot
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
        self.send_expr();
        self.send_switches();
    }

    fn restore(&mut self, s: Session) {
        for r in &s.rooms {
            self.remote.send(Cmd::AddRoom(Room::new(r.id, r.input, self.sr, self.max_block)));
        }
        self.s = s;
        let ids: Vec<u32> = self.s.rooms.iter().map(|r| r.id).collect();
        for id in ids {
            self.send_room_cfg(id);
            self.resend_room(id);
        }
        self.remote.send(Cmd::Tempo(self.s.tempo));
        self.remote.send(Cmd::Master(self.s.master));
        self.remote.send(Cmd::ExprCc(self.s.expr.cc));
        self.remote.send(Cmd::ExprValue(self.s.expr.value));
    }

    fn send_room_cfg(&mut self, room: u32) {
        if let Some(r) = self.s.rooms.iter().find(|r| r.id == room) {
            let c = Cmd::RoomCfg { room, input: r.input, level: r.level, pan: r.pan, mute: r.mute };
            self.remote.send(c);
        }
    }

    fn send_expr(&mut self) {
        let mut v = Vec::new();
        for t in &self.s.expr.targets {
            let Some(r) = self.s.rooms.iter().find(|r| r.id == t.room) else { continue };
            let Some(sl) = r.slots.iter().find(|s| s.id == t.slot) else { continue };
            let Some(i) = sl.specs.iter().position(|p| p.key == t.key) else { continue };
            v.push(ExprAssign::new(t.room, t.slot, i, t.heel, t.toe, sl.specs[i].clone()));
        }
        self.remote.send(Cmd::Expr(Box::new(v)));
        self.remote.send(Cmd::ExprValue(self.s.expr.value));
    }

    fn send_switches(&mut self) {
        let v = self.s.switches.iter().map(|s| SwitchAssign { cc: s.cc, room: s.room, slot: s.slot }).collect();
        self.remote.send(Cmd::Switches(Box::new(v)));
    }

    // -------------------------------------------------------------- rooms

    pub fn add_room(&mut self, name: &str, input: InputSel) -> u32 {
        let id = self.id();
        self.s.rooms.push(RoomState { id, name: name.into(), input, level: 1.0, pan: 0.0, mute: false, slots: vec![] });
        self.remote.send(Cmd::AddRoom(Room::new(id, input, self.sr, self.max_block)));
        self.changed();
        id
    }

    // ------------------------------------------------------------- pedals

    pub fn add_pedal(&mut self, room: u32, kind: &str, file: Option<String>, at: Option<usize>) -> Result<u32, String> {
        let id = self.id();
        let mut st = SlotState { id, kind: kind.into(), name: String::new(), file, on: true, params: BTreeMap::new(), specs: vec![], note: None };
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
            self.s.expr.targets.push(ExprTarget { room, slot: id, key: "position".into(), heel: 0.0, toe: 1.0 });
            self.send_expr();
        }
        self.changed();
        Ok(id)
    }

    fn slot_mut(&mut self, room: u32, id: u32) -> Option<&mut SlotState> {
        self.s.rooms.iter_mut().find(|r| r.id == room)?.slots.iter_mut().find(|s| s.id == id)
    }

    pub fn set(&mut self, room: u32, id: u32, index: usize, value: f32) {
        let Some(sl) = self.slot_mut(room, id) else { return };
        let Some(spec) = sl.specs.get(index).cloned() else { return };
        let v = spec.clamp(value);
        sl.params.insert(spec.key.clone(), v);
        let is_tae = sl.kind == "tae";
        self.remote.send(Cmd::Set { room, id, index, value: v });
        if is_tae {
            self.tae_set(index, v);
        }
        self.changed();
    }

    // ---------------------------------------------------------------- TAE

    #[cfg(feature = "tae")]
    fn ensure_tae(&mut self) {
        if self.tae.is_none() {
            self.tae = Some(if std::env::var("TAE_DEMO").is_ok() {
                tae_core::Controller::start_demo()
            } else {
                tae_core::Controller::start_alsa("Ouroboros Studio")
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

    // ------------------------------------------------------------- presets

    fn safe(name: &str) -> String {
        name.chars().filter(|c| c.is_alphanumeric() || " -_.".contains(*c)).collect::<String>().trim().to_string()
    }

    fn list(dir: &Path, ext: &[&str]) -> Vec<String> {
        let mut out = vec![];
        fn walk(base: &Path, d: &Path, ext: &[&str], out: &mut Vec<String>) {
            let Ok(rd) = std::fs::read_dir(d) else { return };
            for e in rd.flatten() {
                let p = e.path();
                if p.is_dir() {
                    walk(base, &p, ext, out);
                } else if p.extension().map(|x| ext.iter().any(|e| x.eq_ignore_ascii_case(e))).unwrap_or(false) {
                    if let Ok(rel) = p.strip_prefix(base) {
                        out.push(rel.to_string_lossy().to_string());
                    }
                }
            }
        }
        walk(dir, dir, ext, &mut out);
        out.sort();
        out
    }

    pub fn save_board(&mut self, room: u32, name: &str) -> Result<(), String> {
        let r = self.s.rooms.iter().find(|r| r.id == room).ok_or("No such room")?;
        let expr = self
            .s
            .expr
            .targets
            .iter()
            .filter(|t| t.room == room)
            .filter_map(|t| r.slots.iter().position(|s| s.id == t.slot).map(|i| (i, t.key.clone(), t.heel, t.toe)))
            .collect();
        let p = BoardPreset { slots: r.slots.clone(), expr };
        let n = Self::safe(name);
        if n.is_empty() {
            return Err("Give the preset a name".into());
        }
        std::fs::write(self.home.join("presets/boards").join(format!("{n}.json")), serde_json::to_string_pretty(&p).unwrap()).map_err(|e| e.to_string())?;
        self.message = Some(format!("Saved board preset “{n}”"));
        self.changed();
        Ok(())
    }

    pub fn load_board(&mut self, room: u32, name: &str) -> Result<(), String> {
        let path = self.home.join("presets/boards").join(format!("{}.json", Self::safe(name)));
        let p: BoardPreset = serde_json::from_str(&std::fs::read_to_string(&path).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
        // fresh ids so footswitches and expression on other rooms never collide
        let mut slots = p.slots;
        for s in slots.iter_mut() {
            s.id = self.id();
        }
        self.s.expr.targets.retain(|t| t.room != room);
        self.s.switches.retain(|t| t.room != room);
        for (i, k, heel, toe) in p.expr {
            if let Some(s) = slots.get(i) {
                self.s.expr.targets.push(ExprTarget { room, slot: s.id, key: k, heel, toe });
            }
        }
        let r = self.s.rooms.iter_mut().find(|r| r.id == room).ok_or("No such room")?;
        r.slots = slots;
        self.resend_room(room);
        self.message = Some(format!("Loaded “{}”", Self::safe(name)));
        self.changed();
        Ok(())
    }

    pub fn save_pedal_preset(&mut self, room: u32, id: u32, name: &str) -> Result<(), String> {
        let sl = self.slot_mut(room, id).ok_or("No such pedal")?.clone();
        let dir = self.home.join("presets/pedals").join(Self::safe(&sl.kind.replace(':', "_")));
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let n = Self::safe(name);
        std::fs::write(dir.join(format!("{n}.json")), serde_json::to_string_pretty(&sl.params).unwrap()).map_err(|e| e.to_string())?;
        self.message = Some(format!("Saved {} preset “{n}”", sl.name));
        self.changed();
        Ok(())
    }

    pub fn load_pedal_preset(&mut self, room: u32, id: u32, name: &str) -> Result<(), String> {
        let sl = self.slot_mut(room, id).ok_or("No such pedal")?.clone();
        let path = self.home.join("presets/pedals").join(Self::safe(&sl.kind.replace(':', "_"))).join(format!("{}.json", Self::safe(name)));
        let params: BTreeMap<String, f32> = serde_json::from_str(&std::fs::read_to_string(path).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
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
                let names: Vec<String> = Self::list(&e.path(), &["json"]).into_iter().map(|n| n.trim_end_matches(".json").to_string()).collect();
                m.insert(kind, names);
            }
        }
        m
    }

    // -------------------------------------------------------- actions (UI)

    /// Apply one action from the web UI. Returns an error message for the UI to show.
    pub fn action(&mut self, a: &Value) -> Result<(), String> {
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
                self.s.expr.targets.retain(|t| !(t.room == room && t.slot == id));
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
                let name = s("name").unwrap_or_else(|| "New room".into());
                self.add_room(&name, InputSel::Mono(0));
            }
            "remove_room" => {
                self.s.rooms.retain(|r| r.id != room);
                self.s.expr.targets.retain(|t| t.room != room);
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
                self.send_room_cfg(room);
                self.changed();
            }
            "expr_value" => {
                self.s.expr.value = f("value").unwrap_or(0.0).clamp(0.0, 1.0);
                self.remote.send(Cmd::ExprValue(self.s.expr.value));
            }
            "expr_learn" => self.learn = Some(Learn::Expression),
            "expr_assign" => {
                let key = s("key").ok_or("Which control?")?;
                self.s.expr.targets.retain(|t| !(t.room == room && t.slot == id && t.key == key));
                if !a.get("remove").and_then(|v| v.as_bool()).unwrap_or(false) {
                    self.s.expr.targets.push(ExprTarget { room, slot: id, key, heel: f("heel").unwrap_or(0.0), toe: f("toe").unwrap_or(1.0) });
                }
                self.send_expr();
                self.changed();
            }
            "switch_learn" => self.learn = Some(Learn::Switch { room, slot: id }),
            "switch_clear" => {
                self.s.switches.retain(|t| !(t.room == room && t.slot == id));
                self.send_switches();
                self.changed();
            }
            "cancel_learn" => self.learn = None,
            "save_board" => self.save_board(room, &s("name").unwrap_or_default())?,
            "load_board" => self.load_board(room, &s("name").unwrap_or_default())?,
            "save_pedal_preset" => self.save_pedal_preset(room, id, &s("name").unwrap_or_default())?,
            "load_pedal_preset" => self.load_pedal_preset(room, id, &s("name").unwrap_or_default())?,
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
                    match self.learn.take() {
                        Some(Learn::Expression) => {
                            self.s.expr.cc = Some(cc);
                            self.remote.send(Cmd::ExprCc(Some(cc)));
                            self.message = Some(format!("Expression pedal is now CC {cc}"));
                            changed = true;
                        }
                        Some(Learn::Switch { room, slot }) => {
                            self.s.switches.retain(|t| !(t.room == room && t.slot == slot));
                            self.s.switches.push(SwitchState { cc, room, slot });
                            self.send_switches();
                            self.message = Some(format!("Footswitch CC {cc} now turns that pedal on and off"));
                            changed = true;
                        }
                        None => {}
                    }
                }
                Msg::Expr(v) => {
                    self.live.expr = v;
                    self.s.expr.value = v;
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
                json!({"id": r.id, "name": r.name, "input": r.input, "level": r.level, "pan": r.pan, "mute": r.mute, "slots": slots})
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
            "expr": self.s.expr,
            "switches": self.s.switches,
            "tempo": self.s.tempo,
            "master": self.s.master,
            "catalog": catalog,
            "library": {
                "nam": Self::list(&self.home, &["nam"]),
                "irs": Self::list(&self.home, &["wav"]),
                "lv2": lv2,
                "boards": Self::list(&self.home.join("presets/boards"), &["json"]).into_iter().map(|n| n.trim_end_matches(".json").to_string()).collect::<Vec<_>>(),
                "pedal_presets": self.pedal_presets(),
                "home": self.home,
            },
            "learn": self.learn,
            "message": self.message,
            "tae": self.tae_json(),
        })
    }

    pub fn live_json(&self) -> Value {
        json!({"live": self.live})
    }
}

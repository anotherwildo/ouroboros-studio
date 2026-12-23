//! The plugin's board: its pedals, what's on the expression pedal and the 8
//! macros, footswitches, and presets. Saved in the DAW project, and the board
//! and pedal presets are the same files the studio uses.

use ouroboros_pedals::board::{self, Cmd, ExprAssign, InputSel, Msg, Remote, Room, SwitchAssign};
use ouroboros_pedals::builtin::{TunerReading, TunerTap};
use ouroboros_pedals::catalog::Env;
use ouroboros_pedals::pedal::Reading;
use ouroboros_pedals::preset::{self, BoardPreset, SlotState};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::PathBuf;

pub const ROOM: u32 = 1;

/// Something a control can follow: the expression pedal (0) or a macro (1–8).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Target {
    pub src: usize,
    pub slot: u32,
    pub key: String,
    pub heel: f32,
    pub toe: f32,
}

/// What the DAW saves with the project.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Saved {
    pub slots: Vec<SlotState>,
    #[serde(default)]
    pub targets: Vec<Target>,
    #[serde(default)]
    pub switches: Vec<(u8, u32)>,
    #[serde(default = "cc11")]
    pub expr_cc: Option<u8>,
    #[serde(default)]
    pub next_id: u32,
}

fn cc11() -> Option<u8> {
    Some(11)
}

impl Default for Saved {
    fn default() -> Self {
        Self { slots: vec![], targets: vec![], switches: vec![], expr_cc: Some(11), next_id: 1 }
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Learn {
    Expression,
    Switch(u32),
}

pub struct Control {
    pub s: Saved,
    remote: Option<Remote>,
    pub sr: f32,
    max_block: usize,
    pub stereo_in: bool,
    pub lib: PathBuf,
    #[cfg(target_os = "linux")]
    pub lv2: Option<ouroboros_pedals::lv2host::Lv2Host>,
    tuners: HashMap<u32, TunerTap>,
    pub readings: HashMap<u32, Reading>,
    pub tuner: HashMap<u32, TunerReading>,
    pub meter: (f32, f32),
    pub learn: Option<Learn>,
    pub last_cc: Option<(u8, u8, u8)>,
    pub message: Option<String>,
    /// Bumped on every change so the DAW knows to save.
    pub version: u64,
}

impl Default for Control {
    fn default() -> Self {
        let mut s = Saved::default();
        // a starter board
        let entries = ouroboros_pedals::catalog::entries();
        for (i, k) in ["gate", "drive:green_drive", "mod:chorus", "rack83", "starfield"].iter().enumerate() {
            let mut st = SlotState::new(i as u32 + 1, k, None);
            // named now, so the saved state is the same before and after the audio starts
            st.name = entries.iter().find(|e| e.id == *k).map(|e| e.name.clone()).unwrap_or_default();
            s.slots.push(st);
        }
        s.next_id = 10;
        Self {
            s,
            remote: None,
            sr: 48000.0,
            max_block: 1024,
            stereo_in: true,
            lib: preset::library(),
            #[cfg(target_os = "linux")]
            lv2: None,
            tuners: HashMap::new(),
            readings: HashMap::new(),
            tuner: HashMap::new(),
            meter: (0.0, 0.0),
            learn: None,
            last_cc: None,
            message: None,
            version: 1,
        }
    }
}

impl Control {
    fn env(&self) -> Env<'_> {
        Env {
            sr: self.sr,
            max_block: self.max_block,
            library: &self.lib,
            #[cfg(target_os = "linux")]
            lv2: self.lv2.as_ref(),
        }
    }

    fn send(&mut self, c: Cmd) {
        if let Some(r) = self.remote.as_mut() {
            r.send(c);
        }
    }

    fn changed(&mut self) {
        self.version += 1;
    }

    fn id(&mut self) -> u32 {
        self.s.next_id = self.s.next_id.max(1) + 1;
        self.s.next_id
    }

    /// Hook up to a freshly built engine (the plugin was (re)initialised) and
    /// build every pedal for it.
    pub fn attach(&mut self, remote: Remote, sr: f32, max_block: usize, stereo_in: bool) {
        self.remote = Some(remote);
        self.sr = sr;
        self.max_block = max_block.max(64);
        self.stereo_in = stereo_in;
        #[cfg(target_os = "linux")]
        if self.lv2.is_none() {
            self.lv2 = Some(ouroboros_pedals::lv2host::Lv2Host::new(crate::MAX_BLOCK));
        }
        let input = if stereo_in { InputSel::Stereo(0) } else { InputSel::Mono(0) };
        let room = Room::new(ROOM, input, sr, crate::MAX_BLOCK);
        self.send(Cmd::AddRoom(room));
        self.rebuild();
    }

    /// Rebuild the whole board from the saved state.
    pub fn rebuild(&mut self) {
        let mut slots = std::mem::take(&mut self.s.slots);
        let mut built = Vec::with_capacity(board::MAX_SLOTS);
        self.tuners.clear();
        for st in slots.iter_mut() {
            let b = preset::build_slot(st, &self.env(), crate::MAX_BLOCK);
            if let Some(t) = b.tuner {
                self.tuners.insert(st.id, t);
            }
            built.push(b.slot);
        }
        self.s.slots = slots;
        self.send(Cmd::ReplaceBoard { room: ROOM, slots: Box::new(built) });
        self.send_targets();
        self.send_switches();
        let cc = self.s.expr_cc;
        self.send(Cmd::ExprCc(cc));
        self.changed();
    }

    fn send_targets(&mut self) {
        let mut v = Vec::new();
        for t in &self.s.targets {
            let Some(sl) = self.s.slots.iter().find(|s| s.id == t.slot) else { continue };
            let Some(i) = sl.specs.iter().position(|p| p.key == t.key) else { continue };
            v.push(ExprAssign::new(ROOM, t.slot, i, t.heel, t.toe, sl.specs[i].clone()).from_source(t.src));
        }
        self.send(Cmd::Expr(Box::new(v)));
    }

    fn send_switches(&mut self) {
        let v = self.s.switches.iter().map(|(cc, slot)| SwitchAssign { cc: *cc, room: ROOM, slot: *slot }).collect();
        self.send(Cmd::Switches(Box::new(v)));
    }

    // ---------------------------------------------------------------- edits

    pub fn add(&mut self, kind: &str, file: Option<String>) -> Result<(), String> {
        let id = self.id();
        let mut st = SlotState::new(id, kind, file);
        let b = preset::build_slot(&mut st, &self.env(), crate::MAX_BLOCK);
        if st.specs.is_empty() {
            return Err(st.note.unwrap_or_else(|| "That pedal couldn't be added".into()));
        }
        if let Some(t) = b.tuner {
            self.tuners.insert(id, t);
        }
        let at = self.s.slots.len();
        self.s.slots.push(st);
        self.send(Cmd::Insert { room: ROOM, at, slot: b.slot });
        // volume, wah and pitch bend follow the expression pedal from the start
        if matches!(kind, "volume" | "wah" | "pitch:whammy") {
            self.s.targets.push(Target { src: 0, slot: id, key: "position".into(), heel: 0.0, toe: 1.0 });
            self.send_targets();
        }
        self.changed();
        Ok(())
    }

    pub fn remove(&mut self, id: u32) {
        self.s.slots.retain(|s| s.id != id);
        self.s.targets.retain(|t| t.slot != id);
        self.s.switches.retain(|t| t.1 != id);
        self.tuners.remove(&id);
        self.send(Cmd::Remove { room: ROOM, id });
        self.send_targets();
        self.send_switches();
        self.changed();
    }

    pub fn move_to(&mut self, id: u32, to: usize) {
        if let Some(i) = self.s.slots.iter().position(|s| s.id == id) {
            let sl = self.s.slots.remove(i);
            let to = to.min(self.s.slots.len());
            self.s.slots.insert(to, sl);
            self.send(Cmd::Move { room: ROOM, id, to });
            self.changed();
        }
    }

    pub fn toggle(&mut self, id: u32) {
        if let Some(sl) = self.s.slots.iter_mut().find(|s| s.id == id) {
            sl.on = !sl.on;
            let on = sl.on;
            self.send(Cmd::SetOn { room: ROOM, id, on });
            self.changed();
        }
    }

    pub fn set(&mut self, id: u32, index: usize, value: f32) {
        let Some(sl) = self.s.slots.iter_mut().find(|s| s.id == id) else { return };
        let Some(spec) = sl.specs.get(index) else { return };
        let v = spec.clamp(value);
        let rebuild = spec.rebuild;
        sl.params.insert(spec.key.clone(), v);
        if rebuild {
            // this control decides what gets built (a drum kit): rebuild the pedal here
            self.rebuild_slot(id);
        } else {
            self.send(Cmd::Set { room: ROOM, id, index, value: v });
        }
        self.changed();
    }

    fn rebuild_slot(&mut self, id: u32) {
        let Some(i) = self.s.slots.iter().position(|s| s.id == id) else { return };
        let mut st = self.s.slots[i].clone();
        let b = preset::build_slot(&mut st, &self.env(), crate::MAX_BLOCK);
        self.s.slots[i] = st;
        self.send(Cmd::Replace { room: ROOM, slot: b.slot });
        self.send_targets();
    }

    pub fn set_file(&mut self, id: u32, file: String) -> Result<(), String> {
        let Some(i) = self.s.slots.iter().position(|s| s.id == id) else { return Ok(()) };
        let mut st = self.s.slots[i].clone();
        st.file = Some(file);
        st.name.clear();
        let b = preset::build_slot(&mut st, &self.env(), crate::MAX_BLOCK);
        if st.specs.is_empty() {
            return Err(st.note.unwrap_or_default());
        }
        self.s.slots[i] = st;
        self.send(Cmd::Replace { room: ROOM, slot: b.slot });
        self.send_targets();
        self.changed();
        Ok(())
    }

    pub fn target(&self, src: usize, slot: u32, key: &str) -> bool {
        self.s.targets.iter().any(|t| t.src == src && t.slot == slot && t.key == key)
    }

    /// Put a control on the expression pedal (0) or a macro (1–8), or take it off.
    pub fn toggle_target(&mut self, src: usize, slot: u32, key: &str) {
        if self.target(src, slot, key) {
            self.s.targets.retain(|t| !(t.src == src && t.slot == slot && t.key == key));
        } else {
            self.s.targets.push(Target { src, slot, key: key.into(), heel: 0.0, toe: 1.0 });
        }
        self.send_targets();
        self.changed();
    }

    pub fn set_range(&mut self, n: usize, heel: f32, toe: f32) {
        if let Some(t) = self.s.targets.get_mut(n) {
            t.heel = heel.clamp(0.0, 1.0);
            t.toe = toe.clamp(0.0, 1.0);
            self.send_targets();
            self.changed();
        }
    }

    pub fn remove_target(&mut self, n: usize) {
        if n < self.s.targets.len() {
            self.s.targets.remove(n);
            self.send_targets();
            self.changed();
        }
    }

    pub fn clear_switch(&mut self, slot: u32) {
        self.s.switches.retain(|t| t.1 != slot);
        self.send_switches();
        self.changed();
    }

    // -------------------------------------------------------------- presets

    pub fn to_preset(&self) -> BoardPreset {
        let pos = |id: u32| self.s.slots.iter().position(|s| s.id == id);
        BoardPreset {
            slots: self.s.slots.clone(),
            expr: self.s.targets.iter().filter(|t| t.src == 0).filter_map(|t| pos(t.slot).map(|i| (i, t.key.clone(), t.heel, t.toe))).collect(),
            macros: self.s.targets.iter().filter(|t| t.src > 0).filter_map(|t| pos(t.slot).map(|i| (t.src, i, t.key.clone(), t.heel, t.toe))).collect(),
            ..Default::default()
        }
    }

    pub fn save_board(&mut self, name: &str) {
        match preset::save_board(&self.lib, name, &self.to_preset()) {
            Ok(n) => self.message = Some(format!("Saved board “{n}”")),
            Err(e) => self.message = Some(e),
        }
    }

    pub fn load_board(&mut self, name: &str) {
        let p = match preset::load_board(&self.lib, name) {
            Ok(p) => p,
            Err(e) => {
                self.message = Some(e);
                return;
            }
        };
        let mut slots = p.slots;
        for s in slots.iter_mut() {
            s.id = self.id();
        }
        let mut targets = vec![];
        for (i, k, heel, toe) in p.expr {
            if let Some(s) = slots.get(i) {
                targets.push(Target { src: 0, slot: s.id, key: k, heel, toe });
            }
        }
        for (src, i, k, heel, toe) in p.macros {
            if let Some(s) = slots.get(i) {
                targets.push(Target { src, slot: s.id, key: k, heel, toe });
            }
        }
        self.s.slots = slots;
        self.s.targets = targets;
        self.s.switches.clear();
        self.rebuild();
        self.message = Some(format!("Loaded “{name}”"));
    }

    pub fn save_pedal(&mut self, id: u32, name: &str) {
        let Some(sl) = self.s.slots.iter().find(|s| s.id == id).cloned() else { return };
        self.message = Some(match preset::save_pedal(&self.lib, &sl.kind, name, &sl.params) {
            Ok(n) => format!("Saved {} preset “{n}”", sl.name),
            Err(e) => e,
        });
    }

    pub fn load_pedal(&mut self, id: u32, name: &str) {
        let Some(sl) = self.s.slots.iter().find(|s| s.id == id).cloned() else { return };
        match preset::load_pedal(&self.lib, &sl.kind, name) {
            Ok(params) => {
                for (i, spec) in sl.specs.iter().enumerate() {
                    if let Some(v) = params.get(&spec.key) {
                        self.set(id, i, *v);
                    }
                }
            }
            Err(e) => self.message = Some(e),
        }
    }

    // -------------------------------------------------------------- polling

    /// Read what the audio thread reported (call from the GUI each frame).
    pub fn poll(&mut self) {
        let Some(r) = self.remote.as_mut() else { return };
        r.empty_trash();
        let mut msgs = vec![];
        while let Ok(m) = r.rx.pop() {
            msgs.push(m);
        }
        for m in msgs {
            match m {
                Msg::Reading { id, reading, .. } => {
                    self.readings.insert(id, reading);
                }
                Msg::Meter { input, output, .. } => self.meter = (input, output),
                Msg::Param { id, index, value, .. } => {
                    if let Some(sl) = self.s.slots.iter_mut().find(|s| s.id == id) {
                        if let Some(k) = sl.specs.get(index).map(|s| s.key.clone()) {
                            sl.params.insert(k, value);
                        }
                    }
                }
                Msg::On { id, on, .. } => {
                    if let Some(sl) = self.s.slots.iter_mut().find(|s| s.id == id) {
                        sl.on = on;
                        self.changed();
                    }
                }
                Msg::Cc { channel, cc, value } => {
                    self.last_cc = Some((channel, cc, value));
                    match self.learn.take() {
                        Some(Learn::Expression) => {
                            self.s.expr_cc = Some(cc);
                            self.send(Cmd::ExprCc(Some(cc)));
                            self.message = Some(format!("Expression pedal is now CC {cc}"));
                            self.changed();
                        }
                        Some(Learn::Switch(slot)) => {
                            self.s.switches.retain(|t| t.1 != slot);
                            self.s.switches.push((cc, slot));
                            self.send_switches();
                            self.message = Some(format!("CC {cc} now switches that pedal"));
                            self.changed();
                        }
                        None => {}
                    }
                }
                Msg::Master { .. } | Msg::Expr(..) | Msg::Tempo(_) | Msg::Rec { .. } | Msg::Seq { .. } => {}
            }
        }
        for s in &self.s.slots {
            if s.kind == "tuner" {
                if let Some(t) = self.tuners.get_mut(&s.id) {
                    t.reference = *s.params.get("reference").unwrap_or(&440.0);
                    let r = t.poll();
                    self.tuner.insert(s.id, r);
                }
            }
        }
    }

    pub fn saved_json(&self) -> String {
        serde_json::to_string(&self.s).unwrap_or_default()
    }

    /// Restore from the DAW project (before or after the engine exists).
    pub fn restore_json(&mut self, text: &str) {
        if let Ok(s) = serde_json::from_str::<Saved>(text) {
            self.s = s;
            if self.remote.is_some() {
                self.rebuild();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ouroboros_pedals::board::Engine;

    fn run(e: &mut Engine, n: usize) -> Vec<f32> {
        let x: Vec<f32> = (0..n).map(|i| (i as f32 * 0.07).sin() * 0.3).collect();
        let mut l = vec![0.0; n];
        let mut r = vec![0.0; n];
        e.process(&[&x, &x], &mut l, &mut r, std::iter::empty(), std::ptr::null_mut());
        l
    }

    #[test]
    fn board_edits_macros_and_project_round_trip() {
        let lib = std::env::temp_dir().join(format!("pb-test-{}", std::process::id()));
        let mut c = Control::default();
        c.lib = lib.clone();
        let (mut e, remote) = Engine::new(48000.0, crate::MAX_BLOCK);
        c.attach(remote, 48000.0, 256, true);
        run(&mut e, 256);
        assert_eq!(c.s.slots.len(), 5);
        c.add("volume", None).unwrap();
        c.add("drive:rodent", None).unwrap();
        let vol = c.s.slots[5].id;
        let rodent = c.s.slots[6].id;
        c.move_to(rodent, 0);
        assert_eq!(c.s.slots[0].id, rodent);
        // volume came on the expression pedal by itself; put the rodent's filter on macro 3
        assert!(c.target(0, vol, "position"));
        c.toggle_target(3, rodent, "filter");
        e.set_source(3, 1.0);
        for _ in 0..4 {
            run(&mut e, 256);
        }
        c.poll();
        let f = c.s.slots[0].params.get("filter").copied().unwrap_or(0.0);
        assert!((f - 10.0).abs() < 1e-3, "macro 3 should move the filter to the top: {f}");
        // the DAW saves and restores the board
        let saved = c.saved_json();
        let mut d = Control::default();
        d.restore_json(&saved);
        assert_eq!(d.s.slots.len(), 7);
        assert_eq!(d.s.slots[0].kind, "drive:rodent");
        assert!(d.target(3, rodent, "filter"));
        // board presets are the studio's format
        c.save_board("Plugin board");
        let p = preset::load_board(&lib, "Plugin board").unwrap();
        assert_eq!(p.slots.len(), 7);
        assert_eq!(p.macros, vec![(3, 0, "filter".to_string(), 0.0, 1.0)]);
        assert_eq!(p.expr.len(), 1);
        c.remove(vol);
        assert!(!c.target(0, vol, "position"));
        let _ = std::fs::remove_dir_all(&lib);
    }
}

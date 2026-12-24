//! What's saved for a pedal and a board. The studio and the pedalboard plugin
//! use these same types, so board and pedal presets work in both.

use crate::board::{self, Slot};
use crate::builtin::TunerTap;
use crate::catalog::{self, Env};
use crate::pedal::{ParamSpec, Pedal, Thru};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// One pedal on a board.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SlotState {
    pub id: u32,
    pub kind: String,
    pub name: String,
    /// A NAM capture or IR (relative to the library), or an LV2 plugin's URI.
    #[serde(default)]
    pub file: Option<String>,
    pub on: bool,
    /// Values by control key, so presets survive new controls being added.
    pub params: BTreeMap<String, f32>,
    #[serde(skip)]
    pub specs: Vec<ParamSpec>,
    /// Why the pedal couldn't be built, or a warning (a capture at another sample rate).
    #[serde(skip)]
    pub note: Option<String>,
}

impl SlotState {
    pub fn new(id: u32, kind: &str, file: Option<String>) -> Self {
        Self { id, kind: kind.into(), name: String::new(), file, on: true, params: BTreeMap::new(), specs: vec![], note: None }
    }

    /// Control `i`'s current value (its default if it was never set).
    pub fn value(&self, i: usize) -> f32 {
        let s = &self.specs[i];
        s.clamp(*self.params.get(&s.key).unwrap_or(&s.default))
    }
}

/// A saved board: its pedals, and which of their controls are on the
/// expression pedal (`src` 0) or a macro (`src` 1–8).
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct BoardPreset {
    pub slots: Vec<SlotState>,
    /// (slot position, control key, heel, toe), for the expression pedal.
    #[serde(default)]
    pub expr: Vec<(usize, String, f32, f32)>,
    /// (source 1–8, slot position, control key, heel, toe), for macros.
    #[serde(default)]
    pub macros: Vec<(usize, usize, String, f32, f32)>,
    /// The studio's other expression pedals: (pedal 2–4 as 1–3, slot position,
    /// control key, heel, toe). The plugin has one pedal and leaves these alone.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pedals: Vec<(usize, usize, String, f32, f32)>,
    /// The names of the pedals the board uses, by pedal number (0 is the first).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pedal_names: Vec<String>,
    /// The room's acoustic space (studio boards). An expression target on it is
    /// saved with the position one past the last pedal.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub space: Option<SlotState>,
}

/// The audio side of a pedal, built from its saved state.
pub struct Built {
    pub slot: Box<Slot>,
    pub tuner: Option<TunerTap>,
}

/// Build a slot from its state, filling in its controls, name and note. A pedal
/// that can't be built (a missing capture) keeps its place as a pass-through,
/// so the preset isn't lost.
pub fn build_slot(st: &mut SlotState, env: &Env, max_block: usize) -> Built {
    let mut tuner = None;
    let pedal: Box<dyn Pedal> = match catalog::build_with(&st.kind, st.file.as_deref(), &st.params, env) {
        Ok(mut b) => {
            st.specs = b.specs;
            if st.name.is_empty() {
                st.name = b.name;
            }
            st.note = b.note;
            tuner = b.tuner.take();
            b.pedal
        }
        Err(e) => {
            st.note = Some(e);
            st.specs = vec![];
            Box::new(Thru)
        }
    };
    let mut slot = Slot::new(st.id, st.on, pedal, max_block);
    for i in 0..st.specs.len() {
        let v = st.value(i);
        slot.pedal_mut().set(i, v);
    }
    Built { slot, tuner }
}

/// The shared library: `~/Music/Ouroboros Studio` (captures, IRs, presets),
/// or `$OUROBOROS_STUDIO_HOME`.
pub fn library() -> PathBuf {
    if let Ok(p) = std::env::var("OUROBOROS_STUDIO_HOME") {
        return PathBuf::from(p);
    }
    ouroboros_engine::platform::home().join("Music").join("Ouroboros Studio")
}

fn safe(name: &str) -> String {
    name.chars().filter(|c| c.is_alphanumeric() || " -_.".contains(*c)).collect::<String>().trim().to_string()
}

pub fn boards_dir(lib: &Path) -> PathBuf {
    lib.join("presets").join("boards")
}

pub fn pedal_dir(lib: &Path, kind: &str) -> PathBuf {
    lib.join("presets").join("pedals").join(safe(&kind.replace(':', "_")))
}

pub fn save_board(lib: &Path, name: &str, p: &BoardPreset) -> Result<String, String> {
    let n = safe(name);
    if n.is_empty() {
        return Err("Give the preset a name".into());
    }
    let dir = boards_dir(lib);
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    std::fs::write(dir.join(format!("{n}.json")), serde_json::to_string_pretty(p).unwrap()).map_err(|e| e.to_string())?;
    Ok(n)
}

pub fn load_board(lib: &Path, name: &str) -> Result<BoardPreset, String> {
    let t = std::fs::read_to_string(boards_dir(lib).join(format!("{}.json", safe(name)))).map_err(|e| e.to_string())?;
    serde_json::from_str(&t).map_err(|e| e.to_string())
}

pub fn save_pedal(lib: &Path, kind: &str, name: &str, params: &BTreeMap<String, f32>) -> Result<String, String> {
    let n = safe(name);
    if n.is_empty() {
        return Err("Give the preset a name".into());
    }
    let dir = pedal_dir(lib, kind);
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    std::fs::write(dir.join(format!("{n}.json")), serde_json::to_string_pretty(params).unwrap()).map_err(|e| e.to_string())?;
    Ok(n)
}

pub fn load_pedal(lib: &Path, kind: &str, name: &str) -> Result<BTreeMap<String, f32>, String> {
    let t = std::fs::read_to_string(pedal_dir(lib, kind).join(format!("{}.json", safe(name)))).map_err(|e| e.to_string())?;
    serde_json::from_str(&t).map_err(|e| e.to_string())
}

/// A file's path in the library, as it's saved: with forward slashes on every system
/// (Windows takes those too), so a project opens anywhere.
pub fn rel_name(rel: &Path) -> String {
    let s = rel.to_string_lossy();
    if cfg!(windows) { s.replace('\\', "/") } else { s.into_owned() }
}

/// Files under `dir` with one of the extensions, as paths relative to `dir`.
pub fn list(dir: &Path, ext: &[&str]) -> Vec<String> {
    fn walk(base: &Path, d: &Path, ext: &[&str], out: &mut Vec<String>) {
        let Ok(rd) = std::fs::read_dir(d) else { return };
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() {
                walk(base, &p, ext, out);
            } else if p.extension().map(|x| ext.iter().any(|e| x.eq_ignore_ascii_case(e))).unwrap_or(false) {
                if let Ok(rel) = p.strip_prefix(base) {
                    out.push(rel_name(rel));
                }
            }
        }
    }
    let mut out = vec![];
    walk(dir, dir, ext, &mut out);
    out.sort();
    out
}

pub fn board_names(lib: &Path) -> Vec<String> {
    list(&boards_dir(lib), &["json"]).into_iter().map(|n| n.trim_end_matches(".json").to_string()).collect()
}

pub fn pedal_preset_names(lib: &Path, kind: &str) -> Vec<String> {
    list(&pedal_dir(lib, kind), &["json"]).into_iter().map(|n| n.trim_end_matches(".json").to_string()).collect()
}

#[allow(unused)]
fn _uses(_: board::InputSel) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn board_and_pedal_presets_round_trip() {
        let lib = std::env::temp_dir().join(format!("osp-test-{}", std::process::id()));
        let env = Env { sr: 48000.0, max_block: 256, library: &lib, #[cfg(feature = "lv2")] lv2: None };
        let mut a = SlotState::new(1, "drive:rodent", None);
        build_slot(&mut a, &env, 256);
        a.params.insert("distortion".into(), 9.0);
        let p = BoardPreset { slots: vec![a.clone(), SlotState::new(2, "starfield", None)], expr: vec![(0, "filter".into(), 0.0, 1.0)], macros: vec![(3, 1, "mix".into(), 0.2, 0.8)], ..Default::default() };
        save_board(&lib, "My/Board", &p).unwrap();
        assert_eq!(board_names(&lib), vec!["MyBoard".to_string()]);
        let back = load_board(&lib, "MyBoard").unwrap();
        assert_eq!(back.slots[0].params["distortion"], 9.0);
        assert_eq!(back.macros[0].2, "mix");
        save_pedal(&lib, "drive:rodent", "Fat", &a.params).unwrap();
        assert_eq!(pedal_preset_names(&lib, "drive:rodent"), vec!["Fat".to_string()]);
        assert_eq!(load_pedal(&lib, "drive:rodent", "Fat").unwrap()["distortion"], 9.0);
        let mut missing = SlotState::new(3, "amp", Some("nam/none.nam".into()));
        build_slot(&mut missing, &env, 256);
        assert!(missing.note.is_some());
        let _ = std::fs::remove_dir_all(&lib);
    }
}

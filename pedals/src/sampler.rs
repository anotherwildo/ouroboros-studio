//! The sound library's sampler: plays instruments made of recorded samples
//! from MIDI notes.
//!
//! An instrument can be:
//! - an **SFZ** file (the open text format most free sample libraries use):
//!   regions with key and velocity ranges, root keys, tuning, loops,
//!   envelopes, release triggers, round robins and choke groups;
//! - a **folder of WAVs**, one recording per note, named by note
//!   ("Piano C4.wav", "F#2.wav", "bass_Bb1_v90.wav"). Each note's range runs
//!   halfway to its neighbours; several takes of a note become velocity layers,
//!   softest to loudest;
//! - a **single WAV**, played across the keyboard from its root note (from the
//!   file's sampler chunk, its name, or middle C).
//!
//! Loading happens off the audio thread. Playing never allocates: voices are
//! made up front and samples are shared.

use crate::dsp::*;
use crate::pedal::{Ctx, ParamSpec, Pedal, Reading};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub const MAX_VOICES: usize = 64;
/// Longest sample we keep (a long piano note or a drone).
const MAX_SECONDS: f32 = 60.0;

pub struct Sample {
    /// One or two channels at the file's own rate.
    pub ch: Vec<Vec<f32>>,
    pub rate: f32,
    pub peak: f32,
    /// Root note and loop from a WAV's sampler (smpl) chunk.
    pub smpl_root: Option<u8>,
    pub smpl_loop: Option<(usize, usize)>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum LoopMode {
    NoLoop,
    OneShot,
    Continuous,
    Sustain,
}

#[derive(Clone, Copy, Debug)]
pub struct Env {
    pub attack: Option<f32>,
    pub hold: f32,
    pub decay: Option<f32>,
    pub sustain: Option<f32>,
    pub release: Option<f32>,
}

#[derive(Clone, Debug)]
pub struct Zone {
    pub sample: usize,
    pub lokey: u8,
    pub hikey: u8,
    pub lovel: u8,
    pub hivel: u8,
    /// Root note, with tuning folded in (fractional semitones).
    pub root: f32,
    pub keytrack: f32,
    pub gain: f32,
    pub pan: f32,
    pub veltrack: f32,
    pub loop_mode: LoopMode,
    pub loop_start: usize,
    pub loop_end: usize,
    pub offset: usize,
    pub end: usize,
    pub env: Env,
    pub release_trigger: bool,
    pub seq_length: u32,
    pub seq_position: u32,
    pub lorand: f32,
    pub hirand: f32,
    pub group: u32,
    pub off_by: u32,
}

pub struct Instrument {
    pub name: String,
    pub samples: Vec<Sample>,
    pub zones: Vec<Zone>,
}

// ------------------------------------------------------------------ loading

fn read_wav(path: &Path) -> Result<Sample, String> {
    let mut rd = hound::WavReader::open(path).map_err(|e| format!("Can't open {}: {e}", path.display()))?;
    let spec = rd.spec();
    let n = spec.channels.max(1) as usize;
    let data: Vec<f32> = match spec.sample_format {
        hound::SampleFormat::Float => rd.samples::<f32>().filter_map(Result::ok).collect(),
        hound::SampleFormat::Int => {
            let scale = 1.0 / (1i64 << (spec.bits_per_sample - 1)) as f32;
            rd.samples::<i32>().filter_map(Result::ok).map(|s| s as f32 * scale).collect()
        }
    };
    let max = (MAX_SECONDS * spec.sample_rate as f32) as usize;
    let ch: Vec<Vec<f32>> = (0..n.min(2)).map(|c| data.iter().skip(c).step_by(n).take(max).copied().collect()).collect();
    if ch.is_empty() || ch[0].is_empty() {
        return Err(format!("{} is empty", path.display()));
    }
    let peak = ch.iter().flatten().fold(0.0f32, |m, v| m.max(v.abs()));
    let (smpl_root, smpl_loop) = smpl_chunk(path).unwrap_or((None, None));
    Ok(Sample { ch, rate: spec.sample_rate as f32, peak, smpl_root, smpl_loop })
}

/// The root note and first loop from a WAV's `smpl` chunk, if it has one.
fn smpl_chunk(path: &Path) -> Option<(Option<u8>, Option<(usize, usize)>)> {
    let b = std::fs::read(path).ok()?;
    if b.len() < 12 || &b[0..4] != b"RIFF" || &b[8..12] != b"WAVE" {
        return None;
    }
    let u32at = |i: usize| b.get(i..i + 4).map(|x| u32::from_le_bytes([x[0], x[1], x[2], x[3]]));
    let mut i = 12;
    while i + 8 <= b.len() {
        let id = &b[i..i + 4];
        let len = u32at(i + 4)? as usize;
        if id == b"smpl" && len >= 36 {
            let d = i + 8;
            let root = u32at(d + 12)?;
            let loops = u32at(d + 28)?;
            let lp = if loops > 0 && len >= 36 + 24 {
                let (s, e) = (u32at(d + 36 + 8)? as usize, u32at(d + 36 + 12)? as usize);
                (e > s).then_some((s, e))
            } else {
                None
            };
            return Some(((root < 128).then_some(root as u8), lp));
        }
        i += 8 + len + (len & 1);
    }
    None
}

/// "C4", "c#4", "Db-1", "60" → MIDI note (C4 = 60, as SFZ counts).
pub fn note_number(s: &str) -> Option<u8> {
    let s = s.trim();
    if let Ok(n) = s.parse::<i32>() {
        return (0..128).contains(&n).then_some(n as u8);
    }
    let mut ch = s.chars();
    let letter = ch.next()?.to_ascii_lowercase();
    let base = match letter {
        'c' => 0,
        'd' => 2,
        'e' => 4,
        'f' => 5,
        'g' => 7,
        'a' => 9,
        'b' => 11,
        _ => return None,
    };
    let rest: String = ch.collect();
    let (acc, oct) = if let Some(r) = rest.strip_prefix('#').or_else(|| rest.strip_prefix('♯')) {
        (1, r)
    } else if let Some(r) = rest.strip_prefix('b').or_else(|| rest.strip_prefix('♭')) {
        (-1, r)
    } else {
        (0, rest.as_str())
    };
    let o: i32 = oct.parse().ok()?;
    let n = (o + 1) * 12 + base + acc;
    (0..128).contains(&n).then_some(n as u8)
}

/// A note named in a file name: "Grand C4 mf.wav" → 60. The last match wins
/// ("Bass 2 E1" is E1).
pub fn note_in_name(name: &str) -> Option<u8> {
    let stem = Path::new(name).file_stem()?.to_string_lossy().to_string();
    let mut found = None;
    for tok in stem.split(|c: char| !(c.is_alphanumeric() || c == '#' || c == '-')) {
        // "A-1" is a note; "-" elsewhere separates words
        for t in std::iter::once(tok).chain(tok.split('-')) {
            if t.len() >= 2 && t.len() <= 4 && t.chars().next().map(|c| c.is_ascii_alphabetic()).unwrap_or(false) {
                if let Some(n) = note_number(t) {
                    found = Some(n);
                }
            }
        }
    }
    found
}

fn zone(sample: usize, len: usize) -> Zone {
    Zone {
        sample,
        lokey: 0,
        hikey: 127,
        lovel: 1,
        hivel: 127,
        root: 60.0,
        keytrack: 1.0,
        gain: 1.0,
        pan: 0.0,
        veltrack: 1.0,
        loop_mode: LoopMode::NoLoop,
        loop_start: 0,
        loop_end: len,
        offset: 0,
        end: len,
        env: Env { attack: None, hold: 0.0, decay: None, sustain: None, release: None },
        release_trigger: false,
        seq_length: 1,
        seq_position: 1,
        lorand: 0.0,
        hirand: 1.0,
        group: 0,
        off_by: 0,
    }
}

impl Instrument {
    /// Load whatever `path` is: an .sfz, a .wav, or a folder of WAVs.
    pub fn load(path: &Path) -> Result<Self, String> {
        if path.is_dir() {
            return Self::from_folder(path);
        }
        match path.extension().map(|e| e.to_string_lossy().to_lowercase()).as_deref() {
            Some("sfz") => Self::from_sfz(path),
            Some("sf2") => Self::from_sf2(path, 0),
            Some("wav") => Self::from_wav(path),
            _ => Err("A sound is an .sfz, an .sf2, a .wav, or a folder of WAVs".into()),
        }
    }

    fn name_of(path: &Path) -> String {
        path.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_else(|| "Sound".into())
    }

    pub fn from_wav(path: &Path) -> Result<Self, String> {
        let s = read_wav(path)?;
        let len = s.ch[0].len();
        let mut z = zone(0, len);
        z.root = s.smpl_root.or_else(|| note_in_name(&path.to_string_lossy())).unwrap_or(60) as f32;
        if let Some((a, b)) = s.smpl_loop {
            z.loop_mode = LoopMode::Continuous;
            z.loop_start = a;
            z.loop_end = b.min(len);
        }
        Ok(Self { name: Self::name_of(path), samples: vec![s], zones: vec![z] })
    }

    pub fn from_folder(dir: &Path) -> Result<Self, String> {
        let mut files: Vec<PathBuf> = std::fs::read_dir(dir)
            .map_err(|e| e.to_string())?
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().map(|e| e.eq_ignore_ascii_case("wav")).unwrap_or(false))
            .collect();
        files.sort();
        if files.is_empty() {
            return Err(format!("No WAVs in {}", dir.display()));
        }
        let mut samples = vec![];
        let mut by_note: std::collections::BTreeMap<u8, Vec<usize>> = Default::default();
        for (k, f) in files.iter().enumerate() {
            let s = read_wav(f)?;
            let note = note_in_name(&f.to_string_lossy()).or(s.smpl_root).unwrap_or((60 + k).min(127) as u8);
            by_note.entry(note).or_default().push(samples.len());
            samples.push(s);
        }
        let notes: Vec<u8> = by_note.keys().copied().collect();
        let mut zones = vec![];
        for (i, &n) in notes.iter().enumerate() {
            let lo = if i == 0 { 0 } else { ((notes[i - 1] as u16 + n as u16) / 2 + 1) as u8 };
            let hi = if i + 1 == notes.len() { 127 } else { ((n as u16 + notes[i + 1] as u16) / 2) as u8 };
            // several takes of one note: velocity layers, softest first
            let mut layers = by_note[&n].clone();
            layers.sort_by(|a, b| samples[*a].peak.partial_cmp(&samples[*b].peak).unwrap_or(std::cmp::Ordering::Equal));
            let k = layers.len();
            for (j, &si) in layers.iter().enumerate() {
                let s = &samples[si];
                let len = s.ch[0].len();
                let mut z = zone(si, len);
                z.lokey = lo;
                z.hikey = hi;
                z.root = n as f32;
                z.lovel = (1 + j * 127 / k) as u8;
                z.hivel = ((j + 1) * 127 / k) as u8;
                if k > 1 {
                    // layers were recorded at their own loudness: don't double the velocity
                    z.veltrack = 0.4;
                }
                if let Some((a, b)) = s.smpl_loop {
                    z.loop_mode = LoopMode::Continuous;
                    z.loop_start = a;
                    z.loop_end = b.min(len);
                }
                zones.push(z);
            }
        }
        Ok(Self { name: Self::name_of(dir), samples, zones })
    }

    pub fn from_sfz(path: &Path) -> Result<Self, String> {
        let text = read_sfz_text(path, 0)?;
        let base = path.parent().unwrap_or(Path::new("."));
        let mut samples: Vec<Sample> = vec![];
        let mut loaded: HashMap<PathBuf, usize> = HashMap::new();
        let mut zones = vec![];
        let mut control: HashMap<String, String> = HashMap::new();
        let mut global: HashMap<String, String> = HashMap::new();
        let mut master: HashMap<String, String> = HashMap::new();
        let mut group: HashMap<String, String> = HashMap::new();
        let mut region: Option<HashMap<String, String>> = None;
        let mut level = "";
        let mut finish = |r: HashMap<String, String>, g: &HashMap<String, String>, m: &HashMap<String, String>, gl: &HashMap<String, String>, ctl: &HashMap<String, String>| -> Result<(), String> {
            let mut o: HashMap<String, String> = gl.clone();
            o.extend(m.clone());
            o.extend(g.clone());
            o.extend(r);
            let Some(sname) = o.get("sample") else { return Ok(()) };
            if sname.starts_with('*') {
                return Ok(()); // built-in oscillators (*sine…) aren't samples
            }
            let rel = format!("{}{}", ctl.get("default_path").map(String::as_str).unwrap_or(""), sname).replace('\\', "/");
            let sp = base.join(&rel);
            let si = match loaded.get(&sp) {
                Some(&i) => i,
                None => {
                    let s = read_wav(&sp)?;
                    samples.push(s);
                    loaded.insert(sp.clone(), samples.len() - 1);
                    samples.len() - 1
                }
            };
            let s = &samples[si];
            let len = s.ch[0].len();
            let mut z = zone(si, len);
            let num = |k: &str| o.get(k).and_then(|v| v.trim().parse::<f32>().ok());
            let key = |k: &str| o.get(k).and_then(|v| note_number(v));
            if let Some(k) = key("key") {
                z.lokey = k;
                z.hikey = k;
                z.root = k as f32;
            }
            if let Some(k) = key("lokey") {
                z.lokey = k;
            }
            if let Some(k) = key("hikey") {
                z.hikey = k;
            }
            if let Some(k) = key("pitch_keycenter") {
                z.root = k as f32;
            } else if o.get("key").is_none() {
                if let Some(r) = s.smpl_root {
                    z.root = r as f32;
                }
            }
            z.root -= num("transpose").unwrap_or(0.0) + num("tune").or(num("pitch")).unwrap_or(0.0) / 100.0;
            z.keytrack = num("pitch_keytrack").unwrap_or(100.0) / 100.0;
            if let Some(v) = num("lovel") {
                z.lovel = v as u8;
            }
            if let Some(v) = num("hivel") {
                z.hivel = v as u8;
            }
            z.gain = db_to_gain(num("volume").unwrap_or(0.0)) * num("amplitude").unwrap_or(100.0) / 100.0;
            z.pan = num("pan").unwrap_or(0.0) / 100.0;
            z.veltrack = num("amp_veltrack").unwrap_or(100.0) / 100.0;
            z.offset = num("offset").unwrap_or(0.0).max(0.0) as usize;
            if let Some(e) = num("end") {
                if e > 0.0 {
                    z.end = (e as usize + 1).min(len);
                }
            }
            if let Some((a, b)) = s.smpl_loop {
                z.loop_start = a;
                z.loop_end = b.min(len);
                z.loop_mode = LoopMode::Continuous;
            }
            if let Some(v) = num("loop_start").or(num("loopstart")) {
                z.loop_start = v as usize;
            }
            if let Some(v) = num("loop_end").or(num("loopend")) {
                z.loop_end = (v as usize + 1).min(len);
            }
            if let Some(m) = o.get("loop_mode").or(o.get("loopmode")) {
                z.loop_mode = match m.trim() {
                    "one_shot" => LoopMode::OneShot,
                    "loop_continuous" => LoopMode::Continuous,
                    "loop_sustain" => LoopMode::Sustain,
                    _ => LoopMode::NoLoop,
                };
            }
            if z.loop_end <= z.loop_start + 16 {
                if matches!(z.loop_mode, LoopMode::Continuous | LoopMode::Sustain) {
                    z.loop_mode = LoopMode::NoLoop;
                }
            }
            z.env = Env {
                attack: num("ampeg_attack"),
                hold: num("ampeg_hold").unwrap_or(0.0),
                decay: num("ampeg_decay"),
                sustain: num("ampeg_sustain").map(|v| v / 100.0),
                release: num("ampeg_release"),
            };
            z.release_trigger = o.get("trigger").map(|t| t.trim() == "release").unwrap_or(false);
            z.seq_length = num("seq_length").unwrap_or(1.0).max(1.0) as u32;
            z.seq_position = num("seq_position").unwrap_or(1.0).max(1.0) as u32;
            z.lorand = num("lorand").unwrap_or(0.0);
            z.hirand = num("hirand").unwrap_or(1.0);
            z.group = num("group").unwrap_or(0.0) as u32;
            z.off_by = num("off_by").unwrap_or(0.0) as u32;
            zones.push(z);
            Ok(())
        };
        for item in sfz_items(&text) {
            match item {
                SfzItem::Header(h) => {
                    if let Some(r) = region.take() {
                        finish(r, &group, &master, &global, &control)?;
                    }
                    level = match h.as_str() {
                        "control" => "control",
                        "global" => {
                            global.clear();
                            master.clear();
                            group.clear();
                            "global"
                        }
                        "master" => {
                            master.clear();
                            group.clear();
                            "master"
                        }
                        "group" => {
                            group.clear();
                            "group"
                        }
                        "region" => {
                            region = Some(HashMap::new());
                            "region"
                        }
                        _ => "other",
                    };
                }
                SfzItem::Op(k, v) => match level {
                    "control" => {
                        control.insert(k, v);
                    }
                    "global" => {
                        global.insert(k, v);
                    }
                    "master" => {
                        master.insert(k, v);
                    }
                    "group" => {
                        group.insert(k, v);
                    }
                    "region" => {
                        if let Some(r) = region.as_mut() {
                            r.insert(k, v);
                        }
                    }
                    _ => {}
                },
            }
        }
        if let Some(r) = region.take() {
            finish(r, &group, &master, &global, &control)?;
        }
        if zones.is_empty() {
            return Err("That SFZ has no regions with samples".into());
        }
        Ok(Self { name: Self::name_of(path), samples, zones })
    }
}

/// An SFZ's text with comments removed, #includes pulled in and #defines applied.
fn read_sfz_text(path: &Path, depth: usize) -> Result<String, String> {
    if depth > 8 {
        return Err("SFZ #includes go too deep".into());
    }
    let raw = std::fs::read(path).map_err(|e| format!("Can't open {}: {e}", path.display()))?;
    let raw = String::from_utf8_lossy(&raw);
    let mut out = String::new();
    let mut defines: Vec<(String, String)> = vec![];
    let mut in_block = false;
    for line in raw.lines() {
        let mut l = String::new();
        let mut chars = line.chars().peekable();
        while let Some(c) = chars.next() {
            if in_block {
                if c == '*' && chars.peek() == Some(&'/') {
                    chars.next();
                    in_block = false;
                }
                continue;
            }
            if c == '/' && chars.peek() == Some(&'/') {
                break;
            }
            if c == '/' && chars.peek() == Some(&'*') {
                chars.next();
                in_block = true;
                continue;
            }
            l.push(c);
        }
        let t = l.trim();
        if let Some(rest) = t.strip_prefix("#define") {
            let mut it = rest.trim().splitn(2, char::is_whitespace);
            if let (Some(k), Some(v)) = (it.next(), it.next()) {
                defines.push((k.to_string(), v.trim().to_string()));
            }
            continue;
        }
        if let Some(rest) = t.strip_prefix("#include") {
            let f = rest.trim().trim_matches('"');
            let p = path.parent().unwrap_or(Path::new(".")).join(f);
            out.push_str(&read_sfz_text(&p, depth + 1)?);
            out.push('\n');
            continue;
        }
        let mut l = l;
        // longest names first so $A doesn't eat $AB
        defines.sort_by_key(|(k, _)| std::cmp::Reverse(k.len()));
        for (k, v) in &defines {
            l = l.replace(k.as_str(), v);
        }
        out.push_str(&l);
        out.push('\n');
    }
    Ok(out)
}

enum SfzItem {
    Header(String),
    Op(String, String),
}

/// Headers and opcodes. A value runs until the next opcode or header, so
/// sample names with spaces work.
fn sfz_items(text: &str) -> Vec<SfzItem> {
    let mut items = vec![];
    for line in text.lines() {
        let mut rest = line;
        while !rest.trim().is_empty() {
            let t = rest.trim_start();
            if let Some(after) = t.strip_prefix('<') {
                if let Some(end) = after.find('>') {
                    items.push(SfzItem::Header(after[..end].trim().to_lowercase()));
                    rest = &after[end + 1..];
                    continue;
                }
                break;
            }
            // an opcode: name=value… up to the next " name=" or "<"
            let Some(eq) = t.find('=') else { break };
            let key = t[..eq].trim().to_string();
            let after = &t[eq + 1..];
            let mut end = after.len();
            if let Some(h) = after.find('<') {
                end = end.min(h);
            }
            // the next opcode starts at whitespace followed by name=
            let bytes = after.as_bytes();
            let mut i = 0;
            while i < end {
                if bytes[i].is_ascii_whitespace() {
                    let j = after[i..].trim_start();
                    let off = after.len() - j.len();
                    if let Some(e2) = j.find('=') {
                        let cand = &j[..e2];
                        if !cand.is_empty() && cand.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') && off + e2 < end {
                            end = i;
                            break;
                        }
                    }
                }
                i += 1;
            }
            items.push(SfzItem::Op(key, after[..end].trim().to_string()));
            rest = &after[end..];
        }
    }
    items
}

// ------------------------------------------------------------------ playing

#[derive(Clone, Copy, PartialEq)]
enum Stage {
    Off,
    Attack,
    Hold,
    Decay,
    Sustain,
    Release,
}

#[derive(Clone, Copy)]
struct Voice {
    stage: Stage,
    zone: usize,
    note: u8,
    vel: u8,
    pos: f64,
    /// Pitch in semitones relative to the zone root (glides in legato/mono).
    pitch: f32,
    target_pitch: f32,
    level: f32,
    gain: [f32; 2],
    held_by_pedal: bool,
    age: u64,
    a: f32,
    h: f32,
    d: f32,
    s: f32,
    r: f32,
    t: f32,
    fade: f32,
    /// Samples until it starts (a note timed inside the block).
    wait: u32,
    /// Samples until it's released; u32::MAX when not due.
    release_in: u32,
}

const VOICE_OFF: Voice = Voice {
    stage: Stage::Off,
    zone: 0,
    note: 0,
    vel: 0,
    pos: 0.0,
    pitch: 0.0,
    target_pitch: 0.0,
    level: 0.0,
    gain: [0.0; 2],
    held_by_pedal: false,
    age: 0,
    a: 0.0,
    h: 0.0,
    d: 0.0,
    s: 1.0,
    r: 0.1,
    t: 0.0,
    fade: 1.0,
    wait: 0,
    release_in: u32::MAX,
};

mod px {
    pub const VOLUME: usize = 0;
    pub const TONE: usize = 1;
    pub const ATTACK: usize = 2;
    pub const RELEASE: usize = 3;
    pub const VELOCITY: usize = 4;
    pub const TRANSPOSE: usize = 5;
    pub const DECAY: usize = 6;
    pub const SUSTAIN: usize = 7;
    pub const ENVELOPE: usize = 8;
    pub const FINE: usize = 9;
    pub const PAN: usize = 10;
    pub const WIDTH: usize = 11;
    pub const GLIDE: usize = 12;
    pub const BEND: usize = 13;
    pub const MODE: usize = 14;
    pub const VOICES: usize = 15;
    pub const CHANNEL: usize = 16;
}

const POLY: [usize; 4] = [8, 16, 32, 64];

pub struct Sampler {
    sr: f32,
    v: Vec<f32>,
    inst: Arc<Instrument>,
    voices: [Voice; MAX_VOICES],
    held: [bool; 128],
    pedal: bool,
    bend: f32,
    clock: u64,
    seq: [u32; 128],
    seed: u32,
    svf: Svf,
    vol: Smooth,
    last_note: Option<u8>,
    playing: f32,
    /// Where in the coming block the MIDI message being handled is due.
    at: u32,
}

impl Sampler {
    pub fn specs() -> Vec<ParamSpec> {
        let mut ch = vec!["Omni".to_string()];
        ch.extend((1..=16).map(|c| c.to_string()));
        let chs: Vec<&str> = ch.iter().map(String::as_str).collect();
        vec![
            ParamSpec::knob("volume", "Volume", -36.0, 12.0, 0.0, "dB"),
            ParamSpec::log_knob("tone", "Tone", 200.0, 20000.0, 20000.0, "Hz"),
            ParamSpec::log_knob("attack", "Attack", 1.0, 5000.0, 2.0, "ms"),
            ParamSpec::log_knob("release", "Release", 5.0, 10000.0, 300.0, "ms"),
            ParamSpec::knob("velocity", "Velocity", 0.0, 100.0, 80.0, "%"),
            ParamSpec::knob("transpose", "Transpose", -24.0, 24.0, 0.0, "st"),
            ParamSpec::log_knob("decay", "Decay", 5.0, 20000.0, 1000.0, "ms"),
            ParamSpec::knob("sustain", "Sustain", 0.0, 100.0, 100.0, "%"),
            ParamSpec::choice("envelope", "Envelope", &["The sound's own", "These knobs"], 0),
            ParamSpec::knob("fine", "Fine tune", -100.0, 100.0, 0.0, "ct"),
            ParamSpec::knob("pan", "Pan", -100.0, 100.0, 0.0, ""),
            ParamSpec::knob("width", "Stereo width", 0.0, 100.0, 100.0, "%"),
            ParamSpec::log_knob("glide", "Glide", 1.0, 2000.0, 1.0, "ms"),
            ParamSpec::knob("bend", "Bend range", 0.0, 24.0, 2.0, "st"),
            ParamSpec::choice("mode", "Voices", &["Poly", "Mono", "Legato"], 0),
            ParamSpec::choice("polyphony", "Polyphony", &["8", "16", "32", "64"], 2),
            ParamSpec::choice("channel", "MIDI channel", &chs, 0),
        ]
    }

    pub fn new(sr: f32, inst: Arc<Instrument>) -> Self {
        let sp = Self::specs();
        let mut s = Self {
            sr,
            v: sp.iter().map(|s| s.default).collect(),
            inst,
            voices: [VOICE_OFF; MAX_VOICES],
            held: [false; 128],
            pedal: false,
            bend: 0.0,
            clock: 0,
            seq: [0; 128],
            seed: 0x1234_abcd,
            svf: Svf::default(),
            vol: Smooth::new(1.0, sr),
            last_note: None,
            playing: 0.0,
            at: 0,
        };
        for (i, p) in sp.iter().enumerate() {
            s.set(i, p.default);
        }
        s.vol.snap();
        s
    }

    pub fn instrument(&self) -> &Instrument {
        &self.inst
    }

    fn rand(&mut self) -> f32 {
        self.seed ^= self.seed << 13;
        self.seed ^= self.seed >> 17;
        self.seed ^= self.seed << 5;
        self.seed as f32 / u32::MAX as f32
    }

    fn free_voice(&mut self) -> usize {
        let limit = POLY[(self.v[px::VOICES] as usize).min(3)];
        let active = self.voices.iter().filter(|v| v.stage != Stage::Off).count();
        if active < limit {
            if let Some(i) = self.voices.iter().position(|v| v.stage == Stage::Off) {
                return i;
            }
        }
        // steal the oldest, preferring released voices
        let mut best = 0;
        let mut best_key = (false, u64::MAX);
        for (i, v) in self.voices.iter().enumerate() {
            if v.stage == Stage::Off {
                continue;
            }
            let key = (v.stage != Stage::Release, v.age);
            if key < best_key {
                best_key = key;
                best = i;
            }
        }
        best
    }

    fn start(&mut self, zone: usize, note: u8, vel: u8) {
        let i = self.free_voice();
        let z = &self.inst.zones[zone];
        let knobs = self.v[px::ENVELOPE] >= 0.5;
        let pick = |own: Option<f32>, knob: f32| if knobs { knob } else { own.unwrap_or(knob) };
        let a = pick(z.env.attack, self.v[px::ATTACK] / 1000.0);
        let d = pick(z.env.decay, self.v[px::DECAY] / 1000.0);
        let s = pick(z.env.sustain, self.v[px::SUSTAIN] / 100.0);
        let r = pick(z.env.release, self.v[px::RELEASE] / 1000.0);
        let vs = self.v[px::VELOCITY] / 100.0 * z.veltrack;
        let vg = 1.0 - vs + vs * (vel as f32 / 127.0).powf(1.6);
        let pan = (z.pan + self.v[px::PAN] / 100.0).clamp(-1.0, 1.0);
        let g = z.gain * vg;
        let gain = [g * (1.0 - pan).min(1.0), g * (1.0 + pan).min(1.0)];
        self.clock += 1;
        let pitch = (note as f32 - z.root) * z.keytrack;
        self.voices[i] = Voice {
            stage: if a > 0.0005 { Stage::Attack } else { Stage::Hold },
            zone,
            note,
            vel,
            pos: z.offset as f64,
            pitch,
            target_pitch: pitch,
            level: if a > 0.0005 { 0.0 } else { 1.0 },
            gain,
            held_by_pedal: false,
            age: self.clock,
            a,
            h: z.env.hold,
            d,
            s: s.clamp(0.0, 1.0),
            r: r.max(0.003),
            t: 0.0,
            fade: 1.0,
            wait: self.at,
            release_in: u32::MAX,
        };
        // choke groups (an open hi-hat cut by the closed one)
        let grp = z.group;
        if grp != 0 {
            let inst = self.inst.clone();
            for (k, v) in self.voices.iter_mut().enumerate() {
                if k != i && v.stage != Stage::Off && inst.zones[v.zone].off_by == grp {
                    v.stage = Stage::Release;
                    v.r = 0.01;
                }
            }
        }
    }

    fn note_on(&mut self, note: u8, vel: u8) {
        let n = (note as i32 + self.v[px::TRANSPOSE].round() as i32).clamp(0, 127) as u8;
        self.held[note as usize] = true;
        let mode = self.v[px::MODE] as usize;
        if mode > 0 {
            // mono / legato: one voice; legato glides without restarting the sound
            let cur = self.voices.iter().position(|v| v.stage != Stage::Off && v.stage != Stage::Release);
            if let (Some(i), true) = (cur, mode == 2) {
                let z = &self.inst.zones[self.voices[i].zone];
                self.voices[i].target_pitch = (n as f32 - z.root) * z.keytrack;
                self.voices[i].note = note;
                self.last_note = Some(note);
                return;
            }
            for v in self.voices.iter_mut() {
                if v.stage != Stage::Off {
                    v.stage = Stage::Release;
                    v.r = v.r.min(0.02);
                }
            }
        }
        self.last_note = Some(note);
        let r = self.rand();
        self.seq[n as usize] = self.seq[n as usize].wrapping_add(1);
        let counter = self.seq[n as usize];
        let inst = self.inst.clone();
        let mut started = false;
        for (k, z) in inst.zones.iter().enumerate() {
            if z.release_trigger || n < z.lokey || n > z.hikey || vel < z.lovel || vel > z.hivel {
                continue;
            }
            if z.seq_length > 1 && (counter - 1) % z.seq_length + 1 != z.seq_position {
                continue;
            }
            if r < z.lorand || r >= z.hirand.max(z.lorand + 1e-6) {
                continue;
            }
            self.start(k, note, vel);
            // keep the voice's pitch on the transposed note
            if let Some(v) = self.voices.iter_mut().filter(|v| v.zone == k && v.note == note).max_by_key(|v| v.age) {
                v.pitch = (n as f32 - z.root) * z.keytrack;
                v.target_pitch = v.pitch;
            }
            started = true;
            if mode > 0 {
                break;
            }
        }
        let _ = started;
    }

    fn note_off(&mut self, note: u8) {
        self.held[note as usize] = false;
        if self.pedal {
            for v in self.voices.iter_mut() {
                if v.note == note && v.stage != Stage::Off {
                    v.held_by_pedal = true;
                }
            }
            return;
        }
        self.release(note);
    }

    fn release(&mut self, note: u8) {
        let inst = self.inst.clone();
        let mut vel = 0;
        for v in self.voices.iter_mut() {
            if v.note == note && v.stage != Stage::Off && v.stage != Stage::Release && v.release_in == u32::MAX {
                if inst.zones[v.zone].loop_mode == LoopMode::OneShot {
                    continue;
                }
                vel = v.vel;
                v.release_in = self.at;
            }
        }
        // release samples (a key thump, a string's damper)
        if vel > 0 {
            let n = (note as i32 + self.v[px::TRANSPOSE].round() as i32).clamp(0, 127) as u8;
            for (k, z) in inst.zones.iter().enumerate() {
                if z.release_trigger && n >= z.lokey && n <= z.hikey && vel >= z.lovel && vel <= z.hivel {
                    self.start(k, note, vel);
                }
            }
        }
    }

    pub fn all_off(&mut self) {
        for v in self.voices.iter_mut() {
            if v.stage != Stage::Off {
                v.stage = Stage::Release;
                v.r = 0.01;
            }
        }
        self.held = [false; 128];
        self.pedal = false;
    }
}

impl Pedal for Sampler {
    fn midi_at(&mut self, m: &[u8], offset: u32) {
        self.at = offset;
        self.midi(m);
        self.at = 0;
    }

    fn midi(&mut self, m: &[u8]) {
        if m.is_empty() || m[0] < 0x80 || m[0] >= 0xF0 {
            return;
        }
        let ch = self.v[px::CHANNEL] as u8;
        if ch > 0 && m[0] & 0x0F != ch - 1 {
            return;
        }
        match (m[0] & 0xF0, m.get(1).copied().unwrap_or(0), m.get(2).copied().unwrap_or(0)) {
            (0x90, n, v) if v > 0 => self.note_on(n & 127, v),
            (0x80, n, _) | (0x90, n, 0) => self.note_off(n & 127),
            (0xB0, 64, v) => {
                let down = v >= 64;
                if self.pedal && !down {
                    self.pedal = false;
                    for n in 0..128u8 {
                        if !self.held[n as usize] && self.voices.iter().any(|v| v.note == n && v.held_by_pedal && v.stage != Stage::Off) {
                            self.release(n);
                        }
                    }
                }
                self.pedal = down;
            }
            (0xB0, 120, _) | (0xB0, 123, _) => self.all_off(),
            (0xE0, lsb, msb) => {
                let v = ((msb as i32) << 7 | lsb as i32) - 8192;
                self.bend = v as f32 / 8192.0;
            }
            _ => {}
        }
    }

    fn process(&mut self, l: &mut [f32], r: &mut [f32], _ctx: &Ctx) {
        let sr = self.sr;
        let inst = self.inst.clone();
        let bend = self.bend * self.v[px::BEND] + self.v[px::FINE] / 100.0;
        let glide_k = 1.0 - coef(self.v[px::GLIDE], sr);
        let cutoff = self.v[px::TONE];
        let width = self.v[px::WIDTH] / 100.0;
        let mut energy = 0.0f32;
        for i in 0..l.len() {
            let mut out = [0.0f32; 2];
            for v in self.voices.iter_mut() {
                if v.stage == Stage::Off {
                    continue;
                }
                if v.wait > 0 {
                    v.wait -= 1;
                    continue;
                }
                if v.release_in != u32::MAX {
                    if v.release_in == 0 {
                        v.stage = Stage::Release;
                        v.t = 0.0;
                        v.release_in = u32::MAX;
                    } else {
                        v.release_in -= 1;
                    }
                }
                let z = &inst.zones[v.zone];
                let s = &inst.samples[z.sample];
                // envelope
                let dt = 1.0 / sr;
                match v.stage {
                    Stage::Attack => {
                        v.level += dt / v.a.max(1e-4);
                        if v.level >= 1.0 {
                            v.level = 1.0;
                            v.stage = Stage::Hold;
                            v.t = 0.0;
                        }
                    }
                    Stage::Hold => {
                        v.t += dt;
                        if v.t >= v.h {
                            v.stage = Stage::Decay;
                        }
                    }
                    Stage::Decay => {
                        let k = 1.0 - coef(v.d * 1000.0 / 4.0, sr);
                        v.level += (v.s - v.level) * k;
                        if (v.level - v.s).abs() < 1e-4 {
                            v.stage = Stage::Sustain;
                        }
                    }
                    Stage::Sustain => {}
                    Stage::Release => {
                        v.level *= coef(v.r * 1000.0 / 4.6, sr);
                        if v.level < 1e-4 {
                            v.stage = Stage::Off;
                            continue;
                        }
                    }
                    Stage::Off => {}
                }
                // pitch (legato glide)
                v.pitch += (v.target_pitch - v.pitch) * glide_k;
                let step = 2f64.powf((v.pitch + bend) as f64 / 12.0) * (s.rate / sr) as f64;
                // read with linear interpolation; loop or stop at the end
                let looping = matches!(z.loop_mode, LoopMode::Continuous) || (z.loop_mode == LoopMode::Sustain && v.stage != Stage::Release);
                let end = if looping { z.loop_end } else { z.end } as f64;
                if v.pos >= end - 1.0 {
                    if looping {
                        v.pos -= (z.loop_end - z.loop_start).max(1) as f64;
                    } else {
                        v.stage = Stage::Off;
                        continue;
                    }
                }
                let j = v.pos as usize;
                let f = (v.pos - j as f64) as f32;
                let n = s.ch[0].len();
                let get = |c: &Vec<f32>| {
                    let a = c[j.min(n - 1)];
                    let b = c[(j + 1).min(n - 1)];
                    a + (b - a) * f
                };
                let sl = get(&s.ch[0]);
                let sr_ = if s.ch.len() > 1 { get(&s.ch[1]) } else { sl };
                // a short fade at the very end of an unlooped sample avoids a click
                if !looping {
                    let left = end - v.pos;
                    v.fade = (left / 64.0).min(1.0) as f32;
                }
                let e = v.level * v.fade;
                out[0] += sl * e * v.gain[0];
                out[1] += sr_ * e * v.gain[1];
                v.pos += step;
            }
            let g = self.vol.next();
            let mid = 0.5 * (out[0] + out[1]);
            let side = 0.5 * (out[0] - out[1]) * width;
            let mut y = [(mid + side) * g, (mid - side) * g];
            if cutoff < 19500.0 {
                y[0] = self.svf.run(0, y[0], cutoff, 0.707, sr).0;
                y[1] = self.svf.run(1, y[1], cutoff, 0.707, sr).0;
            }
            energy += y[0].abs() + y[1].abs();
            l[i] += y[0];
            r[i] += y[1];
        }
        self.playing = self.playing * 0.9 + 0.1 * (energy / l.len().max(1) as f32 * 4.0).min(1.0);
    }

    fn set(&mut self, index: usize, v: f32) {
        if index >= self.v.len() {
            return;
        }
        self.v[index] = v;
        if index == px::VOLUME {
            self.vol.target = db_to_gain(v);
        }
    }

    fn reset(&mut self) {
        self.voices = [VOICE_OFF; MAX_VOICES];
        self.held = [false; 128];
        self.pedal = false;
    }

    fn reading(&self) -> Reading {
        Reading { value: Some(self.voices.iter().filter(|v| v.stage != Stage::Off).count() as f32), reduction_db: 0.0, activity: self.playing }
    }
}

// ------------------------------------------------------------------ the library

/// The instruments in a sound library folder: every .sfz; every folder of WAVs
/// that has no .sfz (one instrument per folder); and loose WAVs at the top.
/// Paths are relative to `lib` (the studio's home), like "sounds/Piano".
pub fn list_sounds(lib: &Path) -> Vec<String> {
    let root = lib.join("sounds");
    let mut out = vec![];
    fn walk(lib: &Path, d: &Path, top: bool, under_sfz: bool, out: &mut Vec<String>) {
        let Ok(rd) = std::fs::read_dir(d) else { return };
        let mut files = vec![];
        let mut dirs = vec![];
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() {
                dirs.push(p);
            } else {
                files.push(p);
            }
        }
        let ext = |p: &Path, x: &str| p.extension().map(|e| e.eq_ignore_ascii_case(x)).unwrap_or(false);
        let rel = |p: &Path| p.strip_prefix(lib).map(|r| r.to_string_lossy().to_string()).ok();
        out.extend(files.iter().filter(|p| ext(p, "sf2")).filter_map(|p| rel(p)));
        let sfz: Vec<&PathBuf> = files.iter().filter(|p| ext(p, "sfz")).collect();
        if !sfz.is_empty() {
            out.extend(sfz.iter().filter_map(|p| rel(p)));
        } else if !under_sfz && files.iter().any(|p| ext(p, "wav")) {
            if top {
                out.extend(files.iter().filter(|p| ext(p, "wav")).filter_map(|p| rel(p)));
            } else {
                out.extend(rel(d));
            }
        }
        // an SFZ's sample folders are part of it, not instruments of their own
        let under = under_sfz || !sfz.is_empty();
        for d2 in dirs {
            walk(lib, &d2, false, under, out);
        }
    }
    walk(lib, &root, true, false, &mut out);
    out.sort_by_key(|s| s.to_lowercase());
    out
}

/// One sample from an instrument to preview: the one nearest middle C, loudest layer.
pub fn preview_sample(path: &Path) -> Option<PathBuf> {
    if path.extension().map(|x| x.eq_ignore_ascii_case("sf2")).unwrap_or(false) {
        return None;
    }
    if path.is_dir() {
        let mut best: Option<(i32, PathBuf)> = None;
        for e in std::fs::read_dir(path).ok()?.flatten() {
            let p = e.path();
            if p.extension().map(|x| x.eq_ignore_ascii_case("wav")).unwrap_or(false) {
                let d = (note_in_name(&p.to_string_lossy()).unwrap_or(60) as i32 - 60).abs();
                if best.as_ref().map(|(bd, _)| d < *bd).unwrap_or(true) {
                    best = Some((d, p));
                }
            }
        }
        return best.map(|(_, p)| p);
    }
    if path.extension().map(|x| x.eq_ignore_ascii_case("sfz")).unwrap_or(false) {
        let text = read_sfz_text(path, 0).ok()?;
        let base = path.parent()?;
        let mut default_path = String::new();
        let mut best: Option<(i32, String)> = None;
        let mut cur_key = 60;
        for it in sfz_items(&text) {
            match it {
                SfzItem::Op(k, v) if k == "default_path" => default_path = v,
                SfzItem::Op(k, v) if k == "pitch_keycenter" || k == "key" => cur_key = note_number(&v).unwrap_or(60) as i32,
                SfzItem::Op(k, v) if k == "sample" && !v.starts_with('*') => {
                    let d = (cur_key - 60).abs();
                    if best.as_ref().map(|(bd, _)| d < *bd).unwrap_or(true) {
                        best = Some((d, format!("{default_path}{v}").replace('\\', "/")));
                    }
                }
                SfzItem::Header(h) if h == "region" => cur_key = 60,
                _ => {}
            }
        }
        return best.map(|(_, s)| base.join(s));
    }
    Some(path.to_path_buf())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_tone(path: &Path, hz: f32, secs: f32, amp: f32) {
        let spec = hound::WavSpec { channels: 1, sample_rate: 48000, bits_per_sample: 16, sample_format: hound::SampleFormat::Int };
        let mut w = hound::WavWriter::create(path, spec).unwrap();
        for i in 0..(48000.0 * secs) as usize {
            let v = (2.0 * std::f32::consts::PI * hz * i as f32 / 48000.0).sin() * amp;
            w.write_sample((v * 32767.0) as i16).unwrap();
        }
        w.finalize().unwrap();
    }

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("ouro-sampler-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    /// Zero crossings per second → frequency.
    fn freq(x: &[f32]) -> f32 {
        let c = x.windows(2).filter(|w| w[0] <= 0.0 && w[1] > 0.0).count();
        c as f32 / (x.len() as f32 / 48000.0)
    }

    fn play(s: &mut Sampler, msgs: &[[u8; 3]], secs: f32) -> Vec<f32> {
        for m in msgs {
            s.midi(m);
        }
        let ctx = Ctx::new(48000.0, 120.0);
        let mut out = vec![];
        for _ in 0..(48000.0 * secs / 128.0) as usize {
            let mut l = vec![0.0; 128];
            let mut r = vec![0.0; 128];
            s.process(&mut l, &mut r, &ctx);
            out.extend(l);
        }
        out
    }

    #[test]
    fn note_names() {
        assert_eq!(note_number("c4"), Some(60));
        assert_eq!(note_number("A4"), Some(69));
        assert_eq!(note_number("f#2"), Some(42));
        assert_eq!(note_number("Bb1"), Some(34));
        assert_eq!(note_number("C-1"), Some(0));
        assert_eq!(note_in_name("Grand Piano C4 mf.wav"), Some(60));
        assert_eq!(note_in_name("bass_Bb1_v90.wav"), Some(34));
        assert_eq!(note_in_name("Pad.wav"), None);
    }

    #[test]
    fn a_folder_becomes_a_keyboard() {
        let d = tmp("folder");
        write_tone(&d.join("Tone A3.wav"), 220.0, 1.0, 0.5);
        write_tone(&d.join("Tone A4.wav"), 440.0, 1.0, 0.5);
        let inst = Instrument::load(&d).unwrap();
        assert_eq!(inst.zones.len(), 2);
        let mut s = Sampler::new(48000.0, Arc::new(inst));
        // A4 plays its own sample at its own pitch
        let out = play(&mut s, &[[0x90, 69, 100]], 0.5);
        assert!((freq(&out[4800..]) - 440.0).abs() < 8.0);
        // B4 plays the A4 sample a tone up
        let mut s2 = Sampler::new(48000.0, Arc::new(Instrument::load(&d).unwrap()));
        let out = play(&mut s2, &[[0x90, 71, 100]], 0.5);
        assert!((freq(&out[4800..]) - 493.9).abs() < 10.0, "got {}", freq(&out[4800..]));
    }

    #[test]
    fn sfz_regions_velocity_and_release() {
        let d = tmp("sfz");
        std::fs::create_dir_all(d.join("samples")).unwrap();
        write_tone(&d.join("samples/soft C4.wav"), 261.6, 1.0, 0.2);
        write_tone(&d.join("samples/loud C4.wav"), 261.6, 1.0, 0.9);
        std::fs::write(
            d.join("Test.sfz"),
            "// a test\n<control> default_path=samples/\n<global> ampeg_release=0.05\n<group> lokey=48 hikey=72 pitch_keycenter=c4\n<region> sample=soft C4.wav hivel=63\n<region> sample=loud C4.wav lovel=64 volume=-3\n",
        )
        .unwrap();
        let inst = Instrument::load(&d.join("Test.sfz")).unwrap();
        assert_eq!(inst.zones.len(), 2);
        assert_eq!(inst.zones[0].lokey, 48);
        assert_eq!(inst.zones[1].lovel, 64);
        assert!((inst.zones[0].env.release.unwrap() - 0.05).abs() < 1e-6);
        let mut s = Sampler::new(48000.0, Arc::new(inst));
        s.set(px::VELOCITY, 0.0);
        let soft = play(&mut s, &[[0x90, 60, 30]], 0.2);
        let loud = play(&mut s, &[[0x80, 60, 0], [0x90, 60, 120]], 0.2);
        let pk = |x: &[f32]| x.iter().fold(0.0f32, |m, v| m.max(v.abs()));
        assert!(pk(&loud) > pk(&soft) * 2.0, "the loud layer should play at high velocity");
        // note off: the 50 ms release lets it die away
        let after = play(&mut s, &[[0x80, 60, 0]], 0.5);
        assert!(pk(&after[19200..]) < 1e-3);
    }

    #[test]
    fn sustain_pedal_holds_notes() {
        let d = tmp("pedal");
        write_tone(&d.join("C4.wav"), 261.6, 3.0, 0.5);
        let mut s = Sampler::new(48000.0, Arc::new(Instrument::load(&d.join("C4.wav")).unwrap()));
        let pk = |x: &[f32]| x.iter().fold(0.0f32, |m, v| m.max(v.abs()));
        let held = play(&mut s, &[[0xB0, 64, 127], [0x90, 60, 100], [0x80, 60, 0]], 1.0);
        assert!(pk(&held[38400..]) > 0.1, "the pedal should hold the note");
        let gone = play(&mut s, &[[0xB0, 64, 0]], 1.0);
        assert!(pk(&gone[38400..]) < 1e-3, "lifting the pedal releases it");
    }

    #[test]
    fn library_lists_instruments() {
        let d = tmp("lib");
        let s = d.join("sounds");
        std::fs::create_dir_all(s.join("Piano")).unwrap();
        std::fs::create_dir_all(s.join("Strings/samples")).unwrap();
        write_tone(&s.join("Piano/C4.wav"), 261.6, 0.1, 0.5);
        write_tone(&s.join("Piano/C5.wav"), 523.2, 0.1, 0.5);
        write_tone(&s.join("Strings/samples/a.wav"), 440.0, 0.1, 0.5);
        std::fs::write(s.join("Strings/Strings.sfz"), "<region> sample=samples/a.wav\n").unwrap();
        write_tone(&s.join("Hit.wav"), 100.0, 0.1, 0.5);
        let l = list_sounds(&d);
        assert_eq!(l, vec!["sounds/Hit.wav", "sounds/Piano", "sounds/Strings/Strings.sfz"]);
        assert!(preview_sample(&s.join("Strings/Strings.sfz")).unwrap().ends_with("samples/a.wav"));
    }
}

// ------------------------------------------------------------------ SoundFont 2

/// A SoundFont's presets, sorted by bank and program: "000:000 Grand Piano".
pub fn sf2_presets(path: &Path) -> Result<Vec<String>, String> {
    let f = Sf2::read(path, false)?;
    Ok(f.order.iter().map(|&i| {
        let p = &f.phdr[i];
        format!("{:03}:{:03} {}", p.bank, p.program, p.name)
    }).collect())
}

struct Phdr {
    name: String,
    program: u16,
    bank: u16,
    bag: usize,
}

struct Shdr {
    start: usize,
    end: usize,
    loop_start: usize,
    loop_end: usize,
    rate: u32,
    pitch: u8,
    correction: i8,
}

struct Sf2 {
    phdr: Vec<Phdr>,
    pbag: Vec<usize>,
    pgen: Vec<(u16, [u8; 2])>,
    inst_bag: Vec<usize>,
    ibag: Vec<usize>,
    igen: Vec<(u16, [u8; 2])>,
    shdr: Vec<Shdr>,
    smpl: Vec<i16>,
    /// Indexes into `phdr` (without the terminal record), by bank then program.
    order: Vec<usize>,
}

impl Sf2 {
    fn read(path: &Path, with_samples: bool) -> Result<Self, String> {
        let b = std::fs::read(path).map_err(|e| format!("Can't open {}: {e}", path.display()))?;
        if b.len() < 12 || &b[0..4] != b"RIFF" || &b[8..12] != b"sfbk" {
            return Err("That isn't a SoundFont (.sf2)".into());
        }
        let u32le = |i: usize| -> usize { b.get(i..i + 4).map(|x| u32::from_le_bytes([x[0], x[1], x[2], x[3]]) as usize).unwrap_or(0) };
        let mut chunks: HashMap<[u8; 4], (usize, usize)> = HashMap::new();
        // walk the top-level LISTs and the chunks in them
        let mut i = 12;
        while i + 8 <= b.len() {
            let id = [b[i], b[i + 1], b[i + 2], b[i + 3]];
            let len = u32le(i + 4);
            if &id == b"LIST" {
                let mut j = i + 12;
                let end = (i + 8 + len).min(b.len());
                while j + 8 <= end {
                    let cid = [b[j], b[j + 1], b[j + 2], b[j + 3]];
                    let cl = u32le(j + 4);
                    chunks.insert(cid, (j + 8, cl.min(end.saturating_sub(j + 8))));
                    j += 8 + cl + (cl & 1);
                }
            }
            i += 8 + len + (len & 1);
        }
        let get = |id: &[u8; 4]| chunks.get(id).map(|&(o, l)| &b[o..o + l]).ok_or_else(|| format!("The SoundFont has no {} chunk", String::from_utf8_lossy(id)));
        let name20 = |x: &[u8]| String::from_utf8_lossy(&x[..20]).trim_end_matches('\0').split('\0').next().unwrap_or("").trim().to_string();
        let u16at = |x: &[u8], k: usize| u16::from_le_bytes([x[k], x[k + 1]]);
        let u32at = |x: &[u8], k: usize| u32::from_le_bytes([x[k], x[k + 1], x[k + 2], x[k + 3]]);
        let phdr: Vec<Phdr> = get(b"phdr")?.chunks_exact(38).map(|r| Phdr { name: name20(r), program: u16at(r, 20), bank: u16at(r, 22), bag: u16at(r, 24) as usize }).collect();
        let pbag: Vec<usize> = get(b"pbag")?.chunks_exact(4).map(|r| u16at(r, 0) as usize).collect();
        let pgen: Vec<(u16, [u8; 2])> = get(b"pgen")?.chunks_exact(4).map(|r| (u16at(r, 0), [r[2], r[3]])).collect();
        let inst_bag: Vec<usize> = get(b"inst")?.chunks_exact(22).map(|r| u16at(r, 20) as usize).collect();
        let ibag: Vec<usize> = get(b"ibag")?.chunks_exact(4).map(|r| u16at(r, 0) as usize).collect();
        let igen: Vec<(u16, [u8; 2])> = get(b"igen")?.chunks_exact(4).map(|r| (u16at(r, 0), [r[2], r[3]])).collect();
        let shdr: Vec<Shdr> = get(b"shdr")?
            .chunks_exact(46)
            .map(|r| Shdr {
                start: u32at(r, 20) as usize,
                end: u32at(r, 24) as usize,
                loop_start: u32at(r, 28) as usize,
                loop_end: u32at(r, 32) as usize,
                rate: u32at(r, 36),
                pitch: r[40],
                correction: r[41] as i8,
            })
            .collect();
        let smpl = if with_samples { get(b"smpl")?.chunks_exact(2).map(|x| i16::from_le_bytes([x[0], x[1]])).collect() } else { vec![] };
        let mut order: Vec<usize> = (0..phdr.len().saturating_sub(1)).collect();
        order.sort_by_key(|&k| (phdr[k].bank, phdr[k].program));
        if order.is_empty() {
            return Err("The SoundFont has no presets".into());
        }
        Ok(Self { phdr, pbag, pgen, inst_bag, ibag, igen, shdr, smpl, order })
    }

    /// The generators of each zone in `bags[from..to]`.
    fn zones(bags: &[usize], gens: &[(u16, [u8; 2])], from: usize, to: usize) -> Vec<HashMap<u16, [u8; 2]>> {
        (from..to.min(bags.len().saturating_sub(1)))
            .map(|z| gens[bags[z].min(gens.len())..bags[z + 1].min(gens.len())].iter().map(|&(op, a)| (op, a)).collect())
            .collect()
    }
}

const G_START: u16 = 0;
const G_END: u16 = 1;
const G_LOOP_START: u16 = 2;
const G_LOOP_END: u16 = 3;
const G_START_COARSE: u16 = 4;
const G_END_COARSE: u16 = 12;
const G_PAN: u16 = 17;
const G_ATTACK: u16 = 34;
const G_HOLD: u16 = 35;
const G_DECAY: u16 = 36;
const G_SUSTAIN: u16 = 37;
const G_RELEASE: u16 = 38;
const G_INSTRUMENT: u16 = 41;
const G_KEYS: u16 = 43;
const G_VELS: u16 = 44;
const G_ATTEN: u16 = 48;
const G_LOOP_START_COARSE: u16 = 45;
const G_LOOP_END_COARSE: u16 = 50;
const G_COARSE: u16 = 51;
const G_FINE: u16 = 52;
const G_SAMPLE: u16 = 53;
const G_MODES: u16 = 54;
const G_SCALE: u16 = 56;
const G_EXCLUSIVE: u16 = 57;
const G_ROOT: u16 = 58;

fn gi(g: &HashMap<u16, [u8; 2]>, op: u16) -> Option<i32> {
    g.get(&op).map(|a| i16::from_le_bytes(*a) as i32)
}
fn grange(g: &HashMap<u16, [u8; 2]>, op: u16) -> Option<(u8, u8)> {
    g.get(&op).map(|a| (a[0], a[1]))
}

impl Instrument {
    /// One preset of a SoundFont (`preset` counts in bank/program order).
    pub fn from_sf2(path: &Path, preset: usize) -> Result<Self, String> {
        let f = Sf2::read(path, true)?;
        let pi = f.order[preset.min(f.order.len() - 1)];
        let ph = &f.phdr[pi];
        let pzones = Sf2::zones(&f.pbag, &f.pgen, ph.bag, f.phdr[pi + 1].bag);
        let pglobal = pzones.first().filter(|z| !z.contains_key(&G_INSTRUMENT)).cloned().unwrap_or_default();
        let mut samples: Vec<Sample> = vec![];
        let mut made: HashMap<usize, usize> = HashMap::new();
        let mut zones = vec![];
        for pz in pzones.iter().filter(|z| z.contains_key(&G_INSTRUMENT)) {
            let ii = gi(pz, G_INSTRUMENT).unwrap_or(0) as usize;
            if ii + 1 >= f.inst_bag.len() {
                continue;
            }
            let izones = Sf2::zones(&f.ibag, &f.igen, f.inst_bag[ii], f.inst_bag[ii + 1]);
            let iglobal = izones.first().filter(|z| !z.contains_key(&G_SAMPLE)).cloned().unwrap_or_default();
            let (pk, pv) = (grange(pz, G_KEYS).or(grange(&pglobal, G_KEYS)).unwrap_or((0, 127)), grange(pz, G_VELS).or(grange(&pglobal, G_VELS)).unwrap_or((0, 127)));
            for iz in izones.iter().filter(|z| z.contains_key(&G_SAMPLE)) {
                let mut g = iglobal.clone();
                g.extend(iz.iter().map(|(k, v)| (*k, *v)));
                let si = gi(&g, G_SAMPLE).unwrap_or(0) as usize;
                let Some(sh) = f.shdr.get(si) else { continue };
                if sh.end <= sh.start || sh.end > f.smpl.len() {
                    continue;
                }
                // preset-level values add to the instrument's
                let add = |op: u16| gi(&g, op).unwrap_or(0) + gi(pz, op).or(gi(&pglobal, op)).unwrap_or(0);
                let (ik, iv) = (grange(&g, G_KEYS).unwrap_or((0, 127)), grange(&g, G_VELS).unwrap_or((0, 127)));
                let (lokey, hikey) = (ik.0.max(pk.0), ik.1.min(pk.1));
                let (lovel, hivel) = (iv.0.max(pv.0).max(1), iv.1.min(pv.1));
                if lokey > hikey || lovel > hivel {
                    continue;
                }
                let start = (sh.start as i64 + gi(&g, G_START).unwrap_or(0) as i64 + gi(&g, G_START_COARSE).unwrap_or(0) as i64 * 32768).max(0) as usize;
                let end = ((sh.end as i64 + gi(&g, G_END).unwrap_or(0) as i64 + gi(&g, G_END_COARSE).unwrap_or(0) as i64 * 32768) as usize).min(f.smpl.len());
                if end <= start + 8 {
                    continue;
                }
                let key = start * 31 + end;
                let sidx = *made.entry(key).or_insert_with(|| {
                    let data: Vec<f32> = f.smpl[start..end].iter().map(|&v| v as f32 / 32768.0).collect();
                    let peak = data.iter().fold(0.0f32, |m, v| m.max(v.abs()));
                    samples.push(Sample { ch: vec![data], rate: sh.rate.max(1) as f32, peak, smpl_root: None, smpl_loop: None });
                    samples.len() - 1
                });
                let len = end - start;
                let mut z = zone(sidx, len);
                z.lokey = lokey;
                z.hikey = hikey;
                z.lovel = lovel;
                z.hivel = hivel;
                let root = gi(&g, G_ROOT).filter(|r| (0..128).contains(r)).unwrap_or(sh.pitch as i32);
                let tune = add(G_COARSE) as f32 + (add(G_FINE) as f32 + sh.correction as f32) / 100.0;
                z.root = root as f32 - tune;
                z.keytrack = gi(&g, G_SCALE).unwrap_or(100) as f32 / 100.0;
                // attenuation is in centibels; most players use 0.4 of the spec's figure
                z.gain = 10f32.powf(-(add(G_ATTEN).max(0) as f32) * 0.4 / 200.0);
                z.pan = (add(G_PAN) as f32 / 500.0).clamp(-1.0, 1.0);
                let ls = (sh.loop_start as i64 + gi(&g, G_LOOP_START).unwrap_or(0) as i64 + gi(&g, G_LOOP_START_COARSE).unwrap_or(0) as i64 * 32768 - start as i64).max(0) as usize;
                let le = ((sh.loop_end as i64 + gi(&g, G_LOOP_END).unwrap_or(0) as i64 + gi(&g, G_LOOP_END_COARSE).unwrap_or(0) as i64 * 32768 - start as i64).max(0) as usize).min(len);
                z.loop_start = ls;
                z.loop_end = le;
                z.loop_mode = match gi(&g, G_MODES).unwrap_or(0) & 3 {
                    1 if le > ls + 16 => LoopMode::Continuous,
                    3 if le > ls + 16 => LoopMode::Sustain,
                    _ => LoopMode::NoLoop,
                };
                let tc = |op: u16| (g.contains_key(&op) || pz.contains_key(&op)).then(|| 2f32.powf(add(op) as f32 / 1200.0).clamp(0.0005, 60.0));
                z.env = Env {
                    attack: tc(G_ATTACK),
                    hold: tc(G_HOLD).unwrap_or(0.0),
                    decay: tc(G_DECAY),
                    sustain: (g.contains_key(&G_SUSTAIN) || pz.contains_key(&G_SUSTAIN)).then(|| 10f32.powf(-(add(G_SUSTAIN).clamp(0, 1440) as f32) / 200.0)),
                    release: tc(G_RELEASE),
                };
                let ex = gi(&g, G_EXCLUSIVE).unwrap_or(0).max(0) as u32;
                z.group = ex;
                z.off_by = ex;
                zones.push(z);
            }
        }
        if zones.is_empty() {
            return Err(format!("The preset {} has no samples", ph.name));
        }
        Ok(Self { name: ph.name.clone(), samples, zones })
    }
}

#[cfg(test)]
mod sf2_tests {
    use super::*;

    /// A tiny SoundFont: one preset, one instrument, one 440 Hz sample rooted at A4, looped.
    fn write_sf2(path: &Path) {
        let mut smpl: Vec<u8> = vec![];
        let n = 48000;
        for i in 0..n + 46 {
            let v = if i < n { ((2.0 * std::f32::consts::PI * 440.0 * i as f32 / 48000.0).sin() * 16000.0) as i16 } else { 0 };
            smpl.extend_from_slice(&v.to_le_bytes());
        }
        let chunk = |id: &[u8], body: &[u8]| {
            let mut v = id.to_vec();
            v.extend_from_slice(&(body.len() as u32).to_le_bytes());
            v.extend_from_slice(body);
            if body.len() % 2 == 1 {
                v.push(0);
            }
            v
        };
        let list = |ty: &[u8], parts: Vec<Vec<u8>>| {
            let mut body = ty.to_vec();
            for p in parts {
                body.extend(p);
            }
            chunk(b"LIST", &body)
        };
        let name = |s: &str| {
            let mut v = s.as_bytes().to_vec();
            v.resize(20, 0);
            v
        };
        let mut phdr = vec![];
        for (nm, prog, bag) in [("Test Sine", 0u16, 0u16), ("EOP", 0, 1)] {
            phdr.extend(name(nm));
            phdr.extend(prog.to_le_bytes());
            phdr.extend(0u16.to_le_bytes());
            phdr.extend(bag.to_le_bytes());
            phdr.extend([0u8; 12]);
        }
        let bags = |v: &[(u16, u16)]| v.iter().flat_map(|(g, m)| [g.to_le_bytes(), m.to_le_bytes()].concat()).collect::<Vec<u8>>();
        let gens = |v: &[(u16, i16)]| v.iter().flat_map(|(o, a)| [o.to_le_bytes(), a.to_le_bytes()].concat()).collect::<Vec<u8>>();
        let mut inst = vec![];
        inst.extend(name("Sine"));
        inst.extend(0u16.to_le_bytes());
        inst.extend(name("EOI"));
        inst.extend(1u16.to_le_bytes());
        let mut shdr = vec![];
        shdr.extend(name("sine"));
        for v in [0u32, n as u32, 1000, 1000 + 109 * 10, 48000] {
            shdr.extend(v.to_le_bytes());
        }
        shdr.extend([69u8, 0]);
        shdr.extend([0u8; 4]);
        shdr.extend(name("EOS"));
        shdr.extend([0u8; 26]);
        let body = [
            b"sfbk".to_vec(),
            list(b"INFO", vec![chunk(b"ifil", &[2, 0, 1, 0])]),
            list(b"sdta", vec![chunk(b"smpl", &smpl)]),
            list(
                b"pdta",
                vec![
                    chunk(b"phdr", &phdr),
                    chunk(b"pbag", &bags(&[(0, 0), (1, 0)])),
                    chunk(b"pmod", &[0u8; 10]),
                    chunk(b"pgen", &gens(&[(G_INSTRUMENT, 0), (0, 0)])),
                    chunk(b"inst", &inst),
                    chunk(b"ibag", &bags(&[(0, 0), (3, 0)])),
                    chunk(b"imod", &[0u8; 10]),
                    chunk(b"igen", &gens(&[(G_MODES, 1), (G_RELEASE, -2400), (G_SAMPLE, 0), (0, 0)])),
                    chunk(b"shdr", &shdr),
                ],
            ),
        ]
        .concat();
        std::fs::write(path, chunk(b"RIFF", &body)).unwrap();
    }

    #[test]
    fn a_soundfont_plays() {
        let d = std::env::temp_dir().join(format!("ouro-sf2-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let p = d.join("Test.sf2");
        write_sf2(&p);
        assert_eq!(sf2_presets(&p).unwrap(), vec!["000:000 Test Sine"]);
        let inst = Instrument::load(&p).unwrap();
        assert_eq!(inst.zones.len(), 1);
        let z = &inst.zones[0];
        assert_eq!(z.root, 69.0);
        assert_eq!(z.loop_mode, LoopMode::Continuous);
        assert!((z.env.release.unwrap() - 0.25).abs() < 1e-3);
        let mut s = Sampler::new(48000.0, Arc::new(inst));
        s.midi(&[0x90, 81, 100]); // an octave up: 880 Hz
        let ctx = Ctx::new(48000.0, 120.0);
        let mut out = vec![];
        for _ in 0..(48000 * 2 / 128) {
            let (mut l, mut r) = (vec![0.0; 128], vec![0.0; 128]);
            s.process(&mut l, &mut r, &ctx);
            out.extend(l);
        }
        let w = &out[4800..43200];
        let f = w.windows(2).filter(|x| x[0] <= 0.0 && x[1] > 0.0).count() as f32 / (w.len() as f32 / 48000.0);
        assert!((f - 880.0).abs() < 12.0, "got {f}");
        // the loop keeps it going after the sample's one second
        assert!(out[72000..90000].iter().any(|v| v.abs() > 0.05));
    }
}

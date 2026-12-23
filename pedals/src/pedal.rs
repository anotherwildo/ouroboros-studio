//! What a pedal is: its controls (for the web UI, presets and the expression
//! pedal) and the audio side that runs on the real-time thread.

use serde::{Deserialize, Serialize};

/// How a control looks and what values it takes. Every value travels as an f32;
/// a switch is 0/1 and a choice is its index.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Look {
    Knob { min: f32, max: f32, unit: String, log: bool },
    Switch,
    Choice { options: Vec<String> },
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct ParamSpec {
    /// Stable key for presets ("drive").
    pub key: String,
    pub label: String,
    pub default: f32,
    #[serde(flatten)]
    pub look: Look,
    /// Changing it rebuilds the pedal off the audio thread (a drum kit's sounds).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub rebuild: bool,
}

impl ParamSpec {
    pub fn knob(key: &str, label: &str, min: f32, max: f32, default: f32, unit: &str) -> Self {
        Self { key: key.into(), label: label.into(), default, look: Look::Knob { min, max, unit: unit.into(), log: false }, rebuild: false }
    }
    pub fn log_knob(key: &str, label: &str, min: f32, max: f32, default: f32, unit: &str) -> Self {
        Self { key: key.into(), label: label.into(), default, look: Look::Knob { min, max, unit: unit.into(), log: true }, rebuild: false }
    }
    pub fn switch(key: &str, label: &str, on: bool) -> Self {
        Self { key: key.into(), label: label.into(), default: if on { 1.0 } else { 0.0 }, look: Look::Switch, rebuild: false }
    }
    pub fn choice(key: &str, label: &str, options: &[&str], default: usize) -> Self {
        Self {
            key: key.into(),
            label: label.into(),
            default: default as f32,
            look: Look::Choice { options: options.iter().map(|s| s.to_string()).collect() },
            rebuild: false,
        }
    }

    /// Mark a control whose change needs the pedal rebuilt (off the audio thread).
    pub fn rebuilds(mut self) -> Self {
        self.rebuild = true;
        self
    }

    pub fn clamp(&self, v: f32) -> f32 {
        match &self.look {
            Look::Knob { min, max, .. } => v.clamp(*min, *max),
            Look::Switch => if v >= 0.5 { 1.0 } else { 0.0 },
            Look::Choice { options } => v.round().clamp(0.0, options.len().saturating_sub(1) as f32),
        }
    }

    /// Map 0..1 (an expression pedal or a MIDI CC) onto this control's range.
    pub fn from_unit(&self, u: f32) -> f32 {
        let u = u.clamp(0.0, 1.0);
        match &self.look {
            Look::Knob { min, max, log, .. } => {
                if *log && *min > 0.0 {
                    min * (max / min).powf(u)
                } else {
                    min + (max - min) * u
                }
            }
            Look::Switch => if u >= 0.5 { 1.0 } else { 0.0 },
            Look::Choice { options } => (u * (options.len().max(1) - 1) as f32).round(),
        }
    }

    pub fn to_unit(&self, v: f32) -> f32 {
        match &self.look {
            Look::Knob { min, max, log, .. } => {
                if *log && *min > 0.0 {
                    ((v / min).ln() / (max / min).ln()).clamp(0.0, 1.0)
                } else if max > min {
                    ((v - min) / (max - min)).clamp(0.0, 1.0)
                } else {
                    0.0
                }
            }
            Look::Switch => v.clamp(0.0, 1.0),
            Look::Choice { options } => {
                if options.len() > 1 { v / (options.len() - 1) as f32 } else { 0.0 }
            }
        }
    }
}

/// Live readings a pedal reports for the UI.
#[derive(Clone, Copy, Debug, Default, Serialize)]
pub struct Reading {
    /// Gain reduction in dB (gate, compressor).
    pub reduction_db: f32,
    /// 0..1 activity, for a pedal's light (the gate's open/closed, the wah's sweep).
    pub activity: f32,
    /// A number to show (the outboard insert's measured round trip, in samples).
    pub value: Option<f32>,
}

/// Context the audio thread passes each block.
pub struct Ctx {
    pub sr: f32,
    pub tempo: f64,
    pub beat: f64,
    /// The audio interface's insert sends and returns for this block (outboard gear).
    /// Null when the host has none (inside a DAW, offline rendering).
    pub inserts: *mut Inserts,
}

impl Ctx {
    pub fn new(sr: f32, tempo: f64) -> Self {
        Self { sr, tempo, beat: 0.0, inserts: std::ptr::null_mut() }
    }
}

pub const INSERTS: usize = 4;

/// Hardware insert buffers for one block: what goes out to each insert's send
/// and what came back on its return. Filled by the audio backend.
pub struct Inserts {
    pub send: [[Vec<f32>; 2]; INSERTS],
    pub ret: [[Vec<f32>; 2]; INSERTS],
    /// Which inserts a pedal wrote to this block (others send silence).
    pub used: [bool; INSERTS],
}

impl Inserts {
    pub fn new(max_block: usize) -> Self {
        let b = || [vec![0.0; max_block], vec![0.0; max_block]];
        Self { send: [b(), b(), b(), b()], ret: [b(), b(), b(), b()], used: [false; INSERTS] }
    }
}

/// The audio side of a pedal. Built off the audio thread; `process` and `set`
/// must not allocate, lock or block.
pub trait Pedal: Send {
    /// Process a stereo block in place.
    fn process(&mut self, l: &mut [f32], r: &mut [f32], ctx: &Ctx);
    /// Set control `index` (already clamped to its spec).
    fn set(&mut self, index: usize, value: f32);
    fn reset(&mut self) {}
    /// A MIDI message from the studio's MIDI routes (instruments play notes;
    /// effects ignore it). Called on the audio thread before `process`.
    fn midi(&mut self, _m: &[u8]) {}
    /// The same, `offset` samples into the coming block (the composer's notes
    /// land on the sample). Instruments that can, start the note there.
    fn midi_at(&mut self, m: &[u8], _offset: u32) {
        self.midi(m)
    }
    fn reading(&self) -> Reading {
        Reading::default()
    }
    /// Samples of delay this pedal adds (for the UI and later latency compensation).
    fn latency(&self) -> usize {
        0
    }
}

/// A pedal that does nothing to the audio (the TAE pedal: the unit makes the sound).
pub struct Thru;
impl Pedal for Thru {
    fn process(&mut self, _l: &mut [f32], _r: &mut [f32], _ctx: &Ctx) {}
    fn set(&mut self, _index: usize, _value: f32) {}
}

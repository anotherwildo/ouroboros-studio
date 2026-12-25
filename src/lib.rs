//! Ouroboros Studio: the studio around the pedalboard: rooms, their loop tracks (`loops`), presets, the
//! expression pedal and MIDI learn (`studio`), the audio backends (`backend`)
//! and the web UI (`web`). The board and pedals are the `ouroboros-pedals` crate.
pub use ouroboros_pedals::{amp, board, builtin, cab, catalog, delay, drives, dsp, fx, modulation, outboard, pedal, pitch, rack, reverb};
#[cfg(feature = "lv2")]
pub use ouroboros_pedals::lv2host;

pub mod backend;
pub mod native;
pub mod compose;
pub mod loops;
pub mod mc6;
#[cfg(feature = "jam")]
pub mod jamio;
pub mod midimix;
pub mod wavedit;
pub mod midi;
pub mod studio;
pub mod tutor;
pub mod web;

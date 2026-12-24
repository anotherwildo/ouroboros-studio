//! Ouroboros Studio's pedalboard, with no audio-device, web or OS-specific
//! code: the real-time board engine (`board`) and every pedal. The studio, the
//! pedalboard plugin, and Mac or iOS versions all run this same crate.
//! Ouroboros's 18 effects come from `ouroboros-engine`, so they stay in step
//! with the looper.
pub use ouroboros_engine::fx;
pub use ouroboros_engine::platform;
pub mod app;

pub mod amp;
pub mod board;
pub mod booth;
pub mod builtin;
pub mod cab;
pub mod catalog;
pub mod clock;
pub mod delay;
pub mod drives;
pub mod drums;
pub mod dsp;
#[cfg(feature = "lv2")]
pub mod lv2host;
pub mod modulation;
pub mod outboard;
pub mod pedal;
pub mod pitch;
pub mod preset;
pub mod rack;
pub mod reverb;
pub mod sampler;
pub mod seq;
pub mod space;
pub mod stations;
pub mod vocal;

/// The shared Ouroboros engine (the looper, effects, BeatPad's rhythm).
pub use ouroboros_engine as engine;

//! The pedalboard as a standalone app (JACK/PipeWire or ALSA on Linux, CoreAudio on macOS).
use nih_plug::prelude::*;
use ouroboros_pedalboard::Pedalboard;

fn main() {
    nih_export_standalone::<Pedalboard>();
}

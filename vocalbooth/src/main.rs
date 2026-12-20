//! The Vocal Booth as a standalone app (JACK/PipeWire or ALSA on Linux, CoreAudio on macOS).
use nih_plug::prelude::*;
use ouroboros_vocal_booth::VocalBooth;

fn main() {
    nih_export_standalone::<VocalBooth>();
}

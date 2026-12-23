//! The Sampler as a standalone app (JACK/PipeWire or ALSA on Linux, CoreAudio on macOS).
use nih_plug::prelude::*;
use ouroboros_sampler::SamplerPlugin;

fn main() {
    nih_export_standalone::<SamplerPlugin>();
}

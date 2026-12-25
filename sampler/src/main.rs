//! The Sampler as a standalone app: JACK/PipeWire or ALSA on Linux, CoreAudio on
//! macOS, and WASAPI (or JACK, if it's running) on Windows. On macOS
//! and Windows any MIDI keyboard plays it; on Linux, connect one in qpwgraph.

// no console window behind the app
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

use nih_plug::prelude::*;
use ouroboros_pedals::app;
use ouroboros_sampler::SamplerPlugin;

fn main() {
    app::log_to_file("ouroboros-sampler");
    if cfg!(windows) {
        // the ASIO driver chosen in the Audio menu
        ouroboros_asio::app::enable(ouroboros_pedals::platform::data_home().join("ouroboros-sampler").join("audio.txt"));
    }
    let native = option_env!("NATIVE_AUDIO").is_some();
    nih_export_standalone_with_args::<SamplerPlugin, _>(app::args(std::env::args().collect(), false, true, native));
}

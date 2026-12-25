//! The Vocal Booth as a standalone app: JACK/PipeWire or ALSA on Linux, CoreAudio on
//! macOS, and WASAPI (or JACK, if it's running) on Windows. It hears your
//! default input.

// no console window behind the app
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

use nih_plug::prelude::*;
use ouroboros_pedals::app;
use ouroboros_vocal_booth::VocalBooth;

fn main() {
    app::log_to_file("ouroboros-vocal-booth");
    if cfg!(windows) {
        // the ASIO driver chosen in the Audio menu
        ouroboros_asio::app::enable(ouroboros_pedals::platform::data_home().join("ouroboros-vocal-booth").join("audio.txt"));
    }
    let native = option_env!("NATIVE_AUDIO").is_some();
    nih_export_standalone_with_args::<VocalBooth, _>(app::args(std::env::args().collect(), true, false, native));
}

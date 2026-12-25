//! The pedalboard as a standalone app: JACK/PipeWire or ALSA on Linux, CoreAudio on
//! macOS, and WASAPI (or JACK, if it's running) on Windows. It hears your
//! default input, and expression pedals and footswitches reach it from any MIDI controller.

// no console window behind the app
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

use nih_plug::prelude::*;
use ouroboros_pedals::app;
use ouroboros_pedalboard::Pedalboard;

fn main() {
    app::log_to_file("ouroboros-pedalboard");
    if cfg!(windows) {
        // the ASIO driver chosen in the Audio menu
        ouroboros_asio::app::enable(ouroboros_pedals::platform::data_home().join("ouroboros-pedalboard").join("audio.txt"));
    }
    let native = option_env!("NATIVE_AUDIO").is_some();
    nih_export_standalone_with_args::<Pedalboard, _>(app::args(std::env::args().collect(), true, true, native));
}

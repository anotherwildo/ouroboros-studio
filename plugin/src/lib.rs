//! Ouroboros Pedalboard: Ouroboros Studio's pedalboard as a CLAP/VST3 plugin
//! and a standalone app (Linux, macOS and Windows). Same engine, same pedals, and the
//! same board and pedal presets as the studio's rooms.

mod control;
mod gui;

use control::Control;
use nih_plug::params::persist::PersistentField;
use nih_plug::prelude::*;
use nih_plug_egui::EguiState;
use ouroboros_pedals::board::Engine;
use parking_lot::Mutex;
use std::num::NonZeroU32;
use std::sync::Arc;

/// The largest block the engine takes at once; bigger host blocks are split.
pub const MAX_BLOCK: usize = 2048;
pub const MACROS: usize = 8;

pub struct Shared {
    pub ctl: Mutex<Control>,
}

/// The board, saved in the DAW project as JSON.
struct BoardField(Arc<Shared>);

impl<'a> PersistentField<'a, String> for BoardField {
    fn set(&self, text: String) {
        self.0.ctl.lock().restore_json(&text);
    }
    fn map<F, R>(&self, f: F) -> R
    where
        F: Fn(&String) -> R,
    {
        f(&self.0.ctl.lock().saved_json())
    }
}

#[derive(Params)]
pub struct PedalboardParams {
    #[persist = "editor-state"]
    editor_state: Arc<EguiState>,
    #[persist = "board"]
    board: BoardField,

    #[id = "bypass"]
    pub bypass: BoolParam,
    /// The expression pedal: automate it, or map a MIDI CC to it in the plugin.
    #[id = "expr"]
    pub expression: FloatParam,
    #[nested(array, group = "Macros")]
    pub macros: [MacroParam; MACROS],
}

#[derive(Params)]
pub struct MacroParam {
    #[id = "macro"]
    pub value: FloatParam,
}

pub struct Pedalboard {
    params: Arc<PedalboardParams>,
    shared: Arc<Shared>,
    engine: Option<Engine>,
    inputs: [Vec<f32>; 2],
    out: [Vec<f32>; 2],
    midi: Vec<[u8; 3]>,
    last: [f32; MACROS + 1],
}

impl Default for Pedalboard {
    fn default() -> Self {
        let shared = Arc::new(Shared { ctl: Mutex::new(Control::default()) });
        let params = Arc::new(PedalboardParams {
            editor_state: EguiState::from_size(gui::WIDTH, gui::HEIGHT),
            board: BoardField(shared.clone()),
            bypass: BoolParam::new("Bypass", false).make_bypass(),
            expression: FloatParam::new("Expression", 0.0, FloatRange::Linear { min: 0.0, max: 1.0 })
                .with_unit("%")
                .with_value_to_string(formatters::v2s_f32_percentage(0))
                .with_string_to_value(formatters::s2v_f32_percentage()),
            macros: std::array::from_fn(|i| MacroParam {
                value: FloatParam::new(format!("Macro {}", i + 1), 0.0, FloatRange::Linear { min: 0.0, max: 1.0 })
                    .with_unit("%")
                    .with_value_to_string(formatters::v2s_f32_percentage(0))
                    .with_string_to_value(formatters::s2v_f32_percentage()),
            }),
        });
        Self {
            params,
            shared,
            engine: None,
            inputs: [vec![0.0; MAX_BLOCK], vec![0.0; MAX_BLOCK]],
            out: [vec![0.0; MAX_BLOCK], vec![0.0; MAX_BLOCK]],
            midi: Vec::with_capacity(256),
            last: [f32::NAN; MACROS + 1],
        }
    }
}

impl Plugin for Pedalboard {
    const NAME: &'static str = "Ouroboros Pedalboard";
    const VENDOR: &'static str = "anotherwildo";
    const URL: &'static str = "https://github.com/anotherwildo/ouroboros-studio";
    const EMAIL: &'static str = "";
    const VERSION: &'static str = env!("CARGO_PKG_VERSION");

    const AUDIO_IO_LAYOUTS: &'static [AudioIOLayout] = &[
        AudioIOLayout { main_input_channels: NonZeroU32::new(2), main_output_channels: NonZeroU32::new(2), ..AudioIOLayout::const_default() },
        AudioIOLayout { main_input_channels: NonZeroU32::new(1), main_output_channels: NonZeroU32::new(2), ..AudioIOLayout::const_default() },
    ];
    const MIDI_INPUT: MidiConfig = MidiConfig::MidiCCs;
    const SAMPLE_ACCURATE_AUTOMATION: bool = false;

    type SysExMessage = ();
    type BackgroundTask = ();

    fn params(&self) -> Arc<dyn Params> {
        self.params.clone()
    }

    fn editor(&mut self, _async_executor: AsyncExecutor<Self>) -> Option<Box<dyn Editor>> {
        gui::create(self.shared.clone(), self.params.clone())
    }

    fn initialize(&mut self, layout: &AudioIOLayout, cfg: &BufferConfig, _ctx: &mut impl InitContext<Self>) -> bool {
        let sr = cfg.sample_rate;
        let stereo = layout.main_input_channels.map(|c| c.get() >= 2).unwrap_or(true);
        let (engine, remote) = Engine::new(sr, MAX_BLOCK);
        self.engine = Some(engine);
        self.last = [f32::NAN; MACROS + 1];
        self.shared.ctl.lock().attach(remote, sr, (cfg.max_buffer_size as usize).min(MAX_BLOCK), stereo);
        true
    }

    fn process(&mut self, buffer: &mut Buffer, _aux: &mut AuxiliaryBuffers, ctx: &mut impl ProcessContext<Self>) -> ProcessStatus {
        let Some(engine) = self.engine.as_mut() else { return ProcessStatus::Normal };
        self.midi.clear();
        while let Some(ev) = ctx.next_event() {
            if let NoteEvent::MidiCC { channel, cc, value, .. } = ev {
                if self.midi.len() < self.midi.capacity() {
                    self.midi.push([0xB0 | (channel & 0x0F), cc & 0x7F, (value * 127.0).round().clamp(0.0, 127.0) as u8]);
                }
            }
        }
        if let Some(t) = ctx.transport().tempo {
            engine.set_tempo(t);
        }
        // the expression pedal and macros follow their DAW parameters when those move
        let vals: [f32; MACROS + 1] = std::array::from_fn(|i| if i == 0 { self.params.expression.value() } else { self.params.macros[i - 1].value.value() });
        for (i, v) in vals.iter().enumerate() {
            if *v != self.last[i] {
                self.last[i] = *v;
                engine.set_source(i, *v);
            }
        }
        if self.params.bypass.value() {
            return ProcessStatus::Normal;
        }
        let total = buffer.samples();
        let chans = buffer.as_slice();
        let nch = chans.len();
        let mut start = 0;
        let mut first = true;
        while start < total {
            let n = (total - start).min(MAX_BLOCK);
            for c in 0..2 {
                let src = chans.get(c.min(nch.saturating_sub(1)));
                match src {
                    Some(s) => self.inputs[c][..n].copy_from_slice(&s[start..start + n]),
                    None => self.inputs[c][..n].fill(0.0),
                }
            }
            let midi: &[[u8; 3]] = if first { &self.midi } else { &[] };
            first = false;
            let [ol, or] = &mut self.out;
            engine.process(&[&self.inputs[0][..n], &self.inputs[1][..n]], &mut ol[..n], &mut or[..n], midi.iter().map(|m| &m[..]), std::ptr::null_mut());
            for (c, ch) in chans.iter_mut().enumerate() {
                ch[start..start + n].copy_from_slice(&self.out[c.min(1)][..n]);
            }
            start += n;
        }
        ProcessStatus::Normal
    }
}

impl ClapPlugin for Pedalboard {
    const CLAP_ID: &'static str = "net.williammaitland.ouroboros-pedalboard";
    const CLAP_DESCRIPTION: Option<&'static str> = Some("A pedalboard: drives, modulation, pitch, delays, reverbs, rack gear, amp captures and cabinets");
    const CLAP_MANUAL_URL: Option<&'static str> = Some(Self::URL);
    const CLAP_SUPPORT_URL: Option<&'static str> = None;
    const CLAP_FEATURES: &'static [ClapFeature] = &[ClapFeature::AudioEffect, ClapFeature::Stereo, ClapFeature::Distortion, ClapFeature::Reverb, ClapFeature::Delay];
}

impl Vst3Plugin for Pedalboard {
    const VST3_CLASS_ID: [u8; 16] = *b"OuroborosPedalBd";
    const VST3_SUBCATEGORIES: &'static [Vst3SubCategory] = &[Vst3SubCategory::Fx, Vst3SubCategory::Distortion, Vst3SubCategory::Reverb];
}

nih_export_clap!(Pedalboard);
nih_export_vst3!(Pedalboard);

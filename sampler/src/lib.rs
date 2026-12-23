//! Ouroboros Sampler: the studio's Sampler as a CLAP/VST3 instrument and a
//! standalone app. It plays sounds from the shared library (the `sounds`
//! folder of the Ouroboros Studio library): SFZ instruments, SoundFonts and
//! folders of WAV recordings named by note.
//!
//! The sound is `ouroboros_pedals::sampler`, the engine the studio runs. Every
//! control is a DAW parameter; the sound and SoundFont preset are saved in
//! the project.

mod gui;

use nih_plug::prelude::*;
use nih_plug_egui::EguiState;
use ouroboros_pedals::pedal::{Ctx, Look, ParamSpec, Pedal};
use ouroboros_pedals::sampler::{sf2_presets, Instrument, Sampler};
use parking_lot::{Mutex, RwLock};
use std::num::NonZeroU32;
use std::sync::Arc;

pub const MAX_BLOCK: usize = 2048;

/// Hands a newly loaded sound from the window to the audio thread, and the old
/// sampler back, so nothing is built or freed on the audio thread.
#[derive(Default)]
pub struct Handoff {
    pub incoming: Mutex<Option<Box<Sampler>>>,
    pub old: Mutex<Option<Box<Sampler>>>,
    pub sr: Mutex<f32>,
    /// Voices sounding, for the window.
    pub voices: Mutex<usize>,
    /// What's loading or went wrong.
    pub status: Mutex<String>,
}

pub struct SamplerParams {
    pub specs: Vec<ParamSpec>,
    pub values: Vec<FloatParam>,
}

impl SamplerParams {
    fn new() -> Self {
        let specs = Sampler::specs();
        let values = specs.iter().map(|s| param_for(s, s.label.clone())).collect();
        Self { specs, values }
    }
}

fn param_for(s: &ParamSpec, name: String) -> FloatParam {
    match &s.look {
        Look::Knob { min, max, unit, log } => {
            let range = if *log && *min > 0.0 {
                FloatRange::Skewed { min: *min, max: *max, factor: FloatRange::skew_factor(-1.5) }
            } else {
                FloatRange::Linear { min: *min, max: *max }
            };
            let unit = unit.clone();
            FloatParam::new(name, s.default, range)
                .with_value_to_string(Arc::new(move |v| {
                    let a = v.abs();
                    let n = if a >= 1000.0 { format!("{:.1}k", v / 1000.0) } else if a >= 100.0 { format!("{v:.0}") } else if a >= 10.0 { format!("{v:.1}") } else { format!("{v:.2}") };
                    if unit.is_empty() { n } else { format!("{n} {unit}") }
                }))
                .with_string_to_value(Arc::new(|t| {
                    let t = t.trim();
                    let num: String = t.chars().take_while(|c| c.is_ascii_digit() || matches!(c, '.' | '-' | '+')).collect();
                    let v: f32 = num.parse().ok()?;
                    let rest = t[num.len()..].trim_start();
                    Some(if rest.starts_with('k') || rest.starts_with('K') { v * 1000.0 } else { v })
                }))
        }
        Look::Switch => FloatParam::new(name, s.default, FloatRange::Linear { min: 0.0, max: 1.0 }).with_step_size(1.0),
        Look::Choice { options } => {
            let o = options.clone();
            let o2 = options.clone();
            FloatParam::new(name, s.default, FloatRange::Linear { min: 0.0, max: (options.len().max(1) - 1) as f32 })
                .with_step_size(1.0)
                .with_value_to_string(Arc::new(move |v| o.get(v.round() as usize).cloned().unwrap_or_default()))
                .with_string_to_value(Arc::new(move |t| o2.iter().position(|x| x.eq_ignore_ascii_case(t.trim())).map(|i| i as f32)))
        }
    }
}

unsafe impl Params for SamplerParams {
    fn param_map(&self) -> Vec<(String, ParamPtr, String)> {
        self.values.iter().enumerate().map(|(i, p)| (self.specs[i].key.clone(), p.as_ptr(), String::new())).collect()
    }
}

#[derive(Params)]
pub struct SamplerPluginParams {
    #[persist = "editor-state"]
    pub editor_state: Arc<EguiState>,
    /// The sound (relative to the shared library, like "sounds/Piano"), saved in the project.
    #[persist = "sound"]
    pub sound: RwLock<String>,
    /// A SoundFont's preset.
    #[persist = "preset"]
    pub preset: RwLock<usize>,
    #[nested(group = "Sampler")]
    pub sampler: SamplerParams,
}

pub struct SamplerPlugin {
    params: Arc<SamplerPluginParams>,
    hand: Arc<Handoff>,
    sampler: Option<Box<Sampler>>,
    last: Vec<f32>,
    io: [Vec<f32>; 2],
    since: usize,
}

impl Default for SamplerPlugin {
    fn default() -> Self {
        let sampler = SamplerParams::new();
        let n = sampler.values.len();
        Self {
            params: Arc::new(SamplerPluginParams {
                editor_state: EguiState::from_size(gui::WIDTH, gui::HEIGHT),
                sound: RwLock::new(String::new()),
                preset: RwLock::new(0),
                sampler,
            }),
            hand: Arc::new(Handoff::default()),
            sampler: None,
            last: vec![f32::NAN; n],
            io: [vec![0.0; MAX_BLOCK], vec![0.0; MAX_BLOCK]],
            since: 0,
        }
    }
}

/// The library's sounds, relative to it.
pub fn library_sounds() -> Vec<String> {
    ouroboros_pedals::sampler::list_sounds(&ouroboros_pedals::preset::library())
}

/// A SoundFont's presets ("000:000 Grand Piano"), or none for other sounds.
pub fn presets_of(rel: &str) -> Vec<String> {
    if rel.to_lowercase().ends_with(".sf2") {
        sf2_presets(&ouroboros_pedals::preset::library().join(rel)).unwrap_or_default()
    } else {
        vec![]
    }
}

/// Load a sound (off the audio thread) into a sampler ready to hand over.
pub fn load(rel: &str, preset: usize, sr: f32) -> Result<Box<Sampler>, String> {
    let path = ouroboros_pedals::preset::library().join(rel);
    let inst = if rel.to_lowercase().ends_with(".sf2") { Instrument::from_sf2(&path, preset)? } else { Instrument::load(&path)? };
    Ok(Box::new(Sampler::new(sr, Arc::new(inst))))
}

impl Plugin for SamplerPlugin {
    const NAME: &'static str = "Ouroboros Sampler";
    const VENDOR: &'static str = "anotherwildo";
    const URL: &'static str = "https://github.com/anotherwildo/ouroboros-studio";
    const EMAIL: &'static str = "";
    const VERSION: &'static str = env!("CARGO_PKG_VERSION");

    const AUDIO_IO_LAYOUTS: &'static [AudioIOLayout] = &[AudioIOLayout { main_input_channels: None, main_output_channels: NonZeroU32::new(2), ..AudioIOLayout::const_default() }];
    const MIDI_INPUT: MidiConfig = MidiConfig::MidiCCs;
    const SAMPLE_ACCURATE_AUTOMATION: bool = false;

    type SysExMessage = ();
    type BackgroundTask = ();

    fn params(&self) -> Arc<dyn Params> {
        self.params.clone()
    }

    fn editor(&mut self, _async_executor: AsyncExecutor<Self>) -> Option<Box<dyn Editor>> {
        gui::create(self.params.clone(), self.hand.clone())
    }

    fn initialize(&mut self, _layout: &AudioIOLayout, cfg: &BufferConfig, _ctx: &mut impl InitContext<Self>) -> bool {
        let sr = cfg.sample_rate;
        *self.hand.sr.lock() = sr;
        let rel = self.params.sound.read().clone();
        let preset = *self.params.preset.read();
        self.sampler = if rel.is_empty() {
            None
        } else {
            match load(&rel, preset, sr) {
                Ok(s) => Some(s),
                Err(e) => {
                    *self.hand.status.lock() = e;
                    None
                }
            }
        };
        self.last.iter_mut().for_each(|v| *v = f32::NAN);
        true
    }

    fn reset(&mut self) {
        if let Some(s) = self.sampler.as_mut() {
            s.reset();
        }
    }

    fn process(&mut self, buffer: &mut Buffer, _aux: &mut AuxiliaryBuffers, ctx: &mut impl ProcessContext<Self>) -> ProcessStatus {
        // a sound the window loaded: swap it in when the old one can be handed back
        if let (Some(mut inc), Some(mut old)) = (self.hand.incoming.try_lock(), self.hand.old.try_lock()) {
            if old.is_none() {
                if let Some(s) = inc.take() {
                    *old = self.sampler.replace(s);
                    self.last.iter_mut().for_each(|v| *v = f32::NAN);
                }
            }
        }
        let total = buffer.samples();
        let chans = buffer.as_slice();
        for c in chans.iter_mut() {
            c.fill(0.0);
        }
        let Some(s) = self.sampler.as_mut() else {
            while ctx.next_event().is_some() {}
            return ProcessStatus::Normal;
        };
        let p = &self.params.sampler;
        for (i, fp) in p.values.iter().enumerate() {
            let v = fp.value();
            if v != self.last[i] {
                self.last[i] = v;
                s.set(i, p.specs[i].clamp(v));
            }
        }
        let c = Ctx::new(*self.hand.sr.lock(), ctx.transport().tempo.unwrap_or(120.0));
        let mut next = ctx.next_event();
        let mut start = 0;
        while start < total {
            let n = (total - start).min(MAX_BLOCK);
            // notes due in this piece, on the sample
            while let Some(ev) = next {
                let t = ev.timing() as usize;
                if t >= start + n {
                    break;
                }
                let at = t.saturating_sub(start) as u32;
                let ch = |c: u8| c & 15;
                let msg: Option<[u8; 3]> = match ev {
                    NoteEvent::NoteOn { channel, note, velocity, .. } => Some([0x90 | ch(channel), note, ((velocity * 127.0).round() as u8).clamp(1, 127)]),
                    NoteEvent::NoteOff { channel, note, .. } => Some([0x80 | ch(channel), note, 0]),
                    NoteEvent::MidiPitchBend { channel, value, .. } => {
                        let v = (value * 16383.0).round().clamp(0.0, 16383.0) as u16;
                        Some([0xE0 | ch(channel), (v & 127) as u8, (v >> 7) as u8])
                    }
                    NoteEvent::MidiCC { channel, cc, value, .. } => Some([0xB0 | ch(channel), cc, (value * 127.0).round() as u8]),
                    _ => None,
                };
                if let Some(m) = msg {
                    s.midi_at(&m, at);
                }
                next = ctx.next_event();
            }
            let [l, r] = &mut self.io;
            l[..n].fill(0.0);
            r[..n].fill(0.0);
            s.process(&mut l[..n], &mut r[..n], &c);
            for (k, out) in chans.iter_mut().enumerate() {
                out[start..start + n].copy_from_slice(&self.io[k.min(1)][..n]);
            }
            start += n;
        }
        self.since += total;
        if self.since > 2400 {
            self.since = 0;
            if let Some(mut v) = self.hand.voices.try_lock() {
                *v = s.reading().value.unwrap_or(0.0) as usize;
            }
        }
        ProcessStatus::Normal
    }
}

impl ClapPlugin for SamplerPlugin {
    const CLAP_ID: &'static str = "net.williammaitland.ouroboros-sampler";
    const CLAP_DESCRIPTION: Option<&'static str> = Some("Plays your sound library from MIDI: SFZ instruments, SoundFonts and folders of WAV recordings");
    const CLAP_MANUAL_URL: Option<&'static str> = Some(Self::URL);
    const CLAP_SUPPORT_URL: Option<&'static str> = None;
    const CLAP_FEATURES: &'static [ClapFeature] = &[ClapFeature::Instrument, ClapFeature::Sampler, ClapFeature::Stereo];
}

impl Vst3Plugin for SamplerPlugin {
    const VST3_CLASS_ID: [u8; 16] = *b"OuroborosSampler";
    const VST3_SUBCATEGORIES: &'static [Vst3SubCategory] = &[Vst3SubCategory::Instrument, Vst3SubCategory::Sampler];
}

nih_export_clap!(SamplerPlugin);
nih_export_vst3!(SamplerPlugin);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_control_is_a_parameter() {
        let p = SamplerParams::new();
        let map = p.param_map();
        assert_eq!(map.len(), Sampler::specs().len());
        assert!(map.iter().any(|(id, _, _)| id == "release"));
    }
}

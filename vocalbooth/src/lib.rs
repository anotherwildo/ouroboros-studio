//! Ouroboros Vocal Booth: a vocal chain in a room, as a CLAP/VST3 plugin and a
//! standalone app (Linux, macOS and Windows).
//!
//! strip → de-esser → Tune → compressor → doubler → acoustic space → output
//!
//! The sound is `ouroboros_pedals::booth`, the same engine Ouroboros Studio's
//! Vocals room runs. Every control is a DAW parameter, built from the engine's
//! control list, so a new control there shows up here too.

mod gui;

use nih_plug::prelude::*;
use nih_plug_egui::EguiState;
use ouroboros_pedals::booth::{self, Booth};
use ouroboros_pedals::pedal::{Ctx, Look, ParamSpec, Pedal};
use ouroboros_pedals::space::Space;
use parking_lot::{Mutex, RwLock};
use std::collections::BTreeMap;
use std::num::NonZeroU32;
use std::sync::Arc;

/// The largest block the booth takes at once; bigger host blocks are split.
pub const MAX_BLOCK: usize = 2048;

/// Hands a newly loaded room IR from the window to the audio thread, and the old
/// space back, so nothing is built or freed on the audio thread.
#[derive(Default)]
pub struct Handoff {
    pub incoming: Mutex<Option<Space>>,
    pub old: Mutex<Option<Space>>,
    /// Gain reduction and the de-esser's activity, for the window.
    pub meters: Mutex<(f32, f32)>,
    pub sr: Mutex<f32>,
}

/// One float parameter per booth control (switches and choices step).
pub struct BoothParams {
    pub specs: Vec<ParamSpec>,
    pub stage: Vec<Option<usize>>,
    pub values: Vec<FloatParam>,
}

impl BoothParams {
    fn new() -> Self {
        let specs = Booth::specs();
        let stage = Booth::stages();
        let values = specs
            .iter()
            .enumerate()
            .map(|(i, s)| {
                let name = match stage[i] {
                    Some(st) if !s.key.ends_with("_on") => format!("{}: {}", booth::STAGES[st], s.label),
                    _ => s.label.clone(),
                };
                param_for(s, name)
            })
            .collect();
        Self { specs, stage, values }
    }

    /// The index of a control by key.
    pub fn index(&self, key: &str) -> Option<usize> {
        self.specs.iter().position(|s| s.key == key)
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
                // typed values: "6k", "6000 Hz", "-3 dB", "25"
                .with_string_to_value(Arc::new(|t| {
                    let t = t.trim();
                    let num: String = t.chars().take_while(|c| c.is_ascii_digit() || matches!(c, '.' | '-' | '+')).collect();
                    let v: f32 = num.parse().ok()?;
                    let rest = t[num.len()..].trim_start();
                    Some(if rest.starts_with('k') || rest.starts_with('K') { v * 1000.0 } else { v })
                }))
        }
        Look::Switch => FloatParam::new(name, s.default, FloatRange::Linear { min: 0.0, max: 1.0 })
            .with_step_size(1.0)
            .with_value_to_string(Arc::new(|v| if v >= 0.5 { "On".into() } else { "Off".into() }))
            .with_string_to_value(Arc::new(|t| Some(if t.trim().eq_ignore_ascii_case("on") { 1.0 } else { 0.0 }))),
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

unsafe impl Params for BoothParams {
    fn param_map(&self) -> Vec<(String, ParamPtr, String)> {
        self.values
            .iter()
            .enumerate()
            .map(|(i, p)| {
                let group = self.stage[i].map(|s| booth::STAGES[s].to_string()).unwrap_or_default();
                (self.specs[i].key.clone(), p.as_ptr(), group)
            })
            .collect()
    }
}

#[derive(Params)]
pub struct VocalBoothParams {
    #[persist = "editor-state"]
    pub editor_state: Arc<EguiState>,
    /// The room IR for "Your IR" (relative to the shared library), saved in the project.
    #[persist = "ir"]
    pub ir: RwLock<String>,
    #[id = "bypass"]
    pub bypass: BoolParam,
    #[nested(group = "Booth")]
    pub booth: BoothParams,
}

pub struct VocalBooth {
    params: Arc<VocalBoothParams>,
    hand: Arc<Handoff>,
    booth: Option<Booth>,
    last: Vec<f32>,
    latency: u32,
    io: [Vec<f32>; 2],
    since: usize,
}

impl Default for VocalBooth {
    fn default() -> Self {
        let booth = BoothParams::new();
        let n = booth.values.len();
        Self {
            params: Arc::new(VocalBoothParams {
                editor_state: EguiState::from_size(gui::WIDTH, gui::HEIGHT),
                ir: RwLock::new(String::new()),
                bypass: BoolParam::new("Bypass", false).make_bypass(),
                booth,
            }),
            hand: Arc::new(Handoff::default()),
            booth: None,
            last: vec![f32::NAN; n],
            latency: 0,
            io: [vec![0.0; MAX_BLOCK], vec![0.0; MAX_BLOCK]],
            since: 0,
        }
    }
}

/// Load a room IR (off the audio thread) into a space ready to hand over.
pub fn load_ir(rel: &str, sr: f32) -> Result<Space, String> {
    Space::with_file(&ouroboros_pedals::preset::library().join(rel), sr)
}

/// Room IRs in the shared library (`irs/`), relative to it.
pub fn library_irs() -> Vec<String> {
    let mut v: Vec<String> = ouroboros_pedals::preset::list(&ouroboros_pedals::preset::library(), &["wav"]);
    v.sort();
    v
}

/// The factory presets, as control index → value.
pub fn preset_values(p: &BoothParams, name: &str) -> Option<BTreeMap<usize, f32>> {
    let (_, vals) = booth::factory_presets().into_iter().find(|(n, _)| *n == name)?;
    let mut m: BTreeMap<usize, f32> = p.specs.iter().enumerate().map(|(i, s)| (i, s.default)).collect();
    for (k, v) in vals {
        if let Some(i) = p.index(k) {
            m.insert(i, v);
        }
    }
    Some(m)
}

impl Plugin for VocalBooth {
    const NAME: &'static str = "Ouroboros Vocal Booth";
    const VENDOR: &'static str = "anotherwildo";
    const URL: &'static str = "https://github.com/anotherwildo/ouroboros-studio";
    const EMAIL: &'static str = "";
    const VERSION: &'static str = env!("CARGO_PKG_VERSION");

    const AUDIO_IO_LAYOUTS: &'static [AudioIOLayout] = &[
        AudioIOLayout { main_input_channels: NonZeroU32::new(1), main_output_channels: NonZeroU32::new(2), ..AudioIOLayout::const_default() },
        AudioIOLayout { main_input_channels: NonZeroU32::new(2), main_output_channels: NonZeroU32::new(2), ..AudioIOLayout::const_default() },
    ];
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
        // the project's room IR, if it has one
        let ir_rel = self.params.ir.read().clone();
        let ir = if ir_rel.is_empty() { None } else { ouroboros_pedals::cab::load_ir(&ouroboros_pedals::preset::library().join(&ir_rel), sr).ok() };
        self.booth = Some(Booth::new(sr, MAX_BLOCK, ir.as_deref()));
        self.last.iter_mut().for_each(|v| *v = f32::NAN);
        self.latency = 0;
        true
    }

    fn reset(&mut self) {
        if let Some(b) = self.booth.as_mut() {
            b.reset();
        }
    }

    fn process(&mut self, buffer: &mut Buffer, _aux: &mut AuxiliaryBuffers, ctx: &mut impl ProcessContext<Self>) -> ProcessStatus {
        let Some(b) = self.booth.as_mut() else { return ProcessStatus::Normal };
        let p = &self.params.booth;
        // controls that moved since last block
        for (i, fp) in p.values.iter().enumerate() {
            let v = fp.value();
            if v != self.last[i] {
                self.last[i] = v;
                b.set(i, p.specs[i].clamp(v));
            }
        }
        // a room IR the window loaded: swap it in only when there's room to hand
        // the old space back (the window frees it), so nothing is freed here
        if let (Some(mut inc), Some(mut old)) = (self.hand.incoming.try_lock(), self.hand.old.try_lock()) {
            if old.is_none() {
                if let Some(s) = inc.take() {
                    *old = Some(b.replace_space(s, &self.last));
                }
            }
        }
        let lat = b.latency() as u32;
        if lat != self.latency {
            self.latency = lat;
            ctx.set_latency_samples(lat);
        }
        if self.params.bypass.value() {
            return ProcessStatus::Normal;
        }
        let total = buffer.samples();
        let chans = buffer.as_slice();
        let nch = chans.len();
        let c = Ctx::new(*self.hand.sr.lock(), ctx.transport().tempo.unwrap_or(120.0));
        let mut start = 0;
        while start < total {
            let n = (total - start).min(MAX_BLOCK);
            for ch in 0..2 {
                match chans.get(ch.min(nch.saturating_sub(1))) {
                    Some(s) => self.io[ch][..n].copy_from_slice(&s[start..start + n]),
                    None => self.io[ch][..n].fill(0.0),
                }
            }
            let [l, r] = &mut self.io;
            b.process(&mut l[..n], &mut r[..n], &c);
            for (ch, out) in chans.iter_mut().enumerate() {
                out[start..start + n].copy_from_slice(&self.io[ch.min(1)][..n]);
            }
            start += n;
        }
        self.since += total;
        if self.since > 1600 {
            self.since = 0;
            let rd = b.reading();
            if let Some(mut m) = self.hand.meters.try_lock() {
                *m = (rd.reduction_db, rd.activity);
            }
        }
        ProcessStatus::Normal
    }
}

impl ClapPlugin for VocalBooth {
    const CLAP_ID: &'static str = "net.williammaitland.ouroboros-vocal-booth";
    const CLAP_DESCRIPTION: Option<&'static str> = Some("A vocal chain in a room: strip, de-esser, pitch correction, compressor, doubler and an acoustic space");
    const CLAP_MANUAL_URL: Option<&'static str> = Some(Self::URL);
    const CLAP_SUPPORT_URL: Option<&'static str> = None;
    const CLAP_FEATURES: &'static [ClapFeature] = &[ClapFeature::AudioEffect, ClapFeature::Stereo, ClapFeature::Mono, ClapFeature::Compressor, ClapFeature::PitchCorrection, ClapFeature::Reverb];
}

impl Vst3Plugin for VocalBooth {
    const VST3_CLASS_ID: [u8; 16] = *b"OuroborosVocBoth";
    const VST3_SUBCATEGORIES: &'static [Vst3SubCategory] = &[Vst3SubCategory::Fx, Vst3SubCategory::Dynamics, Vst3SubCategory::PitchShift, Vst3SubCategory::Reverb];
}

nih_export_clap!(VocalBooth);
nih_export_vst3!(VocalBooth);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_control_is_a_parameter_with_a_stable_id() {
        let p = BoothParams::new();
        let map = p.param_map();
        assert_eq!(map.len(), Booth::specs().len());
        assert!(map.iter().any(|(id, _, g)| id == "tune_on" && g == "Tune"));
        assert!(map.iter().any(|(id, _, g)| id == "output" && g.is_empty()));
    }

    #[test]
    fn factory_presets_resolve() {
        let p = BoothParams::new();
        for (name, _) in booth::factory_presets() {
            let v = preset_values(&p, name).unwrap();
            assert_eq!(v.len(), p.specs.len());
        }
        let pop = preset_values(&p, "Pop vocal").unwrap();
        assert_eq!(pop[&p.index("tune_on").unwrap()], 1.0);
    }
}

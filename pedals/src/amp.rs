//! Amp pedal: a Neural Amp Modeler capture (.nam), run with nam-rs (pure Rust,
//! real-time safe, matches NAM Core).

use crate::dsp::*;
use crate::pedal::{Ctx, ParamSpec, Pedal};
use nam_rs::{Model, NamModel};
use std::path::Path;

pub struct Amp {
    model: Model,
    mono: Vec<f32>,
    input: Smooth,
    output: Smooth,
    normalise: bool,
    norm_gain: f32,
    pub info: AmpInfo,
}

#[derive(Clone, Debug, Default, serde::Serialize)]
pub struct AmpInfo {
    pub expected_rate: f64,
    pub warning: Option<String>,
    pub includes_cab: Option<bool>,
}

impl Amp {
    pub fn specs() -> Vec<ParamSpec> {
        vec![
            ParamSpec::knob("input", "Input", -24.0, 24.0, 0.0, "dB"),
            ParamSpec::knob("output", "Output", -24.0, 24.0, 0.0, "dB"),
            ParamSpec::switch("normalise", "Even out loudness", true),
        ]
    }

    pub fn from_file(path: &Path, sr: f32, max_block: usize) -> Result<Self, String> {
        let file = NamModel::from_file(path).map_err(|e| format!("Can't read the capture: {e}"))?;
        let includes_cab = file.includes_cab();
        let model = Model::from_nam(&file).map_err(|e| format!("Can't load the capture: {e}"))?;
        let expected = model.expected_sample_rate();
        let warning = if expected > 0.0 && (expected - sr as f64).abs() > 1.0 {
            Some(format!("This capture was made at {:.0} Hz and the studio runs at {:.0} Hz, so it won't sound quite right. Set PipeWire to {:.0} Hz.", expected, sr, expected))
        } else {
            None
        };
        // bring every capture to about -18 dBFS RMS so swapping amps keeps the level
        let norm_gain = model.loudness().map(|l| db_to_gain(-18.0 - l)).unwrap_or(1.0);
        Ok(Self {
            model,
            mono: vec![0.0; max_block.max(64)],
            input: Smooth::new(1.0, sr),
            output: Smooth::new(1.0, sr),
            normalise: true,
            norm_gain,
            info: AmpInfo { expected_rate: expected, warning, includes_cab },
        })
    }
}

impl Pedal for Amp {
    fn process(&mut self, l: &mut [f32], r: &mut [f32], _ctx: &Ctx) {
        let mut start = 0;
        while start < l.len() {
            let n = (l.len() - start).min(self.mono.len());
            for i in 0..n {
                self.mono[i] = 0.5 * (l[start + i] + r[start + i]) * self.input.next();
            }
            self.model.process_buffer(&mut self.mono[..n]);
            let ng = if self.normalise { self.norm_gain } else { 1.0 };
            for i in 0..n {
                let y = self.mono[i] * self.output.next() * ng;
                l[start + i] = y;
                r[start + i] = y;
            }
            start += n;
        }
    }
    fn set(&mut self, index: usize, v: f32) {
        match index {
            0 => self.input.target = db_to_gain(v),
            1 => self.output.target = db_to_gain(v),
            2 => self.normalise = v >= 0.5,
            _ => {}
        }
    }
    fn reset(&mut self) {
        self.model.reset();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runs_a_real_capture() {
        let path = std::path::Path::new("tests/fixtures/reference_standard.nam");
        if !path.exists() {
            eprintln!("no fixture, skipping");
            return;
        }
        let mut amp = Amp::from_file(path, 48000.0, 256).expect("load");
        let ctx = Ctx::new(48000.0, 120.0);
        let mut l: Vec<f32> = (0..1000).map(|i| (i as f32 * 0.05).sin() * 0.3).collect();
        let mut r = l.clone();
        amp.process(&mut l, &mut r, &ctx);
        assert!(l.iter().all(|v| v.is_finite()));
        assert!(l.iter().any(|v| v.abs() > 1e-4));
    }
}

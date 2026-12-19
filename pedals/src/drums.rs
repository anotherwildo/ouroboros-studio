//! Drums: BeatPad's drum engine (through Ouroboros's rhythm guide) as the
//! first thing on a board, so a Drums room is a drum machine with a
//! pedalboard after it. It follows the studio's (or the DAW's) tempo and plays
//! BeatPad's kits, including kits saved in BeatPad.

use crate::dsp::Smooth;
use crate::pedal::{Ctx, ParamSpec, Pedal, Reading};
use ouroboros_engine::rhythm::{kit_names, Rhythm, RhythmSettings};
use std::collections::BTreeMap;

pub struct Drums {
    r: Rhythm,
    play: bool,
    input: Smooth,
    level: f32,
    peak: f32,
}

impl Drums {
    pub fn specs(names: &[String]) -> Vec<ParamSpec> {
        let kits = kit_names();
        let names: Vec<&str> = names.iter().map(|s| s.as_str()).collect();
        let kits_ref: Vec<&str> = kits.iter().map(|s| s.as_str()).collect();
        vec![
            ParamSpec::switch("play", "Play", true),
            ParamSpec::choice("pattern", "Pattern", &names, 1.min(names.len().saturating_sub(1))),
            ParamSpec::choice("kit", "Kit", &kits_ref, 0).rebuilds(),
            ParamSpec::knob("level", "Level", 0.0, 100.0, 70.0, "%"),
            ParamSpec::knob("input", "Room input", 0.0, 100.0, 100.0, "%"),
        ]
    }

    /// Built off the audio thread with the saved kit (preparing a kit's sounds takes a moment).
    pub fn new(sr: f32, params: &BTreeMap<String, f32>) -> Result<(Self, Vec<ParamSpec>), String> {
        let kits = kit_names();
        let kit = kits.get(params.get("kit").copied().unwrap_or(0.0) as usize).cloned().unwrap_or_else(|| kits[0].clone());
        let s = RhythmSettings { level: 0.7, pattern: params.get("pattern").copied().unwrap_or(1.0) as usize, kit, project: String::new() };
        let (p, names) = Rhythm::build(&s)?;
        let mut r = Rhythm::new();
        r.set_sample_rate(sr as f64);
        r.install(s, p, names.clone());
        let specs = Self::specs(&names);
        Ok((Self { r, play: true, input: Smooth::new(1.0, sr), level: 0.7, peak: 0.0 }, specs))
    }
}

impl Pedal for Drums {
    fn process(&mut self, l: &mut [f32], r: &mut [f32], ctx: &Ctx) {
        for i in 0..l.len() {
            let g = self.input.next();
            l[i] *= g;
            r[i] *= g;
        }
        self.r.playing = self.play;
        self.r.s.level = self.level;
        self.r.process(l, r, ctx.beat, ctx.tempo, self.play);
        self.peak = self.peak * 0.9 + l.iter().fold(0.0f32, |m, v| m.max(v.abs())) * 0.1;
    }
    fn set(&mut self, index: usize, v: f32) {
        match index {
            0 => self.play = v >= 0.5,
            1 => self.r.select(v as usize),
            3 => self.level = v / 100.0,
            4 => self.input.target = v / 100.0,
            _ => {} // the kit rebuilds the pedal
        }
    }
    fn reading(&self) -> Reading {
        Reading { value: None, reduction_db: 0.0, activity: (self.peak * 3.0).min(1.0) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plays_in_time_and_switches_pattern() {
        let sr = 48000.0;
        let (mut d, specs) = Drums::new(sr, &BTreeMap::new()).expect("drums");
        assert!(specs.iter().any(|s| s.key == "kit" && s.rebuild));
        let mut ctx = Ctx::new(sr, 120.0);
        let mut peak = 0.0f32;
        for b in 0..200 {
            if b == 100 {
                d.set(1, 3.0);
            }
            let mut l = vec![0.0f32; 256];
            let mut r = vec![0.0f32; 256];
            d.process(&mut l, &mut r, &ctx);
            ctx.beat += 256.0 * 2.0 / sr as f64;
            peak = l.iter().fold(peak, |m, v| m.max(v.abs()));
        }
        assert!(peak > 0.05, "{peak}");
        d.set(0, 0.0);
        let mut quiet = 0.0f32;
        // cymbals ring out; after a few seconds it should be silent
        for _ in 0..800 {
            let mut l = vec![0.0f32; 256];
            let mut r = vec![0.0f32; 256];
            d.process(&mut l, &mut r, &ctx);
            ctx.beat += 256.0 * 2.0 / sr as f64;
            quiet = l.iter().fold(0.0, |m, v| m.max(v.abs()));
        }
        assert!(quiet < 0.02, "stopped drums should go quiet: {quiet}");
    }

    #[test]
    fn another_kit_builds() {
        let mut p = BTreeMap::new();
        p.insert("kit".to_string(), 2.0);
        let (_, specs) = Drums::new(48000.0, &p).expect("kit 2");
        assert!(matches!(&specs[2].look, crate::pedal::Look::Choice { options } if options.len() >= 6));
    }
}

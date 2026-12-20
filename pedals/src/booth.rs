//! Ouroboros Vocal Booth's engine: a vocal chain in a room, as one processor.
//!
//! strip → de-esser → Tune → compressor → doubler → acoustic space → output
//!
//! Every stage switches on and off with a short crossfade, so nothing clicks.
//! The same code runs as the Vocal Booth app and plugin, and in Ouroboros
//! Studio's Vocals room (catalog kind `vocal_booth`), so a change here reaches
//! both.

use crate::dsp::*;
use crate::pedal::{Ctx, ParamSpec, Pedal, Reading};
use crate::rack::RackComp;
use crate::space::Space;
use crate::vocal::{DeEsser, Doubler, Tune, VocalStrip};

pub const STAGES: [&str; 6] = ["Strip", "De-esser", "Tune", "Compressor", "Doubler", "Space"];
const N_STAGES: usize = 6;

/// Where each of the booth's controls goes: a stage's on switch (`inner` None),
/// one of the stage's own controls, or the output level (stage None).
#[derive(Clone, Copy)]
struct Route {
    stage: Option<usize>,
    inner: Option<usize>,
}

/// The booth's controls, in order, with where they go. Keys are stable (presets).
fn table() -> Vec<(ParamSpec, Route)> {
    let st = |s: usize| Route { stage: Some(s), inner: None };
    let to = |s: usize, i: usize| Route { stage: Some(s), inner: Some(i) };
    let strip = VocalStrip::specs();
    let ds = DeEsser::specs();
    let tune = Tune::specs();
    let space = Space::specs();
    let dbl = Doubler::specs();
    let mut v = vec![
        (ParamSpec::switch("strip_on", "Strip", true), st(0)),
        (strip[0].clone(), to(0, 0)),
        (strip[1].clone(), to(0, 1)),
        (strip[2].clone(), to(0, 2)),
        (strip[3].clone(), to(0, 3)),
        (ParamSpec::switch("deess_on", "De-esser", true), st(1)),
        (re(&ds[0], "ds_freq", "Frequency"), to(1, 0)),
        (re(&ds[1], "ds_threshold", "Threshold"), to(1, 1)),
        (re(&ds[2], "ds_range", "Range"), to(1, 2)),
        (ParamSpec::switch("tune_on", "Tune", false), st(2)),
        (tune[0].clone(), to(2, 0)),
        (tune[1].clone(), to(2, 1)),
        (tune[2].clone(), to(2, 2)),
        (tune[3].clone(), to(2, 3)),
        (ParamSpec::switch("comp_on", "Compressor", true), st(3)),
        (ParamSpec::knob("comp", "Compress", -40.0, 0.0, -18.0, "dB"), to(3, 1)),
        (ParamSpec::choice("comp_ratio", "Ratio", &["1.5:1", "2:1", "4:1", "8:1"], 2), to(3, 2)),
        (ParamSpec::knob("comp_makeup", "Makeup", -6.0, 18.0, 4.0, "dB"), to(3, 9)),
        (ParamSpec::switch("dbl_on", "Doubler", false), st(4)),
    ];
    for (i, s) in dbl.iter().enumerate() {
        v.push((re(s, &format!("dbl_{}", s.key), &s.label), to(4, i)));
    }
    v.push((ParamSpec::switch("space_on", "Space", true), st(5)));
    for (i, s) in space.iter().enumerate() {
        let key = if s.key == "space" { "space".to_string() } else { format!("space_{}", s.key) };
        v.push((re(s, &key, &s.label), to(5, i)));
    }
    v.push((ParamSpec::knob("output", "Output", -24.0, 12.0, 0.0, "dB"), Route { stage: None, inner: None }));
    v
}

fn re(s: &ParamSpec, key: &str, label: &str) -> ParamSpec {
    let mut s = s.clone();
    s.key = key.into();
    s.label = label.into();
    s
}

/// The opto compressor the booth uses (the rest of the rack compressor stays at
/// its defaults: smooth, a little colour, makeup gain).
fn booth_comp(sr: f32) -> RackComp {
    let mut c = RackComp::new(sr);
    c.set(0, 1.0); // opto
    c.set(8, 2.0); // colour
    c
}

pub struct Booth {
    strip: VocalStrip,
    deess: DeEsser,
    tune: Tune,
    comp: RackComp,
    dbl: Doubler,
    space: Space,
    routes: Vec<Route>,
    on: [bool; N_STAGES],
    fade: [f32; N_STAGES],
    dry: [Vec<f32>; 2],
    out: Smooth,
    sr: f32,
}

impl Booth {
    pub fn specs() -> Vec<ParamSpec> {
        table().into_iter().map(|(s, _)| s).collect()
    }

    /// Which stage each control belongs to (None: the output), for UIs that group them.
    pub fn stages() -> Vec<Option<usize>> {
        table().into_iter().map(|(_, r)| r.stage).collect()
    }

    /// A booth, with a room IR for "Your IR" if one is loaded.
    pub fn new(sr: f32, max_block: usize, ir: Option<&[Vec<f32>]>) -> Self {
        let t = table();
        let mut b = Self {
            strip: VocalStrip::new(sr),
            deess: DeEsser::new(sr),
            tune: Tune::new(sr),
            comp: booth_comp(sr),
            dbl: Doubler::new(sr),
            space: Space::new(sr, ir),
            routes: t.iter().map(|(_, r)| *r).collect(),
            on: [true; N_STAGES],
            fade: [1.0; N_STAGES],
            dry: [vec![0.0; max_block], vec![0.0; max_block]],
            out: Smooth::new(1.0, sr),
            sr,
        };
        for (i, (s, _)) in t.iter().enumerate() {
            b.set(i, s.default);
        }
        b.fade = b.on.map(|o| if o { 1.0 } else { 0.0 });
        b
    }

    /// Swap in another space (one with a newly loaded room IR), keeping its
    /// settings. The old one comes back, to be freed off the audio thread.
    pub fn replace_space(&mut self, mut s: Space, values: &[f32]) -> Space {
        for (i, r) in self.routes.iter().enumerate() {
            if let (Some(5), Some(k)) = (r.stage, r.inner) {
                if let Some(v) = values.get(i) {
                    if v.is_finite() {
                        s.set(k, *v);
                    }
                }
            }
        }
        std::mem::replace(&mut self.space, s)
    }

    fn stage(&mut self, i: usize) -> &mut dyn Pedal {
        match i {
            0 => &mut self.strip,
            1 => &mut self.deess,
            2 => &mut self.tune,
            3 => &mut self.comp,
            4 => &mut self.dbl,
            _ => &mut self.space,
        }
    }

    pub fn tune_on(&self) -> bool {
        self.on[2]
    }
}

impl Pedal for Booth {
    fn process(&mut self, l: &mut [f32], r: &mut [f32], ctx: &Ctx) {
        let n = l.len().min(self.dry[0].len());
        let (l, r) = (&mut l[..n], &mut r[..n]);
        let step = n as f32 / (0.006 * self.sr);
        for s in 0..N_STAGES {
            let target = if self.on[s] { 1.0 } else { 0.0 };
            let f = self.fade[s];
            if f == 0.0 && target == 0.0 {
                continue;
            }
            if f == 1.0 && target == 1.0 {
                self.stage(s).process(l, r, ctx);
                continue;
            }
            self.dry[0][..n].copy_from_slice(l);
            self.dry[1][..n].copy_from_slice(r);
            self.stage(s).process(l, r, ctx);
            let end = if target > f { (f + step).min(1.0) } else { (f - step).max(0.0) };
            for i in 0..n {
                let w = f + (end - f) * (i as f32 / n as f32);
                l[i] = self.dry[0][i] * (1.0 - w) + l[i] * w;
                r[i] = self.dry[1][i] * (1.0 - w) + r[i] * w;
            }
            self.fade[s] = end;
            if end == 0.0 {
                self.stage(s).reset();
            }
        }
        for i in 0..n {
            let g = self.out.next();
            l[i] *= g;
            r[i] *= g;
        }
    }

    fn set(&mut self, index: usize, value: f32) {
        let Some(r) = self.routes.get(index).copied() else { return };
        match (r.stage, r.inner) {
            (Some(s), None) => self.on[s] = value >= 0.5,
            (Some(s), Some(k)) => self.stage(s).set(k, value),
            (None, _) => self.out.target = db_to_gain(value),
        }
    }

    fn reset(&mut self) {
        for s in 0..N_STAGES {
            self.stage(s).reset();
        }
    }

    fn reading(&self) -> Reading {
        // the compressor's gain reduction, and the de-esser's on the light
        let c = self.comp.reading();
        let d = self.deess.reading();
        Reading { reduction_db: if self.on[3] { c.reduction_db } else { 0.0 }, activity: if self.on[1] { d.activity } else { 0.0 }, value: None }
    }

    fn latency(&self) -> usize {
        if self.on[2] {
            self.tune.latency()
        } else {
            0
        }
    }
}

/// Starting points: (name, values by control key). Keys not given keep their defaults.
pub fn factory_presets() -> Vec<(&'static str, Vec<(&'static str, f32)>)> {
    vec![
        ("Natural", vec![("space", 1.0), ("space_mix", 14.0)]),
        ("Pop vocal", vec![
            ("presence", 4.0), ("air", 4.0), ("comp", -24.0), ("tune_on", 1.0), ("speed", 40.0), ("amount", 80.0),
            ("dbl_on", 1.0), ("dbl_mix", 30.0), ("space", 5.0), ("space_mix", 18.0),
        ]),
        ("Hard tune", vec![("tune_on", 1.0), ("speed", 0.0), ("amount", 100.0), ("space", 1.0), ("space_mix", 12.0)]),
        ("Radio", vec![
            ("low_cut", 250.0), ("mud", -6.0), ("presence", 8.0), ("air", -4.0), ("comp", -32.0), ("comp_ratio", 3.0),
            ("comp_makeup", 9.0), ("space", 0.0), ("space_mix", 8.0),
        ]),
        ("Big ballad", vec![("air", 4.0), ("comp", -22.0), ("dbl_on", 1.0), ("dbl_mix", 22.0), ("space", 3.0), ("space_mix", 28.0), ("space_predelay", 25.0)]),
        ("Dry booth", vec![("deess_on", 0.0), ("comp_on", 0.0), ("space", 0.0), ("space_mix", 15.0)]),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    const SR: f32 = 48000.0;

    #[test]
    fn keys_are_unique_and_every_control_lands() {
        let specs = Booth::specs();
        let mut keys: Vec<&str> = specs.iter().map(|s| s.key.as_str()).collect();
        keys.sort();
        let n = keys.len();
        keys.dedup();
        assert_eq!(keys.len(), n, "duplicate keys");
        // every factory preset names real controls
        for (name, vals) in factory_presets() {
            for (k, _) in vals {
                assert!(specs.iter().any(|s| s.key == k), "{name}: no control {k}");
            }
        }
    }

    #[test]
    fn the_chain_runs_and_stages_switch_without_clicks() {
        let mut b = Booth::new(SR, 256, None);
        let ctx = Ctx::new(SR, 120.0);
        let mut prev = 0.0f32;
        let mut jump = 0.0f32;
        let specs = Booth::specs();
        let comp_on = specs.iter().position(|s| s.key == "comp_on").unwrap();
        for blk in 0..400 {
            if blk == 200 {
                b.set(comp_on, 0.0);
            }
            // a continuous low sine across blocks
            let x: Vec<f32> = (0..256).map(|i| ((blk * 256 + i) as f32 * 0.01).sin() * 0.3).collect();
            let (mut l, mut r) = (x.clone(), x.clone());
            b.process(&mut l, &mut r, &ctx);
            assert!(l.iter().chain(&r).all(|v| v.is_finite()));
            if blk > 20 {
                jump = jump.max((l[0] - prev).abs());
            }
            prev = l[255];
        }
        assert!(jump < 0.1, "a stage switching shouldn't click: {jump}");
        assert_eq!(b.latency(), 0, "Tune is off by default");
        let tune_on = specs.iter().position(|s| s.key == "tune_on").unwrap();
        b.set(tune_on, 1.0);
        assert!(b.latency() > 0);
    }
}

//! Every kind of pedal the board can hold, and how to build one.

use crate::amp::Amp;
use crate::builtin::*;
use crate::cab::Cab;
use crate::delay::{self, Delay};
use crate::drives::{self, Drive};
use crate::pitch::{self, Pitch, PitchKind};
use crate::fx::FxKind;
use crate::modulation::{self, ModKind, Modulation};
use crate::pedal::{ParamSpec, Pedal, Thru};
use crate::rack::{Dimension, RackComp};
use crate::reverb::{self, Reverb};
use serde::Serialize;
use std::path::Path;

#[derive(Clone, Debug, Serialize)]
pub struct Entry {
    pub id: String,
    pub name: String,
    pub category: &'static str,
    /// What has to be picked before it can go on the board: "nam", "ir", "lv2" or "".
    pub needs: &'static str,
    /// The enclosure colour in the web UI.
    pub color: &'static str,
    pub blurb: &'static str,
    /// Big-box pedals: their machines and what each machine's own knobs are called.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub machines: Vec<crate::stations::Machine>,
}

fn e(id: &str, name: &str, category: &'static str, needs: &'static str, color: &'static str, blurb: &'static str) -> Entry {
    Entry { id: id.into(), name: name.into(), category, needs, color, blurb, machines: vec![] }
}

pub fn entries() -> Vec<Entry> {
    let mut v = vec![
        e("drums", "Drums (BeatPad)", "Instruments", "", "#c0392b", "BeatPad's drum machine: patterns and kits in time with the studio"),
        e("sampler", "Sampler", "Instruments", "sound", "#3a3226", "Plays a sound from your library (SFZ, a WAV, or a folder of WAVs) from your MIDI keyboard"),
        e("tuner", "Tuner", "Utility", "", "#2b2f36", "Chromatic tuner; mutes while you tune"),
        e("gate", "Noise gate", "Dynamics", "", "#3a3f47", "Cuts hiss and hum between notes"),
        e("compressor", "Compressor", "Dynamics", "", "#1f6f8b", "Pedal compressor with blend"),
        e("rack_comp", "Rack compressor", "Rack", "", "#20242a", "FET, opto, VCA bus, vari-mu and multiband styles"),
        e("dimension_rack", "Dimension rack", "Rack", "", "#c9ccd1", "Four-button stereo dimension unit"),
        e("overdrive", "Overdrive", "Drive", "", "#2e8b57", "Mid-hump overdrive"),
        e("fuzz", "Fuzz", "Drive", "", "#7a2e8b", "Two-stage silicon fuzz with a scooped tone stack"),
        e("eq", "Parametric EQ", "Filter", "", "#d8d8d8", "Low/high shelves, sweepable mid, low and high cut"),
        e("wah", "Wah", "Filter", "", "#1b1b1b", "Expression wah: classic, British, wide and bass voicings"),
        e("env_filter", "Envelope filter", "Filter", "", "#d07a1f", "Your picking sweeps a resonant filter, up or down"),
        e("volume", "Volume", "Utility", "", "#444b55", "Expression volume / swells"),
        Entry { machines: crate::stations::chronos_machines(), ..e("chronos", "Chronos", "Delay", "", "#173d5c", "Big-box delay: ten machines (digital, dual, analog, tape, reverse, swell…), tap and hold") },
        e("rack83", "Rack 83 delay", "Delay", "", "#2a2d33", "80s digital rack delay: L/R times, phase, modulation"),
        e("bucket_brigade", "Bucket Brigade", "Delay", "", "#6b6f2a", "Analog BBD delay: dark, gritty repeats"),
        e("starfield", "Starfield", "Reverb", "", "#14213d", "Shimmer reverb with a resonant filter over the tail"),
        e("event_horizon", "Event Horizon", "Reverb", "", "#0b0b0b", "Huge reverb: gravity, reverse swells, feedback, freeze"),
        Entry { machines: crate::stations::aether_machines(), ..e("aether", "Aether", "Reverb", "", "#2b2550", "Big-box reverb: ten machines (room, hall, plate, spring, bloom, shimmer…), freeze") },
        e("room", "Room", "Reverb", "", "#2c4a52", "A real space around the sound: vocal booth, studio, live room, hall, church or plate"),
        e("room_ir", "Room IR", "Reverb", "ir", "#1f3a40", "Your own room impulse response (WAV); long IRs stay light"),
        e("amp", "Amp (NAM capture)", "Amp & cab", "nam", "#8b5a2b", "A Neural Amp Modeler capture of an amp or pedal"),
        e("cab", "Cabinet (IR)", "Amp & cab", "ir", "#3d2b1f", "A cabinet impulse response (WAV)"),
        e("tae", "Tube Amp Expander", "Real gear", "", "#111111", "Your BOSS Waza TAE: rigs, cab, mics and effects"),
        e("outboard", "Outboard insert", "Real gear", "", "#5c5c5c", "Send through real gear on your interface and back"),
        e("lv2", "LV2 plugin", "Plugins", "lv2", "#4a4a6a", "Any LV2 effect installed on Chunk"),
        e("vocal_booth", "Vocal Booth", "Vocals", "", "#2f5560", "The whole Ouroboros Vocal Booth: strip, de-esser, Tune, compressor, doubler and a space"),
        e("vocal_strip", "Vocal strip", "Vocals", "", "#e8e2d4", "Low cut, mud, presence and air for a voice"),
        e("de_esser", "De-esser", "Vocals", "", "#b9c4cc", "Tames harsh s and t sounds without dulling the voice"),
        e("tune", "Tune", "Vocals", "", "#3fa7a0", "Pitch correction to a key and scale, natural to robotic"),
        e("doubler", "Doubler", "Vocals", "", "#7d6bb0", "Two delayed, detuned voices spread left and right"),
    ];
    for m in drives::Model::ALL {
        v.push(Entry { id: format!("drive:{}", m.id()), name: m.name().into(), category: "Drive", needs: "", color: m.color(), blurb: m.blurb(), machines: vec![] });
    }
    for k in PitchKind::ALL {
        let blurb = match k {
            PitchKind::Shifter => "Shift by up to two octaves, with fine tuning",
            PitchKind::Whammy => "Bend to a target interval with the expression pedal",
            PitchKind::Harmonizer => "Two in-key harmony voices that follow your notes",
            PitchKind::Octaver => "One and two octaves down, octave up; clean or analog",
            PitchKind::Detune => "Thickening detune and doubler",
        };
        v.push(e(&format!("pitch:{}", k.id()), k.name(), "Pitch", "", "#8b1e3f", blurb));
    }
    for k in ModKind::ALL {
        let blurb = match k {
            ModKind::Chorus => "1–4 voice chorus with tone and stereo width",
            ModKind::Dimension => "Subtle, wide stereo chorus",
            ModKind::Flanger => "Jet sweeps with positive or negative regen",
            ModKind::TzFlanger => "Tape-style flanging that passes through zero",
            ModKind::Phaser => "4, 6, 8 or 12 stages with resonance",
            ModKind::UniVibe => "Lamp-swept throb: chorus or vibrato",
            ModKind::Vibrato => "Pitch wobble, synced or free",
            ModKind::Tremolo => "Volume pulse, six wave shapes",
            ModKind::HarmonicTrem => "Lows and highs pulse against each other",
            ModKind::Rotary => "Horn and drum with slow, fast and brake",
            ModKind::AutoPan => "Moves the sound across the stereo field",
            ModKind::RingMod => "Metallic, bell-like ring modulation",
        };
        v.push(e(&format!("mod:{}", k.id()), k.name(), "Modulation", "", "#2d6cdf", blurb));
    }
    v.push(Entry { machines: crate::stations::mercury_machines(), ..e("mercury", "Mercury", "Modulation", "", "#7d2424", "Big-box modulation: twelve machines, a second speed with ramp, tap") });
    for k in FxKind::ALL {
        v.push(e(&format!("fx:{k:?}"), &format!("{} (Ouroboros)", k.name()), "Ouroboros FX", "", "#5b3a8b", "One of Ouroboros's 18 effects"));
    }
    v
}

pub struct Built {
    pub pedal: Box<dyn Pedal>,
    pub specs: Vec<ParamSpec>,
    pub name: String,
    pub tuner: Option<TunerTap>,
    pub note: Option<String>,
}

fn plain(pedal: Box<dyn Pedal>, specs: Vec<ParamSpec>, name: &str) -> Built {
    Built { pedal, specs, name: name.into(), tuner: None, note: None }
}

pub struct Env<'a> {
    pub sr: f32,
    pub max_block: usize,
    pub library: &'a Path,
    #[cfg(feature = "lv2")]
    pub lv2: Option<&'a crate::lv2host::Lv2Host>,
}

/// Build a pedal. `file` is a NAM capture or IR (relative to the library) or an LV2 URI.
pub fn build(kind: &str, file: Option<&str>, env: &Env) -> Result<Built, String> {
    build_with(kind, file, &std::collections::BTreeMap::new(), env)
}

/// Build a pedal with its saved values, for the few whose controls decide what
/// gets built (the drums' kit).
pub fn build_with(kind: &str, file: Option<&str>, params: &std::collections::BTreeMap<String, f32>, env: &Env) -> Result<Built, String> {
    let sr = env.sr;
    Ok(match kind {
        "drums" => {
            let (d, specs) = crate::drums::Drums::new(sr, params)?;
            plain(Box::new(d), specs, "Drums")
        }
        "sampler" => {
            let f = file.ok_or("Pick a sound first")?;
            let path = env.library.join(f);
            let mut specs = crate::sampler::Sampler::specs();
            // a SoundFont holds many presets: pick one (that rebuilds the pedal)
            let inst = if f.to_lowercase().ends_with(".sf2") {
                let names = crate::sampler::sf2_presets(&path)?;
                let pick = (params.get("preset").copied().unwrap_or(0.0).max(0.0) as usize).min(names.len() - 1);
                let refs: Vec<&str> = names.iter().map(String::as_str).collect();
                specs.push(ParamSpec::choice("preset", "Preset", &refs, pick).rebuilds());
                crate::sampler::Instrument::from_sf2(&path, pick)?
            } else {
                crate::sampler::Instrument::load(&path)?
            };
            let name = inst.name.clone();
            let n = inst.zones.len();
            let s = crate::sampler::Sampler::new(sr, std::sync::Arc::new(inst));
            Built { pedal: Box::new(s), specs, name, tuner: None, note: (n == 0).then(|| "This sound has no samples".to_string()) }
        }
        "tuner" => {
            let (t, tap) = Tuner::new(sr);
            Built { pedal: Box::new(t), specs: Tuner::specs(), name: "Tuner".into(), tuner: Some(tap), note: None }
        }
        "gate" => plain(Box::new(Gate::new(sr)), Gate::specs(), "Noise gate"),
        "compressor" => plain(Box::new(Compressor::new(sr)), Compressor::specs(), "Compressor"),
        "rack_comp" => plain(Box::new(RackComp::new(sr)), RackComp::specs(), "Rack compressor"),
        "dimension_rack" => plain(Box::new(Dimension::new(sr)), Dimension::specs(), "Dimension rack"),
        "overdrive" => plain(Box::new(Overdrive::new(sr)), Overdrive::specs(), "Overdrive"),
        "fuzz" => plain(Box::new(Fuzz::new(sr)), Fuzz::specs(), "Fuzz"),
        "eq" => {
            let mut s = Eq::specs();
            s.push(Eq::level_spec());
            plain(Box::new(Eq::new(sr)), s, "Parametric EQ")
        }
        "wah" => plain(Box::new(Wah::new(sr)), Wah::specs(), "Wah"),
        "env_filter" => plain(Box::new(EnvFilter::new(sr)), EnvFilter::specs(), "Envelope filter"),
        "volume" => plain(Box::new(Volume::new(sr)), Volume::specs(), "Volume"),
        "chronos" => plain(Box::new(crate::stations::Chronos::new(sr)), crate::stations::Chronos::specs(), "Chronos"),
        "aether" => plain(Box::new(crate::stations::Aether::new(sr)), crate::stations::Aether::specs(), "Aether"),
        "mercury" => plain(Box::new(crate::stations::Mercury::new(sr)), crate::stations::Mercury::specs(), "Mercury"),
        "rack83" => plain(Box::new(Delay::new(sr, delay::Flavor::Rack)), Delay::specs(delay::Flavor::Rack), "Rack 83 delay"),
        "bucket_brigade" => plain(Box::new(Delay::new(sr, delay::Flavor::Bucket)), Delay::specs(delay::Flavor::Bucket), "Bucket Brigade"),
        "starfield" => plain(Box::new(Reverb::new(sr, reverb::Flavor::Starfield)), Reverb::specs(reverb::Flavor::Starfield), "Starfield"),
        "event_horizon" => plain(Box::new(Reverb::new(sr, reverb::Flavor::Horizon)), Reverb::specs(reverb::Flavor::Horizon), "Event Horizon"),
        "amp" => {
            let f = file.ok_or("Pick a NAM capture first")?;
            let amp = Amp::from_file(&env.library.join(f), sr, env.max_block)?;
            let note = amp.info.warning.clone();
            let name = Path::new(f).file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_else(|| "Amp".into());
            Built { pedal: Box::new(amp), specs: Amp::specs(), name, tuner: None, note }
        }
        "cab" => {
            let f = file.ok_or("Pick an IR first")?;
            let cab = Cab::from_file(&env.library.join(f), sr)?;
            let name = Path::new(f).file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_else(|| "Cabinet".into());
            plain(Box::new(cab), Cab::specs(), &name)
        }
        "vocal_booth" => {
            let ir = match file {
                Some(f) => Some(crate::cab::load_ir(&env.library.join(f), sr)?),
                None => None,
            };
            plain(Box::new(crate::booth::Booth::new(sr, env.max_block, ir.as_deref())), crate::booth::Booth::specs(), "Vocal Booth")
        }
        "vocal_strip" => plain(Box::new(crate::vocal::VocalStrip::new(sr)), crate::vocal::VocalStrip::specs(), "Vocal strip"),
        "de_esser" => plain(Box::new(crate::vocal::DeEsser::new(sr)), crate::vocal::DeEsser::specs(), "De-esser"),
        "tune" => plain(Box::new(crate::vocal::Tune::new(sr)), crate::vocal::Tune::specs(), "Tune"),
        "room" => {
            let mut sp = crate::space::Space::new(sr, None);
            sp.set(0, 2.0);
            sp.set(1, 25.0);
            plain(Box::new(sp), crate::space::Space::pedal_specs(), "Room")
        }
        "room_ir" => {
            let f = file.ok_or("Pick a room IR first")?;
            let p = crate::space::RoomIr::from_file(&env.library.join(f), sr)?;
            let name = Path::new(f).file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_else(|| "Room IR".into());
            plain(Box::new(p), crate::space::RoomIr::specs(), &name)
        }
        // a room's acoustic space (not a pedal you add: every room has one)
        "space" => match file {
            Some(f) => {
                let sp = crate::space::Space::with_file(&env.library.join(f), sr)?;
                let name = Path::new(f).file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_else(|| "Your IR".into());
                plain(Box::new(sp), crate::space::Space::specs(), &name)
            }
            None => plain(Box::new(crate::space::Space::new(sr, None)), crate::space::Space::specs(), "Acoustic space"),
        },
        "doubler" => plain(Box::new(crate::vocal::Doubler::new(sr)), crate::vocal::Doubler::specs(), "Doubler"),
        #[cfg(feature = "lv2")]
        "lv2" => {
            let uri = file.ok_or("Pick a plugin first")?;
            let host = env.lv2.ok_or("LV2 hosting isn't available")?;
            let (p, specs, name) = host.load(uri, sr)?;
            plain(Box::new(p), specs, &name)
        }
        "tae" => plain(Box::new(Thru), tae_specs(), "Tube Amp Expander"),
        "outboard" => plain(Box::new(crate::outboard::Outboard::new(sr)), crate::outboard::Outboard::specs(), "Outboard insert"),
        k if k.starts_with("drive:") => {
            let id = &k[6..];
            let m = drives::Model::ALL.into_iter().find(|m| m.id() == id).ok_or_else(|| format!("Unknown drive {id}"))?;
            plain(Box::new(Drive::new(sr, m)), drives::specs(m), m.name())
        }
        k if k.starts_with("pitch:") => {
            let id = &k[6..];
            let pk = PitchKind::ALL.into_iter().find(|m| m.id() == id).ok_or_else(|| format!("Unknown pitch pedal {id}"))?;
            plain(Box::new(Pitch::new(sr, pk)), pitch::specs(pk), pk.name())
        }
        k if k.starts_with("mod:") => {
            let id = &k[4..];
            let mk = ModKind::ALL.into_iter().find(|m| m.id() == id).ok_or_else(|| format!("Unknown modulation {id}"))?;
            plain(Box::new(Modulation::new(sr, mk)), modulation::specs(mk), mk.name())
        }
        k if k.starts_with("fx:") => {
            let id = &k[3..];
            let fk = FxKind::ALL.into_iter().find(|f| format!("{f:?}") == id).ok_or_else(|| format!("Unknown effect {id}"))?;
            plain(Box::new(FxPedal::new(sr, fk)), FxPedal::specs(fk), fk.name())
        }
        other => return Err(format!("Unknown pedal type {other}")),
    })
}

/// The TAE pedal's controls: the rig, then the controls TAE Control's plugin shows.
#[allow(unused_mut)]
pub fn tae_specs() -> Vec<ParamSpec> {
    let mut v = vec![ParamSpec::choice("rig", "Rig", &["(unchanged)", "Rig 1", "Rig 2", "Rig 3", "Rig 4", "Rig 5", "Rig 6", "Rig 7", "Rig 8", "Rig 9", "Rig 10"], 0)];
    #[cfg(feature = "tae")]
    for c in tae_core::controls::CONTROLS {
        use tae_core::controls::Look as L;
        let d = c.def();
        let label = format!("{}: {}", c.section, c.label);
        v.push(match c.look {
            L::Switch => ParamSpec::switch(c.key, &label, d.default != 0),
            L::Choice(..) => {
                let ch = c.choices();
                let names: Vec<&str> = ch.iter().map(|(_, n)| *n).collect();
                let def = ch.iter().position(|(val, _)| *val == d.default).unwrap_or(0);
                ParamSpec::choice(c.key, &label, &names, def)
            }
            L::Number(_) => ParamSpec::knob(c.key, &label, d.lo as f32, d.hi as f32, d.default as f32, ""),
        });
    }
    v
}

/// Turn a TAE pedal control value into what the unit takes: (parameter, value).
#[cfg(feature = "tae")]
pub fn tae_value(index: usize, v: f32) -> Option<(&'static str, i32)> {
    use tae_core::controls::Look as L;
    let c = tae_core::controls::CONTROLS.get(index.checked_sub(1)?)?;
    Some(match c.look {
        L::Switch => (c.param, if v >= 0.5 { 1 } else { 0 }),
        L::Choice(..) => (c.param, c.choices().get(v as usize).map(|(val, _)| *val)?),
        L::Number(_) => (c.param, v.round() as i32),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_builtin_builds_and_takes_its_defaults() {
        let lib = std::env::temp_dir();
        let env = Env { sr: 48000.0, max_block: 256, library: &lib, #[cfg(feature = "lv2")] lv2: None };
        let ctx = crate::pedal::Ctx::new(48000.0, 120.0);
        for en in entries().iter().filter(|e| e.needs.is_empty()) {
            let mut b = build(&en.id, None, &env).unwrap_or_else(|e| panic!("{}: {e}", en.id));
            for (i, s) in b.specs.iter().enumerate() {
                b.pedal.set(i, s.default);
            }
            let mut l: Vec<f32> = (0..512).map(|i| (i as f32 * 0.05).sin() * 0.3).collect();
            let mut r = l.clone();
            b.pedal.process(&mut l, &mut r, &ctx);
            assert!(l.iter().chain(&r).all(|v| v.is_finite()), "{} produced NaN", en.id);
        }
    }
}

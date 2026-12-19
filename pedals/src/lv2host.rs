//! LV2 plugins as pedals (Guitarix, Dragonfly, x42, Calf, mda …) through livi/lilv.
//! Their control ports become knobs in the web UI. Plugin windows are not shown
//! (a browser can't host them); every control is still reachable.

use crate::pedal::{Ctx, ParamSpec, Pedal};
use livi::event::LV2AtomSequence;
use livi::{Features, FeaturesBuilder, Instance, PortConnections, PortIndex, PortType, World};
use serde::Serialize;
use std::sync::Arc;

#[derive(Clone, Debug, Serialize)]
pub struct PluginInfo {
    pub uri: String,
    pub name: String,
    pub audio_in: usize,
    pub audio_out: usize,
    pub classes: Vec<String>,
}

pub struct Lv2Host {
    world: World,
    features: Arc<Features>,
    pub max_block: usize,
}

// The world is only touched from the control thread.
unsafe impl Send for Lv2Host {}

impl Lv2Host {
    pub fn new(max_block: usize) -> Self {
        let world = World::new();
        let features = world.try_build_features(FeaturesBuilder { min_block_length: 1, max_block_length: max_block }).expect("valid LV2 block bounds");
        Self { world, features, max_block }
    }

    /// Effects with one or two audio ins and outs (instruments are left out).
    pub fn list(&self) -> Vec<PluginInfo> {
        let mut v: Vec<PluginInfo> = self
            .world
            .iter_plugins()
            .filter(|p| !p.is_instrument())
            .map(|p| {
                let c = p.port_counts();
                PluginInfo { uri: p.uri(), name: p.name(), audio_in: c.audio_inputs, audio_out: c.audio_outputs, classes: p.classes().map(|s| s.to_string()).collect() }
            })
            .filter(|p| (1..=2).contains(&p.audio_in) && (1..=2).contains(&p.audio_out))
            .collect();
        v.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
        v
    }

    pub fn load(&self, uri: &str, sr: f32) -> Result<(Lv2Pedal, Vec<ParamSpec>, String), String> {
        let plugin = self.world.plugin_by_uri(uri).ok_or_else(|| format!("The plugin {uri} isn't installed"))?;
        let name = plugin.name();
        let mut specs = vec![];
        let mut index = vec![];
        for port in plugin.ports_with_type(PortType::ControlInput) {
            let min = port.min_value.unwrap_or(0.0);
            let max = port.max_value.unwrap_or(1.0).max(min + 1e-6);
            let label = if port.name.is_empty() { port.symbol.clone() } else { port.name.clone() };
            specs.push(ParamSpec::knob(&port.symbol, &label, min, max, port.default_value.clamp(min, max), ""));
            index.push(port.index);
        }
        let instance = unsafe { plugin.instantiate(self.features.clone(), sr as f64) }.map_err(|e| format!("{name} wouldn't start: {e:?}"))?;
        let counts = instance.port_counts();
        let mk = |n: usize| (0..n).map(|_| LV2AtomSequence::new(&self.features, 4096)).collect::<Vec<_>>();
        let pedal = Lv2Pedal {
            ins: vec![vec![0.0; self.max_block]; counts.audio_inputs],
            outs: vec![vec![0.0; self.max_block]; counts.audio_outputs],
            atom_in: mk(counts.atom_sequence_inputs),
            atom_out: mk(counts.atom_sequence_outputs),
            cv_in: vec![vec![0.0; self.max_block]; counts.cv_inputs],
            cv_out: vec![vec![0.0; self.max_block]; counts.cv_outputs],
            instance,
            index,
            max_block: self.max_block,
            failed: false,
        };
        Ok((pedal, specs, name))
    }
}

pub struct Lv2Pedal {
    instance: Instance,
    index: Vec<PortIndex>,
    ins: Vec<Vec<f32>>,
    outs: Vec<Vec<f32>>,
    atom_in: Vec<LV2AtomSequence>,
    atom_out: Vec<LV2AtomSequence>,
    cv_in: Vec<Vec<f32>>,
    cv_out: Vec<Vec<f32>>,
    max_block: usize,
    failed: bool,
}

impl Pedal for Lv2Pedal {
    fn process(&mut self, l: &mut [f32], r: &mut [f32], _ctx: &Ctx) {
        if self.failed {
            return;
        }
        let mut start = 0;
        while start < l.len() {
            let n = (l.len() - start).min(self.max_block);
            match self.ins.len() {
                1 => {
                    for i in 0..n {
                        self.ins[0][i] = 0.5 * (l[start + i] + r[start + i]);
                    }
                }
                _ => {
                    self.ins[0][..n].copy_from_slice(&l[start..start + n]);
                    self.ins[1][..n].copy_from_slice(&r[start..start + n]);
                }
            }
            for a in self.atom_in.iter_mut() {
                a.clear();
            }
            for a in self.atom_out.iter_mut() {
                a.clear_as_chunk();
            }
            let ports = PortConnections {
                audio_inputs: self.ins.iter().map(|b| &b[..n]),
                audio_outputs: self.outs.iter_mut().map(|b| &mut b[..n]),
                atom_sequence_inputs: self.atom_in.iter(),
                atom_sequence_outputs: self.atom_out.iter_mut(),
                cv_inputs: self.cv_in.iter().map(|b| &b[..n]),
                cv_outputs: self.cv_out.iter_mut().map(|b| &mut b[..n]),
            };
            if unsafe { self.instance.run(n, ports) }.is_err() {
                self.failed = true;
                return;
            }
            let right = if self.outs.len() > 1 { 1 } else { 0 };
            l[start..start + n].copy_from_slice(&self.outs[0][..n]);
            r[start..start + n].copy_from_slice(&self.outs[right][..n]);
            start += n;
        }
    }
    fn set(&mut self, index: usize, value: f32) {
        if let Some(&p) = self.index.get(index) {
            self.instance.set_control_input(p, value);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hosts_an_installed_effect() {
        let host = Lv2Host::new(512);
        let list = host.list();
        let Some(p) = list.iter().find(|p| p.uri.contains("mda/Delay")).or(list.first()) else {
            eprintln!("no LV2 plugins installed, skipping");
            return;
        };
        let (mut pedal, specs, name) = host.load(&p.uri, 48000.0).expect("load");
        assert!(!name.is_empty());
        for (i, s) in specs.iter().enumerate() {
            pedal.set(i, s.default);
        }
        let ctx = Ctx::new(48000.0, 120.0);
        let mut l: Vec<f32> = (0..1500).map(|i| (i as f32 * 0.05).sin() * 0.3).collect();
        let mut r = l.clone();
        pedal.process(&mut l, &mut r, &ctx);
        assert!(!pedal.failed, "{} failed to run", p.uri);
        assert!(l.iter().all(|v| v.is_finite()));
    }
}

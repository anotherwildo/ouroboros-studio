//! The studio's MIDI page: routes from your controllers to the studio's own
//! controls (expression pedal, footswitches) or to MIDI outputs (synths,
//! hardware), each with MIDI Bridge's processing: channel filter and remap,
//! transpose, velocity, and which kinds of message pass. The processing is
//! midi-bridge-core, the same code the MIDI Bridge app runs.

use midi_bridge_core::{Processing, Processor};
use serde::{Deserialize, Serialize};

/// MIDI outputs the studio has (JACK ports `midi_out_1`, `midi_out_2`; on the
/// native backend, the devices you pick on the MIDI page).
pub const OUTS: usize = 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "to", content = "n", rename_all = "snake_case")]
pub enum Dest {
    /// The studio itself: the expression pedal, footswitches and MIDI learn.
    Studio,
    /// A MIDI output, 0-based.
    Out(usize),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MidiRoute {
    pub id: u32,
    #[serde(default)]
    pub name: String,
    pub dest: Dest,
    #[serde(default = "yes")]
    pub enabled: bool,
    #[serde(default)]
    pub processing: Processing,
}

fn yes() -> bool {
    true
}

pub fn default_routes() -> Vec<MidiRoute> {
    vec![MidiRoute { id: 1, name: "Controllers → studio".into(), dest: Dest::Studio, enabled: true, processing: Processing::default() }]
}

/// Routes with a processor each (it remembers held notes). Shared between the
/// control thread (which changes the routes) and wherever MIDI arrives.
#[derive(Default)]
pub struct Router {
    routes: Vec<(MidiRoute, Processor)>,
    /// Native backend: the output devices, by number.
    pub outs: Vec<Option<(String, midir::MidiOutputConnection)>>,
    /// Which outputs get the studio's MIDI clock.
    pub clock_outs: [bool; OUTS],
}

impl Router {
    pub fn new(routes: &[MidiRoute]) -> Self {
        let mut r = Self { routes: vec![], outs: (0..OUTS).map(|_| None).collect(), clock_outs: [false; OUTS] };
        r.set_routes(routes);
        r
    }

    /// Replace the routes, keeping each surviving route's held notes.
    pub fn set_routes(&mut self, routes: &[MidiRoute]) {
        let mut old = std::mem::take(&mut self.routes);
        for r in routes {
            let p = old.iter().position(|(o, _)| o.id == r.id).map(|i| old.swap_remove(i).1).unwrap_or_else(Processor::new);
            self.routes.push((r.clone(), p));
        }
    }

    /// Send one message through every route. `studio` gets what goes to the
    /// studio, `out` what goes to output n. Messages of up to 3 bytes are
    /// processed without allocating; SysEx passes through unchanged when its
    /// route lets SysEx pass.
    pub fn route(&mut self, msg: &[u8], studio: &mut dyn FnMut(&[u8]), out: &mut dyn FnMut(usize, &[u8])) {
        for (r, p) in self.routes.iter_mut() {
            if !r.enabled {
                continue;
            }
            let mut buf = [0u8; 3];
            let sent: &[u8] = if msg.len() <= 3 {
                buf[..msg.len()].copy_from_slice(msg);
                if !p.process_in_place(&mut buf[..msg.len()], &r.processing) {
                    continue;
                }
                &buf[..msg.len()]
            } else {
                if msg.first() == Some(&0xF0) && !r.processing.pass_sysex {
                    continue;
                }
                msg
            };
            match r.dest {
                Dest::Studio => studio(sent),
                Dest::Out(n) => out(n, sent),
            }
        }
    }

    pub fn is_open(&self, n: usize) -> bool {
        matches!(self.outs.get(n), Some(Some(_)))
    }

    /// Native backend: send to an output device.
    pub fn send_out(&mut self, n: usize, msg: &[u8]) {
        if let Some(Some((_, c))) = self.outs.get_mut(n) {
            let _ = c.send(msg);
        }
    }
}

/// MIDI output devices on this computer (for the native backend's MIDI page).
pub fn output_devices() -> Vec<String> {
    let Ok(m) = midir::MidiOutput::new("Ouroboros Studio") else { return vec![] };
    m.ports().iter().filter_map(|p| m.port_name(p).ok()).filter(|n| !n.contains("Ouroboros Studio")).collect()
}

/// Open an output device by name for output `n` (native backend).
pub fn open_output(router: &mut Router, n: usize, name: &str) -> Result<(), String> {
    if n >= OUTS {
        return Err("No such output".into());
    }
    if name.is_empty() {
        router.outs[n] = None;
        return Ok(());
    }
    let m = midir::MidiOutput::new("Ouroboros Studio").map_err(|e| e.to_string())?;
    let port = m.ports().into_iter().find(|p| m.port_name(p).map(|x| x == name).unwrap_or(false)).ok_or_else(|| format!("{name} isn't connected"))?;
    let c = m.connect(&port, &format!("Ouroboros Studio out {}", n + 1)).map_err(|e| e.to_string())?;
    router.outs[n] = Some((name.to_string(), c));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn routes_split_and_process() {
        let routes = vec![
            MidiRoute { id: 1, name: String::new(), dest: Dest::Studio, enabled: true, processing: Processing { pass_notes: false, ..Default::default() } },
            MidiRoute { id: 2, name: String::new(), dest: Dest::Out(0), enabled: true, processing: Processing { transpose: 12, pass_cc: false, ..Default::default() } },
            MidiRoute { id: 3, name: String::new(), dest: Dest::Out(1), enabled: false, processing: Processing::default() },
        ];
        let mut r = Router::new(&routes);
        let mut to_studio = vec![];
        let mut to_out = vec![];
        for m in [[0x90u8, 60, 100], [0xB0, 11, 64], [0x80, 60, 0]] {
            r.route(&m, &mut |x| to_studio.push(x.to_vec()), &mut |n, x| to_out.push((n, x.to_vec())));
        }
        // notes go to the synth an octave up (with a matching note-off); the pedal CC goes to the studio
        assert_eq!(to_studio, vec![vec![0xB0, 11, 64]]);
        assert_eq!(to_out, vec![(0, vec![0x90, 72, 100]), (0, vec![0x80, 72, 0])]);
        // changing the routes keeps held notes on surviving routes
        r.route(&[0x90, 50, 90], &mut |_| {}, &mut |_, _| {});
        let mut changed = routes.clone();
        changed[1].processing.transpose = 0;
        r.set_routes(&changed);
        let mut off = vec![];
        r.route(&[0x80, 50, 0], &mut |_| {}, &mut |_, x| off.push(x.to_vec()));
        assert_eq!(off, vec![vec![0x80, 62, 0]]);
    }

    #[test]
    fn routes_read_and_write() {
        let j = serde_json::to_string(&default_routes()).unwrap();
        let back: Vec<MidiRoute> = serde_json::from_str(&j).unwrap();
        assert_eq!(back, default_routes());
        let r: MidiRoute = serde_json::from_str(r#"{"id":5,"dest":{"to":"out","n":1},"processing":{"transpose":-12}}"#).unwrap();
        assert_eq!(r.dest, Dest::Out(1));
        assert!(r.enabled && r.processing.pass_notes);
    }
}

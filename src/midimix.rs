//! The Akai MIDImix: one button on the MIDI page writes the studio layout into
//! it over USB. It's the Ouroboros looper's MIDImix layout, for the room the
//! controllers control (the same room as the MC6 Pro; ROOM -/+ moves both):
//!
//! | Strip | Fader | Top knob | Mute | Rec Arm | Solo + Mute |
//! |---|---|---|---|---|---|
//! | 1–6 | loop level | loop pan | rec/dub/play | stop (again: clear) | undo/redo |
//! | 7 | the room's level | | all start/stop | stop all | room − |
//! | 8 | | | undo last loop | tap tempo | room + |
//! | master | studio output | | | | |
//!
//! The other 18 knobs and fader 8 send CCs nothing uses, for MIDI learn (an
//! expression-pedal slot, for example). Buttons send the same CCs as the MC6
//! Pro's switches for the same jobs, so both work together.

use crate::mc6;

/// Faders 1–6: the controlled room's loop levels.
pub const LOOP_LEVEL: u8 = 102;
/// Top knobs 1–6: loop pans.
pub const LOOP_PAN: u8 = 108;
pub const ROOM_LEVEL: u8 = 114;
pub const MASTER: u8 = 115;
pub const FADER_8: u8 = 116;
/// Stop, or clear if already stopped, for tracks 1–6 (the looper's numbers).
pub const STOP_CLEAR: u8 = 30;

/// A continuous control and what it moves.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Mix {
    LoopLevel(usize),
    LoopPan(usize),
    RoomLevel,
    Master,
}

pub fn mix(cc: u8) -> Option<Mix> {
    Some(match cc {
        c if (LOOP_LEVEL..LOOP_LEVEL + 6).contains(&c) => Mix::LoopLevel((c - LOOP_LEVEL) as usize),
        c if (LOOP_PAN..LOOP_PAN + 6).contains(&c) => Mix::LoopPan((c - LOOP_PAN) as usize),
        ROOM_LEVEL => Mix::RoomLevel,
        MASTER => Mix::Master,
        _ => return None,
    })
}

const MANUFACTURER: u8 = 0x47;
const DEVICE: u8 = 0x31;
const PAYLOAD: usize = 24 * 2 + 9 * 2 + 24 * 3; // 138

/// Every control sends on channel 1.
fn payload() -> Vec<u8> {
    let ch = 0u8;
    let mut out = vec![];
    // knobs, strip by strip (top, middle, bottom); spare knobs get CCs 1–18
    let mut spare = 1u8;
    for strip in 0..8u8 {
        for row in 0..3 {
            let cc = if row == 0 && strip < 6 {
                LOOP_PAN + strip
            } else {
                spare += 1;
                spare - 1
            };
            out.extend([ch, cc]);
        }
    }
    // faders 1–8, then master
    for f in 0..9u8 {
        let cc = match f {
            0..=5 => LOOP_LEVEL + f,
            6 => ROOM_LEVEL,
            7 => FADER_8,
            _ => MASTER,
        };
        out.extend([ch, cc]);
    }
    // buttons as CCs (type 1): Mute row, Rec Arm row, then the Solo layer
    let rows: [[u8; 8]; 3] = [
        [20, 21, 22, 23, 24, 25, mc6::ALL, mc6::UNDO_LAST],
        [STOP_CLEAR, STOP_CLEAR + 1, STOP_CLEAR + 2, STOP_CLEAR + 3, STOP_CLEAR + 4, STOP_CLEAR + 5, mc6::STOP_ALL, mc6::TAP],
        [40, 41, 42, 43, 44, 45, mc6::ROOM_PREV, mc6::ROOM_NEXT],
    ];
    for row in rows {
        for cc in row {
            out.extend([ch, 1, cc]);
        }
    }
    assert_eq!(out.len(), PAYLOAD);
    out
}

/// The preset as SysEx. `cmd` 0x64 loads it into the MIDImix; 0x67 is the
/// form Akai's editor files use, which some units want instead.
pub fn preset_message(cmd: u8) -> Vec<u8> {
    let mut m = vec![0xF0, MANUFACTURER, 0x7F, DEVICE, cmd, (PAYLOAD >> 7) as u8, (PAYLOAD & 0x7F) as u8];
    m.extend(payload());
    m.push(0xF7);
    m
}

pub fn find_port() -> Option<String> {
    let m = midir::MidiOutput::new("Ouroboros Studio MIDImix").ok()?;
    m.ports().iter().filter_map(|p| m.port_name(p).ok()).find(|n| {
        let l = n.to_lowercase().replace(' ', "");
        l.contains("midimix")
    })
}

pub fn write() -> Result<String, String> {
    let name = find_port().ok_or("No MIDImix found. Is it plugged in over USB?")?;
    let m = midir::MidiOutput::new("Ouroboros Studio MIDImix").map_err(|e| e.to_string())?;
    let port = m.ports().into_iter().find(|p| m.port_name(p).ok().as_deref() == Some(name.as_str())).ok_or("The MIDImix went away")?;
    let mut c = m.connect(&port, "Ouroboros Studio MIDImix").map_err(|e| format!("Couldn't open the MIDImix: {e}"))?;
    for cmd in [0x64, 0x67] {
        c.send(&preset_message(cmd)).map_err(|e| format!("Writing to the MIDImix failed: {e}"))?;
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    Ok(name)
}

/// Every CC the MIDImix layout sends (for the uniqueness test).
pub fn ccs() -> Vec<u8> {
    let p = payload();
    let mut v: Vec<u8> = p[..24 * 2 + 9 * 2].chunks(2).map(|c| c[1]).collect();
    v.extend(p[24 * 2 + 9 * 2..].chunks(3).map(|c| c[2]));
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preset_is_146_bytes_and_valid() {
        let m = preset_message(0x64);
        assert_eq!(m.len(), 146);
        assert!(m[1..m.len() - 1].iter().all(|b| *b < 0x80));
    }

    #[test]
    fn every_control_has_its_own_cc() {
        let mut c = ccs();
        let n = c.len();
        c.sort();
        c.dedup();
        assert_eq!(c.len(), n);
        // knobs and faders never land on a footswitch job
        let jobs: Vec<u8> = mc6::all_ccs().into_iter().chain(STOP_CLEAR..STOP_CLEAR + 6).collect();
        let p = payload();
        for c in p[..24 * 2 + 9 * 2].chunks(2) {
            assert!(!jobs.contains(&c[1]), "CC {}", c[1]);
        }
    }
}

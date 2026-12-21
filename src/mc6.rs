//! The Morningstar MC6 Pro: one button on the MIDI page writes a studio bank
//! into the MC6 Pro's current bank over USB, and the studio maps the same CCs
//! to the room the MC6 controls. ROOM -/+ on the MC6 moves it to another room.
//!
//! Every switch sends a CC on channel 16. Tracks and stop switches use the
//! MC6's Press message (sent the moment your foot goes down, so recording is
//! tight) and Long Press for the second job. Double tap isn't used: the MC6
//! sends a switch's Press on the first tap anyway, so a double tap would also
//! record or stop.

use ouroboros_pedals::engine::looper::{Action, N_TRACKS};
use ouroboros_pedals::engine::mc6::{color, sysex, LONG_PRESS, MC6_PRO, PRESS};

pub const CHANNEL: u8 = 16;
pub const ALL: u8 = 60;
pub const UNDO_LAST: u8 = 61;
pub const TAP: u8 = 65;
pub const ROOM_PREV: u8 = 66;
pub const ROOM_NEXT: u8 = 67;
pub const STOP_ALL: u8 = 71;
pub const CLEAR_ALL: u8 = 92;
/// Pedals 1–6 of the room, on/off.
pub const PEDAL: u8 = 50;

/// The loop actions the bank sends, with their CCs (the looper's numbers).
pub fn loop_ccs() -> Vec<(u8, Action)> {
    let mut v = vec![];
    for t in 0..N_TRACKS {
        v.push((20 + t as u8, Action::RecPlay(t)));
        v.push((40 + t as u8, Action::UndoRedo(t)));
        v.push((80 + t as u8, Action::Stop(t)));
        v.push((86 + t as u8, Action::Clear(t)));
        // the MIDImix's Rec Arm buttons (and the looper's own number for it)
        v.push((30 + t as u8, Action::StopClear(t)));
    }
    v.push((ALL, Action::AllStartStop));
    v.push((UNDO_LAST, Action::UndoRedoLast));
    v.push((STOP_ALL, Action::StopAll));
    v.push((CLEAR_ALL, Action::ClearAll));
    v
}

/// Every CC the bank uses (the studio frees these from other jobs).
pub fn all_ccs() -> Vec<u8> {
    let mut v: Vec<u8> = loop_ccs().into_iter().map(|(c, _)| c).collect();
    v.extend([TAP, ROOM_PREV, ROOM_NEXT]);
    v.extend((0..6).map(|k| PEDAL + k));
    v
}

/// What one message on a switch sends.
#[derive(Clone, Copy)]
struct Send {
    when: u8,
    /// 0 = toggle position 1, 1 = position 2, 2 = both
    pos: u8,
    cc: u8,
    value: u8,
}

struct Switch {
    short: String,
    long: String,
    sends: Vec<Send>,
    toggle: bool,
    led: u8,
}

fn press(cc: u8) -> Send {
    Send { when: PRESS, pos: 2, cc, value: 127 }
}
fn hold(cc: u8) -> Send {
    Send { when: LONG_PRESS, pos: 2, cc, value: 127 }
}

/// The 24 switches, 4 pages of 6 (A–F, G–L, M–R, S–X).
fn layout() -> Vec<Switch> {
    let mut v = vec![];
    for t in 0..6u8 {
        v.push(Switch {
            short: format!("TRK {}", t + 1),
            long: format!("Loop {} rec/dub/play (hold: undo)", t + 1),
            sends: vec![press(20 + t), hold(40 + t)],
            toggle: false,
            led: color::RED,
        });
    }
    for t in 0..6u8 {
        v.push(Switch {
            short: format!("STOP {}", t + 1),
            long: format!("Loop {} stop (hold: clear)", t + 1),
            sends: vec![press(80 + t), hold(86 + t)],
            toggle: false,
            led: color::YELLOW,
        });
    }
    let ctl: [(&str, &str, Vec<Send>); 6] = [
        ("ALL", "All loops start/stop (hold: stop all)", vec![press(ALL), hold(STOP_ALL)]),
        ("UNDO", "Undo/redo the last loop", vec![press(UNDO_LAST)]),
        ("TAP", "Tap tempo", vec![press(TAP)]),
        ("ROOM -", "Control the previous room", vec![press(ROOM_PREV)]),
        ("ROOM +", "Control the next room", vec![press(ROOM_NEXT)]),
        ("CLR ALL", "Hold: clear every loop in the room", vec![hold(CLEAR_ALL)]),
    ];
    for (s, l, sends) in ctl {
        v.push(Switch { short: s.into(), long: l.into(), sends, toggle: false, led: color::BLUE });
    }
    for k in 0..6u8 {
        // on/off pedals: position 1 sends 127 (on), position 2 sends 0 (off)
        v.push(Switch {
            short: format!("PDL {}", k + 1),
            long: format!("Pedal {} of the room on/off", k + 1),
            sends: vec![
                Send { when: PRESS, pos: 0, cc: PEDAL + k, value: 127 },
                Send { when: PRESS, pos: 1, cc: PEDAL + k, value: 0 },
            ],
            toggle: true,
            led: color::GREEN,
        });
    }
    v
}

fn text(s: &str, len: usize) -> Vec<u8> {
    let mut v: Vec<u8> = s.bytes().filter(|b| (0x20..0x7F).contains(b)).take(len).collect();
    v.resize(len, b' ');
    v
}

const SAVE: u8 = 0x7F;
const IGNORE: u8 = 0x7E;

/// The SysEx messages that write the studio bank into the MC6 Pro's current bank.
pub fn program_bank() -> Vec<Vec<u8>> {
    let m = MC6_PRO;
    let ch = CHANNEL - 1;
    let mut out = vec![sysex(m, 0x10, [0, 0, 0, 0, 0], &text("OUROBOROS STUDIO", 32))];
    for (p, sw) in layout().iter().enumerate() {
        let p = p as u8;
        out.push(sysex(m, 0x01, [p, SAVE, 0, 0, 0], &text(&sw.short, 32)));
        out.push(sysex(m, 0x03, [p, SAVE, 0, 0, 0], &text(&sw.long, 32)));
        for k in 0..16u8 {
            match sw.sends.get(k as usize) {
                Some(s) => out.push(sysex(m, 0x04, [p, k, 0x02, SAVE, 0], &[s.when, s.pos, s.cc, s.value, ch])),
                None => out.push(sysex(m, 0x04, [p, k, 0x00, SAVE, 0], &[0, 0, 0, 0, 0])),
            }
        }
        let t = if sw.toggle { 0x7F } else { 0x00 };
        // a pedal switch lights up once pressed (position 2 = on)
        let (p1, p2) = if sw.toggle { (color::GRAY, sw.led) } else { (sw.led, sw.led) };
        let payload = [t, 0x00, IGNORE, IGNORE, p1, p2, p1, color::WHITE, color::WHITE, color::WHITE, color::BLACK, color::BLACK, color::BLACK];
        out.push(sysex(m, 0x05, [p, 0, 0, SAVE, 0], &payload));
    }
    out
}

/// The MC6 Pro's USB MIDI port, if it's plugged in.
pub fn find_port() -> Option<String> {
    let m = midir::MidiOutput::new("Ouroboros Studio MC6").ok()?;
    m.ports().iter().filter_map(|p| m.port_name(p).ok()).find(|n| {
        let l = n.to_lowercase();
        l.contains("mc6") || l.contains("morningstar")
    })
}

/// Write the bank. Runs on its own thread (it takes a second or two).
pub fn write() -> Result<String, String> {
    let name = find_port().ok_or("No MC6 Pro found. Is it plugged in over USB?")?;
    let m = midir::MidiOutput::new("Ouroboros Studio MC6").map_err(|e| e.to_string())?;
    let port = m.ports().into_iter().find(|p| m.port_name(p).ok().as_deref() == Some(name.as_str())).ok_or("The MC6 Pro went away")?;
    let mut c = m.connect(&port, "Ouroboros Studio MC6").map_err(|e| format!("Couldn't open the MC6 Pro: {e}"))?;
    for msg in program_bank() {
        c.send(&msg).map_err(|e| format!("Writing to the MC6 Pro failed: {e}"))?;
        // the MC6 needs a moment to store each message
        std::thread::sleep(std::time::Duration::from_millis(8));
    }
    Ok(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bank_has_24_switches_and_valid_sysex() {
        let b = program_bank();
        // name + 24 × (2 names + 16 messages + look)
        assert_eq!(b.len(), 1 + 24 * 19);
        for m in &b {
            assert_eq!(m[0], 0xF0);
            assert_eq!(*m.last().unwrap(), 0xF7);
            assert!(m[1..m.len() - 1].iter().all(|x| *x < 0x80));
        }
    }

    #[test]
    fn every_cc_has_one_job() {
        let mut c = all_ccs();
        let n = c.len();
        c.sort();
        c.dedup();
        assert_eq!(c.len(), n);
    }
}

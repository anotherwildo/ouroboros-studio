//! The composer's song: tracks, patterns and the clips that place patterns on
//! the timeline, and how a song becomes what the sequencer plays. Also MIDI
//! files in and out, and turning what you play into notes when recording.
//!
//! A **pattern** holds notes (times in beats from its start). A **clip** puts
//! a pattern on a track at a time, for a length; a clip longer than its
//! pattern repeats it. Several clips can share one pattern ("linked"): edit
//! the pattern and every one of them changes.

use ouroboros_pedals::seq::{SeqDest, SeqNote, SeqSong, SeqTrack};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

fn four() -> u32 {
    4
}
fn sixteen() -> f64 {
    16.0
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Song {
    #[serde(default)]
    pub name: String,
    #[serde(default = "four")]
    pub beats_per_bar: u32,
    #[serde(default)]
    pub tracks: Vec<Track>,
    #[serde(default)]
    pub patterns: Vec<Pattern>,
    #[serde(default)]
    pub clips: Vec<Clip>,
    #[serde(default)]
    pub loop_on: bool,
    #[serde(default)]
    pub loop_start: f64,
    #[serde(default = "sixteen")]
    pub loop_end: f64,
    #[serde(default)]
    pub metronome: bool,
    /// Recorded notes snap to this many beats (0: as played).
    #[serde(default)]
    pub rec_quantize: f64,
    /// Bumped on every change, so the page knows when to take the server's copy.
    #[serde(default)]
    pub rev: u64,
    #[serde(default)]
    pub next_id: u32,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Track {
    pub id: u32,
    #[serde(default)]
    pub name: String,
    pub dest: Dest,
    #[serde(default)]
    pub mute: bool,
    #[serde(default)]
    pub solo: bool,
    /// Recording goes to the armed track.
    #[serde(default)]
    pub arm: bool,
    #[serde(default)]
    pub color: String,
}

/// Where a track plays: instruments in the studio on a MIDI channel (1–16),
/// or a MIDI output (1–2) on a channel.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Dest {
    Studio { channel: u8 },
    Out { port: u8, channel: u8 },
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Pattern {
    pub id: u32,
    #[serde(default)]
    pub name: String,
    /// Beats.
    pub length: f64,
    #[serde(default)]
    pub notes: Vec<Note>,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
pub struct Note {
    /// Beats from the pattern's start.
    pub t: f64,
    pub len: f64,
    pub note: u8,
    pub vel: u8,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Clip {
    pub id: u32,
    pub track: u32,
    pub pattern: u32,
    /// Beats from the song's start.
    pub start: f64,
    /// Beats; past the pattern's length it repeats.
    pub length: f64,
}

const COLORS: [&str; 8] = ["#f2a541", "#4fb3bf", "#5fd38d", "#e5534b", "#a37cf0", "#e0c34a", "#4c8df6", "#ef7fb0"];

impl Default for Song {
    fn default() -> Self {
        let mut s = Song {
            name: "Untitled".into(),
            beats_per_bar: 4,
            tracks: vec![],
            patterns: vec![],
            clips: vec![],
            loop_on: false,
            loop_start: 0.0,
            loop_end: 16.0,
            metronome: false,
            rec_quantize: 0.0,
            rev: 0,
            next_id: 0,
        };
        s.add_track("Keys", Dest::Studio { channel: 1 });
        s
    }
}

impl Song {
    pub fn id(&mut self) -> u32 {
        self.next_id += 1;
        self.next_id
    }

    pub fn add_track(&mut self, name: &str, dest: Dest) -> u32 {
        let id = self.id();
        let color = COLORS[self.tracks.len() % COLORS.len()].to_string();
        self.tracks.push(Track { id, name: name.into(), dest, mute: false, solo: false, arm: self.tracks.is_empty(), color });
        id
    }

    pub fn bar(&self) -> f64 {
        self.beats_per_bar.max(1) as f64
    }

    /// Keep ids unique and references valid (after the page sends a song).
    pub fn tidy(&mut self) {
        let max = self.tracks.iter().map(|t| t.id).chain(self.patterns.iter().map(|p| p.id)).chain(self.clips.iter().map(|c| c.id)).max().unwrap_or(0);
        self.next_id = self.next_id.max(max);
        self.beats_per_bar = self.beats_per_bar.clamp(1, 16);
        let tracks: Vec<u32> = self.tracks.iter().map(|t| t.id).collect();
        let pats: Vec<u32> = self.patterns.iter().map(|p| p.id).collect();
        self.clips.retain(|c| tracks.contains(&c.track) && pats.contains(&c.pattern) && c.length > 0.0);
        for p in self.patterns.iter_mut() {
            p.length = p.length.max(0.25);
            for n in p.notes.iter_mut() {
                n.note = n.note.min(127);
                n.vel = n.vel.clamp(1, 127);
                n.len = n.len.max(1.0 / 64.0);
                n.t = n.t.max(0.0);
            }
            p.notes.sort_by(|a, b| a.t.partial_cmp(&b.t).unwrap_or(std::cmp::Ordering::Equal).then(a.note.cmp(&b.note)));
        }
        for t in self.tracks.iter_mut() {
            t.dest = match t.dest {
                Dest::Studio { channel } => Dest::Studio { channel: channel.clamp(1, 16) },
                Dest::Out { port, channel } => Dest::Out { port: port.clamp(1, 2), channel: channel.clamp(1, 16) },
            };
        }
    }

    /// Where the last clip ends.
    pub fn end(&self) -> f64 {
        self.clips.iter().map(|c| c.start + c.length).fold(0.0, f64::max)
    }

    /// The notes each track plays, laid out in song time.
    pub fn compile(&self) -> SeqSong {
        let soloing = self.tracks.iter().any(|t| t.solo);
        let pats: HashMap<u32, &Pattern> = self.patterns.iter().map(|p| (p.id, p)).collect();
        let tracks = self
            .tracks
            .iter()
            .map(|t| {
                let mut notes = vec![];
                for c in self.clips.iter().filter(|c| c.track == t.id) {
                    let Some(p) = pats.get(&c.pattern) else { continue };
                    let plen = p.length.max(0.25);
                    let mut k = 0.0;
                    while k < c.length - 1e-9 {
                        for n in &p.notes {
                            if n.t >= plen - 1e-9 {
                                continue;
                            }
                            let at = k + n.t;
                            if at >= c.length - 1e-9 {
                                continue;
                            }
                            let len = n.len.min(plen - n.t).min(c.length - at);
                            notes.push(SeqNote { start: c.start + at, len, note: n.note, vel: n.vel });
                        }
                        k += plen;
                    }
                }
                notes.sort_by(|a, b| a.start.partial_cmp(&b.start).unwrap_or(std::cmp::Ordering::Equal));
                let dest = match t.dest {
                    Dest::Studio { channel } => SeqDest::Studio { channel: channel.saturating_sub(1).min(15) },
                    Dest::Out { port, channel } => SeqDest::Out { port: port.saturating_sub(1), channel: channel.saturating_sub(1).min(15) },
                };
                SeqTrack { dest, mute: t.mute || (soloing && !t.solo), notes }
            })
            .collect();
        SeqSong {
            tracks,
            length: self.end(),
            loop_range: (self.loop_on && self.loop_end > self.loop_start).then_some((self.loop_start, self.loop_end)),
            beats_per_bar: self.beats_per_bar,
        }
    }

    /// Add a recorded note to the armed track: into the clip under it, or a new
    /// clip (a bar at a time) that grows as you play.
    pub fn record(&mut self, start: f64, end: f64, note: u8, vel: u8) {
        let q = self.rec_quantize;
        let start = if q > 0.0 { (start / q).round() * q } else { start };
        let len = (end - start).max(if q > 0.0 { q } else { 1.0 / 32.0 });
        let track = match self.tracks.iter().find(|t| t.arm).or(self.tracks.first()) {
            Some(t) => t.id,
            None => self.add_track("Recorded", Dest::Studio { channel: 1 }),
        };
        let bar = self.bar();
        let ci = self.clips.iter().position(|c| c.track == track && start >= c.start - 1e-9 && start < c.start + c.length);
        // a take that's still growing (the latest clip on the track, its own pattern, not repeating) keeps going
        let ci = ci.or_else(|| {
            let (i, c) = self.clips.iter().enumerate().filter(|(_, c)| c.track == track && c.start <= start).max_by(|a, b| a.1.start.partial_cmp(&b.1.start).unwrap())?;
            let p = self.patterns.iter().find(|p| p.id == c.pattern)?;
            let own = self.clips.iter().filter(|x| x.pattern == c.pattern).count() == 1;
            let gap_free = !self.clips.iter().any(|x| x.track == track && x.start > c.start && x.start <= start);
            (own && gap_free && (c.length - p.length).abs() < 1e-9).then_some(i)
        });
        let ci = match ci {
            Some(i) => i,
            None => {
                // a new clip, a bar at a time
                let at = (start / bar).floor() * bar;
                let id = self.id();
                let pid = self.id();
                self.patterns.push(Pattern { id: pid, name: format!("Take {}", self.patterns.len() + 1), length: bar, notes: vec![] });
                self.clips.push(Clip { id, track, pattern: pid, start: at, length: bar });
                self.clips.len() - 1
            }
        };
        let (cstart, pid) = (self.clips[ci].start, self.clips[ci].pattern);
        let Some(p) = self.patterns.iter_mut().find(|p| p.id == pid) else { return };
        let mut rel = start - cstart;
        // a clip that repeats its pattern: the note goes into the pattern's own time
        let shared = self.clips.iter().filter(|c| c.pattern == pid).count();
        if rel >= p.length && (shared > 1 || self.clips[ci].length > p.length + 1e-9) {
            rel %= p.length;
        }
        // a growing take: keep the pattern and clip as long as what's been played
        let need = ((rel + len) / bar).ceil() * bar;
        if need > p.length && shared == 1 && (self.clips[ci].length - p.length).abs() < 1e-9 {
            p.length = need;
            self.clips[ci].length = need;
        }
        p.notes.push(Note { t: rel, len, note, vel });
        p.notes.sort_by(|a, b| a.t.partial_cmp(&b.t).unwrap_or(std::cmp::Ordering::Equal));
        self.rev += 1;
    }
}

// ------------------------------------------------------------------ MIDI files

const PPQ: u32 = 480;

fn vlq(mut v: u32, out: &mut Vec<u8>) {
    let mut buf = [0u8; 5];
    let mut i = 4;
    buf[i] = (v & 0x7F) as u8;
    v >>= 7;
    while v > 0 {
        i -= 1;
        buf[i] = 0x80 | (v & 0x7F) as u8;
        v >>= 7;
    }
    out.extend_from_slice(&buf[i..]);
}

fn chunk(id: &[u8], body: &[u8], out: &mut Vec<u8>) {
    out.extend_from_slice(id);
    out.extend_from_slice(&(body.len() as u32).to_be_bytes());
    out.extend_from_slice(body);
}

/// A standard MIDI file (type 1): a tempo track, then one track per song track.
pub fn to_midi(song: &Song, bpm: f64) -> Vec<u8> {
    let compiled = song.compile();
    let mut out = vec![];
    let mut hdr = vec![];
    hdr.extend_from_slice(&1u16.to_be_bytes());
    hdr.extend_from_slice(&((song.tracks.len() + 1) as u16).to_be_bytes());
    hdr.extend_from_slice(&(PPQ as u16).to_be_bytes());
    chunk(b"MThd", &hdr, &mut out);
    let mut t0 = vec![];
    let us = (60_000_000.0 / bpm.max(1.0)) as u32;
    t0.extend_from_slice(&[0x00, 0xFF, 0x51, 0x03, (us >> 16) as u8, (us >> 8) as u8, us as u8]);
    t0.extend_from_slice(&[0x00, 0xFF, 0x58, 0x04, song.beats_per_bar as u8, 2, 24, 8]);
    let name = song.name.as_bytes();
    t0.extend_from_slice(&[0x00, 0xFF, 0x03]);
    vlq(name.len() as u32, &mut t0);
    t0.extend_from_slice(name);
    t0.extend_from_slice(&[0x00, 0xFF, 0x2F, 0x00]);
    chunk(b"MTrk", &t0, &mut out);
    for (t, ct) in song.tracks.iter().zip(&compiled.tracks) {
        let ch = match t.dest {
            Dest::Studio { channel } | Dest::Out { channel, .. } => channel.saturating_sub(1).min(15),
        };
        // (tick, order: offs first, status, note, vel)
        let mut ev: Vec<(u32, u8, u8, u8, u8)> = vec![];
        for n in &ct.notes {
            let a = (n.start * PPQ as f64).round() as u32;
            let b = ((n.start + n.len) * PPQ as f64).round().max(a as f64 + 1.0) as u32;
            ev.push((a, 1, 0x90 | ch, n.note, n.vel));
            ev.push((b, 0, 0x80 | ch, n.note, 0));
        }
        ev.sort();
        let mut body = vec![0x00, 0xFF, 0x03];
        vlq(t.name.len() as u32, &mut body);
        body.extend_from_slice(t.name.as_bytes());
        let mut last = 0;
        for (tick, _, st, n, v) in ev {
            vlq(tick - last, &mut body);
            body.extend_from_slice(&[st, n, v]);
            last = tick;
        }
        body.extend_from_slice(&[0x00, 0xFF, 0x2F, 0x00]);
        chunk(b"MTrk", &body, &mut out);
    }
    out
}

/// A MIDI file as a song: each track (or, in a single-track file, each
/// channel) becomes a track with one clip. Also returns the file's tempo.
pub fn from_midi(bytes: &[u8], name: &str) -> Result<(Song, Option<f64>), String> {
    let mut i = 0;
    let u32at = |i: usize| bytes.get(i..i + 4).map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]));
    let u16at = |i: usize| bytes.get(i..i + 2).map(|b| u16::from_be_bytes([b[0], b[1]]));
    if bytes.get(0..4) != Some(b"MThd") {
        return Err("That isn't a MIDI file".into());
    }
    let hlen = u32at(4).ok_or("Short file")? as usize;
    let division = u16at(12).ok_or("Short file")?;
    if division & 0x8000 != 0 {
        return Err("SMPTE-timed MIDI files aren't supported".into());
    }
    let ppq = division.max(1) as f64;
    i += 8 + hlen;
    let mut tempo = None;
    let mut bpb = 4;
    // (track name, channel, notes)
    let mut parts: Vec<(String, u8, Vec<Note>)> = vec![];
    while i + 8 <= bytes.len() {
        let id = &bytes[i..i + 4];
        let len = u32at(i + 4).unwrap_or(0) as usize;
        let body = bytes.get(i + 8..(i + 8 + len).min(bytes.len())).unwrap_or(&[]);
        i += 8 + len;
        if id != b"MTrk" {
            continue;
        }
        let mut p = 0;
        let mut tick: u64 = 0;
        let mut status = 0u8;
        let mut tname = String::new();
        let mut open: HashMap<(u8, u8), (u64, u8)> = HashMap::new();
        let mut by_ch: std::collections::BTreeMap<u8, Vec<Note>> = Default::default();
        let read_vlq = |p: &mut usize| -> u32 {
            let mut v = 0u32;
            while *p < body.len() {
                let b = body[*p];
                *p += 1;
                v = (v << 7) | (b & 0x7F) as u32;
                if b & 0x80 == 0 {
                    break;
                }
            }
            v
        };
        while p < body.len() {
            tick += read_vlq(&mut p) as u64;
            if p >= body.len() {
                break;
            }
            let mut b = body[p];
            if b & 0x80 != 0 {
                p += 1;
                if b < 0xF0 {
                    status = b;
                }
            } else {
                b = status; // running status
            }
            match b {
                0xFF => {
                    let ty = *body.get(p).unwrap_or(&0);
                    p += 1;
                    let l = read_vlq(&mut p) as usize;
                    let d = body.get(p..(p + l).min(body.len())).unwrap_or(&[]);
                    match ty {
                        0x51 if d.len() == 3 && tempo.is_none() => {
                            let us = ((d[0] as u32) << 16) | ((d[1] as u32) << 8) | d[2] as u32;
                            tempo = Some(60_000_000.0 / us.max(1) as f64);
                        }
                        0x58 if !d.is_empty() => bpb = d[0].clamp(1, 16) as u32,
                        0x03 => tname = String::from_utf8_lossy(d).trim().to_string(),
                        _ => {}
                    }
                    p += l;
                }
                0xF0 | 0xF7 => {
                    let l = read_vlq(&mut p) as usize;
                    p += l;
                }
                _ => {
                    let kind = b & 0xF0;
                    let ch = b & 0x0F;
                    let n1 = |p: &mut usize| {
                        let v = *body.get(*p).unwrap_or(&0);
                        *p += 1;
                        v
                    };
                    match kind {
                        0x80 | 0x90 => {
                            let (note, vel) = (n1(&mut p), n1(&mut p));
                            if kind == 0x90 && vel > 0 {
                                open.insert((ch, note), (tick, vel));
                            } else if let Some((t0, v)) = open.remove(&(ch, note)) {
                                by_ch.entry(ch).or_default().push(Note { t: t0 as f64 / ppq, len: ((tick - t0) as f64 / ppq).max(1.0 / 64.0), note, vel: v });
                            }
                        }
                        0xA0 | 0xB0 | 0xE0 => {
                            p += 2;
                        }
                        0xC0 | 0xD0 => {
                            p += 1;
                        }
                        _ => break,
                    }
                }
            }
        }
        for (ch, notes) in by_ch {
            parts.push((tname.clone(), ch, notes));
        }
    }
    if parts.is_empty() {
        return Err("No notes in that MIDI file".into());
    }
    let mut song = Song { name: name.into(), beats_per_bar: bpb, tracks: vec![], ..Default::default() };
    song.tracks.clear();
    let bar = bpb as f64;
    let many_named = parts.iter().filter(|p| !p.0.is_empty()).count();
    for (k, (tname, ch, notes)) in parts.into_iter().enumerate() {
        let label = if !tname.is_empty() && many_named > 0 { tname } else if ch == 9 { "Drums".into() } else { format!("Track {}", k + 1) };
        let tid = song.add_track(&label, Dest::Studio { channel: ch + 1 });
        let end = notes.iter().map(|n| n.t + n.len).fold(0.0, f64::max);
        let length = ((end / bar).ceil() * bar).max(bar);
        let pid = song.id();
        song.patterns.push(Pattern { id: pid, name: label.clone(), length, notes });
        let cid = song.id();
        song.clips.push(Clip { id: cid, track: tid, pattern: pid, start: 0.0, length });
    }
    for (k, t) in song.tracks.iter_mut().enumerate() {
        t.arm = k == 0;
    }
    song.loop_end = song.end().max(bar * 4.0);
    song.tidy();
    Ok((song, tempo))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn simple() -> Song {
        let mut s = Song::default();
        let t = s.tracks[0].id;
        let pid = s.id();
        s.patterns.push(Pattern { id: pid, name: "A".into(), length: 4.0, notes: vec![Note { t: 0.0, len: 1.0, note: 60, vel: 100 }, Note { t: 2.0, len: 3.0, note: 64, vel: 90 }] });
        let cid = s.id();
        s.clips.push(Clip { id: cid, track: t, pattern: pid, start: 4.0, length: 10.0 });
        s
    }

    #[test]
    fn clips_repeat_and_cut_their_pattern() {
        let c = simple().compile();
        let n = &c.tracks[0].notes;
        let starts: Vec<f64> = n.iter().map(|n| n.start).collect();
        // 10 beats of a 4-beat pattern from beat 4: 4, 6, 8, 10, 12
        assert_eq!(starts, vec![4.0, 6.0, 8.0, 10.0, 12.0]);
        // the 3-beat note is cut at the pattern's end (2 beats) and the clip's end
        assert_eq!(n[1].len, 2.0);
        assert_eq!(c.length, 14.0);
    }

    #[test]
    fn solo_mutes_the_others() {
        let mut s = simple();
        s.add_track("Bass", Dest::Out { port: 1, channel: 2 });
        s.tracks[1].solo = true;
        let c = s.compile();
        assert!(c.tracks[0].mute && !c.tracks[1].mute);
        assert_eq!(c.tracks[1].dest, SeqDest::Out { port: 0, channel: 1 });
    }

    #[test]
    fn midi_files_round_trip() {
        let s = simple();
        let bytes = to_midi(&s, 100.0);
        let (back, tempo) = from_midi(&bytes, "Back").unwrap();
        assert!((tempo.unwrap() - 100.0).abs() < 0.01);
        let a = s.compile().tracks[0].notes.clone();
        let b = back.compile().tracks[0].notes.clone();
        assert_eq!(a.len(), b.len());
        for (x, y) in a.iter().zip(&b) {
            assert!((x.start - y.start).abs() < 1e-6 && (x.len - y.len).abs() < 1e-6 && x.note == y.note && x.vel == y.vel);
        }
    }

    #[test]
    fn recording_makes_a_growing_take() {
        let mut s = Song::default();
        s.rec_quantize = 0.25;
        s.record(4.1, 4.9, 60, 100);
        s.record(9.02, 9.5, 62, 80);
        assert_eq!(s.clips.len(), 1);
        let c = &s.clips[0];
        assert_eq!((c.start, c.length), (4.0, 8.0));
        let p = &s.patterns[0];
        assert_eq!(p.notes[0].t, 0.0);
        assert_eq!(p.notes[1].t, 5.0);
        assert_eq!(p.notes[1].note, 62);
    }
}

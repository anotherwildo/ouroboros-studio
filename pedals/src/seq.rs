//! The composer's sequencer: plays a song's notes on the audio thread, in time
//! with the studio's tempo, to instruments on the boards (Samplers, by MIDI
//! channel) and out of the studio's MIDI outputs (hardware synths), sample
//! accurately. It also records what you play while it runs, and clicks a
//! metronome.
//!
//! The song arrives already flattened (`SeqSong`): absolute note times in
//! beats, per track, sorted. The control thread builds it from the composer's
//! tracks, clips and patterns and swaps it in; nothing here allocates.

/// Where a track's notes go.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum SeqDest {
    /// Instruments on the boards listening on this channel (0–15).
    Studio { channel: u8 },
    /// A MIDI output (0-based) on this channel.
    Out { port: u8, channel: u8 },
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SeqNote {
    pub start: f64,
    pub len: f64,
    pub note: u8,
    pub vel: u8,
}

#[derive(Clone, Debug)]
pub struct SeqTrack {
    pub dest: SeqDest,
    pub mute: bool,
    /// Sorted by start.
    pub notes: Vec<SeqNote>,
}

#[derive(Clone, Debug, Default)]
pub struct SeqSong {
    pub tracks: Vec<SeqTrack>,
    /// Where the song ends (beats); it stops there unless it loops.
    pub length: f64,
    pub loop_range: Option<(f64, f64)>,
    pub beats_per_bar: u32,
}

/// A message the sequencer sends this block, `offset` samples in.
#[derive(Clone, Copy, Debug)]
pub struct SeqEvent {
    pub offset: u32,
    pub dest: SeqDest,
    pub msg: [u8; 3],
}

const MAX_ACTIVE: usize = 512;
const MAX_EVENTS: usize = 2048;

#[derive(Clone, Copy)]
struct Active {
    track: u16,
    note: u8,
    end: f64,
}

pub struct Sequencer {
    song: Box<SeqSong>,
    pub playing: bool,
    pub pos: f64,
    pub recording: bool,
    pub metronome: bool,
    cursors: Vec<usize>,
    active: Vec<Active>,
    pub events: Vec<SeqEvent>,
    click_phase: f32,
    click_left: usize,
    click_hi: bool,
    sr: f32,
}

impl Sequencer {
    pub fn new(sr: f32) -> Self {
        Self {
            song: Box::new(SeqSong { beats_per_bar: 4, ..Default::default() }),
            playing: false,
            pos: 0.0,
            recording: false,
            metronome: false,
            cursors: Vec::with_capacity(256),
            active: Vec::with_capacity(MAX_ACTIVE),
            events: Vec::with_capacity(MAX_EVENTS),
            click_phase: 0.0,
            click_left: 0,
            click_hi: false,
            sr,
        }
    }

    /// Swap in a new song; returns the old one (to be freed off the audio thread).
    pub fn set_song(&mut self, mut song: Box<SeqSong>) -> Box<SeqSong> {
        if song.beats_per_bar == 0 {
            song.beats_per_bar = 4;
        }
        // keep sounding notes that the new song still has; end the rest
        std::mem::swap(&mut self.song, &mut song);
        self.cursors.clear();
        for _ in 0..self.song.tracks.len().min(self.cursors.capacity()) {
            self.cursors.push(0);
        }
        self.seek_cursors(self.pos);
        let mut k = 0;
        while k < self.active.len() {
            let a = self.active[k];
            let gone = self.song.tracks.get(a.track as usize).map(|t| t.mute).unwrap_or(true);
            if gone {
                self.note_off_now(a, 0);
                self.active.swap_remove(k);
            } else {
                k += 1;
            }
        }
        song
    }

    fn seek_cursors(&mut self, beat: f64) {
        for (t, c) in self.cursors.iter_mut().enumerate() {
            *c = self.song.tracks[t].notes.partition_point(|n| n.start < beat - 1e-9);
        }
    }

    /// Start (from `from`, or where it is) or stop.
    pub fn transport(&mut self, play: bool, from: Option<f64>) {
        if let Some(b) = from {
            self.all_off(0);
            self.pos = b.max(0.0);
            self.seek_cursors(self.pos);
        }
        if !play && self.playing {
            self.all_off(0);
        }
        self.playing = play;
    }

    fn note_off_now(&mut self, a: Active, offset: u32) {
        if let Some(t) = self.song.tracks.get(a.track as usize) {
            let ch = match t.dest {
                SeqDest::Studio { channel } | SeqDest::Out { channel, .. } => channel,
            };
            if self.events.len() < MAX_EVENTS {
                self.events.push(SeqEvent { offset, dest: t.dest, msg: [0x80 | (ch & 15), a.note, 0] });
            }
        }
    }

    fn all_off(&mut self, offset: u32) {
        while let Some(a) = self.active.pop() {
            self.note_off_now(a, offset);
        }
    }

    /// Clear last block's events. Call once per `process` call.
    pub fn begin(&mut self) {
        self.events.clear();
    }

    /// Advance `n` samples at `tempo`; events land at `base + offset`.
    /// Returns the click (metronome) gain for each sample via `click`.
    pub fn run(&mut self, n: usize, tempo: f64, base: u32, click: &mut [f32]) {
        let spb = 60.0 / tempo.max(1.0) * self.sr as f64; // samples per beat
        let mut done = 0usize;
        // the metronome rings on after a stop until its blip ends
        let ring = |me: &mut Self, from: usize, to: usize, click: &mut [f32]| {
            for c in click.iter_mut().take(to).skip(from) {
                if me.click_left > 0 {
                    me.click_left -= 1;
                    me.click_phase += if me.click_hi { 1760.0 } else { 1320.0 } / me.sr;
                    let env = me.click_left as f32 / (0.03 * me.sr);
                    *c += (me.click_phase * std::f32::consts::TAU).sin() * env * 0.25;
                }
            }
        };
        if !self.playing {
            ring(self, 0, n, click);
            return;
        }
        while done < n {
            let start = self.pos;
            let mut take = n - done;
            let mut end = start + take as f64 / spb;
            // stop at the loop end, then jump back
            let lp = self.song.loop_range.filter(|(a, b)| b > a);
            if let Some((_, le)) = lp {
                if start < le && end >= le {
                    take = (((le - start) * spb).ceil() as usize).clamp(1, take);
                    end = start + take as f64 / spb;
                }
            }
            let off = |b: f64| base + done as u32 + (((b - start) * spb + 1e-6).max(0.0) as u32).min(take as u32 - 1);
            // note offs due in this span
            let mut k = 0;
            while k < self.active.len() {
                let a = self.active[k];
                if a.end < end {
                    let o = off(a.end);
                    self.note_off_now(a, o);
                    self.active.swap_remove(k);
                } else {
                    k += 1;
                }
            }
            // note ons
            for t in 0..self.cursors.len() {
                let track = &self.song.tracks[t];
                let mut c = self.cursors[t];
                while c < track.notes.len() && track.notes[c].start < end {
                    let nt = track.notes[c];
                    c += 1;
                    if track.mute || nt.start < start - 1e-9 {
                        continue;
                    }
                    let ch = match track.dest {
                        SeqDest::Studio { channel } | SeqDest::Out { channel, .. } => channel & 15,
                    };
                    // the same note still sounding on this track ends first
                    if let Some(i) = self.active.iter().position(|a| a.track as usize == t && a.note == nt.note) {
                        let a = self.active.swap_remove(i);
                        let o = off(nt.start);
                        if self.events.len() < MAX_EVENTS {
                            self.events.push(SeqEvent { offset: o, dest: track.dest, msg: [0x80 | ch, a.note, 0] });
                        }
                    }
                    if self.events.len() < MAX_EVENTS && self.active.len() < MAX_ACTIVE {
                        self.events.push(SeqEvent { offset: off(nt.start), dest: track.dest, msg: [0x90 | ch, nt.note, nt.vel.max(1)] });
                        self.active.push(Active { track: t as u16, note: nt.note, end: nt.start + nt.len.max(1e-3) });
                    }
                }
                self.cursors[t] = c;
            }
            // metronome: a blip on every beat, higher on the one
            let mut cur = done;
            if self.metronome {
                let mut b = if (start - start.round()).abs() < 1e-9 { start.round() } else { start.ceil() };
                while b < end {
                    let o = done + (((b - start) * spb) as usize).min(take - 1);
                    ring(self, cur, o, click);
                    cur = o;
                    self.click_left = (0.03 * self.sr) as usize;
                    self.click_phase = 0.0;
                    self.click_hi = (b.round() as i64).rem_euclid(self.song.beats_per_bar as i64) == 0;
                    b += 1.0;
                }
            }
            ring(self, cur, done + take, click);
            self.pos = end;
            done += take;
            if let Some((ls, le)) = lp {
                if self.pos >= le - 1e-9 {
                    let o = base + done as u32 - 1;
                    self.all_off(o);
                    self.pos = ls;
                    self.seek_cursors(ls);
                }
            } else if self.song.length > 0.0 && self.pos >= self.song.length && !self.recording {
                let o = base + done as u32 - 1;
                self.all_off(o);
                self.playing = false;
                ring(self, done, n, click);
                return;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn song(notes: &[(f64, f64, u8)]) -> Box<SeqSong> {
        Box::new(SeqSong {
            tracks: vec![SeqTrack {
                dest: SeqDest::Studio { channel: 0 },
                mute: false,
                notes: notes.iter().map(|&(s, l, n)| SeqNote { start: s, len: l, note: n, vel: 100 }).collect(),
            }],
            length: 8.0,
            loop_range: None,
            beats_per_bar: 4,
        })
    }

    /// Run `secs` at 120 BPM / 48 kHz in 256-sample blocks; (absolute sample, msg).
    fn run(s: &mut Sequencer, secs: f64) -> Vec<(u64, [u8; 3])> {
        let mut out = vec![];
        let mut click = vec![0.0f32; 256];
        for b in 0..(48000.0 * secs / 256.0) as u64 {
            s.begin();
            s.run(256, 120.0, 0, &mut click);
            for e in &s.events {
                out.push((b * 256 + e.offset as u64, e.msg));
            }
        }
        out
    }

    #[test]
    fn notes_land_on_the_sample() {
        let mut s = Sequencer::new(48000.0);
        s.set_song(song(&[(0.0, 0.5, 60), (1.0, 0.5, 62), (2.5, 1.0, 64)]));
        s.transport(true, Some(0.0));
        let ev = run(&mut s, 2.0);
        // 120 BPM: a beat is 24000 samples
        let ons: Vec<(u64, u8)> = ev.iter().filter(|(_, m)| m[0] == 0x90).map(|(t, m)| (*t, m[1])).collect();
        assert_eq!(ons, vec![(0, 60), (24000, 62), (60000, 64)]);
        let offs: Vec<(u64, u8)> = ev.iter().filter(|(_, m)| m[0] == 0x80).map(|(t, m)| (*t, m[1])).collect();
        assert_eq!(&offs[..2], &[(12000, 60), (36000, 62)]);
    }

    #[test]
    fn loops_back_and_ends_held_notes() {
        let mut s = Sequencer::new(48000.0);
        let mut sg = song(&[(0.0, 4.0, 60)]);
        sg.loop_range = Some((0.0, 2.0));
        s.set_song(sg);
        s.transport(true, Some(0.0));
        let ev = run(&mut s, 2.5); // five beats: the loop wraps twice
        let ons = ev.iter().filter(|(_, m)| m[0] == 0x90).count();
        let offs = ev.iter().filter(|(_, m)| m[0] == 0x80).count();
        assert_eq!(ons, 3, "plays again each time round");
        assert_eq!(offs, 2, "the long note is cut at the loop end");
    }

    #[test]
    fn stop_silences_everything() {
        let mut s = Sequencer::new(48000.0);
        s.set_song(song(&[(0.0, 8.0, 60), (0.0, 8.0, 64)]));
        s.transport(true, Some(0.0));
        run(&mut s, 0.5);
        s.begin();
        s.transport(false, None);
        assert_eq!(s.events.iter().filter(|e| e.msg[0] == 0x80).count(), 2);
    }

    #[test]
    fn muted_tracks_are_silent_and_metronome_clicks() {
        let mut s = Sequencer::new(48000.0);
        let mut sg = song(&[(0.0, 1.0, 60)]);
        sg.tracks[0].mute = true;
        s.set_song(sg);
        s.metronome = true;
        s.transport(true, Some(0.0));
        let mut click = vec![0.0f32; 48000];
        s.begin();
        s.run(48000, 120.0, 0, &mut click);
        assert!(s.events.is_empty());
        let loud = click.iter().enumerate().filter(|(_, v)| v.abs() > 0.05).map(|(i, _)| i).collect::<Vec<_>>();
        assert!(loud.first().copied().unwrap_or(99999) < 100, "a click on beat one");
        assert!(loud.iter().any(|&i| (24000..24200).contains(&i)), "and on beat two");
    }
}

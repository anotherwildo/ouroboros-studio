//! The jam client's audio ends, as the engine's [`JamIo`](crate::board::JamIo).

use crate::board::JamIo;

pub struct Ends(pub ouroboros_jam::client::AudioEnds);

impl JamIo for Ends {
    fn partner(&mut self, slot: usize, l: &mut [f32], r: &mut [f32]) {
        self.0.partner(slot, l, r);
    }

    fn send(&mut self, l: &[f32], r: &[f32], sr: f32) {
        // the client sends what's in the buffers and adds what it hears
        // (scaled by `listen`, here 0): send copies so the mix isn't touched
        let mut a = [0.0f32; 1024];
        let mut b = [0.0f32; 1024];
        for (cl, cr) in l.chunks(1024).zip(r.chunks(1024)) {
            let n = cl.len();
            a[..n].copy_from_slice(cl);
            b[..n].copy_from_slice(cr);
            self.0.process(&mut a[..n], &mut b[..n], sr, 1.0, 0.0);
        }
    }
}

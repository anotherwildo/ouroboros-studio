//! The waveform editor's operations, on a loop's audio: interleaved stereo
//! samples (left, right, left, right…). Selections are frame ranges
//! `a..b` (one frame = one left and one right sample).
//!
//! Every operation returns the new audio and how much longer or shorter the
//! loop got (as a factor), so the loop's length in beats can follow.

/// What to do to a loop.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Op {
    /// Keep only the selection.
    Trim,
    /// Take the selection out (it goes to the clipboard).
    Cut,
    /// Copy the selection to the clipboard.
    Copy,
    /// Put the clipboard in at the selection's start (replacing the selection, if any).
    Paste,
    /// Make the selection silent.
    Silence,
    FadeIn,
    FadeOut,
    /// Bring the selection's loudest peak to just under full level.
    Normalize,
    /// Change the selection's level by this many dB.
    Gain(f32),
    Reverse,
    /// The whole loop at half speed (twice as long, an octave down), like tape.
    HalfSpeed,
    /// The whole loop at double speed (half as long, an octave up).
    DoubleSpeed,
}

impl Op {
    pub fn parse(name: &str, db: f32) -> Option<Op> {
        Some(match name {
            "trim" => Op::Trim,
            "cut" => Op::Cut,
            "copy" => Op::Copy,
            "paste" => Op::Paste,
            "silence" => Op::Silence,
            "fade_in" => Op::FadeIn,
            "fade_out" => Op::FadeOut,
            "normalize" => Op::Normalize,
            "gain" => Op::Gain(db.clamp(-48.0, 24.0)),
            "reverse" => Op::Reverse,
            "half_speed" => Op::HalfSpeed,
            "double_speed" => Op::DoubleSpeed,
            _ => return None,
        })
    }

    /// Whether it needs a selection to do anything.
    pub fn needs_selection(self) -> bool {
        !matches!(self, Op::Paste | Op::HalfSpeed | Op::DoubleSpeed | Op::Normalize | Op::Gain(_) | Op::Reverse | Op::Silence)
    }
}

/// The result of an edit.
pub struct Edited {
    /// The new audio (None: the loop doesn't change, as for Copy).
    pub audio: Option<Vec<f32>>,
    /// The new clipboard, if the edit set one.
    pub clip: Option<Vec<f32>>,
}

pub fn frames(audio: &[f32]) -> usize {
    audio.len() / 2
}

/// Do `op` on `audio` over frames `a..b` (an empty selection means the whole
/// loop for level and reverse edits).
pub fn apply(audio: &[f32], op: Op, a: usize, b: usize, clip: Option<&[f32]>) -> Result<Edited, String> {
    let n = frames(audio);
    let (a, b) = (a.min(n), b.min(n));
    let (a, b) = (a.min(b), a.max(b));
    let whole = a == b;
    let (s, e) = if whole { (0, n) } else { (a, b) };
    if op.needs_selection() && whole {
        return Err("Select part of the loop first (drag across the waveform)".into());
    }
    let sel = |x: &[f32]| x[s * 2..e * 2].to_vec();
    let mut out = audio.to_vec();
    let mut clip_out = None;
    match op {
        Op::Trim => out = sel(audio),
        Op::Cut => {
            clip_out = Some(sel(audio));
            out.drain(s * 2..e * 2);
        }
        Op::Copy => return Ok(Edited { audio: None, clip: Some(sel(audio)) }),
        Op::Paste => {
            let c = clip.filter(|c| !c.is_empty()).ok_or("Nothing copied yet: copy or cut part of a loop first")?;
            let (s, e) = if whole { (a, a) } else { (s, e) };
            out.splice(s * 2..e * 2, c.iter().copied());
        }
        Op::Silence => out[s * 2..e * 2].fill(0.0),
        Op::FadeIn | Op::FadeOut => {
            let len = (e - s).max(1) as f32;
            for i in s..e {
                let x = (i - s) as f32 / len;
                // an equal-power curve sounds smoother than a straight line
                let g = if op == Op::FadeIn { (x * std::f32::consts::FRAC_PI_2).sin() } else { (x * std::f32::consts::FRAC_PI_2).cos() };
                out[i * 2] *= g;
                out[i * 2 + 1] *= g;
            }
        }
        Op::Normalize => {
            let peak = out[s * 2..e * 2].iter().fold(0.0f32, |m, v| m.max(v.abs()));
            if peak < 1e-6 {
                return Err("That part is silent".into());
            }
            let g = 0.966 / peak; // -0.3 dB
            out[s * 2..e * 2].iter_mut().for_each(|v| *v *= g);
        }
        Op::Gain(db) => {
            let g = 10f32.powf(db / 20.0);
            out[s * 2..e * 2].iter_mut().for_each(|v| *v *= g);
        }
        Op::Reverse => {
            let mut fr: Vec<[f32; 2]> = out[s * 2..e * 2].chunks(2).map(|c| [c[0], c[1]]).collect();
            fr.reverse();
            for (i, f) in fr.into_iter().enumerate() {
                out[(s + i) * 2] = f[0];
                out[(s + i) * 2 + 1] = f[1];
            }
        }
        Op::HalfSpeed => out = respeed(audio, 0.5),
        Op::DoubleSpeed => out = respeed(audio, 2.0),
    }
    if frames(&out) == 0 {
        return Err("That would leave the loop empty (use Clear instead)".into());
    }
    Ok(Edited { audio: Some(out), clip: clip_out })
}

/// Play the audio back at `speed` (0.5 = half), tape-style: length and pitch change together.
fn respeed(audio: &[f32], speed: f64) -> Vec<f32> {
    let n = frames(audio);
    let m = ((n as f64) / speed).round().max(1.0) as usize;
    let mut out = Vec::with_capacity(m * 2);
    for j in 0..m {
        let x = j as f64 * speed;
        let i = x as usize;
        let fr = (x - i as f64) as f32;
        for c in 0..2 {
            let p = audio[i.min(n - 1) * 2 + c];
            let q = audio[(i + 1).min(n - 1) * 2 + c];
            out.push(p + (q - p) * fr);
        }
    }
    out
}

/// The waveform, as `n` columns of (lowest, highest) of left and right mixed.
pub fn peaks(audio: &[f32], n: usize) -> Vec<[f32; 2]> {
    let f = frames(audio);
    let n = n.clamp(1, 8192);
    (0..n)
        .map(|k| {
            let (s, e) = (k * f / n, ((k + 1) * f / n).max(k * f / n + 1).min(f));
            let mut lo = 0.0f32;
            let mut hi = 0.0f32;
            for i in s..e {
                let v = 0.5 * (audio[i * 2] + audio[i * 2 + 1]);
                lo = lo.min(v);
                hi = hi.max(v);
            }
            [lo, hi]
        })
        .collect()
}

/// A selection (or the whole loop) as a 24-bit stereo WAV file.
pub fn to_wav(audio: &[f32], sr: f32, a: usize, b: usize) -> Result<Vec<u8>, String> {
    let n = frames(audio);
    let (a, b) = (a.min(n), b.min(n));
    let (s, e) = if a == b { (0, n) } else { (a.min(b), a.max(b)) };
    let spec = hound::WavSpec { channels: 2, sample_rate: sr as u32, bits_per_sample: 24, sample_format: hound::SampleFormat::Int };
    let mut cur = std::io::Cursor::new(Vec::new());
    {
        let mut w = hound::WavWriter::new(&mut cur, spec).map_err(|e| e.to_string())?;
        for v in &audio[s * 2..e * 2] {
            w.write_sample((v.clamp(-1.0, 1.0) * 8_388_607.0) as i32).map_err(|e| e.to_string())?;
        }
        w.finalize().map_err(|e| e.to_string())?;
    }
    Ok(cur.into_inner())
}

/// A WAV file (any rate, mono or stereo, 16/24/32-bit or float) as stereo at `sr`.
pub fn from_wav(bytes: &[u8], sr: f32) -> Result<Vec<f32>, String> {
    let mut r = hound::WavReader::new(std::io::Cursor::new(bytes)).map_err(|e| format!("Not a WAV file I can read: {e}"))?;
    let spec = r.spec();
    let ch = spec.channels.max(1) as usize;
    let raw: Vec<f32> = match spec.sample_format {
        hound::SampleFormat::Float => r.samples::<f32>().filter_map(Result::ok).collect(),
        hound::SampleFormat::Int => {
            let scale = 1.0 / (1u64 << (spec.bits_per_sample - 1)) as f32;
            r.samples::<i32>().filter_map(Result::ok).map(|s| s as f32 * scale).collect()
        }
    };
    let mut st = Vec::with_capacity(raw.len() / ch * 2);
    for f in raw.chunks(ch) {
        st.push(f[0]);
        st.push(if ch > 1 { f[1] } else { f[0] });
    }
    if st.is_empty() {
        return Err("That WAV file is empty".into());
    }
    let from = spec.sample_rate as f64;
    Ok(if (from - sr as f64).abs() > 0.5 { respeed_to(&st, from, sr as f64) } else { st })
}

fn respeed_to(audio: &[f32], from: f64, to: f64) -> Vec<f32> {
    respeed(audio, from / to)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ramp(n: usize) -> Vec<f32> {
        (0..n).flat_map(|i| [i as f32, -(i as f32)]).collect()
    }

    #[test]
    fn trim_cut_copy_paste() {
        let x = ramp(10);
        let t = apply(&x, Op::Trim, 2, 5, None).unwrap().audio.unwrap();
        assert_eq!(t, vec![2.0, -2.0, 3.0, -3.0, 4.0, -4.0]);
        let c = apply(&x, Op::Cut, 5, 2, None).unwrap();
        assert_eq!(frames(c.audio.as_ref().unwrap()), 7);
        assert_eq!(c.clip.as_ref().unwrap()[0], 2.0);
        // paste it back where it came from: the original again
        let back = apply(c.audio.as_ref().unwrap(), Op::Paste, 2, 2, c.clip.as_deref()).unwrap().audio.unwrap();
        assert_eq!(back, x);
        let cp = apply(&x, Op::Copy, 0, 3, None).unwrap();
        assert!(cp.audio.is_none() && frames(cp.clip.as_ref().unwrap()) == 3);
        assert!(apply(&x, Op::Paste, 0, 0, None).is_err());
        assert!(apply(&x, Op::Trim, 4, 4, None).is_err());
    }

    #[test]
    fn levels_and_reverse() {
        let x: Vec<f32> = vec![0.25; 200];
        let s = apply(&x, Op::Silence, 10, 20, None).unwrap().audio.unwrap();
        assert_eq!(s[30], 0.0);
        assert_eq!(s[50], 0.25);
        let n = apply(&x, Op::Normalize, 0, 0, None).unwrap().audio.unwrap();
        assert!((n[0] - 0.966).abs() < 1e-4);
        let g = apply(&x, Op::Gain(-6.0206), 0, 0, None).unwrap().audio.unwrap();
        assert!((g[0] - 0.125).abs() < 1e-4);
        let f = apply(&x, Op::FadeIn, 0, 100, None).unwrap().audio.unwrap();
        assert!(f[0] < 1e-6 && (f[198] - 0.25).abs() < 1e-3);
        let r = apply(&ramp(4), Op::Reverse, 0, 0, None).unwrap().audio.unwrap();
        assert_eq!(r, vec![3.0, -3.0, 2.0, -2.0, 1.0, -1.0, 0.0, -0.0]);
    }

    #[test]
    fn speed_and_wav() {
        let x = ramp(1000);
        assert_eq!(frames(&apply(&x, Op::HalfSpeed, 0, 0, None).unwrap().audio.unwrap()), 2000);
        assert_eq!(frames(&apply(&x, Op::DoubleSpeed, 0, 0, None).unwrap().audio.unwrap()), 500);
        let y: Vec<f32> = (0..4800).flat_map(|i| { let v = (i as f32 * 0.01).sin() * 0.5; [v, -v] }).collect();
        let w = to_wav(&y, 48000.0, 0, 0).unwrap();
        let back = from_wav(&w, 48000.0).unwrap();
        assert_eq!(back.len(), y.len());
        assert!(back.iter().zip(&y).all(|(a, b)| (a - b).abs() < 1e-5));
        // a 44.1 kHz file comes in at the studio's rate
        let z = from_wav(&to_wav(&y, 44100.0, 0, 0).unwrap(), 48000.0).unwrap();
        assert!((frames(&z) as i64 - 5224).abs() <= 1);
        let mono: Vec<f32> = y.chunks(2).flat_map(|c| [c[0], c[0]]).collect();
        let p = peaks(&mono, 100);
        assert_eq!(p.len(), 100);
        assert!(p.iter().any(|c| c[1] > 0.4) && p.iter().any(|c| c[0] < -0.4));
    }
}

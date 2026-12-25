//! ASIO's sample formats, to and from f32.
#![cfg_attr(not(windows), allow(dead_code))]

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Format {
    I16,
    /// three bytes each
    I24,
    /// 32 bits, with the value in the low `n`
    I32(u32),
    F32,
    F64,
}

impl Format {
    /// From an ASIOSampleType. Windows drivers use the little-endian ones.
    pub fn from_code(c: i32) -> Option<Self> {
        Some(match c {
            16 => Self::I16,
            17 => Self::I24,
            18 => Self::I32(32),
            19 => Self::F32,
            20 => Self::F64,
            24 => Self::I32(16),
            25 => Self::I32(18),
            26 => Self::I32(20),
            27 => Self::I32(24),
            _ => return None,
        })
    }

    pub fn bytes(self) -> usize {
        match self {
            Self::I16 => 2,
            Self::I24 => 3,
            Self::I32(_) | Self::F32 => 4,
            Self::F64 => 8,
        }
    }

    pub fn read(self, src: &[u8], out: &mut [f32]) {
        let each = src.chunks_exact(self.bytes()).zip(out);
        match self {
            Self::I16 => each.for_each(|(b, o)| *o = i16::from_le_bytes([b[0], b[1]]) as f32 / 32768.0),
            // into the top of 32 bits, for the sign
            Self::I24 => each.for_each(|(b, o)| *o = i32::from_le_bytes([0, b[0], b[1], b[2]]) as f32 / 2147483648.0),
            Self::I32(n) => {
                let k = 1.0 / (1i64 << (n - 1)) as f32;
                each.for_each(|(b, o)| *o = i32::from_le_bytes([b[0], b[1], b[2], b[3]]) as f32 * k)
            }
            Self::F32 => each.for_each(|(b, o)| *o = f32::from_le_bytes([b[0], b[1], b[2], b[3]])),
            Self::F64 => each.for_each(|(b, o)| *o = f64::from_le_bytes(b.try_into().unwrap()) as f32),
        }
    }

    pub fn write(self, src: &[f32], out: &mut [u8]) {
        let each = src.iter().zip(out.chunks_exact_mut(self.bytes()));
        // full scale is one step short of 1.0; NaN becomes silence
        let int = |x: f32, bits: u32| {
            let k = (1i64 << (bits - 1)) as f64;
            (x as f64 * k).round().clamp(-k, k - 1.0) as i32
        };
        match self {
            Self::I16 => each.for_each(|(x, b)| b.copy_from_slice(&(int(*x, 16) as i16).to_le_bytes())),
            Self::I24 => each.for_each(|(x, b)| b.copy_from_slice(&int(*x, 24).to_le_bytes()[..3])),
            Self::I32(n) => each.for_each(|(x, b)| b.copy_from_slice(&int(*x, n).to_le_bytes())),
            Self::F32 => each.for_each(|(x, b)| b.copy_from_slice(&x.to_le_bytes())),
            Self::F64 => each.for_each(|(x, b)| b.copy_from_slice(&(*x as f64).to_le_bytes())),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_format_there_and_back() {
        let x = [0.0f32, 0.5, -0.5, 0.123, -1.0, 0.999];
        for c in [16, 17, 18, 19, 20, 24, 25, 26, 27] {
            let f = Format::from_code(c).unwrap();
            let mut b = vec![0u8; x.len() * f.bytes()];
            f.write(&x, &mut b);
            let mut y = [9.0f32; 6];
            f.read(&b, &mut y);
            for (a, b) in x.iter().zip(y) {
                assert!((a - b).abs() < 1.0 / 32000.0, "{f:?}: {a} came back as {b}");
            }
        }
        assert!(Format::from_code(2).is_none() && Format::from_code(32).is_none());
    }

    #[test]
    fn too_loud_is_clipped_not_wrapped() {
        for (f, top) in [(Format::I16, 32767i32), (Format::I32(24), 8388607), (Format::I32(32), i32::MAX)] {
            let mut b = vec![0u8; 3 * f.bytes()];
            f.write(&[1.5, -1.5, f32::NAN], &mut b);
            let v: Vec<i32> = b.chunks(f.bytes()).map(|c| if c.len() == 2 { i16::from_le_bytes([c[0], c[1]]) as i32 } else { i32::from_le_bytes(c.try_into().unwrap()) }).collect();
            assert_eq!(v, [top, -top - 1, 0], "{f:?}");
        }
    }
}

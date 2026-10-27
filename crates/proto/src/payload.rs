//! Incompressible payloads, cheaply (PROTOCOL §5): xoshiro256++.
//!
//! Not cryptographic and not meant to be: the bytes only have to be
//! statistically random so nothing on the path can compress them. A fresh
//! seed per request keeps any two bodies unrelated.

#[derive(Debug, Clone)]
pub struct Xoshiro256pp {
    s: [u64; 4],
}

impl Xoshiro256pp {
    /// Seed from 32 bytes (e.g. the OS RNG). An all-zero seed is replaced,
    /// since it is the generator's one fixed point.
    pub fn from_seed(seed: [u8; 32]) -> Self {
        let mut s = [0u64; 4];
        for (i, w) in s.iter_mut().enumerate() {
            *w = u64::from_le_bytes(seed[i * 8..i * 8 + 8].try_into().unwrap());
        }
        if s == [0; 4] {
            s = [0x9E37_79B9_7F4A_7C15, 0xBF58_476D_1CE4_E5B9, 0x94D0_49BB_1331_11EB, 1];
        }
        Self { s }
    }

    #[inline]
    pub fn next_u64(&mut self) -> u64 {
        let s = &mut self.s;
        let result = s[0].wrapping_add(s[3]).rotate_left(23).wrapping_add(s[0]);
        let t = s[1] << 17;
        s[2] ^= s[0];
        s[3] ^= s[1];
        s[1] ^= s[2];
        s[0] ^= s[3];
        s[2] ^= t;
        s[3] = s[3].rotate_left(45);
        result
    }

    /// Fill `buf` with random bytes.
    pub fn fill(&mut self, buf: &mut [u8]) {
        let mut chunks = buf.chunks_exact_mut(8);
        for c in &mut chunks {
            c.copy_from_slice(&self.next_u64().to_le_bytes());
        }
        let rest = chunks.into_remainder();
        if !rest.is_empty() {
            let v = self.next_u64().to_le_bytes();
            rest.copy_from_slice(&v[..rest.len()]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reference_vector() {
        // xoshiro256++ with state {1, 2, 3, 4}: first outputs from the reference C code.
        let mut seed = [0u8; 32];
        for (i, v) in [1u64, 2, 3, 4].iter().enumerate() {
            seed[i * 8..i * 8 + 8].copy_from_slice(&v.to_le_bytes());
        }
        let mut r = Xoshiro256pp::from_seed(seed);
        assert_eq!(r.next_u64(), 41943041);
        assert_eq!(r.next_u64(), 58720359);
        assert_eq!(r.next_u64(), 3588806011781223);
    }

    #[test]
    fn looks_random() {
        // Byte histogram of 1 MiB: every value within ±15% of the mean.
        let mut r = Xoshiro256pp::from_seed([42; 32]);
        let mut buf = vec![0u8; 1 << 20];
        r.fill(&mut buf);
        let mut hist = [0u32; 256];
        for b in &buf {
            hist[*b as usize] += 1;
        }
        let mean = buf.len() as f64 / 256.0;
        assert!(hist.iter().all(|&c| (c as f64 - mean).abs() < mean * 0.15));
    }
}

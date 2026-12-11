//! WOTS+ one-time signatures (w=16) under a Merkle tree (XMSS-style).
//!
//! Hash-only, so Shor's algorithm has nothing to attack. Every chain step is a
//! single SHA-256 compression (51-byte tweakable hash with per-step bitmask).
use crate::util::{Hash, par_map, sha};
use sha2::{Digest, Sha256};

pub const LEN: usize = 67; // 64 message digits + 3 checksum digits
pub const MAX_HEIGHT: u8 = 16;
const HEADER: usize = 4 + 16; // leaf index + public seed
pub type PubSeed = [u8; 16];
type Masks = [Hash; 15];

fn masks(ps: &PubSeed) -> Masks {
    std::array::from_fn(|s| sha(&[&[5], ps, &[s as u8]]))
}

fn step(ps: &PubSeed, m: &Masks, c: u8, s: u8, x: &Hash) -> Hash {
    let mut buf = [0u8; 51];
    buf[1..17].copy_from_slice(ps);
    buf[17] = c;
    buf[18] = s;
    let mk = &m[s as usize];
    for i in 0..32 {
        buf[19 + i] = x[i] ^ mk[i];
    }
    Sha256::digest(buf).into()
}

fn walk(ps: &PubSeed, m: &Masks, c: u8, mut x: Hash, from: u8, to: u8) -> Hash {
    for s in from..to {
        x = step(ps, m, c, s, &x);
    }
    x
}

fn digits(msg: &Hash) -> [u8; LEN] {
    let mut d = [0u8; LEN];
    for (i, b) in msg.iter().enumerate() {
        d[2 * i] = b >> 4;
        d[2 * i + 1] = b & 15;
    }
    let cs: u16 = d[..64].iter().map(|&x| u16::from(15 - x)).sum();
    d[64] = (cs >> 8) as u8;
    d[65] = ((cs >> 4) & 15) as u8;
    d[66] = (cs & 15) as u8;
    d
}

fn compress(ps: &PubSeed, leaf: u32, ends: &[Hash; LEN]) -> Hash {
    let mut h = Sha256::new();
    h.update([2]);
    h.update(ps);
    h.update(leaf.to_be_bytes());
    for e in ends {
        h.update(e);
    }
    h.finalize().into()
}

fn node(ps: &PubSeed, level: u8, idx: u32, l: &Hash, r: &Hash) -> Hash {
    sha(&[&[3], ps, &[level], &idx.to_be_bytes(), l, r])
}

fn sk_elem(seed: &Hash, leaf: u32, c: u8) -> Hash {
    sha(&[&[1], seed, &leaf.to_be_bytes(), &[c]])
}

fn h32(s: &[u8]) -> Hash {
    s.try_into().expect("32-byte slice")
}

pub fn address(ps: &PubSeed, root: &Hash) -> Hash {
    sha(&[&[0x10], ps, root])
}

/// Recompute `(public seed, root, leaf)` from a signature; `None` if malformed.
pub fn root_from_sig(msg: &Hash, data: &[u8]) -> Option<(PubSeed, Hash, u32)> {
    let body = data.len().checked_sub(HEADER + LEN * 32)?;
    let height = body / 32;
    if body % 32 != 0 || height == 0 || height > usize::from(MAX_HEIGHT) {
        return None;
    }
    let leaf = u32::from_be_bytes(data[..4].try_into().expect("4 bytes"));
    if u64::from(leaf) >= 1u64 << height {
        return None;
    }
    let ps: PubSeed = data[4..HEADER].try_into().expect("16 bytes");
    let m = masks(&ps);
    let d = digits(msg);
    let sig = &data[HEADER..];
    let ends: [Hash; LEN] = std::array::from_fn(|c| walk(&ps, &m, c as u8, h32(&sig[c * 32..c * 32 + 32]), d[c], 15));
    let mut cur = compress(&ps, leaf, &ends);
    let path = &sig[LEN * 32..];
    for level in 0..height {
        let idx = leaf >> level;
        let sib = h32(&path[level * 32..level * 32 + 32]);
        let lv = (level + 1) as u8;
        cur = if idx & 1 == 0 { node(&ps, lv, idx >> 1, &cur, &sib) } else { node(&ps, lv, idx >> 1, &sib, &cur) };
    }
    Some((ps, cur, leaf))
}

/// A full Merkle tree of one-time keys derived from one seed.
pub struct XmssKey {
    seed: Hash,
    ps: PubSeed,
    masks: Masks,
    height: u8,
    levels: Vec<Vec<Hash>>,
}

impl XmssKey {
    /// Build all `2^height` leaves in parallel. `height` must be 1..=MAX_HEIGHT.
    pub fn new(seed: &Hash, height: u8) -> Self {
        let sk_seed = sha(&[&[8], seed]);
        let ps: PubSeed = sha(&[&[7], seed])[..16].try_into().expect("16 bytes");
        let m = masks(&ps);
        let leaves = par_map(1usize << height, |i| {
            let leaf = i as u32;
            let ends: [Hash; LEN] =
                std::array::from_fn(|c| walk(&ps, &m, c as u8, sk_elem(&sk_seed, leaf, c as u8), 0, 15));
            compress(&ps, leaf, &ends)
        });
        let mut levels = vec![leaves];
        for level in 1..=height {
            let prev = &levels[usize::from(level) - 1];
            let next =
                (0..prev.len() / 2).map(|i| node(&ps, level, i as u32, &prev[2 * i], &prev[2 * i + 1])).collect();
            levels.push(next);
        }
        XmssKey { seed: sk_seed, ps, masks: m, height, levels }
    }

    pub fn root(&self) -> Hash {
        self.levels[usize::from(self.height)][0]
    }

    pub fn address(&self) -> Hash {
        address(&self.ps, &self.root())
    }

    pub fn capacity(&self) -> u64 {
        1u64 << self.height
    }

    /// Sign with one-time key `leaf`. The caller must never reuse a leaf.
    pub fn sign(&self, msg: &Hash, leaf: u32) -> Vec<u8> {
        let d = digits(msg);
        let mut out = Vec::with_capacity(HEADER + (LEN + usize::from(self.height)) * 32);
        out.extend_from_slice(&leaf.to_be_bytes());
        out.extend_from_slice(&self.ps);
        for (c, &dc) in d.iter().enumerate() {
            let x = sk_elem(&self.seed, leaf, c as u8);
            out.extend_from_slice(&walk(&self.ps, &self.masks, c as u8, x, 0, dc));
        }
        for level in 0..usize::from(self.height) {
            out.extend_from_slice(&self.levels[level][(leaf as usize >> level) ^ 1]);
        }
        out
    }
}

//! Blocks, Merkle commitment to transactions, and parallel midstate-cached mining.
use crate::tx::Tx;
use crate::util::{Addr, Hash, hexhash, leading_zero_bits, sha};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Block {
    pub height: u64,
    #[serde(with = "hexhash")]
    pub prev: Hash,
    pub time: u64,
    pub bits: u32,
    #[serde(with = "hexhash")]
    pub miner: Addr,
    pub txs: Vec<Tx>,
    pub nonce: u64,
}

pub fn tx_root(txs: &[Tx]) -> Hash {
    let mut level: Vec<Hash> = txs.iter().map(Tx::id).collect();
    let count = level.len() as u64;
    while level.len() > 1 {
        level = level.chunks(2).map(|p| sha(&[&[0x30], &p[0], p.get(1).unwrap_or(&p[0])])).collect();
    }
    let root = level.first().copied().unwrap_or([0; 32]);
    sha(&[&[0x31], &count.to_be_bytes(), &root]) // count-mixed: no duplicate-tx ambiguity
}

impl Block {
    /// First 84 header bytes (everything but the nonce).
    fn prefix(&self) -> [u8; 84] {
        let body = sha(&[&self.miner, &tx_root(&self.txs)]);
        let mut p = [0u8; 84];
        p[..8].copy_from_slice(&self.height.to_be_bytes());
        p[8..40].copy_from_slice(&self.prev);
        p[40..48].copy_from_slice(&self.time.to_be_bytes());
        p[48..52].copy_from_slice(&self.bits.to_be_bytes());
        p[52..].copy_from_slice(&body);
        p
    }

    pub fn hash(&self) -> Hash {
        sha(&[&self.prefix(), &self.nonce.to_be_bytes()])
    }

    pub fn meets_target(&self) -> bool {
        leading_zero_bits(&self.hash()) >= self.bits
    }

    /// Search for a nonce on `threads` threads. The first 64 header bytes are
    /// hashed once (midstate); each attempt is a single SHA-256 compression.
    /// Returns false if `cancel` fired first.
    pub fn mine(&mut self, threads: usize, cancel: &AtomicBool) -> bool {
        let prefix = self.prefix();
        let mut mid = Sha256::new();
        mid.update(&prefix[..64]);
        let (found, result, bits) = (AtomicBool::new(false), AtomicU64::new(0), self.bits);
        let threads = threads.max(1) as u64;
        std::thread::scope(|s| {
            for k in 0..threads {
                let (mid, found, result) = (&mid, &found, &result);
                s.spawn(move || {
                    let mut n = k;
                    let mut i = 0u32;
                    loop {
                        if i & 0x0FFF == 0 && (found.load(Ordering::Relaxed) || cancel.load(Ordering::Relaxed)) {
                            return;
                        }
                        let mut h = mid.clone();
                        h.update(&prefix[64..]);
                        h.update(n.to_be_bytes());
                        let out: Hash = h.finalize().into();
                        if leading_zero_bits(&out) >= bits {
                            result.store(n, Ordering::Relaxed);
                            found.store(true, Ordering::Relaxed);
                            return;
                        }
                        n += threads;
                        i = i.wrapping_add(1);
                    }
                });
            }
        });
        let ok = found.load(Ordering::Relaxed);
        if ok {
            self.nonce = result.load(Ordering::Relaxed);
        }
        ok
    }
}

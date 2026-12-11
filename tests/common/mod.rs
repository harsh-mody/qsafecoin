#![allow(dead_code)]
use qsafecoin::block::Block;
use qsafecoin::chain::{Chain, Params};
use qsafecoin::tx::Tx;
use qsafecoin::util::Addr;
use qsafecoin::wallet::{Scheme, Wallet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

pub fn tmpfile(name: &str) -> PathBuf {
    static C: AtomicU64 = AtomicU64::new(0);
    let n = C.fetch_add(1, Ordering::Relaxed);
    PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("{}-{n}-{name}", std::process::id()))
}

/// Fast consensus parameters for tests (4-bit PoW, retarget every 4 blocks).
pub fn params() -> Params {
    Params {
        coinbase_maturity: 0,
        initial_bits: 4,
        retarget_interval: 4,
        target_spacing: 10,
        halving_interval: 3,
        max_txs: 50,
        subsidy: 1000,
        genesis_time: 100,
    }
}

/// Params where the subsidy is near u64::MAX so overflow checks are reachable.
pub fn huge_params() -> Params {
    Params { subsidy: u64::MAX - 10, halving_interval: u64::MAX, ..params() }
}

pub fn xw(i: u8) -> Wallet {
    Wallet::from_seed(Scheme::Xmss, [i; 32], 4, 0).unwrap()
}

pub fn mw(i: u8) -> Wallet {
    Wallet::from_seed(Scheme::MlDsa, [i; 32], 0, 0).unwrap()
}

pub fn try_add(chain: &mut Chain, miner: Addr, txs: Vec<Tx>, time: u64) -> (Block, qsafecoin::error::Result<()>) {
    let mut b = chain.template(miner, txs, time);
    assert!(b.mine(2, &AtomicBool::new(false)));
    (b.clone(), chain.add_block(b))
}

pub fn mine_on(chain: &mut Chain, miner: Addr, txs: Vec<Tx>, time: u64) -> Block {
    let (b, r) = try_add(chain, miner, txs, time);
    r.unwrap();
    b
}

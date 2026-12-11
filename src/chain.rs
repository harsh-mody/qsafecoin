//! Chain state, consensus rules, difficulty retargeting and fork choice.
use crate::block::Block;
use crate::error::{Error, Result};
use crate::tx::Tx;
use crate::util::{Addr, Hash, par_map};
use std::collections::HashMap;

pub const MIN_BITS: u32 = 1;
pub const MAX_BITS: u32 = 100;
/// Like Bitcoin, difficulty moves at most 4x (2 bits) per retarget.
const MAX_STEP: u32 = 2;

/// Move difficulty toward the target spacing: +1 bit per 2x too fast, -1 per 2x too slow, max 4x.
pub fn retarget(bits: u32, span: u64, expected: u64) -> u32 {
    let (mut up, mut down) = (0, 0);
    while up < MAX_STEP && span.saturating_mul(2u64 << up) <= expected {
        up += 1;
    }
    while down < MAX_STEP && span >= expected.saturating_mul(2u64 << down) {
        down += 1;
    }
    (bits + up).min(MAX_BITS).saturating_sub(down).max(MIN_BITS)
}

#[derive(Clone, Debug, PartialEq)]
pub struct Params {
    pub coinbase_maturity: u64,
    pub initial_bits: u32,
    pub retarget_interval: u64,
    pub target_spacing: u64,
    pub halving_interval: u64,
    pub max_txs: usize,
    pub subsidy: u64,
    pub genesis_time: u64,
}

impl Default for Params {
    fn default() -> Self {
        Params::fast()
    }
}

impl Params {
    /// Bitcoin's economics at laptop speed: same 21M cap and halvings, but 10 s blocks,
    /// retargeting every 20 blocks and a 6-block coinbase maturity, so you can see it work.
    pub fn fast() -> Params {
        Params {
            coinbase_maturity: 6,
            initial_bits: 20,
            retarget_interval: 20,
            target_spacing: 10,
            halving_interval: 210_000,
            max_txs: 2000,
            subsidy: 50 * 100_000_000,
            genesis_time: 0,
        }
    }

    /// Bitcoin's real schedule: 10-minute blocks, 2016-block retarget, 100-block maturity.
    pub fn btc() -> Params {
        Params {
            coinbase_maturity: 100,
            initial_bits: 32,
            retarget_interval: 2016,
            target_spacing: 600,
            max_txs: 1000,
            ..Params::fast()
        }
    }

    /// Total coins that will ever exist, in base units (subsidy halves every `halving_interval`).
    pub fn max_supply(&self) -> u64 {
        let (mut total, mut s) = (0u64, self.subsidy);
        while s > 0 {
            total = total.saturating_add(s.saturating_mul(self.halving_interval));
            s >>= 1;
        }
        total
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Account {
    pub balance: u64,
    pub nonce: u64,
    /// Lowest XMSS one-time key index this account may still sign with.
    pub leaf: u64,
}

/// One line of an address's activity, derived from the chain.
#[derive(Clone, Debug, PartialEq)]
pub struct Event {
    pub kind: &'static str,
    pub height: u64,
    pub time: u64,
    pub amount: u64,
    pub fee: u64,
    pub peer: Addr,
}

/// Copy-on-write view over the account map; commit only if the whole block is valid.
pub struct Overlay<'a> {
    base: &'a HashMap<Addr, Account>,
    pub delta: HashMap<Addr, Account>,
}

impl<'a> Overlay<'a> {
    pub fn new(base: &'a HashMap<Addr, Account>) -> Self {
        Overlay { base, delta: HashMap::new() }
    }

    pub fn get(&self, a: &Addr) -> Account {
        self.delta.get(a).or_else(|| self.base.get(a)).copied().unwrap_or_default()
    }

    pub fn credit(&mut self, to: &Addr, amount: u64) -> Result<()> {
        let mut acc = self.get(to);
        acc.balance = acc.balance.checked_add(amount).ok_or(Error::Overflow)?;
        self.delta.insert(*to, acc);
        Ok(())
    }

    /// Apply one transaction atomically; returns its fee.
    pub fn apply_tx(&mut self, tx: &Tx) -> Result<u64> {
        if tx.amount == 0 {
            return Err(Error::BadAmount);
        }
        if tx.from == tx.to {
            return Err(Error::SelfSend);
        }
        let mut s = self.get(&tx.from);
        if tx.nonce != s.nonce {
            return Err(Error::BadNonce);
        }
        if let Some(leaf) = tx.leaf() {
            if leaf < s.leaf {
                return Err(Error::KeyReuse); // a one-time key may never sign twice
            }
            s.leaf = leaf + 1;
        }
        let cost = tx.amount.checked_add(tx.fee).ok_or(Error::Overflow)?;
        s.balance = s.balance.checked_sub(cost).ok_or(Error::InsufficientFunds)?;
        let mut r = self.get(&tx.to);
        r.balance = r.balance.checked_add(tx.amount).ok_or(Error::Overflow)?;
        s.nonce += 1;
        self.delta.insert(tx.from, s);
        self.delta.insert(tx.to, r);
        Ok(tx.fee)
    }
}

pub struct Chain {
    pub params: Params,
    blocks: Vec<Block>,
    tip: Hash,
    accounts: HashMap<Addr, Account>,
    work: u128,
    /// (miner, subsidy + fees) per block height; paid out `coinbase_maturity` blocks later.
    rewards: Vec<(Addr, u64)>,
}

impl Chain {
    pub fn new(params: Params) -> Chain {
        let genesis = Block {
            height: 0,
            prev: [0; 32],
            time: params.genesis_time,
            bits: params.initial_bits,
            miner: [0; 32],
            txs: vec![],
            nonce: 0,
        };
        Chain {
            tip: genesis.hash(),
            blocks: vec![genesis],
            accounts: HashMap::new(),
            work: 0,
            rewards: vec![([0; 32], 0)],
            params,
        }
    }

    pub fn height(&self) -> u64 {
        self.blocks.len() as u64 - 1
    }

    pub fn tip_hash(&self) -> Hash {
        self.tip
    }

    pub fn tip_block(&self) -> &Block {
        &self.blocks[self.blocks.len() - 1]
    }

    pub fn work(&self) -> u128 {
        self.work
    }

    pub fn account(&self, a: &Addr) -> Account {
        self.accounts.get(a).copied().unwrap_or_default()
    }

    pub fn overlay(&self) -> Overlay<'_> {
        Overlay::new(&self.accounts)
    }

    pub fn blocks_from(&self, from: u64, limit: usize) -> &[Block] {
        let lo = usize::try_from(from).unwrap_or(usize::MAX).min(self.blocks.len());
        &self.blocks[lo..(lo + limit).min(self.blocks.len())]
    }

    pub fn all_blocks(&self) -> &[Block] {
        &self.blocks
    }

    pub fn subsidy(&self, height: u64) -> u64 {
        let halvings = u32::try_from(height / self.params.halving_interval).unwrap_or(u32::MAX);
        self.params.subsidy.checked_shr(halvings).unwrap_or(0)
    }

    /// Difficulty required of the next block.
    pub fn next_bits(&self) -> u32 {
        let height = self.blocks.len() as u64;
        let prev = self.tip_block();
        if !height.is_multiple_of(self.params.retarget_interval) {
            return prev.bits;
        }
        let first = &self.blocks[(height - self.params.retarget_interval) as usize];
        let span = prev.time.saturating_sub(first.time);
        retarget(prev.bits, span, self.params.retarget_interval * self.params.target_spacing)
    }

    /// Unmined block on top of the tip.
    pub fn template(&self, miner: Addr, txs: Vec<Tx>, now: u64) -> Block {
        Block {
            height: self.height() + 1,
            prev: self.tip,
            time: now.max(self.tip_block().time),
            bits: self.next_bits(),
            miner,
            txs,
            nonce: 0,
        }
    }

    pub fn add_block(&mut self, b: Block) -> Result<()> {
        if b.height != self.height() + 1 {
            return Err(Error::Block("bad height"));
        }
        if b.prev != self.tip {
            return Err(Error::Block("bad parent"));
        }
        if b.time < self.tip_block().time {
            return Err(Error::Block("time went backwards"));
        }
        if b.bits != self.next_bits() {
            return Err(Error::Block("bad difficulty"));
        }
        if b.txs.len() > self.params.max_txs {
            return Err(Error::Block("too many transactions"));
        }
        let hash = b.hash();
        if crate::util::leading_zero_bits(&hash) < b.bits {
            return Err(Error::Block("insufficient proof of work"));
        }
        if par_map(b.txs.len(), |i| b.txs[i].verify()).into_iter().any(|r| r.is_err()) {
            return Err(Error::BadSignature);
        }
        let mut ov = Overlay::new(&self.accounts);
        let mut fees = 0u64;
        for tx in &b.txs {
            fees = fees.checked_add(ov.apply_tx(tx)?).ok_or(Error::Overflow)?;
        }
        let reward = self.subsidy(b.height).checked_add(fees).ok_or(Error::Overflow)?;
        let due = match b.height.checked_sub(self.params.coinbase_maturity) {
            Some(0) | None => None,
            Some(d) if d == b.height => Some((b.miner, reward)), // maturity 0: pay immediately
            Some(d) => Some(self.rewards[d as usize]),
        };
        if let Some((miner, amount)) = due {
            ov.credit(&miner, amount)?;
        }
        let delta = ov.delta;
        self.accounts.extend(delta);
        self.work = self.work.saturating_add(1u128 << b.bits);
        self.tip = hash;
        self.rewards.push((b.miner, reward));
        self.blocks.push(b);
        Ok(())
    }

    /// Adopt `blocks` (starting at our genesis) if they carry strictly more work.
    /// Returns the transactions that were confirmed only on the abandoned branch, so the
    /// caller can put them back in the mempool instead of losing them.
    pub fn try_replace(&mut self, blocks: Vec<Block>) -> Result<Option<Vec<Tx>>> {
        let mut fresh = Chain::new(self.params.clone());
        if blocks.first() != Some(&fresh.blocks[0]) {
            return Err(Error::Block("genesis mismatch"));
        }
        for b in blocks.into_iter().skip(1) {
            fresh.add_block(b)?;
        }
        if fresh.work <= self.work {
            return Ok(None);
        }
        let common = self.blocks.iter().zip(&fresh.blocks).take_while(|(a, b)| a.hash() == b.hash()).count();
        let orphans = self.blocks[common..].iter().flat_map(|b| b.txs.iter().cloned()).collect();
        *self = fresh;
        Ok(Some(orphans))
    }

    /// Rewards earned by `addr` that have not matured yet (not spendable).
    pub fn immature(&self, addr: &Addr) -> u64 {
        let lo = (self.height().saturating_sub(self.params.coinbase_maturity) + 1) as usize;
        self.rewards.iter().skip(lo).filter(|(m, _)| m == addr).fold(0, |t, (_, r)| t.saturating_add(*r))
    }

    /// Newest-first confirmed activity for `addr` (payments sent/received and blocks mined).
    pub fn history(&self, addr: &Addr, limit: usize) -> Vec<Event> {
        let mut out = Vec::new();
        for b in self.blocks.iter().rev() {
            if out.len() >= limit {
                break;
            }
            let ev = |kind, amount, fee, peer| Event { kind, height: b.height, time: b.time, amount, fee, peer };
            if b.miner == *addr {
                out.push(ev("mined", self.rewards[b.height as usize].1, 0, [0; 32]));
            }
            for tx in b.txs.iter().rev() {
                if tx.from == *addr {
                    out.push(ev("sent", tx.amount, tx.fee, tx.to));
                }
                if tx.to == *addr {
                    out.push(ev("received", tx.amount, 0, tx.from));
                }
            }
        }
        out.truncate(limit);
        out
    }
}

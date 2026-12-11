//! Fee-priority mempool, indexed per sender by nonce (replace-by-fee).
use crate::chain::Chain;
use crate::error::{Error, Result};
use crate::tx::Tx;
use crate::util::Addr;
use std::collections::{BTreeMap, BinaryHeap, HashMap};

pub struct Mempool {
    by_sender: HashMap<Addr, BTreeMap<u64, Tx>>,
    count: usize,
    max: usize,
}

impl Mempool {
    pub fn new(max: usize) -> Self {
        Mempool { by_sender: HashMap::new(), count: 0, max }
    }

    pub fn len(&self) -> usize {
        self.count
    }

    pub fn is_empty(&self) -> bool {
        self.count == 0
    }

    pub fn all(&self) -> Vec<&Tx> {
        self.by_sender.values().flat_map(|m| m.values()).collect()
    }

    /// Coins already committed by `from`'s queued transactions (amount + fee).
    pub fn pending_spend(&self, from: &Addr) -> u64 {
        self.by_sender
            .get(from)
            .map_or(0, |q| q.values().fold(0, |t, x| t.saturating_add(x.amount).saturating_add(x.fee)))
    }

    /// First nonce for `from` not already queued (contiguous from `base`).
    pub fn next_nonce(&self, from: &Addr, base: u64) -> u64 {
        let mut n = base;
        while self.by_sender.get(from).is_some_and(|q| q.contains_key(&n)) {
            n += 1;
        }
        n
    }

    /// `Ok(true)` if the pool changed (new tx, or a higher-fee replacement).
    pub fn add(&mut self, tx: Tx, chain: &Chain) -> Result<bool> {
        tx.verify()?;
        if tx.amount == 0 {
            return Err(Error::BadAmount);
        }
        if tx.from == tx.to {
            return Err(Error::SelfSend); // would never be mined; fail loudly instead of queueing forever
        }
        let acc = chain.account(&tx.from);
        if tx.nonce < acc.nonce {
            return Err(Error::BadNonce);
        }
        if tx.leaf().is_some_and(|l| l < acc.leaf) {
            return Err(Error::KeyReuse);
        }
        let queue = self.by_sender.entry(tx.from).or_default();
        match queue.get(&tx.nonce) {
            Some(old) if old.fee >= tx.fee => return Ok(false),
            Some(_) => {}
            None if self.count >= self.max => return Err(Error::PoolFull),
            None => self.count += 1,
        }
        queue.insert(tx.nonce, tx);
        Ok(true)
    }

    /// Drop transactions already confirmed (nonce below the account nonce).
    pub fn prune(&mut self, chain: &Chain) {
        let mut count = 0;
        self.by_sender.retain(|from, q| {
            let n = chain.account(from).nonce;
            *q = q.split_off(&n);
            count += q.len();
            !q.is_empty()
        });
        self.count = count;
    }

    /// Highest-fee-first selection that respects per-sender nonce order and balances.
    pub fn select(&self, chain: &Chain, limit: usize) -> Vec<Tx> {
        let mut ov = chain.overlay();
        let mut heap: BinaryHeap<(u64, Addr)> = BinaryHeap::new();
        for (from, q) in &self.by_sender {
            if let Some(tx) = q.get(&chain.account(from).nonce) {
                heap.push((tx.fee, *from));
            }
        }
        let mut out = Vec::new();
        while out.len() < limit {
            let Some((_, from)) = heap.pop() else { break };
            let nonce = ov.get(&from).nonce;
            let tx = &self.by_sender[&from][&nonce];
            if ov.apply_tx(tx).is_err() {
                continue; // sender's chain of txs is stuck; skip the rest
            }
            out.push(tx.clone());
            if let Some(next) = self.by_sender[&from].get(&(nonce + 1)) {
                heap.push((next.fee, from));
            }
        }
        out
    }
}

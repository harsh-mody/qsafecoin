mod common;
use common::*;
use qsafecoin::chain::{Chain, Params, retarget};
use qsafecoin::error::Error;
use qsafecoin::mempool::Mempool;
use qsafecoin::storage::{append_block, load_chain, save_chain};
use qsafecoin::tx::Tx;
use qsafecoin::util::Addr;
use qsafecoin::wallet::Wallet;

fn pay(w: &mut Wallet, c: &Chain, to: Addr, amount: u64, fee: u64) -> Tx {
    Tx::new_signed(w, to, amount, fee, c.account(&w.address()).nonce).unwrap()
}

#[test]
fn basics_transfers_and_rewards() {
    let (mut a, mut b) = (xw(1), mw(2));
    let mut c = Chain::new(params());
    assert_eq!((c.height(), c.work()), (0, 0));
    assert_eq!(c.account(&a.address()).balance, 0);
    assert_eq!(c.tip_hash(), c.tip_block().hash());
    let g = c.tip_hash();
    mine_on(&mut c, a.address(), vec![], 110);
    assert_ne!(c.tip_hash(), g);
    assert_eq!(c.account(&a.address()).balance, 1000);
    let tx = pay(&mut a, &c, b.address(), 100, 5);
    mine_on(&mut c, b.address(), vec![tx], 120);
    assert_eq!(c.account(&a.address()).balance, 895);
    assert_eq!(c.account(&b.address()).balance, 1105); // 100 + subsidy 1000 + fee 5
    assert_eq!(c.account(&a.address()).nonce, 1);
    let back = pay(&mut b, &c, a.address(), 1, 0);
    mine_on(&mut c, a.address(), vec![back], 130); // height 3: subsidy halves to 500
    assert_eq!(c.account(&a.address()).balance, 895 + 1 + 500);
    assert!(c.work() > 0);

    assert_eq!(c.blocks_from(0, 10).len(), 4);
    assert_eq!(c.blocks_from(2, 1).len(), 1);
    assert!(c.blocks_from(99, 5).is_empty());
    assert_eq!(c.all_blocks().len(), 4);
    assert_eq!([c.subsidy(1), c.subsidy(3), c.subsidy(6)], [1000, 500, 250]);
    assert_eq!(c.subsidy(u64::MAX), 0);
    assert_eq!(c.subsidy(200), 0); // shifted past 64 bits
}

#[test]
fn rejects_invalid_blocks_without_mutating_state() {
    let (mut a, b) = (xw(1), xw(2));
    let mut c = Chain::new(Params { max_txs: 1, ..params() });
    mine_on(&mut c, a.address(), vec![], 110);
    let good = pay(&mut a, &c, b.address(), 10, 1);
    let snapshot = (c.height(), c.tip_hash(), c.account(&a.address()));

    let remine = |mut blk: qsafecoin::block::Block| {
        assert!(blk.mine(1, &std::sync::atomic::AtomicBool::new(false)));
        blk
    };
    let fresh = |c: &Chain, txs: Vec<Tx>| c.template(b.address(), txs, 120);

    let mut blk = fresh(&c, vec![good.clone()]);
    blk.height = 9;
    assert_eq!(c.add_block(remine(blk)), Err(Error::Block("bad height")));
    let mut blk = fresh(&c, vec![]);
    blk.prev = [7; 32];
    assert_eq!(c.add_block(remine(blk)), Err(Error::Block("bad parent")));
    let mut blk = fresh(&c, vec![]);
    blk.time = 1;
    assert_eq!(c.add_block(remine(blk)), Err(Error::Block("time went backwards")));
    let mut blk = fresh(&c, vec![]);
    blk.bits += 1;
    assert_eq!(c.add_block(remine(blk)), Err(Error::Block("bad difficulty")));
    let blk = fresh(&c, vec![good.clone(), good.clone()]);
    assert_eq!(c.add_block(remine(blk)), Err(Error::Block("too many transactions")));
    let mut blk = fresh(&c, vec![]);
    while blk.meets_target() {
        blk.nonce += 1;
    }
    assert_eq!(c.add_block(blk), Err(Error::Block("insufficient proof of work")));

    let mut forged = good.clone();
    forged.amount = 999;
    assert_eq!(try_add(&mut c, b.address(), vec![forged], 120).1, Err(Error::BadSignature));
    let wrong_nonce = Tx::new_signed(&mut a, b.address(), 1, 1, 5).unwrap();
    assert_eq!(try_add(&mut c, b.address(), vec![wrong_nonce], 120).1, Err(Error::BadNonce));
    let skipped = Tx::new_signed(&mut xw(1), b.address(), 5000, 1, 1).unwrap();
    assert_eq!(try_add(&mut c, b.address(), vec![skipped], 120).1, Err(Error::BadNonce));
    let mut poor = mw(9);
    let tx = Tx::new_signed(&mut poor, a.address(), 5, 1, 0).unwrap();
    assert_eq!(try_add(&mut c, b.address(), vec![tx], 120).1, Err(Error::InsufficientFunds));
    let tx = Tx::new_signed(&mut poor, a.address(), 0, 1, 0).unwrap();
    assert_eq!(try_add(&mut c, b.address(), vec![tx], 120).1, Err(Error::BadAmount));
    let me = poor.address();
    let tx = Tx::new_signed(&mut poor, me, 1, 1, 0).unwrap();
    assert_eq!(try_add(&mut c, b.address(), vec![tx], 120).1, Err(Error::SelfSend));
    assert_eq!(snapshot, (c.height(), c.tip_hash(), c.account(&a.address())));
    assert_eq!(c.account(&b.address()).balance, 0);
}

#[test]
fn overflow_guards() {
    let (mut a, mut b) = (mw(1), mw(2));
    // amount + fee overflows
    let mut c = Chain::new(huge_params());
    mine_on(&mut c, a.address(), vec![], 110);
    let tx = Tx::new_signed(&mut a, b.address(), u64::MAX, 1, 0).unwrap();
    assert_eq!(try_add(&mut c, b.address(), vec![tx], 120).1, Err(Error::Overflow));
    // recipient balance overflows
    mine_on(&mut c, b.address(), vec![], 120);
    let tx = Tx::new_signed(&mut a, b.address(), 20, 0, 0).unwrap();
    assert_eq!(try_add(&mut c, a.address(), vec![tx], 130).1, Err(Error::Overflow));
    // miner credit overflows (miner already near max)
    assert_eq!(try_add(&mut c, b.address(), vec![], 130).1, Err(Error::Overflow));
    // reward + fees overflows
    let tx = Tx::new_signed(&mut a, [9; 32], 1, 20, 0).unwrap();
    assert_eq!(try_add(&mut c, [8; 32], vec![tx], 130).1, Err(Error::Overflow));
    // fee accumulation overflows
    let t1 = Tx::new_signed(&mut a, [9; 32], 1, u64::MAX - 100, 0).unwrap();
    let t2 = Tx::new_signed(&mut b, [9; 32], 1, u64::MAX - 100, 0).unwrap();
    assert_eq!(try_add(&mut c, [8; 32], vec![t1, t2], 130).1, Err(Error::Overflow));
}

#[test]
fn difficulty_retargets() {
    assert_eq!(retarget(10, 100, 100), 10); // on target
    assert_eq!(retarget(10, 50, 100), 11); // 2x too fast
    assert_eq!(retarget(10, 25, 100), 12); // 4x too fast
    assert_eq!(retarget(10, 1, 100), 12); // clamped to 4x like Bitcoin
    assert_eq!(retarget(10, 0, 100), 12); // zero-length window
    assert_eq!(retarget(10, 200, 100), 9); // 2x too slow
    assert_eq!(retarget(10, 400, 100), 8);
    assert_eq!(retarget(10, 100_000, 100), 8); // clamped
    assert_eq!(retarget(100, 1, 100), 100); // capped at MAX_BITS
    assert_eq!(retarget(1, 1000, 100), 1); // floored at MIN_BITS
    let miner = [1; 32];
    for (step, want) in [(1u64, 6u32), (10, 4), (1000, 2)] {
        let mut c = Chain::new(params());
        for i in 1..=3 {
            mine_on(&mut c, miner, vec![], 100 + i * step);
        }
        assert_eq!(c.next_bits(), want, "step {step}");
        mine_on(&mut c, miner, vec![], 100 + 4 * step); // block 4 must satisfy the new bits
        assert_eq!(c.tip_block().bits, want);
    }
}

#[test]
fn fork_choice_by_work() {
    let (a, b) = ([1u8; 32], [2u8; 32]);
    let mut ca = Chain::new(params());
    let mut cb = Chain::new(params());
    for t in [110, 120, 130] {
        mine_on(&mut ca, a, vec![], t);
    }
    for t in [111, 121] {
        mine_on(&mut cb, b, vec![], t);
    }
    assert_eq!(cb.try_replace(ca.all_blocks().to_vec()).map(|r| r.is_some()), Ok(true));
    assert_eq!((cb.height(), cb.tip_hash(), cb.work()), (3, ca.tip_hash(), ca.work()));
    assert_eq!(cb.account(&a), ca.account(&a));
    assert_eq!(cb.account(&b).balance, 0); // old branch rolled back
    assert_eq!(ca.try_replace(ca.all_blocks().to_vec()), Ok(None)); // equal work
    let mut shorter = Chain::new(params());
    mine_on(&mut shorter, b, vec![], 111);
    assert_eq!(ca.try_replace(shorter.all_blocks().to_vec()), Ok(None));
    assert_eq!(ca.try_replace(vec![]), Err(Error::Block("genesis mismatch")));
    let mut bad = ca.all_blocks().to_vec();
    bad[0].time += 1;
    assert_eq!(ca.try_replace(bad), Err(Error::Block("genesis mismatch")));
    let mut bad = ca.all_blocks().to_vec();
    bad.swap(1, 2);
    assert!(ca.try_replace(bad).is_err());
}

#[test]
fn reorg_hands_back_orphaned_transactions() {
    let (mut a, b) = (xw(1), xw(2));
    let mut ours = Chain::new(params());
    mine_on(&mut ours, a.address(), vec![], 110);
    let mut theirs = Chain::new(params());
    theirs.try_replace(ours.all_blocks().to_vec()).unwrap();
    // we confirm a payment in block 2; the other side builds a longer branch without it
    let tx = pay(&mut a, &ours, b.address(), 40, 1);
    mine_on(&mut ours, [9; 32], vec![tx.clone()], 120);
    for t in [121, 131] {
        mine_on(&mut theirs, [8; 32], vec![], t);
    }
    assert_eq!(ours.account(&b.address()).balance, 40);
    let orphans = ours.try_replace(theirs.all_blocks().to_vec()).unwrap().expect("heavier chain wins");
    assert_eq!(orphans, vec![tx.clone()]); // not lost: the caller can re-queue it
    assert_eq!((ours.account(&b.address()).balance, ours.account(&a.address()).nonce), (0, 0));
    // and it is valid again on the new chain, so it can be mined
    let mut pool = Mempool::new(10);
    assert_eq!(pool.add(tx, &ours), Ok(true));
    assert_eq!(pool.select(&ours, 10).len(), 1);
}

#[test]
fn one_time_key_index_may_never_go_backwards() {
    let (mut a, b) = (xw(1), xw(2));
    let mut c = Chain::new(params());
    mine_on(&mut c, a.address(), vec![], 110);
    let t0 = pay(&mut a, &c, b.address(), 1, 1); // leaf 0
    assert_eq!(t0.leaf(), Some(0));
    mine_on(&mut c, b.address(), vec![t0], 120);
    assert_eq!(c.account(&a.address()).leaf, 1);
    // a stale copy of the wallet (restored from backup) signs leaf 0 again for the next nonce
    let stale = Tx::new_signed(&mut xw(1), b.address(), 1, 1, 1).unwrap();
    assert_eq!(stale.leaf(), Some(0));
    assert_eq!(try_add(&mut c, b.address(), vec![stale.clone()], 130).1, Err(Error::KeyReuse));
    assert_eq!(Mempool::new(5).add(stale, &c), Err(Error::KeyReuse));
    // the real wallet skips ahead and works; a lost tx can simply be re-signed with a fresh key
    a.skip_to(c.account(&a.address()).leaf);
    let t1 = Tx::new_signed(&mut a, b.address(), 1, 1, 1).unwrap();
    let t1_again = Tx::new_signed(&mut a, b.address(), 1, 1, 1).unwrap(); // same nonce, new leaf
    assert_eq!((t1.leaf(), t1_again.leaf()), (Some(1), Some(2)));
    mine_on(&mut c, b.address(), vec![t1_again], 130);
    assert_eq!(c.account(&a.address()).leaf, 3);
}

#[test]
fn coinbase_maturity_delays_rewards() {
    let p = Params { coinbase_maturity: 3, ..params() };
    let (a, other) = ([1u8; 32], [2u8; 32]);
    let mut c = Chain::new(p);
    for t in [110, 120] {
        mine_on(&mut c, a, vec![], t);
        assert_eq!(c.account(&a).balance, 0); // nothing spendable yet
    }
    assert_eq!(c.immature(&a), 2000);
    mine_on(&mut c, other, vec![], 130); // height 3: block 1's reward matures at height 4
    assert_eq!((c.account(&a).balance, c.immature(&a), c.immature(&other)), (0, 2000, 500)); // block 3 is a halving block in the test params
    mine_on(&mut c, other, vec![], 140); // height 4 -> block 1 pays out
    assert_eq!((c.account(&a).balance, c.immature(&a)), (1000, 1000));
    mine_on(&mut c, other, vec![], 150); // height 5 -> block 2 pays out
    assert_eq!((c.account(&a).balance, c.immature(&a)), (2000, 0));
    // a reorg that drops the block also drops its (never paid) reward: nothing to claw back
    assert_eq!(c.immature(&[9; 32]), 0);
}

#[test]
fn history_lists_sent_received_and_mined() {
    let (mut a, b) = (xw(1), xw(2));
    let mut c = Chain::new(params());
    mine_on(&mut c, a.address(), vec![], 110);
    let tx = pay(&mut a, &c, b.address(), 25, 3);
    mine_on(&mut c, b.address(), vec![tx], 120);
    let ha = c.history(&a.address(), 10);
    assert_eq!(
        ha.iter().map(|e| (e.kind, e.height, e.amount, e.fee)).collect::<Vec<_>>(),
        vec![("sent", 2, 25, 3), ("mined", 1, 1000, 0)]
    );
    assert_eq!(ha[0].peer, b.address());
    let hb = c.history(&b.address(), 10);
    assert_eq!(hb.iter().map(|e| (e.kind, e.amount)).collect::<Vec<_>>(), vec![("mined", 1003), ("received", 25)]); // reward + fee; per block, the reward comes first
    assert_eq!(c.history(&b.address(), 1).len(), 1);
    assert!(c.history(&[7; 32], 10).is_empty());
}

#[test]
fn bitcoin_like_economics() {
    use qsafecoin::chain::Params as P;
    let btc = P::btc();
    assert_eq!(
        (btc.target_spacing, btc.retarget_interval, btc.halving_interval, btc.coinbase_maturity),
        (600, 2016, 210_000, 100)
    );
    assert_eq!(btc.subsidy, 50 * 100_000_000);
    // identical to Bitcoin's real cap: 20,999,999.9769 coins
    assert_eq!(btc.max_supply(), 2_099_999_997_690_000);
    assert_eq!(P::fast().max_supply(), btc.max_supply()); // same money, faster clock
    assert_eq!(P::default(), P::fast());
    assert_eq!(Chain::new(btc).subsidy(210_000 * 33), 0); // subsidy runs out after 33 halvings
}

#[test]
fn mempool_behaviour() {
    let (mut a, mut b) = (xw(1), xw(2));
    let mut c = Chain::new(params());
    mine_on(&mut c, a.address(), vec![], 110);
    mine_on(&mut c, b.address(), vec![], 120);
    let mut pool = Mempool::new(3);
    assert!(pool.is_empty());

    let a0 = Tx::new_signed(&mut a, b.address(), 900, 5, 0).unwrap();
    let a1 = Tx::new_signed(&mut a, b.address(), 900, 6, 1).unwrap(); // unaffordable after a0
    let b0 = Tx::new_signed(&mut b, a.address(), 10, 9, 0).unwrap();
    assert_eq!(pool.add(a0.clone(), &c), Ok(true));
    assert_eq!(pool.add(a0.clone(), &c), Ok(false)); // duplicate
    assert_eq!(pool.add(a1.clone(), &c), Ok(true));
    assert_eq!(pool.add(b0.clone(), &c), Ok(true));
    assert_eq!(pool.len(), 3);
    assert_eq!(pool.all().len(), 3);
    let extra = Tx::new_signed(&mut mw(3), a.address(), 1, 1, 0).unwrap();
    assert_eq!(pool.add(extra, &c), Err(Error::PoolFull));
    let mut forged = b0.clone();
    forged.amount = 11;
    assert_eq!(pool.add(forged, &c), Err(Error::BadSignature));

    assert_eq!(pool.next_nonce(&a.address(), 0), 2);
    assert_eq!(pool.next_nonce(&[5; 32], 7), 7);

    // fee priority: b0 (9) before a0 (5); a1 is unaffordable and skipped
    let picked = pool.select(&c, 10);
    assert_eq!(picked, vec![b0.clone(), a0.clone()]);
    assert_eq!(pool.select(&c, 1), vec![b0.clone()]);

    // replace-by-fee for same (sender, nonce) keeps count
    let b0_hi = Tx::new_signed(&mut mw(2), a.address(), 10, 99, 0).unwrap();
    assert_ne!(b0_hi.from, b0.from); // different sender; sanity
    let mut pool2 = Mempool::new(10);
    let m = mw(7);
    let mut mwal = m;
    let lo = Tx::new_signed(&mut mwal, a.address(), 1, 1, 0).unwrap();
    let hi = Tx::new_signed(&mut mwal, a.address(), 1, 2, 0).unwrap();
    assert_eq!(pool2.add(lo, &c), Ok(true));
    assert_eq!(pool2.add(hi, &c), Ok(true));
    assert_eq!(pool2.len(), 1);

    // after a0 and b0 confirm, a0/b0 are pruned and a1 stays queued
    mine_on(&mut c, [9; 32], picked, 130);
    pool.prune(&c);
    assert_eq!(pool.len(), 1);
    assert_eq!(pool.add(a0, &c), Err(Error::BadNonce)); // stale
    assert!(pool.select(&c, 10).is_empty()); // a1 can't afford 900 any more
}

#[test]
fn mempool_ignores_nonce_gaps() {
    let mut a = mw(1);
    let mut c = Chain::new(params());
    mine_on(&mut c, a.address(), vec![], 110);
    let mut pool = Mempool::new(10);
    pool.add(Tx::new_signed(&mut a, [2; 32], 1, 1, 1).unwrap(), &c).unwrap();
    assert!(pool.select(&c, 10).is_empty());
    pool.add(Tx::new_signed(&mut a, [2; 32], 1, 1, 0).unwrap(), &c).unwrap();
    assert_eq!(pool.select(&c, 10).len(), 2); // contiguous chain of nonces unlocks
    assert_eq!(pool.select(&c, 0).len(), 0);
}

#[test]
fn storage_roundtrip_and_errors() {
    let path = tmpfile("chain.jsonl");
    assert_eq!(load_chain(&path, params()).unwrap().height(), 0); // missing file = empty chain
    let mut c = Chain::new(params());
    for t in [110, 120] {
        let b = mine_on(&mut c, [1; 32], vec![], t);
        append_block(&path, &b).unwrap();
    }
    let loaded = load_chain(&path, params()).unwrap();
    assert_eq!((loaded.height(), loaded.tip_hash()), (2, c.tip_hash()));

    let path2 = tmpfile("chain2.jsonl");
    save_chain(&path2, &c).unwrap();
    assert_eq!(load_chain(&path2, params()).unwrap().tip_hash(), c.tip_hash());

    std::fs::write(&path2, "garbage\n").unwrap();
    assert!(matches!(load_chain(&path2, params()), Err(Error::Json(_))));
    // valid JSON but invalid chain (wrong parent): second line duplicated
    let line = std::fs::read_to_string(&path).unwrap().lines().next().unwrap().to_string();
    std::fs::write(&path2, format!("{line}\n{line}\n")).unwrap();
    assert!(matches!(load_chain(&path2, params()), Err(Error::Block(_))));
    let bad = tmpfile("no/such/dir/x");
    assert!(append_block(&bad, c.tip_block()).is_err());
    assert!(save_chain(&bad, &c).is_err());
}

#[test]
fn mempool_rejects_transactions_that_could_never_confirm() {
    let (mut a, b) = (xw(1), xw(2));
    let c = Chain::new(params());
    let mut pool = Mempool::new(10);
    let me = a.address();
    assert_eq!(pool.add(Tx::new_signed(&mut a, me, 5, 1, 0).unwrap(), &c), Err(Error::SelfSend));
    assert_eq!(pool.add(Tx::new_signed(&mut a, b.address(), 0, 1, 0).unwrap(), &c), Err(Error::BadAmount));
    assert!(pool.is_empty());
    pool.add(Tx::new_signed(&mut a, b.address(), 5, 2, 0).unwrap(), &c).unwrap();
    pool.add(Tx::new_signed(&mut a, b.address(), 7, 3, 1).unwrap(), &c).unwrap();
    assert_eq!(pool.pending_spend(&a.address()), 17); // (5+2) + (7+3)
    assert_eq!(pool.pending_spend(&b.address()), 0);
}

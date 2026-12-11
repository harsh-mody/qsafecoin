mod common;
use common::*;
use qsafecoin::block::{Block, tx_root};
use qsafecoin::error::Error;
use qsafecoin::tx::{Signature, Tx};
use qsafecoin::util::*;
use qsafecoin::wallet::{Scheme, Wallet, mldsa_verify};
use qsafecoin::xmss::{self, XmssKey};
use std::sync::atomic::AtomicBool;

#[test]
fn hex_roundtrip_and_errors() {
    let bytes = [0u8, 1, 0xab, 0xff];
    assert_eq!(to_hex(&bytes), "0001abff");
    assert_eq!(from_hex("0001abff").unwrap(), bytes);
    assert_eq!(from_hex("0001ABFF").unwrap(), bytes);
    assert!(from_hex("abc").is_none());
    assert!(from_hex("zz").is_none());
    assert!(from_hex("0z").is_none());
    assert!(from_hex("z0").is_none());
    assert!(hash_from_hex("00").is_none());
    assert_eq!(hash_from_hex(&"11".repeat(32)), Some([0x11; 32]));
}

#[test]
fn leading_zeros() {
    assert_eq!(leading_zero_bits(&[0; 32]), 256);
    let mut h = [0u8; 32];
    h[0] = 0x80;
    assert_eq!(leading_zero_bits(&h), 0);
    h[0] = 0;
    h[1] = 0x10;
    assert_eq!(leading_zero_bits(&h), 11);
}

#[test]
fn par_map_preserves_order() {
    assert!(par_map(0, |i| i).is_empty());
    assert_eq!(par_map(1, |i| i * 2), vec![0]);
    let v = par_map(1000, |i| i * 3);
    assert_eq!(v, (0..1000).map(|i| i * 3).collect::<Vec<_>>());
}

#[test]
fn serde_hex_adapters() {
    let t = Tx::new_signed(&mut xw(1), [2; 32], 5, 1, 0).unwrap();
    let json = serde_json::to_string(&t).unwrap();
    assert_eq!(serde_json::from_str::<Tx>(&json).unwrap(), t);
    assert!(serde_json::from_str::<Tx>(&json.replace(&to_hex(&t.to), "zz")).is_err());
    assert!(serde_json::from_str::<Tx>(&json.replace(&format!("\"{}\"", to_hex(&t.to)), "5")).is_err()); // non-string
    let wrong_type = json.replacen("\"data\":\"", "\"data\":5,\"x\":\"", 1);
    assert!(serde_json::from_str::<Tx>(&wrong_type).is_err());
    let bad_sig = json.replacen("\"data\":\"", "\"data\":\"q", 1);
    assert!(serde_json::from_str::<Tx>(&bad_sig).is_err());
}

#[test]
fn xmss_sign_verify_and_tamper() {
    let key = XmssKey::new(&[7; 32], 3);
    assert_eq!(key.capacity(), 8);
    let msg = [9u8; 32];
    for leaf in [0u32, 5, 7] {
        let sig = key.sign(&msg, leaf);
        let (ps, root, l) = xmss::root_from_sig(&msg, &sig).unwrap();
        assert_eq!((root, l), (key.root(), leaf));
        assert_eq!(xmss::address(&ps, &root), key.address());
    }
    let sig = key.sign(&msg, 2);
    let other = [8u8; 32];
    assert_ne!(xmss::root_from_sig(&other, &sig).unwrap().1, key.root());
    let mut t = sig.clone();
    t[30] ^= 1;
    assert_ne!(xmss::root_from_sig(&msg, &t).unwrap().1, key.root());
    // different seeds -> different addresses
    assert_ne!(XmssKey::new(&[8; 32], 3).address(), key.address());
}

#[test]
fn xmss_rejects_malformed() {
    let key = XmssKey::new(&[7; 32], 2);
    let msg = [1u8; 32];
    let sig = key.sign(&msg, 1);
    assert!(xmss::root_from_sig(&msg, &sig[..10]).is_none()); // too short
    assert!(xmss::root_from_sig(&msg, &sig[..sig.len() - 1]).is_none()); // misaligned
    assert!(xmss::root_from_sig(&msg, &sig[..sig.len() - 64]).is_none()); // height 0
    let mut tall = sig.clone();
    tall.extend(vec![0u8; 32 * 15]); // height 17
    assert!(xmss::root_from_sig(&msg, &tall).is_none());
    let mut aliased = sig.clone();
    aliased[..4].copy_from_slice(&(1u32 + 4).to_be_bytes()); // leaf 5 >= 2^2: would alias leaf 1
    assert!(xmss::root_from_sig(&msg, &aliased).is_none());
}

#[test]
fn wallet_schemes_and_limits() {
    assert_eq!(Scheme::parse("xmss").unwrap(), Scheme::Xmss);
    assert_eq!(Scheme::parse("mldsa").unwrap(), Scheme::MlDsa);
    assert!(matches!(Scheme::parse("rsa"), Err(Error::Usage(_))));
    assert!(Wallet::from_seed(Scheme::Xmss, [1; 32], 0, 0).is_err());
    assert!(Wallet::from_seed(Scheme::Xmss, [1; 32], 17, 0).is_err());
    let r = Wallet::random(Scheme::Xmss, 2).unwrap();
    assert_ne!(r.address(), Wallet::random(Scheme::Xmss, 2).unwrap().address());
    assert_eq!(Wallet::random(Scheme::MlDsa, 0).unwrap().scheme(), Scheme::MlDsa);

    let mut w = Wallet::from_seed(Scheme::Xmss, [3; 32], 2, 0).unwrap();
    assert_eq!(w.remaining(), Some(4));
    let m = [5u8; 32];
    let leaf = |w: &mut Wallet| w.sign(&m).unwrap().leaf().unwrap();
    assert_eq!((leaf(&mut w), leaf(&mut w)), (0, 1)); // each signature burns the next key
    w.skip_to(3); // chain says keys below 3 are spent
    assert_eq!(leaf(&mut w), 3);
    w.skip_to(0); // never moves backwards
    assert_eq!(w.remaining(), Some(0));
    assert_eq!(w.sign(&m), Err(Error::WalletExhausted));
    assert_eq!(w.scheme(), Scheme::Xmss);
    let mut ml = mw(1);
    ml.skip_to(99); // no-op for stateless keys
    assert!(ml.sign(&m).is_ok());
}

#[test]
fn wallet_persistence_keeps_leaf_counter() {
    let path = tmpfile("w.json");
    let mut w = Wallet::from_seed(Scheme::Xmss, [4; 32], 3, 0).unwrap();
    w.sign(&[1; 32]).unwrap();
    w.sign(&[1; 32]).unwrap();
    w.save(&path).unwrap();
    let mut w2 = Wallet::load(&path).unwrap();
    assert_eq!(w2.address(), w.address());
    assert_eq!(w2.sign(&[2; 32]).unwrap().leaf(), Some(2)); // a restart never reuses a burned key

    let mpath = tmpfile("m.json");
    let m = mw(5);
    m.save(&mpath).unwrap();
    let m2 = Wallet::load(&mpath).unwrap();
    assert_eq!((m2.address(), m2.scheme(), m2.remaining()), (m.address(), Scheme::MlDsa, None));

    assert!(matches!(Wallet::load(&tmpfile("missing")), Err(Error::Io(_))));
    std::fs::write(&path, "not json").unwrap();
    assert!(matches!(Wallet::load(&path), Err(Error::Json(_))));
    assert!(matches!(w.save(&tmpfile("no/such/dir/w.json")), Err(Error::Io(_))));
}

#[test]
fn transactions_both_schemes() {
    for mut w in [xw(1), mw(2)] {
        let tx = Tx::new_signed(&mut w, [9; 32], 10, 2, 0).unwrap();
        tx.verify().unwrap();
        assert_eq!(tx.from, w.address());
        let mut t = tx.clone();
        t.amount += 1;
        assert_eq!(t.verify(), Err(Error::BadSignature));
        assert_ne!(t.id(), tx.id());
        let mut t = tx.clone();
        t.from = [0; 32];
        assert_eq!(t.verify(), Err(Error::BadSignature));
    }
    // the nonce is independent of the one-time key: a re-signed tx with the same nonce uses a NEW leaf
    let mut w = xw(1);
    let t1 = Tx::new_signed(&mut w, [9; 32], 10, 2, 0).unwrap();
    let t2 = Tx::new_signed(&mut w, [9; 32], 11, 2, 0).unwrap();
    assert_eq!((t1.nonce, t2.nonce, t1.leaf(), t2.leaf()), (0, 0, Some(0), Some(1)));
    // ML-DSA: no leaf at all
    let mut m = mw(2);
    let tx = Tx::new_signed(&mut m, [9; 32], 1, 1, 77).unwrap();
    assert_eq!(tx.leaf(), None);
    // a 16-key wallet runs dry after 16 signatures
    let mut small = xw(3);
    for n in 0..16 {
        Tx::new_signed(&mut small, [9; 32], 1, 1, n).unwrap();
    }
    assert_eq!(Tx::new_signed(&mut small, [9; 32], 1, 1, 16), Err(Error::WalletExhausted));
}

#[test]
fn signature_digests_and_mldsa_edge_cases() {
    let mut tx = Tx::new_signed(&mut mw(3), [1; 32], 1, 1, 0).unwrap();
    let Signature::Mldsa { pk, sig } = tx.sig.clone() else { panic!() };
    let msg = Tx::signing_digest(&tx.from, &tx.to, 1, 1, 0);
    assert_eq!(mldsa_verify(&msg, &pk, &sig), Some(tx.from));
    assert!(mldsa_verify(&msg, &pk[1..], &sig).is_none());
    assert!(mldsa_verify(&msg, &pk, &sig[1..]).is_none());
    assert!(mldsa_verify(&[0; 32], &pk, &sig).is_none());
    let d1 = tx.sig.digest();
    tx.sig = Tx::new_signed(&mut xw(3), [1; 32], 1, 1, 0).unwrap().sig;
    assert_ne!(tx.sig.digest(), d1);
    assert!(Signature::Xmss { data: vec![] }.verify(&msg).is_none());
    assert_eq!(Signature::Xmss { data: vec![0, 1] }.leaf(), None); // too short to carry a leaf
    assert_eq!(Signature::Xmss { data: vec![0, 0, 1, 0] }.leaf(), Some(256));
}

#[test]
fn merkle_root_and_mining() {
    let txs: Vec<Tx> = (0..3).map(|n| Tx::new_signed(&mut mw(1), [2; 32], 1, 1, n).unwrap()).collect();
    let empty = tx_root(&[]);
    let (r1, r2, r3) = (tx_root(&txs[..1]), tx_root(&txs[..2]), tx_root(&txs));
    assert!(empty != r1 && r1 != r2 && r2 != r3);
    // [a,b,c] must not collide with [a,b,c,c]
    let mut dup = txs.clone();
    dup.push(txs[2].clone());
    assert_ne!(tx_root(&dup), r3);

    for threads in [0, 1, 4] {
        let mut b = Block { height: 1, prev: [1; 32], time: 5, bits: 10, miner: [3; 32], txs: txs.clone(), nonce: 0 };
        assert!(b.mine(threads, &AtomicBool::new(false)));
        assert!(b.meets_target());
        let json = serde_json::to_string(&b).unwrap();
        assert_eq!(serde_json::from_str::<Block>(&json).unwrap().hash(), b.hash());
    }
    // cancellation: impossible target, cancel pre-set
    let mut hard = Block { height: 1, prev: [0; 32], time: 0, bits: 120, miner: [0; 32], txs: vec![], nonce: 0 };
    assert!(!hard.mine(2, &AtomicBool::new(true)));
    assert_eq!(hard.nonce, 0);
}

#[test]
fn error_display_and_conversions() {
    let all = [
        Error::BadSignature,
        Error::BadNonce,
        Error::BadAmount,
        Error::Overflow,
        Error::InsufficientFunds,
        Error::SelfSend,
        Error::PoolFull,
        Error::KeyReuse,
        Error::WalletExhausted,
        Error::Block("b"),
        Error::Wallet("w"),
        Error::Net("n"),
        Error::Usage("u".into()),
        Error::Io("i".into()),
        Error::Json("j".into()),
    ];
    let texts: Vec<String> = all.iter().map(|e| e.to_string()).collect();
    assert!(texts.iter().all(|t| !t.is_empty() && !t.contains("Error")), "{texts:?}"); // human text, not Debug output
    assert_eq!(&texts[3..4], ["amount overflow"]);
    assert_eq!(texts[9..], ["b", "w", "n", "u", "i/o error: i", "malformed data: j"].map(String::from));
    assert!(texts[5].contains("yourself") && texts[4].contains("insufficient"));
    let io: Error = std::io::Error::other("x").into();
    assert!(matches!(io, Error::Io(_)));
    let js: Error = serde_json::from_str::<u8>("x").unwrap_err().into();
    assert!(matches!(js, Error::Json(_)));
    let _: &dyn std::error::Error = &Error::PoolFull;
}

#[test]
fn bech32m_addresses() {
    use qsafecoin::address::*;
    // official BIP-350 vector: empty payload, hrp "a"
    assert_eq!(bech32m_decode("a1lqfn3a"), Some(("a".to_string(), vec![])));
    assert_eq!(bech32m_decode("A1LQFN3A"), Some(("a".to_string(), vec![]))); // uppercase is fine
    assert_eq!(bech32m_encode("a", &[]), "a1lqfn3a");
    assert!(bech32m_decode("a1lqfn3A").is_none()); // mixed case
    assert!(bech32m_decode("a1lqfn3b").is_none()); // bad checksum
    assert!(bech32m_decode("a1lqfn3").is_none()); // too short for a checksum
    assert!(bech32m_decode("nodivider").is_none());
    assert!(bech32m_decode("1lqfn3a").is_none()); // empty hrp
    assert!(bech32m_decode("a1lqfn3!").is_none()); // char outside the alphabet

    for seed in 0..50u8 {
        let a = sha(&[&[seed]]);
        let s = encode(&a);
        assert!(s.starts_with("qsc1") && s.len() == 62, "{s}");
        assert_eq!(decode(&s), Some(a));
        assert_eq!(parse(&s), Some(a));
        assert_eq!(parse(&to_hex(&a)), Some(a)); // raw hex still accepted
        // any single-character typo must be caught
        let mut bad = s.clone().into_bytes();
        bad[10] = if bad[10] == b'q' { b'p' } else { b'q' };
        assert!(decode(std::str::from_utf8(&bad).unwrap()).is_none());
    }
    let a = [7u8; 32];
    assert!(decode(&bech32m_encode("btc", &[0; 52])).is_none()); // wrong prefix
    assert!(decode(&bech32m_encode(HRP, &[0; 10])).is_none()); // wrong length
    assert!(decode(&bech32m_encode(HRP, &[31; 52])).is_none()); // non-zero padding bits
    assert!(parse("not an address").is_none());
    let s = encode(&a);
    assert_eq!(parse_uri(&format!("qsc:{s}")), Some((a, None)));
    assert_eq!(parse_uri(&format!("qsc:{s}?amount=1.5&x=1")), Some((a, Some("1.5".into()))));
    assert_eq!(parse_uri(&format!("  {s}  ")), Some((a, None)));
    assert!(parse_uri("qsc:garbage").is_none());
}

#[test]
fn coin_amounts() {
    assert_eq!(parse_coins("1"), Some(100_000_000));
    assert_eq!(parse_coins("1.5"), Some(150_000_000));
    assert_eq!(parse_coins(" 0.00000123 "), Some(123));
    assert_eq!(parse_coins(".5"), Some(50_000_000));
    assert_eq!(parse_coins("1."), Some(100_000_000));
    assert_eq!(parse_coins("0"), Some(0));
    assert_eq!(parse_coins("184467440737.09551615"), Some(u64::MAX));
    for bad in
        ["", ".", "-1", "1.2.3", "1e3", "abc", "0.123456789", "184467440737.09551616", "99999999999999999999", "1,5"]
    {
        assert_eq!(parse_coins(bad), None, "{bad}");
    }
    for n in [0, 1, 123, 100_000_000, 150_000_000, 2_099_999_997_690_000, u64::MAX] {
        assert_eq!(parse_coins(&format_coins(n)), Some(n), "{n}");
    }
    assert_eq!(format_coins(150_000_000), "1.5");
    assert_eq!(format_coins(5), "0.00000005");
    assert_eq!(format_coins(200_000_000), "2");
}

#[cfg(unix)]
#[test]
fn wallet_files_are_owner_only() {
    use std::os::unix::fs::PermissionsExt;
    let path = tmpfile("private.json");
    mw(1).save(&path).unwrap();
    assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
}

#[test]
fn seed_list_and_home_directory_helpers() {
    use qsafecoin::network::*;
    assert_eq!(
        parse_seeds("# comment\n\n  seed1.example:8333  \n# x\nseed2.example:8333\n"),
        ["seed1.example:8333", "seed2.example:8333"]
    );
    assert!(parse_seeds("# only comments\n").is_empty());
    assert!(builtin_seeds().iter().all(|s| s.contains(':')), "shipped seeds are HOST:PORT");
    assert_eq!(default_home(Some("/home/ann".into()), ".qsafecoin"), std::path::PathBuf::from("/home/ann/.qsafecoin"));
    assert_eq!(default_home(None, ".qsafecoin"), std::path::PathBuf::from(".qsafecoin"));
    let _ = user_home(); // depends on the environment; must not panic
}

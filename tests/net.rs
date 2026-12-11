mod common;
use common::*;
use qsafecoin::chain::{Chain, Params};
use qsafecoin::error::Error;
use qsafecoin::http::{client, route};
use qsafecoin::node::{Msg, Node, request};
use qsafecoin::storage::load_chain;
use qsafecoin::tx::Tx;
use qsafecoin::util::to_hex;
use qsafecoin::wallet::Wallet;
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

fn np() -> Params {
    Params { retarget_interval: 1000, ..params() }
}

fn offline(p: Params, w: Option<Wallet>, data: Option<PathBuf>) -> Arc<Node> {
    let wallet = w.map(|w| {
        let path = tmpfile("nw.json");
        w.save(&path).unwrap();
        (w, path)
    });
    Arc::new(Node::new(p, "127.0.0.1:1", data, wallet).unwrap())
}

struct Live {
    node: Arc<Node>,
    addr: String,
    stop: Arc<AtomicBool>,
    handle: JoinHandle<()>,
}

fn live(p: Params, w: Option<Wallet>, data: Option<PathBuf>) -> Live {
    live_cfg(p, w, data, |_| {})
}

fn live_cfg(p: Params, w: Option<Wallet>, data: Option<PathBuf>, cfg: impl FnOnce(&mut Node)) -> Live {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    let wallet = w.map(|w| {
        let path = tmpfile("lw.json");
        w.save(&path).unwrap();
        (w, path)
    });
    let mut node = Node::new(p, &addr, data, wallet).unwrap();
    cfg(&mut node);
    let node = Arc::new(node);
    let stop = Arc::new(AtomicBool::new(false));
    let (n, s) = (Arc::clone(&node), Arc::clone(&stop));
    let handle = std::thread::spawn(move || n.serve(listener, &s));
    Live { node, addr, stop, handle }
}

impl Live {
    fn shutdown(self) {
        self.stop.store(true, Ordering::Relaxed);
        let _ = TcpStream::connect(&self.addr);
        self.handle.join().unwrap();
    }
    fn get(&self, path: &str) -> Value {
        serde_json::from_str(&client(&self.addr, "GET", path, "").unwrap().1).unwrap()
    }
    fn post(&self, path: &str, body: Value) -> Value {
        serde_json::from_str(&client(&self.addr, "POST", path, &body.to_string()).unwrap().1).unwrap()
    }
}

/// One-shot mock server: answers the i-th connection with `replies[i]` verbatim.
fn mock(replies: Vec<String>) -> String {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = l.local_addr().unwrap().to_string();
    std::thread::spawn(move || {
        for r in replies {
            let (mut s, _) = l.accept().unwrap();
            let mut rd = BufReader::new(s.try_clone().unwrap());
            let mut line = String::new();
            rd.read_line(&mut line).unwrap();
            if !line.starts_with('{') {
                while rd.read_line(&mut line).unwrap() > 2 && !line.ends_with("\r\n\r\n") {}
            }
            let _ = s.write_all(r.as_bytes());
        }
    });
    addr
}

fn line(m: &Msg) -> String {
    format!("{}\n", serde_json::to_string(m).unwrap())
}

fn wait_for(what: &str, f: impl Fn() -> bool) {
    let t = Instant::now();
    while !f() {
        assert!(t.elapsed() < Duration::from_secs(20), "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn nodes_gossip_txs_and_blocks() {
    let (a_w, b_w) = (xw(1), xw(2));
    let (a_addr, b_addr) = (to_hex(&a_w.address()), to_hex(&b_w.address()));
    let a = live(np(), Some(a_w), None);
    let b = live(np(), Some(b_w), None);
    a.node.mine_one().unwrap().unwrap();
    a.node.mine_one().unwrap().unwrap();

    // B connects to A over HTTP and syncs the chain
    let r = b.post("/api/peer", json!({ "addr": a.addr }));
    assert_eq!(
        (r["added"].clone(), r["reachable"].clone(), r["synced"].clone()),
        (true.into(), true.into(), true.into())
    );
    assert_eq!(b.node.chain.lock().unwrap().height(), 2);
    assert!(!b.node.add_peer(&a.addr)); // duplicate
    assert!(!b.node.add_peer(&b.addr)); // self
    assert!(a.node.peers.lock().unwrap().contains(&b.addr)); // learned via B's Hello
    assert!(!a.node.add_peer(&b.addr));
    a.node.add_peer("127.0.0.1:1"); // dead peer: gossip must shrug it off

    // A signs a payment via the API; it gossips to B's mempool
    let r = a.post("/api/send", json!({ "to": b_addr, "amount": 100, "fee": 7 }));
    assert_eq!(r["accepted"], true);
    wait_for("tx gossip", || b.node.pool.lock().unwrap().len() == 1);
    // ...and a block carrying it gossips too
    a.node.mine_one().unwrap().unwrap();
    wait_for("block gossip", || b.get("/api/status")["height"] == 3);
    assert_eq!(b.get(&format!("/api/account/{b_addr}"))["balance"], 100);
    assert_eq!(b.node.pool.lock().unwrap().len(), 0);
    assert_eq!(a.get(&format!("/api/account/{a_addr}"))["nonce"], 1);

    // B mines on top and A (a peer of B only via A->B) learns via B's own broadcast list
    b.node.add_peer(&a.addr);
    b.node.mine_one().unwrap().unwrap();
    wait_for("reverse gossip", || a.get("/api/status")["height"] == 4);
    assert_eq!(a.get("/api/blocks?limit=2").as_array().unwrap().len(), 2);
    a.shutdown();
    b.shutdown();
}

#[test]
fn reorg_to_heavier_chain_persists() {
    let data = tmpfile("a.jsonl");
    let a = live(np(), Some(xw(1)), Some(data.clone()));
    let b = live(np(), Some(xw(2)), None);
    for _ in 0..2 {
        a.node.mine_one().unwrap().unwrap();
    }
    for _ in 0..3 {
        b.node.mine_one().unwrap().unwrap();
    }
    assert_eq!(a.node.sync_from(&b.addr), Ok(true)); // incremental fails -> full re-org
    assert_eq!(a.node.chain.lock().unwrap().tip_hash(), b.node.chain.lock().unwrap().tip_hash());
    assert_eq!(load_chain(&data, np()).unwrap().height(), 3); // rewritten atomically
    assert_eq!(a.node.sync_from(&b.addr), Ok(false)); // already in sync
    // extending incrementally appends to the file
    b.node.mine_one().unwrap().unwrap();
    assert_eq!(a.node.sync_from(&b.addr), Ok(true));
    assert_eq!(load_chain(&data, np()).unwrap().height(), 4);
    a.shutdown();
    b.shutdown();
}

#[test]
fn sync_error_paths_with_mock_peers() {
    let genesis = Chain::new(np()).all_blocks()[0].clone();
    let mut other = Chain::new(np());
    let bad = {
        let mut b = mine_on(&mut other, [1; 32], vec![], 110);
        b.prev = [7; 32];
        b
    };
    let blocks = |v: Vec<qsafecoin::block::Block>| line(&Msg::Blocks { blocks: v });
    let n = offline(np(), None, None);

    assert_eq!(n.sync_from(&mock(vec![line(&Msg::Ack)])), Err(Error::Net("unexpected reply")));
    // bad block -> full sync; peer only knows genesis -> nothing to adopt
    let m = mock(vec![blocks(vec![bad.clone()]), blocks(vec![genesis.clone()]), blocks(vec![])]);
    assert_eq!(n.sync_from(&m), Ok(false));
    // full sync gets an unexpected reply
    let m = mock(vec![blocks(vec![bad.clone()]), line(&Msg::Ack)]);
    assert_eq!(n.sync_from(&m), Err(Error::Net("unexpected reply")));
    // full sync yields a chain with the wrong genesis
    let m = mock(vec![blocks(vec![bad]), blocks(vec![])]);
    assert_eq!(n.sync_from(&m), Err(Error::Block("genesis mismatch")));
    // garbage / unreachable / unparsable peers
    assert!(matches!(request(&mock(vec!["nope\n".into()]), &Msg::Ack), Err(Error::Json(_))));
    assert!(matches!(request("127.0.0.1:1", &Msg::Ack), Err(Error::Io(_))));
    assert!(matches!(request("no-port", &Msg::Ack), Err(Error::Io(_))));
}

#[test]
fn handle_msg_variants() {
    let mut a = xw(1);
    let n = offline(np(), Some(xw(5)), None);
    assert_eq!(n.handle_msg(Msg::Hello { addr: "10.0.0.1:1".into() }), Msg::Ack);
    assert_eq!(n.peers.lock().unwrap().len(), 1);

    let mut chain = Chain::new(np());
    let b1 = mine_on(&mut chain, a.address(), vec![], 110);
    let tx = Tx::new_signed(&mut a, [3; 32], 5, 1, 0).unwrap();
    n.handle_msg(Msg::Tx { tx: tx.clone(), from: String::new() });
    assert_eq!(n.pool.lock().unwrap().len(), 1); // pool checks signature+nonce; funds are checked at selection
    n.handle_msg(Msg::Tx { tx: Tx { amount: 99, ..tx }, from: String::new() }); // bad sig ignored
    assert_eq!(n.handle_msg(Msg::Block { block: b1.clone(), from: String::new() }), Msg::Ack);
    assert_eq!(n.chain.lock().unwrap().height(), 1);
    // duplicate block: not ahead, silently ignored
    n.handle_msg(Msg::Block { block: b1.clone(), from: "127.0.0.1:1".into() });
    // a block from the future triggers a sync attempt against the sender
    let mut far = b1.clone();
    far.height = 9;
    let m = mock(vec![line(&Msg::Blocks { blocks: vec![] })]);
    n.handle_msg(Msg::Block { block: far, from: m });
    let Msg::Blocks { blocks } = n.handle_msg(Msg::GetBlocks { from: 0 }) else { panic!() };
    assert_eq!(blocks.len(), 2);
    assert_eq!(n.handle_msg(Msg::Blocks { blocks: vec![] }), Msg::Ack);
    assert_eq!(n.handle_msg(Msg::Ack), Msg::Ack);
}

#[test]
fn submit_tx_and_mining_edge_cases() {
    let mut a = xw(1);
    let n = offline(np(), None, None);
    assert_eq!(n.mine_one().unwrap_err(), Error::Wallet("node has no wallet"));
    let tx = Tx::new_signed(&mut a, [3; 32], 5, 1, 0).unwrap();
    assert_eq!(n.submit_tx(tx.clone(), ""), Ok(true));
    assert_eq!(n.submit_tx(tx.clone(), ""), Ok(false));
    assert_eq!(n.submit_tx(Tx { amount: 6, ..tx }, ""), Err(Error::BadSignature));
    n.add_peer("127.0.0.1:1");
    let tx2 = Tx::new_signed(&mut a, [3; 32], 5, 1, 1).unwrap();
    assert_eq!(n.submit_tx(tx2, ""), Ok(true)); // gossip to a dead peer is ignored
}

#[test]
fn mining_can_be_cancelled_by_a_new_tip() {
    let hard = Params { initial_bits: 60, ..np() };
    let n = offline(hard, Some(xw(1)), None);
    let (m, flag) = (Arc::clone(&n), Arc::clone(&n));
    let t = std::thread::spawn(move || m.mine_one());
    std::thread::sleep(Duration::from_millis(300));
    flag.cancel.store(true, Ordering::Relaxed);
    assert_eq!(t.join().unwrap().unwrap(), None);
}

#[test]
fn http_routes() {
    let mut w = xw(1);
    let me = to_hex(&w.address());
    let n = offline(np(), Some(Wallet::from_seed(qsafecoin::wallet::Scheme::Xmss, [1; 32], 4, 0).unwrap()), None);
    let bare = offline(np(), None, None);
    let call = |n: &Arc<Node>, m: &str, t: &str, body: Value| {
        let r = route(n, m, t, true, body.to_string().as_bytes());
        (r.status, serde_json::from_slice::<Value>(&r.body).unwrap_or(Value::Null))
    };

    let r = route(&n, "GET", "/", false, b"");
    assert_eq!((r.status, r.ctype), (200, "text/html; charset=utf-8"));
    assert!(String::from_utf8(r.body).unwrap().contains("QSafe Coin"));
    assert_eq!(route(&n, "POST", "/api/mine", false, b"{}").status, 415);
    assert_eq!(call(&n, "GET", "/nope", json!(null)).0, 404);
    assert_eq!(call(&n, "GET", "/api/send", json!(null)).0, 404);

    let s = call(&bare, "GET", "/api/status", json!(null)).1;
    assert!(s["address"].is_null() && s["balance"].is_null());
    let s = call(&n, "GET", "/api/status", json!(null)).1;
    assert_eq!(
        (s["address"].as_str().unwrap(), s["remaining_keys"].clone(), s["scheme"].clone()),
        (me.as_str(), 16.into(), "Xmss".into())
    );

    assert_eq!(call(&bare, "POST", "/api/mine", json!({})).0, 400); // no wallet
    assert_eq!(call(&bare, "POST", "/api/send", json!({"to": me, "amount": 1, "fee": 1})).0, 400);
    for _ in 0..2 {
        assert_eq!(call(&n, "POST", "/api/mine", json!({})).1["mined"], true);
    }
    assert_eq!(call(&n, "GET", "/api/blocks", json!(null)).1.as_array().unwrap().len(), 3);
    assert_eq!(call(&n, "GET", "/api/blocks?limit=1", json!(null)).1.as_array().unwrap().len(), 1);
    assert_eq!(call(&n, "GET", "/api/blocks?limit=zzz", json!(null)).1.as_array().unwrap().len(), 3);
    assert_eq!(call(&n, "GET", "/api/blocks?limit=5000", json!(null)).1.as_array().unwrap().len(), 3);

    let (code, acc) = call(&n, "GET", &format!("/api/account/{me}"), json!(null));
    assert_eq!((code, acc["balance"].clone()), (200, 2000.into()));
    assert_eq!(call(&n, "GET", "/api/account/xyz", json!(null)).0, 400);

    assert_eq!(call(&n, "POST", "/api/send", json!({"to": "bad", "amount": 1, "fee": 1})).0, 400);
    assert_eq!(call(&n, "POST", "/api/send", json!("not an object")).0, 400);
    let sent = call(&n, "POST", "/api/send", json!({"to": to_hex(&[4; 32]), "amount": 50, "fee": 2})).1;
    assert_eq!(sent["accepted"], true);
    assert_eq!(call(&n, "GET", "/api/mempool", json!(null)).1.as_array().unwrap().len(), 1);
    let second = call(&n, "POST", "/api/send", json!({"to": to_hex(&[4; 32]), "amount": 1, "fee": 1})).1;
    assert_eq!(second["accepted"], true); // next nonce accounts for the queued tx
    assert_eq!(call(&n, "GET", &format!("/api/account/{me}"), json!(null)).1["next_nonce"], 2);

    let tx = Tx::new_signed(&mut w, [6; 32], 1, 1, 9).unwrap(); // gap nonce is allowed into the pool
    assert_eq!(call(&n, "POST", "/api/tx", serde_json::to_value(&tx).unwrap()).1["accepted"], true);
    assert_eq!(call(&n, "POST", "/api/tx", serde_json::to_value(&tx).unwrap()).1["accepted"], false);
    assert_eq!(call(&n, "POST", "/api/tx", json!({"junk": 1})).0, 400);

    let r = call(&n, "POST", "/api/peer", json!({"addr": "127.0.0.1:2"})).1;
    assert_eq!(
        (r["added"].clone(), r["reachable"].clone(), r["synced"].clone()),
        (true.into(), false.into(), false.into())
    );
    assert_eq!(call(&n, "POST", "/api/peer", json!({})).0, 400);
}

#[test]
fn http_over_sockets() {
    let l = live(np(), Some(xw(1)), None);
    let (code, body) = client(&l.addr, "GET", "/", "").unwrap();
    assert_eq!(code, 200);
    assert!(body.starts_with("<!doctype html>"));
    assert_eq!(l.post("/api/mine", json!({}))["mined"], true);
    assert_eq!(client(&l.addr, "POST", "/api/tx", "{}").unwrap().0, 400);
    assert_eq!(client(&l.addr, "GET", "/nope", "").unwrap().0, 404);

    let raw = |req: &str| {
        let mut s = TcpStream::connect(&l.addr).unwrap();
        s.write_all(req.as_bytes()).unwrap();
        let mut out = String::new();
        s.read_to_string(&mut out).unwrap();
        out
    };
    assert!(
        raw("POST /api/tx HTTP/1.1\r\nContent-Type: application/json\r\nContent-Length: 99999999\r\n\r\n")
            .contains("413")
    );
    assert!(raw("\r\n\r\n").contains("404")); // empty request line
    assert!(
        raw("POST /api/mine HTTP/1.1\r\nCONTENT-LENGTH: abc\r\nContent-Type: application/json\r\n\r\n").contains("200")
    );
    assert!(raw("POST /api/mine HTTP/1.1\r\nContent-Length: 2\r\n\r\n{}").contains("415"));
    assert_eq!(raw("{not json\n"), ""); // bad p2p frame: connection just closes
    l.shutdown();
}

#[test]
fn http_client_rejects_malformed_responses() {
    assert!(matches!(client(&mock(vec!["garbage".into()]), "GET", "/", ""), Err(Error::Net("malformed response"))));
    assert!(matches!(
        client(&mock(vec!["HTTP/1.1\r\n\r\nx".into()]), "GET", "/", ""),
        Err(Error::Net("malformed status"))
    ));
    assert!(client("127.0.0.1:1", "GET", "/", "").is_err());
}

#[test]
fn node_new_with_data_file() {
    let path = tmpfile("n.jsonl");
    let mut c = Chain::new(np());
    for t in [110, 120] {
        qsafecoin::storage::append_block(&path, &mine_on(&mut c, [1; 32], vec![], t)).unwrap();
    }
    assert_eq!(offline(np(), None, Some(path.clone())).chain.lock().unwrap().height(), 2);
    std::fs::write(&path, "junk\n").unwrap();
    assert!(Node::new(np(), "x:1", Some(path), None).is_err());
}

#[test]
fn http_mine_reports_cancelled_attempts() {
    let n = offline(Params { initial_bits: 60, ..np() }, Some(xw(1)), None);
    let (m, flag) = (Arc::clone(&n), Arc::clone(&n));
    let t = std::thread::spawn(move || route(&m, "POST", "/api/mine", true, b"{}"));
    std::thread::sleep(Duration::from_millis(300));
    flag.cancel.store(true, Ordering::Relaxed);
    let r = t.join().unwrap();
    assert_eq!(serde_json::from_slice::<Value>(&r.body).unwrap(), json!({ "mined": false }));
}

#[test]
fn reorg_on_node_without_data_file() {
    let (a, b) = (live(np(), Some(xw(1)), None), live(np(), Some(xw(2)), None));
    a.node.mine_one().unwrap();
    for _ in 0..2 {
        b.node.mine_one().unwrap();
    }
    assert_eq!(a.node.sync_from(&b.addr), Ok(true));
    assert_eq!(a.node.chain.lock().unwrap().height(), 2);
    a.shutdown();
    b.shutdown();
}

#[test]
fn survives_poisoned_locks() {
    let n = offline(np(), Some(xw(1)), None);
    let (m1, m2) = (Arc::clone(&n), Arc::clone(&n));
    let _ = std::thread::spawn(move || {
        let _g = m1.peers.lock().unwrap();
        panic!("poison peers");
    })
    .join();
    let _ = std::thread::spawn(move || {
        let _g = m2.wallet.lock().unwrap();
        panic!("poison wallet");
    })
    .join();
    assert!(n.add_peer("10.0.0.9:9")); // node::lock recovers
    let r = route(&n, "GET", "/api/status", true, b"");
    assert_eq!(r.status, 200); // http::lock recovers
}

fn with_dir(dir: &std::path::Path) -> Arc<Node> {
    with_dir_params(dir, np())
}

fn with_dir_params(dir: &std::path::Path, p: Params) -> Arc<Node> {
    let mut n = Node::new(p, "127.0.0.1:1", None, None).unwrap();
    n.wallet_dir = Some(dir.to_path_buf());
    n.load_wallets().unwrap();
    Arc::new(n)
}

#[test]
fn wallet_management_api() {
    let dir = tmpfile("wallets");
    let n = with_dir(&dir);
    let call = |m: &str, t: &str, body: Value| {
        let r = route(&n, m, t, true, body.to_string().as_bytes());
        (r.status, serde_json::from_slice::<Value>(&r.body).unwrap())
    };
    // nothing yet
    assert_eq!(call("GET", "/api/wallets", json!(null)).1, json!([]));
    assert_eq!(call("POST", "/api/mine", json!({})).0, 400);
    assert_eq!(call("POST", "/api/mining", json!({ "on": true })).0, 400);
    assert_eq!(call("POST", "/api/send", json!({ "to": to_hex(&[1; 32]), "amount": 1, "fee": 1 })).0, 400);
    assert_eq!(call("GET", "/api/status", json!(null)).1["wallets"], 0);

    // create (named, sanitised, unnamed, mldsa) and reject bad input
    let (code, a) = call("POST", "/api/wallets", json!({ "name": "alice", "height": 4 }));
    assert_eq!(code, 200);
    let alice = a["address"].as_str().unwrap().to_string();
    assert!(dir.join("alice.json").exists());
    assert_eq!(call("POST", "/api/wallets", json!({ "name": "alice" })).0, 400); // name taken
    assert_eq!(call("POST", "/api/wallets", json!({ "scheme": "rsa" })).0, 400);
    assert_eq!(call("POST", "/api/wallets", json!({ "height": 0 })).0, 400);
    assert_eq!(call("POST", "/api/wallets", json!("junk")).0, 400);
    let bob = call("POST", "/api/wallets", json!({ "scheme": "mldsa", "name": "../bob!" })).1["address"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(dir.join("bob.json").exists()); // path characters stripped
    let anon = call("POST", "/api/wallets", json!({ "scheme": "mldsa", "name": "///" })).1["address"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(dir.join(format!("{}.json", &anon[..16])).exists());

    // first wallet is active; select switches the mining/payout wallet
    let list = call("GET", "/api/wallets", json!(null)).1;
    assert_eq!(list.as_array().unwrap().len(), 3);
    assert_eq!(
        (list[0]["name"].clone(), list[0]["active"].clone(), list[1]["active"].clone()),
        ("alice".into(), true.into(), false.into())
    );
    assert_eq!(call("POST", "/api/wallets/select", json!({ "address": to_hex(&[9; 32]) })).0, 400);
    assert_eq!(call("POST", "/api/wallets/select", json!({ "address": "zz" })).0, 400);
    assert_eq!(call("POST", "/api/wallets/select", json!({ "address": bob })).0, 200);
    assert_eq!(call("POST", "/api/mine", json!({})).1["mined"], true);
    let bal = |addr: &str| call("GET", &format!("/api/account/{addr}"), json!(null)).1["balance"].clone();
    assert_eq!((bal(&bob), bal(&alice)), (1000.into(), 0.into()));
    assert_eq!(call("GET", "/api/status", json!(null)).1["address"], bob);

    // send from a specific (non-active) wallet to another
    call("POST", "/api/wallets/select", json!({ "address": alice }));
    assert_eq!(call("POST", "/api/send", json!({ "from": "zz", "to": alice, "amount": 1, "fee": 1 })).0, 400);
    assert_eq!(
        call("POST", "/api/send", json!({ "from": to_hex(&[9; 32]), "to": alice, "amount": 1, "fee": 1 })).0,
        400
    );
    let r = call("POST", "/api/send", json!({ "from": bob, "to": alice, "amount": 300, "fee": 5 }));
    assert_eq!((r.0, r.1["accepted"].clone()), (200, true.into()));
    call("POST", "/api/mine", json!({})); // alice mines it (active)
    assert_eq!((bal(&bob), bal(&alice)), (695.into(), 1305.into())); // 1000-300-5 ; 300 + 1000 + 5

    // a restarted node finds the same wallets on disk, in name order, no duplicates
    let again = with_dir(&dir);
    assert_eq!(again.wallet.lock().unwrap().len(), 3);
    assert!(again.load_wallets().is_ok());
    assert_eq!(again.wallet.lock().unwrap().len(), 3);
    std::fs::write(dir.join("notes.txt"), "ignored").unwrap();
    assert_eq!(with_dir(&dir).wallet.lock().unwrap().len(), 3);
    // no wallet_dir configured: nothing to load or create
    let bare = offline(np(), None, None);
    assert!(bare.load_wallets().is_ok());
    assert_eq!(bare.create_wallet(qsafecoin::wallet::Scheme::Xmss, 4, "x"), Err(Error::Wallet("no wallet directory")));
    // a corrupt wallet file is a loud error, not silently skipped
    std::fs::write(dir.join("broken.json"), "{").unwrap();
    let mut bad = Node::new(np(), "127.0.0.1:1", None, None).unwrap();
    bad.wallet_dir = Some(dir);
    assert!(bad.load_wallets().is_err());
}

#[test]
fn mining_toggle_runs_in_background() {
    let dir = tmpfile("mwallets");
    let n = with_dir(&dir);
    n.create_wallet(qsafecoin::wallet::Scheme::Xmss, 4, "m").unwrap();
    let status = || route(&n, "GET", "/api/status", true, b"");
    let height = || serde_json::from_slice::<Value>(&status().body).unwrap()["height"].as_u64().unwrap();
    n.set_mining(true).unwrap();
    n.set_mining(true).unwrap(); // idempotent: no second miner
    assert_eq!(route(&n, "POST", "/api/mining", true, br#"{"on":true}"#).status, 200);
    assert_eq!(serde_json::from_slice::<Value>(&status().body).unwrap()["mining"], true);
    wait_for("blocks to be mined", || height() >= 3);
    assert_eq!(route(&n, "POST", "/api/mining", true, br#"{"on":false}"#).status, 200);
    wait_for("miner to stop", || {
        let h = height();
        std::thread::sleep(Duration::from_millis(150));
        h == height()
    });
    assert_eq!(serde_json::from_slice::<Value>(&status().body).unwrap()["mining"], false);
    assert_eq!(route(&n, "POST", "/api/mining", true, b"nope").status, 400);
}

#[test]
fn mining_stops_itself_when_the_miner_errors() {
    let dir = tmpfile("selfstop");
    let n = with_dir(&dir);
    n.create_wallet(qsafecoin::wallet::Scheme::MlDsa, 0, "m").unwrap();
    n.set_mining(true).unwrap();
    n.wallet.lock().unwrap().clear(); // payout wallet vanishes under the running miner
    wait_for("miner to give up", || !n.mining.load(Ordering::SeqCst));
}

fn jcall(n: &Arc<Node>, m: &str, t: &str, body: Value) -> (u16, Value) {
    let r = route(n, m, t, true, body.to_string().as_bytes());
    (r.status, serde_json::from_slice(&r.body).unwrap_or(Value::Null))
}

#[test]
fn serves_ui_and_qr_libraries() {
    let n = offline(np(), None, None);
    for (path, needle) in [("/", "<title>QSafe Coin"), ("/qrcode.js", "QR Code Generator"), ("/jsqr.js", "jsQR")] {
        let r = route(&n, "GET", path, false, b"");
        assert_eq!(r.status, 200, "{path}");
        let text = String::from_utf8(r.body).unwrap();
        assert!(text.contains(needle), "{path}");
        assert_eq!(r.ctype.starts_with("application/javascript"), path != "/");
    }
    assert_eq!(route(&n, "GET", "/missing.js", false, b"").status, 404);
    // the page must load both libraries from the node itself (no CDN, works offline)
    let page = String::from_utf8(route(&n, "GET", "/", false, b"").body).unwrap();
    assert!(page.contains(r#"src="/qrcode.js""#) && page.contains(r#"src="/jsqr.js""#) && !page.contains("https://"));
}

#[test]
fn send_refuses_what_could_never_confirm_and_accepts_bech32() {
    let dir = tmpfile("sendchecks");
    let n = with_dir(&dir);
    let alice = jcall(&n, "POST", "/api/wallets", json!({ "name": "alice", "height": 4 })).1;
    let bob = jcall(&n, "POST", "/api/wallets", json!({ "name": "bob", "scheme": "mldsa" })).1;
    let (a, b) = (alice["bech32"].as_str().unwrap().to_string(), bob["bech32"].as_str().unwrap().to_string());
    assert!(a.starts_with("qsc1") && b.starts_with("qsc1"));
    assert_eq!(jcall(&n, "POST", "/api/mine", json!({})).0, 200); // alice earns 1000
    let send = |from: &str, to: &str, amount: u64| {
        jcall(&n, "POST", "/api/send", json!({ "from": from, "to": to, "amount": amount, "fee": 1 }))
    };
    let err = |r: (u16, Value)| r.1["error"].as_str().unwrap_or("").to_string();

    assert!(err(send(&a, &a, 5)).contains("yourself")); // the silent-forever-pending case
    assert!(err(send(&a, &b, 0)).contains("greater than zero"));
    assert!(err(send(&a, &b, 5000)).contains("insufficient"));
    let before = jcall(&n, "GET", &format!("/api/account/{a}"), json!(null)).1;
    assert_eq!(before["leaf"], 0); // none of the failed attempts burned a one-time key
    assert_eq!(send(&a, &b, 600).0, 200); // addresses given in bech32 form
    assert!(err(send(&a, &b, 600)).contains("insufficient")); // 600 is already committed in the mempool
    assert_eq!(send(&a, &b, 300).0, 200);
    let acct = jcall(&n, "GET", &format!("/api/account/{a}"), json!(null)).1;
    assert_eq!((acct["next_nonce"].clone(), acct["balance"].clone()), (2.into(), 1000.into()));
    let wallets = jcall(&n, "GET", "/api/wallets", json!(null)).1;
    assert_eq!(wallets[0]["bech32"], a.as_str());
    assert_eq!(jcall(&n, "GET", "/api/status", json!(null)).1["bech32"], a.as_str());
    jcall(&n, "POST", "/api/mine", json!({}));
    let acct = jcall(&n, "GET", &format!("/api/account/{a}"), json!(null)).1;
    assert_eq!((acct["leaf"].clone(), acct["nonce"].clone()), (2.into(), 2.into())); // two keys used, both confirmed
}

#[test]
fn history_shows_pending_confirmed_and_immature() {
    let dir = tmpfile("history");
    let n = with_dir_params(&dir, Params { coinbase_maturity: 2, ..np() });
    let a = jcall(&n, "POST", "/api/wallets", json!({ "name": "alice", "scheme": "mldsa" })).1["address"]
        .as_str()
        .unwrap()
        .to_string();
    let b = jcall(&n, "POST", "/api/wallets", json!({ "name": "bob", "scheme": "mldsa" })).1["address"]
        .as_str()
        .unwrap()
        .to_string();
    for _ in 0..3 {
        jcall(&n, "POST", "/api/mine", json!({}));
    }
    let hist = |addr: &str| jcall(&n, "GET", &format!("/api/history/{addr}"), json!(null)).1;
    let h = hist(&a);
    let rows: Vec<(String, String, u64)> = h
        .as_array()
        .unwrap()
        .iter()
        .map(|x| {
            (
                x["kind"].as_str().unwrap().into(),
                x["status"].as_str().unwrap().into(),
                x["confirmations"].as_u64().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        rows,
        vec![
            ("mined".into(), "immature".into(), 1),
            ("mined".into(), "immature".into(), 2),
            ("mined".into(), "confirmed".into(), 3)
        ]
    );
    assert_eq!(jcall(&n, "GET", &format!("/api/account/{a}"), json!(null)).1["balance"], 1000); // only block 1 matured
    assert_eq!(jcall(&n, "GET", "/api/wallets", json!(null)).1[0]["pending_rewards"], 1500); // blocks 2 and 3 (block 3 is a halving block here)

    let sent = jcall(&n, "POST", "/api/send", json!({ "from": a, "to": b, "amount": 100, "fee": 1 }));
    assert_eq!(sent.0, 200);
    let (pa, pb) = (hist(&a), hist(&b));
    assert_eq!(
        (pa[0]["kind"].clone(), pa[0]["status"].clone(), pa[0]["amount"].clone(), pa[0]["height"].clone()),
        ("sent".into(), "pending".into(), 100.into(), Value::Null)
    );
    assert_eq!((pb[0]["kind"].clone(), pb[0]["status"].clone()), ("received".into(), "pending".into()));
    jcall(&n, "POST", "/api/mine", json!({}));
    let (ca, cb) = (hist(&a), hist(&b));
    let sent_row = ca.as_array().unwrap().iter().find(|x| x["kind"] == "sent").unwrap();
    assert_eq!(
        (sent_row["status"].clone(), sent_row["confirmations"].clone(), sent_row["fee"].clone()),
        ("confirmed".into(), 1.into(), 1.into())
    );
    assert_eq!(cb[0]["kind"], "received");
    assert_eq!(jcall(&n, "GET", "/api/history/zz", json!(null)).0, 400);
    let st = jcall(&n, "GET", "/api/status", json!(null)).1;
    assert_eq!((st["maturity"].clone(), st["max_supply"].clone()), (2.into(), 5982u64.into())); // 3 blocks per halving: 3 x (1000+500+...+1)
}

#[test]
fn transfer_survives_a_reorg_between_two_nodes() {
    let (a, b) = (live(np(), Some(xw(1)), None), live(np(), Some(xw(2)), None));
    let b_addr = to_hex(&b.node.active_address().unwrap());
    for _ in 0..2 {
        a.node.mine_one().unwrap().unwrap();
    }
    assert_eq!(b.node.sync_from(&a.addr), Ok(true)); // shared history, then the nodes part ways
    // A pays B and confirms it on its own branch...
    assert_eq!(a.post("/api/send", json!({ "to": b_addr, "amount": 100, "fee": 1 }))["accepted"], true);
    a.node.mine_one().unwrap().unwrap();
    assert_eq!(a.node.pool.lock().unwrap().len(), 0);
    // ...but B builds a longer branch that does not contain the payment
    for _ in 0..2 {
        b.node.mine_one().unwrap().unwrap();
    }
    assert_eq!(a.node.sync_from(&b.addr), Ok(true));
    assert_eq!(a.node.chain.lock().unwrap().height(), 4);
    assert_eq!(a.node.pool.lock().unwrap().len(), 1, "the orphaned payment must be back in the mempool, not lost");
    // and it confirms on the new chain
    a.node.mine_one().unwrap().unwrap();
    wait_for("payment to confirm", || a.node.pool.lock().unwrap().is_empty());
    let acct = a.get(&format!("/api/account/{}", to_hex(&a.node.active_address().unwrap())));
    assert_eq!(acct["nonce"], 1);
    a.shutdown();
    b.shutdown();
}

#[test]
fn external_miner_api() {
    let dir = tmpfile("tplnode");
    let n = with_dir(&dir);
    // no wallet and no ?miner=: nothing to pay the reward to
    assert_eq!(jcall(&n, "GET", "/api/template", json!(null)).0, 400);
    let addr = to_hex(&[5; 32]);
    let (code, tpl) = jcall(&n, "GET", &format!("/api/template?miner={addr}"), json!(null));
    assert_eq!((code, tpl["height"].clone(), tpl["miner"].clone()), (200, 1.into(), addr.as_str().into()));
    assert_eq!(jcall(&n, "GET", "/api/template?miner=zz", json!(null)).0, 400);
    // with a wallet, the template pays the active wallet by default
    let w = jcall(&n, "POST", "/api/wallets", json!({ "scheme": "mldsa" })).1["address"].as_str().unwrap().to_string();
    assert_eq!(jcall(&n, "GET", "/api/template", json!(null)).1["miner"], w.as_str());
    // mine the template externally and submit it
    let mut block: qsafecoin::block::Block = serde_json::from_value(tpl).unwrap();
    assert!(block.mine(2, &AtomicBool::new(false)));
    let bad = serde_json::to_value(&block).unwrap();
    let (code, ok) = jcall(&n, "POST", "/api/block", bad.clone());
    assert_eq!((code, ok["accepted"].clone(), ok["height"].clone()), (200, true.into(), 1.into()));
    assert_eq!(jcall(&n, "POST", "/api/block", bad).0, 400); // already have it / stale
    assert_eq!(jcall(&n, "POST", "/api/block", json!({ "nope": 1 })).0, 400);
    assert_eq!(jcall(&n, "GET", &format!("/api/account/{addr}"), json!(null)).1["balance"], 1000); // test chain: maturity 0
}

#[test]
fn a_node_behind_nat_stays_current_by_polling() {
    // A is reachable. B is not (it never listens): it can only make outbound connections.
    let a = live(np(), Some(xw(1)), None);
    for _ in 0..3 {
        a.node.mine_one().unwrap().unwrap();
    }
    let b = offline(np(), Some(xw(2)), None);
    b.pin_peer(&a.addr);
    let stop = Arc::new(AtomicBool::new(false));
    let syncer = {
        let (n, s) = (Arc::clone(&b), Arc::clone(&stop));
        std::thread::spawn(move || n.run_sync(&s, Duration::from_millis(30)))
    };
    wait_for("B to download A's chain", || b.chain.lock().unwrap().height() == 3);
    // a payment made at A reaches B's mempool because B polls A's pool
    let to = to_hex(&[7; 32]);
    assert_eq!(a.post("/api/send", json!({ "to": to, "amount": 5, "fee": 1 }))["accepted"], true);
    wait_for("B to receive the pending payment", || b.node_pool_len() == 1);
    // and B's own block reaches A over B's outbound connection
    b.mine_one().unwrap().unwrap();
    wait_for("A to receive B's block", || a.node.chain.lock().unwrap().height() == 4);
    assert_eq!(a.node.pool.lock().unwrap().len(), 0); // the payment was confirmed in B's block
    stop.store(true, Ordering::Relaxed);
    syncer.join().unwrap();
    a.shutdown();
}

trait PoolLen {
    fn node_pool_len(&self) -> usize;
}
impl PoolLen for Arc<Node> {
    fn node_pool_len(&self) -> usize {
        self.pool.lock().unwrap().len()
    }
}

#[test]
fn dead_peers_are_evicted_but_configured_seeds_are_kept() {
    let n = offline(np(), None, None);
    let healthy = live(np(), None, None);
    n.pin_peer("127.0.0.1:3"); // a configured seed that happens to be down
    n.add_peer("127.0.0.1:2"); // an ordinary peer that is down
    n.add_peer(&healthy.addr);
    for _ in 0..4 {
        n.broadcast(&Msg::Ack, "");
    }
    assert_eq!(n.peers.lock().unwrap().len(), 3, "not evicted before 5 consecutive failures");
    n.broadcast(&Msg::Ack, "");
    let peers = n.peers.lock().unwrap().clone();
    assert!(peers.contains(&"127.0.0.1:3".to_string()), "pinned seeds are never dropped");
    assert!(!peers.contains(&"127.0.0.1:2".to_string()), "dead ordinary peer was dropped");
    assert!(peers.contains(&healthy.addr), "a healthy peer stays (and its failure count resets on success)");
    healthy.shutdown();
}

#[test]
fn public_nodes_lock_down_admin_endpoints_and_ignore_hello() {
    let mut node = Node::new(np(), "127.0.0.1:1", None, None).unwrap();
    node.public = true;
    let n = Arc::new(node);
    // peers are only those the operator configured: a Hello cannot make us connect anywhere
    assert_eq!(n.handle_msg(Msg::Hello { addr: "10.0.0.1:1".into() }), Msg::Ack);
    assert!(n.peers.lock().unwrap().is_empty());
    for (m, path) in [
        ("GET", "/api/wallets"),
        ("POST", "/api/wallets"),
        ("POST", "/api/wallets/select"),
        ("POST", "/api/mining"),
        ("POST", "/api/mine"),
        ("POST", "/api/send"),
        ("POST", "/api/peer"),
    ] {
        let (code, body) = jcall(&n, m, path, json!({}));
        assert_eq!(code, 403, "{m} {path}");
        assert!(body["error"].as_str().unwrap().contains("public nodes"));
    }
    // everything the network and miners need still works
    assert_eq!(jcall(&n, "GET", "/api/status", json!(null)).1["public"], true);
    assert_eq!(jcall(&n, "GET", "/api/blocks", json!(null)).0, 200);
    assert_eq!(jcall(&n, "GET", &format!("/api/template?miner={}", to_hex(&[5; 32])), json!(null)).0, 200);
    assert_eq!(jcall(&n, "POST", "/api/tx", json!({})).0, 400); // reaches validation, not the lockdown
    // a private node still accepts Hello
    let private = offline(np(), None, None);
    private.handle_msg(Msg::Hello { addr: "10.0.0.1:1".into() });
    assert_eq!(private.peers.lock().unwrap().len(), 1);
}

#[test]
fn connection_cap_drops_excess_clients() {
    let l = live_cfg(np(), None, None, |n| n.max_conns = 0);
    assert!(request(&l.addr, &Msg::Ack).is_err(), "over the cap: the connection is dropped");
    l.shutdown();
    let ok = live_cfg(np(), None, None, |n| n.max_conns = 8);
    assert_eq!(request(&ok.addr, &Msg::Ack), Ok(Msg::Ack));
    ok.shutdown();
}

#[test]
fn pool_requests_and_pull_errors() {
    let mut a = xw(1);
    let n = offline(np(), None, None);
    let tx = Tx::new_signed(&mut a, [3; 32], 5, 1, 0).unwrap();
    assert_eq!(n.submit_tx(tx.clone(), ""), Ok(true));
    assert_eq!(n.handle_msg(Msg::GetPool), Msg::Pool { txs: vec![tx] });
    assert_eq!(n.handle_msg(Msg::Pool { txs: vec![] }), Msg::Ack);
    // a peer that answers GetPool with garbage is an error, not a panic
    let weird = mock(vec![line(&Msg::Blocks { blocks: vec![] }), line(&Msg::Ack)]);
    assert_eq!(n.pull(&weird), Err(Error::Net("unexpected reply")));
    let down = "127.0.0.1:1";
    assert!(n.pull(down).is_err());
}

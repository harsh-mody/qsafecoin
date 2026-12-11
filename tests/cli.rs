mod common;
use common::*;
use qsafecoin::cli::run;
use qsafecoin::http::client;
use qsafecoin::util::to_hex;
use qsafecoin::wallet::Wallet;
use serde_json::Value;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

fn cli(args: &[&str]) -> (i32, String) {
    let argv: Vec<String> = args.iter().map(|s| s.to_string()).collect();
    let mut out = Vec::new();
    let code = run(&argv, &mut out, &Arc::new(AtomicBool::new(false)));
    (code, String::from_utf8(out).unwrap())
}

/// The address printed by `wallet new` ("Address: qsc1...").
fn addr_of(out: &str) -> String {
    out.lines()
        .find_map(|l| l.strip_prefix("Address: "))
        .unwrap_or_else(|| panic!("no address in {out}"))
        .trim()
        .to_string()
}

fn s(p: &std::path::Path) -> String {
    p.to_str().unwrap().to_string()
}

#[derive(Clone, Default)]
struct Shared(Arc<Mutex<Vec<u8>>>);
impl Write for Shared {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(b);
        Ok(b.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

struct RunningNode {
    addr: String,
    stop: Arc<AtomicBool>,
    handle: std::thread::JoinHandle<i32>,
}

fn start_node(args: &[&str]) -> RunningNode {
    let argv: Vec<String> = args.iter().map(|s| s.to_string()).collect();
    let (out, stop) = (Shared::default(), Arc::new(AtomicBool::new(false)));
    let (mut o, st) = (out.clone(), Arc::clone(&stop));
    let handle = std::thread::spawn(move || run(&argv, &mut o, &st));
    let t = Instant::now();
    let addr = loop {
        let text = String::from_utf8(out.0.lock().unwrap().clone()).unwrap();
        if let Some(rest) = text.split("listening on http://").nth(1) {
            break rest.lines().next().unwrap().to_string();
        }
        assert!(t.elapsed() < Duration::from_secs(20), "node never started: {text}");
        std::thread::sleep(Duration::from_millis(10));
    };
    RunningNode { addr, stop, handle }
}

impl RunningNode {
    fn get(&self, path: &str) -> Value {
        serde_json::from_str(&client(&self.addr, "GET", path, "").unwrap().1).unwrap()
    }
    fn stop(self) -> i32 {
        self.stop.store(true, Ordering::Relaxed);
        let _ = TcpStream::connect(&self.addr);
        self.handle.join().unwrap()
    }
}

fn wait_for(what: &str, f: impl Fn() -> bool) {
    let t = Instant::now();
    while !f() {
        assert!(t.elapsed() < Duration::from_secs(30), "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn usage_errors() {
    for args in [
        &[][..],
        &["bogus"],
        &["wallet"],
        &["wallet", "frob"],
        &["wallet", "new"],
        &["wallet", "show"],
        &["balance"],
        &["send"],
        &["mine"],
    ] {
        let (code, out) = cli(args);
        assert_eq!(code, 1, "{args:?}");
        assert!(out.contains("--help"), "{args:?}");
    }
}

#[test]
fn wallet_commands() {
    let (x, m) = (tmpfile("x.json"), tmpfile("m.json"));
    let (code, created) = cli(&["wallet", "new", &s(&x), "--height", "3"]);
    let addr = addr_of(&created);
    assert!(code == 0 && addr.starts_with("qsc1") && addr.len() == 62 && created.contains("back it up"), "{created}");
    let (_, shown) = cli(&["wallet", "show", &s(&x)]);
    assert!(
        shown.contains(&addr)
            && shown.contains("hex: ")
            && shown.contains("Xmss")
            && shown.contains("one-time keys left: 8")
    );
    assert_eq!(cli(&["wallet", "new", &s(&m), "--scheme", "mldsa"]).0, 0);
    let (_, shown) = cli(&["wallet", "show", &s(&m)]);
    assert!(shown.contains("MlDsa") && !shown.contains("one-time"));
    assert!(cli(&["wallet", "new", &s(&x)]).1.contains("already exists"));
    assert!(cli(&["wallet", "new", &s(&tmpfile("y")), "--scheme", "rsa"]).1.contains("unknown scheme"));
    assert!(cli(&["wallet", "new", &s(&tmpfile("y")), "--height", "x"]).1.contains("bad --height"));
    assert!(cli(&["wallet", "new", &s(&tmpfile("y")), "--height", "0"]).1.contains("height must be"));
    assert_eq!(cli(&["wallet", "show", &s(&tmpfile("missing"))]).0, 1);
}

#[test]
fn offline_mining_and_balance_errors() {
    let (w, d) = (tmpfile("w.json"), tmpfile("d.jsonl"));
    cli(&["wallet", "new", &s(&w), "--scheme", "mldsa"]);
    let (code, out) = cli(&["mine", "--wallet", &s(&w), "--data", &s(&d), "--blocks", "2", "--bits", "4"]);
    assert_eq!(code, 0);
    assert!(out.contains("mined #1") && out.contains("mined #2"));
    let (_, out) = cli(&["mine", "--wallet", &s(&w), "--data", &s(&d), "--bits", "4"]);
    assert!(out.contains("mined #3")); // resumes from disk
    assert_eq!(cli(&["mine", "--wallet", &s(&w), "--data", &s(&d), "--bits", "5"]).0, 1); // wrong difficulty for stored chain
    assert!(
        cli(&["mine", "--wallet", &s(&w), "--data", &s(&d), "--bits", "4", "--blocks", "x"]).1.contains("bad --blocks")
    );
    assert!(cli(&["balance", "--node", "127.0.0.1:1", "ab"]).1.contains("error"));
    assert_eq!(cli(&["balance", "ab"]).0, 1); // missing --node
}

#[test]
fn chain_presets() {
    let (w, d) = (tmpfile("w.json"), tmpfile("btc.jsonl"));
    cli(&["wallet", "new", &s(&w), "--scheme", "mldsa"]);
    // --chain btc uses Bitcoin's schedule (difficulty overridden so the test is fast)
    let (code, out) = cli(&["mine", "--wallet", &s(&w), "--data", &s(&d), "--chain", "btc", "--bits", "4"]);
    assert!(code == 0 && out.contains("mined #1"), "{out}");
    // a chain saved under one rule set is refused under another, with a clear message
    let (code, out) = cli(&["mine", "--wallet", &s(&w), "--data", &s(&d), "--chain", "btc", "--bits", "5"]);
    assert!(code == 1 && out.contains("does not follow the current rules"), "{out}");
    assert!(cli(&["node", "--listen", "127.0.0.1:0", "--chain", "litecoin"]).1.contains("--chain must be fast or btc"));
}

#[test]
fn bench_runs() {
    let (code, out) = cli(&["bench"]);
    assert_eq!(code, 0);
    for k in ["xmss keygen", "xmss sign", "ml-dsa-44 verify", "mining:"] {
        assert!(out.contains(k), "{k}");
    }
}

#[test]
fn node_mines_serves_syncs_and_sends() {
    let (nw, sw, d) = (tmpfile("nw.json"), tmpfile("sw.json"), tmpfile("nd.jsonl"));
    cli(&["wallet", "new", &s(&nw), "--scheme", "mldsa"]);
    let (_, created) = cli(&["wallet", "new", &s(&sw), "--height", "3"]);
    let saddr = addr_of(&created);
    let node = start_node(&[
        "node",
        "--listen",
        "127.0.0.1:0",
        "--wallet",
        &s(&nw),
        "--data",
        &s(&d),
        "--bits",
        "4",
        "--mine",
    ]);
    wait_for("first blocks", || node.get("/api/status")["height"].as_u64().unwrap() >= 2);

    // rewards are spendable only after they mature (6 blocks); wait until the node wallet can pay
    wait_for("mature rewards", || node.get("/api/status")["balance"].as_u64().unwrap() > 5001);
    // fund the sender wallet through the node's own wallet, then spend with the CLI
    let r =
        client(&node.addr, "POST", "/api/send", &format!(r#"{{"to":"{saddr}","amount":200000000,"fee":1}}"#)).unwrap();
    assert_eq!(r.0, 200);
    wait_for("funding", || node.get(&format!("/api/account/{saddr}"))["balance"] == 200_000_000);
    // pay a plain address (amounts are in coins)
    let dest = to_hex(&[7; 32]);
    let (code, out) = cli(&[
        "send",
        "--wallet",
        &s(&sw),
        "--node",
        &node.addr,
        "--to",
        &dest,
        "--amount",
        "0.00000123",
        "--fee",
        "0.00000002",
    ]);
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("Sent 0.00000123 QSC") && out.contains("fee 0.00000002"), "{out}");
    wait_for("payment", || node.get(&format!("/api/account/{dest}"))["balance"] == 123);
    let (_, bal) = cli(&["balance", "--node", &node.addr, &dest]);
    assert!(bal.contains("balance:  0.00000123 QSC"), "{bal}");

    // pay by QR: the receiver publishes a request (with an amount) as a PNG, the sender just scans the image
    let (rw, png) = (tmpfile("rw.json"), tmpfile("request.png"));
    let (_, created) = cli(&["wallet", "new", &s(&rw), "--scheme", "mldsa"]);
    let raddr = addr_of(&created);
    let (code, shown) = cli(&["receive", "--wallet", &s(&rw), "--amount", "0.5", "--png", &s(&png)]);
    assert!(
        code == 0 && shown.contains(&format!("qsc:{raddr}?amount=0.5")) && shown.contains("Saved the QR code"),
        "{shown}"
    );
    assert!(
        shown.contains('\u{2580}') || shown.contains('\u{2584}') || shown.contains('\u{2588}'),
        "terminal QR drawn with block characters"
    );
    let (code, out) = cli(&["send", "--wallet", &s(&sw), "--node", &node.addr, "--qr", &s(&png)]); // no --amount: it comes from the QR
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("Sent 0.5 QSC") && out.contains(&raddr), "{out}");
    wait_for("QR payment", || node.get(&format!("/api/account/{raddr}"))["balance"] == 50_000_000);
    let (_, bal) = cli(&["balance", "--node", &node.addr, "--wallet", &s(&rw)]);
    assert!(bal.contains("balance:  0.5 QSC") && bal.contains("sent txs: 0"), "{bal}");
    // a payment URI works the same way as a QR
    let (code, out) =
        cli(&["send", "--wallet", &s(&sw), "--node", &node.addr, "--to", &format!("qsc:{raddr}?amount=0.1")]);
    assert_eq!(code, 0, "{out}");
    wait_for("URI payment", || node.get(&format!("/api/account/{raddr}"))["balance"] == 60_000_000);
    assert_eq!(Wallet::load(&sw).unwrap().remaining(), Some(5)); // three payments burned three one-time keys on disk

    // second node bootstraps from the first via --peer
    let peer =
        start_node(&["node", "--listen", "127.0.0.1:0", "--bits", "4", "--peer", &node.addr, "--peer", "127.0.0.1:1"]);
    wait_for("peer sync", || peer.get("/api/status")["height"].as_u64().unwrap() >= 2);
    assert_eq!(peer.stop(), 0);
    assert_eq!(node.stop(), 0);
}

#[test]
fn node_error_paths() {
    let w = tmpfile("w.json");
    cli(&["wallet", "new", &s(&w), "--scheme", "mldsa"]);
    assert!(cli(&["node", "--listen", "not-an-address"]).1.contains("HOST:PORT"));
    assert!(cli(&["node", "--listen", "127.0.0.1:notaport"]).1.contains("bad port"));
    let busy = TcpListener::bind("127.0.0.1:0").unwrap();
    let (code, out) = cli(&["node", "--listen", &busy.local_addr().unwrap().to_string()]);
    assert!(code == 1 && out.contains("Is another node already running?"), "{out}");
    assert_eq!(cli(&["node", "--listen", "127.0.0.1:0", "--wallet", &s(&tmpfile("missing"))]).0, 1);
    assert_eq!(cli(&["node", "--listen", "127.0.0.1:0", "--bits", "x"]).0, 1);
    // --mine needs a wallet to pay rewards to
    let (code, out) = cli(&["node", "--listen", "127.0.0.1:0", "--bits", "4", "--mine"]);
    assert_eq!(code, 1);
    assert!(out.contains("node has no wallet"));
    // corrupt wallets directory entry
    let dir = tmpfile("badwallets");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("x.json"), "{").unwrap();
    assert_eq!(cli(&["node", "--listen", "127.0.0.1:0", "--wallets-dir", &s(&dir)]).0, 1);
}

#[test]
fn send_error_paths() {
    let w = tmpfile("w.json");
    let (_, created) = cli(&["wallet", "new", &s(&w), "--scheme", "mldsa"]);
    let addr = addr_of(&created);
    let to = to_hex(&[1; 32]);
    let base = ["send", "--wallet", &s(&w), "--to", &to, "--amount", "1"];
    let with = |extra: &[&str]| -> (i32, String) {
        let mut a: Vec<&str> = base.to_vec();
        a.extend_from_slice(extra);
        cli(&a)
    };
    assert!(with(&["--node", "127.0.0.1:1"]).1.contains("error")); // unreachable
    assert!(cli(&["send", "--wallet", &s(&w), "--to", "zz", "--node", "x"]).1.contains("not a QSafe Coin address"));
    // node answers with an error status / body lacking next_nonce
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let node = l.local_addr().unwrap().to_string();
    std::thread::spawn(move || {
        let (mut c, _) = l.accept().unwrap();
        let mut req = Vec::new();
        let mut buf = [0u8; 256];
        while !req.ends_with(b"\r\n\r\n") {
            let n = c.read(&mut buf).unwrap();
            req.extend_from_slice(&buf[..n]);
        }
        let _ = c.write_all(b"HTTP/1.1 400 Bad Request\r\nContent-Length: 2\r\n\r\n{}");
    });
    assert!(with(&["--node", &node]).1.contains("node rejected account query"));
    assert!(addr.starts_with("qsc1"));
}

#[test]
fn ui_command_manages_everything_from_the_browser_api() {
    let home = tmpfile("uihome");
    let (dir, data) = (home.join("wallets"), home.join("chain.jsonl"));
    std::fs::create_dir_all(&home).unwrap();
    let node = start_node(&["ui", "--listen", "127.0.0.1:0", "--home", &s(&home), "--bits", "4"]); // defaults derive from --home
    let post = |path: &str, body: &str| {
        serde_json::from_str::<Value>(&client(&node.addr, "POST", path, body).unwrap().1).unwrap()
    };
    assert_eq!(node.get("/api/wallets"), serde_json::json!([]));
    let a = post("/api/wallets", r#"{"name":"alice","height":4}"#)["address"].as_str().unwrap().to_string();
    let b = post("/api/wallets", r#"{"name":"bob","scheme":"mldsa"}"#)["address"].as_str().unwrap().to_string();
    assert_eq!(post("/api/mining", r#"{"on":true}"#)["mining"], true);
    wait_for("alice to earn", || node.get(&format!("/api/account/{a}"))["balance"].as_u64().unwrap() >= 3000);
    let sent = post("/api/send", &format!(r#"{{"from":"{a}","to":"{b}","amount":1500,"fee":1}}"#));
    assert_eq!(sent["accepted"], true);
    wait_for("bob to be paid", || node.get(&format!("/api/account/{b}"))["balance"] == 1500);
    post("/api/mining", r#"{"on":false}"#);
    assert_eq!(node.stop(), 0);
    // a second launch (explicit paths this time) resumes the same wallets and chain from disk
    let again =
        start_node(&["ui", "--listen", "127.0.0.1:0", "--wallets-dir", &s(&dir), "--data", &s(&data), "--bits", "4"]);
    assert_eq!(again.get("/api/wallets").as_array().unwrap().len(), 2);
    assert!(again.get("/api/status")["height"].as_u64().unwrap() >= 3);
    assert_eq!(again.stop(), 0);
}

#[test]
fn demo_runs_connected_miners_in_one_process() {
    let home = tmpfile("demohome");
    let argv: Vec<String> = ["demo", "--nodes", "2", "--port", "0", "--home", &s(&home), "--bits", "4"]
        .iter()
        .map(|x| x.to_string())
        .collect();
    let (out, stop) = (Shared::default(), Arc::new(AtomicBool::new(false)));
    let (mut o, st) = (out.clone(), Arc::clone(&stop));
    let handle = std::thread::spawn(move || run(&argv, &mut o, &st));
    let addrs = loop {
        let text = String::from_utf8(out.0.lock().unwrap().clone()).unwrap();
        let found: Vec<String> = text
            .lines()
            .filter_map(|l| l.split("listening on http://").nth(1))
            .map(|r| r.split_whitespace().next().unwrap().to_string())
            .collect();
        if found.len() == 2 {
            break found;
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    let get = |a: &str, p: &str| serde_json::from_str::<Value>(&client(a, "GET", p, "").unwrap().1).unwrap();
    wait_for("both nodes to mine and share blocks", || {
        addrs.iter().all(|a| get(a, "/api/status")["height"].as_u64().unwrap() >= 4)
    });
    for a in &addrs {
        let ws = get(a, "/api/wallets");
        assert_eq!(ws[0]["name"], "miner");
        assert_eq!(get(a, "/api/status")["peers"].as_array().unwrap().len(), 1);
    }
    stop.store(true, Ordering::Relaxed);
    assert_eq!(handle.join().unwrap(), 0);
    assert!(home.join("node1/wallets/miner.json").exists() && home.join("node2/chain.jsonl").exists());
}

#[test]
fn demo_argument_errors_and_fixed_ports() {
    assert!(cli(&["demo", "--nodes", "0"]).1.contains("--nodes must be"));
    assert!(cli(&["demo", "--nodes", "99"]).1.contains("--nodes must be"));
    assert_eq!(cli(&["demo", "--nodes", "x"]).0, 1);
    // fixed base port: second node binds base+1; an occupied port is a clean error
    let blocker = TcpListener::bind("127.0.0.1:0").unwrap();
    let taken = blocker.local_addr().unwrap().port();
    let home = tmpfile("demofail");
    assert_eq!(cli(&["demo", "--port", &taken.to_string(), "--home", &s(&home)]).0, 1);
    // a single node on an explicit free port works, resumes its wallet, and stops on request
    let free = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    for _ in 0..2 {
        let argv: Vec<String> =
            ["demo", "--nodes", "1", "--port", &free.to_string(), "--home", &s(&home), "--bits", "4"]
                .iter()
                .map(|x| x.to_string())
                .collect();
        let (out, stop) = (Shared::default(), Arc::new(AtomicBool::new(false)));
        let (mut o, st) = (out.clone(), Arc::clone(&stop));
        let h = std::thread::spawn(move || run(&argv, &mut o, &st));
        wait_for("node 1 to start", || {
            String::from_utf8(out.0.lock().unwrap().clone()).unwrap().contains(&format!("127.0.0.1:{free}"))
        });
        stop.store(true, Ordering::Relaxed);
        assert_eq!(h.join().unwrap(), 0);
    }
}

#[test]
fn help_and_version() {
    for args in [&["--help"][..], &["-h"], &["help"], &["send", "--help"], &["wallet", "new", "-h"]] {
        let (code, out) = cli(args);
        assert!(
            code == 0
                && out.contains("USAGE:")
                && out.contains("receive")
                && out.contains("miner")
                && out.contains("start")
                && out.contains("seed"),
            "{args:?}"
        );
    }
    for flag in ["--version", "-V", "version"] {
        let (code, out) = cli(&[flag]);
        assert_eq!((code, out.trim()), (0, concat!("qsafecoin ", env!("CARGO_PKG_VERSION"))));
    }
    assert!(cli(&["frobnicate"]).1.contains("unknown command 'frobnicate'"));
    assert!(cli(&[]).1.contains("no command given"));
}

#[test]
fn receive_and_qr_errors() {
    let w = tmpfile("rw.json");
    let (_, created) = cli(&["wallet", "new", &s(&w), "--scheme", "mldsa"]);
    let addr = addr_of(&created);
    let (code, out) = cli(&["receive", "--wallet", &s(&w)]);
    assert!(code == 0 && out.contains(&format!("Request: qsc:{addr}\n")), "no amount in the request");
    assert!(cli(&["receive", "--wallet", &s(&w), "--amount", "lots"]).1.contains("bad amount 'lots'"));
    assert!(cli(&["receive", "--wallet", &s(&w), "--png", &s(&tmpfile("no/such/dir/x.png"))]).0 == 1);
    assert_eq!(cli(&["receive"]).0, 1);

    // send --qr failure modes (all happen before any key is burned)
    let base = |extra: &[&str]| {
        let mut a = vec!["send", "--wallet", &*Box::leak(s(&w).into_boxed_str()), "--node", "127.0.0.1:1"];
        a.extend_from_slice(extra);
        cli(&a)
    };
    assert!(base(&[]).1.contains("say who to pay"));
    assert!(base(&["--qr", &s(&tmpfile("missing.png"))]).1.contains("cannot read image"));
    let blank = tmpfile("blank.png");
    image::GrayImage::from_pixel(64, 64, image::Luma([255])).save(&blank).unwrap();
    assert!(base(&["--qr", &s(&blank)]).1.contains("no QR code found"));
    let text_qr = tmpfile("hello.png");
    qsafecoin::qr::save_png("hello world", &text_qr).unwrap();
    assert!(base(&["--qr", &s(&text_qr)]).1.contains("not a QSafe Coin address"));
    let payment = tmpfile("pay.png");
    qsafecoin::qr::save_png(&format!("qsc:{addr}"), &payment).unwrap();
    assert!(base(&["--qr", &s(&payment)]).1.contains("missing --amount")); // a bare address carries no amount
    assert!(base(&["--to", &addr, "--amount", "1.2.3"]).1.contains("bad amount"));
    assert!(base(&["--to", &addr, "--amount", "1", "--fee", "x"]).1.contains("bad --fee"));
    assert!(base(&["--to", &addr, "--amount", "0"]).1.contains("greater than zero"));
    assert!(base(&["--to", &addr, "--amount", "1"]).1.contains("can't send coins to yourself"));
    // a damaged QR: right structure, but data modules wiped out beyond what error correction can repair
    let damaged = tmpfile("damaged.png");
    qsafecoin::qr::save_png(&format!("qsc:{addr}?amount=1"), &damaged).unwrap();
    let mut img = image::open(&damaged).unwrap().into_luma8();
    for y in 100..img.height() - 100 {
        for x in 100..img.width() - 100 {
            img.put_pixel(x, y, image::Luma([if (x / 8 + y / 8) % 2 == 0 { 0 } else { 255 }]));
        }
    }
    img.save(&damaged).unwrap();
    assert!(
        base(&["--qr", &s(&damaged)]).1.contains("no QR code found")
            || base(&["--qr", &s(&damaged)]).1.contains("damaged")
    );
    assert!(qsafecoin::qr::terminal(&"x".repeat(5000)).is_err()); // too long for any QR
}

/// A scripted HTTP server: reply `i` is the raw response to the i-th request.
fn mock_http(replies: Vec<String>) -> String {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = l.local_addr().unwrap().to_string();
    std::thread::spawn(move || {
        for r in replies {
            let (mut c, _) = l.accept().unwrap();
            let mut req = Vec::new();
            let mut buf = [0u8; 4096];
            // read the headers, then the whole body (closing early would reset the client's connection)
            let head_end = loop {
                if let Some(i) = req.windows(4).position(|w| w == b"\r\n\r\n") {
                    break i + 4;
                }
                let n = c.read(&mut buf).unwrap();
                req.extend_from_slice(&buf[..n]);
            };
            let head = String::from_utf8_lossy(&req[..head_end]).to_ascii_lowercase();
            let len: usize =
                head.lines().find_map(|l| l.strip_prefix("content-length:")).map_or(0, |v| v.trim().parse().unwrap());
            while req.len() < head_end + len {
                let n = c.read(&mut buf).unwrap();
                req.extend_from_slice(&buf[..n]);
            }
            let _ = c.write_all(r.as_bytes());
        }
    });
    addr
}

fn http(code: &str, body: &str) -> String {
    format!("HTTP/1.1 {code}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len())
}

#[test]
fn miner_mines_for_a_running_node() {
    let (w, dir) = (tmpfile("miner.json"), tmpfile("minernode"));
    let (_, created) = cli(&["wallet", "new", &s(&w), "--scheme", "mldsa"]);
    let me = addr_of(&created);
    // a node that has no wallet of its own: all rewards must go to the external miner's address
    let node = start_node(&["node", "--listen", "127.0.0.1:0", "--bits", "4", "--data", &s(&dir)]);
    let (code, out) = cli(&["miner", "--node", &node.addr, "--wallet", &s(&w), "--blocks", "3", "--threads", "2"]);
    assert_eq!(code, 0, "{out}");
    assert_eq!(out.matches("accepted").count(), 3, "{out}");
    assert!(out.contains("Mined block #3"), "{out}");
    assert_eq!(node.get("/api/status")["height"], 3);
    let acct = node.get(&format!("/api/account/{me}"));
    assert_eq!(acct["pending_rewards"], 3 * 5_000_000_000u64); // rewards mature after 6 more blocks
    let (_, bal) = cli(&["balance", "--node", &node.addr, "--wallet", &s(&w)]);
    assert!(bal.contains("maturing: 150 QSC"), "{bal}");
    assert_eq!(node.stop(), 0);
}

#[test]
fn miner_refreshes_stale_templates_and_stops_on_request() {
    let w = tmpfile("miner2.json");
    cli(&["wallet", "new", &s(&w), "--scheme", "mldsa"]);
    // impossible difficulty (60 bits): the miner can only ever refresh its template
    let node = start_node(&["node", "--listen", "127.0.0.1:0", "--bits", "60"]);
    let argv: Vec<String> = ["miner", "--node", &node.addr, "--wallet", &s(&w), "--refresh-ms", "50", "--threads", "1"]
        .iter()
        .map(|x| x.to_string())
        .collect();
    let (out, stop) = (Shared::default(), Arc::new(AtomicBool::new(false)));
    let (mut o, st) = (out.clone(), Arc::clone(&stop));
    let handle = std::thread::spawn(move || run(&argv, &mut o, &st));
    wait_for("a template refresh", || {
        String::from_utf8(out.0.lock().unwrap().clone()).unwrap().contains("Refreshing the block template")
    });
    stop.store(true, Ordering::Relaxed);
    assert_eq!(handle.join().unwrap(), 0);
    assert_eq!(node.stop(), 0);
}

#[test]
fn miner_reports_rejections_and_node_errors() {
    let w = tmpfile("miner3.json");
    cli(&["wallet", "new", &s(&w), "--scheme", "mldsa"]);
    // a real template (4 bits) from a real node, but the "node" then rejects the submitted block
    let real = start_node(&["node", "--listen", "127.0.0.1:0", "--bits", "4"]);
    let me = qsafecoin::address::parse(&addr_of(&cli(&["wallet", "show", &s(&w)]).1.replace("address: ", "Address: ")))
        .unwrap();
    let template = client(&real.addr, "GET", &format!("/api/template?miner={}", to_hex(&me)), "").unwrap().1;
    let fake = mock_http(vec![http("200 OK", &template), http("400 Bad Request", r#"{"error":"stale"}"#)]);
    let (code, out) = cli(&["miner", "--node", &fake, "--wallet", &s(&w), "--blocks", "1", "--threads", "1"]);
    assert_eq!(code, 1, "after the rejection it asks for a new template and the scripted node is gone: {out}");
    assert!(out.contains("was rejected") && out.contains("stale"), "{out}");
    // a node that refuses to hand out templates
    let grumpy = mock_http(vec![http("500 Internal Server Error", "{}")]);
    assert!(
        cli(&["miner", "--node", &grumpy, "--wallet", &s(&w), "--blocks", "1"])
            .1
            .contains("would not give a block template")
    );
    assert!(cli(&["miner", "--node", "127.0.0.1:1", "--wallet", &s(&w)]).1.contains("i/o error"));
    assert_eq!(real.stop(), 0);
}

#[test]
fn send_and_balance_refusals() {
    let (w, other) = (tmpfile("poor.json"), tmpfile("other.json"));
    cli(&["wallet", "new", &s(&w), "--scheme", "mldsa"]);
    let to = addr_of(&cli(&["wallet", "new", &s(&other), "--scheme", "mldsa"]).1);
    // a real node, but this wallet owns nothing: refused locally, before any key is burned
    let node = start_node(&["node", "--listen", "127.0.0.1:0", "--bits", "4"]);
    let (code, out) = cli(&["send", "--wallet", &s(&w), "--node", &node.addr, "--to", &to, "--amount", "1"]);
    assert!(code == 1 && out.contains("insufficient funds"), "{out}");
    assert!(cli(&["balance", "--node", &node.addr]).1.contains("give an ADDRESS or --wallet FILE"));
    assert_eq!(node.stop(), 0);
    // funds are fine as far as the wallet can tell, but the node still says no
    let rich = r#"{"balance":99999999999,"nonce":0,"next_nonce":0,"leaf":0,"pending_rewards":0}"#;
    let fake = mock_http(vec![http("200 OK", rich), http("400 Bad Request", r#"{"error":"mempool is full"}"#)]);
    let (code, out) = cli(&["send", "--wallet", &s(&w), "--node", &fake, "--to", &to, "--amount", "1"]);
    assert!(code == 1 && out.contains("the node refused the payment") && out.contains("mempool is full"), "{out}");
}

#[test]
fn scan_shows_what_a_qr_contains_without_paying() {
    let w = tmpfile("scanw.json");
    let addr = addr_of(&cli(&["wallet", "new", &s(&w), "--scheme", "mldsa"]).1);
    let (with_amount, bare, other) = (tmpfile("a.png"), tmpfile("b.png"), tmpfile("c.png"));
    qsafecoin::qr::save_png(&format!("qsc:{addr}?amount=2.5"), &with_amount).unwrap();
    qsafecoin::qr::save_png(&format!("qsc:{addr}"), &bare).unwrap();
    qsafecoin::qr::save_png("https://example.com/not-a-coin", &other).unwrap();
    let (code, out) = cli(&["scan", &s(&with_amount)]);
    assert!(code == 0 && out.contains(&addr) && out.contains("2.5 QSC"), "{out}");
    assert!(cli(&["scan", &s(&bare)]).1.contains("the payer chooses"));
    assert!(cli(&["scan", &s(&other)]).1.contains("not a QSafe Coin address"));
    assert!(cli(&["scan"]).1.contains("missing an image file"));
    assert!(cli(&["scan", &s(&tmpfile("nope.png"))]).1.contains("cannot read image"));
}

#[test]
fn start_creates_a_wallet_mines_and_resumes() {
    let home = tmpfile("starthome");
    let args = |extra: &[&str]| {
        let mut a = vec![
            "start",
            "--listen",
            "127.0.0.1:0",
            "--home",
            &*Box::leak(s(&home).into_boxed_str()),
            "--bits",
            "4",
            "--wallet-height",
            "4",
            "--no-seeds",
        ];
        a.extend_from_slice(extra);
        a.iter().map(|x| x.to_string()).collect::<Vec<_>>()
    };
    let launch = |argv: Vec<String>| {
        let (out, stop) = (Shared::default(), Arc::new(AtomicBool::new(false)));
        let (mut o, st) = (out.clone(), Arc::clone(&stop));
        let handle = std::thread::spawn(move || run(&argv, &mut o, &st));
        let t = Instant::now();
        let addr = loop {
            let text = String::from_utf8(out.0.lock().unwrap().clone()).unwrap();
            if let Some(rest) = text.split("listening on http://").nth(1) {
                break rest.lines().next().unwrap().to_string();
            }
            assert!(t.elapsed() < Duration::from_secs(20), "never started: {text}");
            std::thread::sleep(Duration::from_millis(10));
        };
        (RunningNode { addr, stop, handle }, out)
    };
    // first run: no wallet exists, so one is created, and mining starts by itself
    let (node, out) = launch(args(&[]));
    wait_for("blocks", || node.get("/api/status")["height"].as_u64().unwrap() >= 3);
    let wallets = node.get("/api/wallets");
    assert_eq!((wallets.as_array().unwrap().len(), wallets[0]["name"].clone()), (1, "miner".into()));
    assert_eq!(node.get("/api/status")["mining"], true);
    let first = wallets[0]["bech32"].as_str().unwrap().to_string();
    let text = String::from_utf8(out.0.lock().unwrap().clone()).unwrap();
    assert!(text.contains(&first) && text.contains("mining: on") && text.contains("no peers configured"), "{text}");
    assert_eq!(node.stop(), 0);
    // second run: same wallet, same chain, and --no-mine is honoured
    let (node, _) = launch(args(&["--no-mine"]));
    assert_eq!(node.get("/api/wallets")[0]["bech32"], first.as_str());
    assert!(node.get("/api/status")["height"].as_u64().unwrap() >= 3);
    assert_eq!(node.get("/api/status")["mining"], false);
    assert_eq!(node.stop(), 0);
}

#[test]
fn start_follows_a_public_seed_and_the_seed_stays_locked_down() {
    let (seed_home, miner_home, late_home) = (tmpfile("seedhome"), tmpfile("minerhome"), tmpfile("latehome"));
    // a public seed: no wallet, no mining, admin endpoints closed
    let seed = start_node(&["seed", "--listen", "127.0.0.1:0", "--home", &s(&seed_home), "--bits", "4"]);
    assert_eq!(client(&seed.addr, "GET", "/api/wallets", "").unwrap().0, 403);
    assert_eq!(client(&seed.addr, "POST", "/api/mine", "{}").unwrap().0, 403);
    assert_eq!(seed.get("/api/status")["public"], true);
    // a home-router miner: it is never connected to, yet its blocks reach the seed (outbound push)
    let miner = start_node(&[
        "start",
        "--listen",
        "127.0.0.1:0",
        "--home",
        &s(&miner_home),
        "--bits",
        "4",
        "--wallet-height",
        "4",
        "--no-seeds",
        "--seed",
        &seed.addr,
        "--sync-ms",
        "50",
        "--advertise",
        "127.0.0.1:9",
    ]);
    wait_for("the seed to learn the miner's blocks", || seed.get("/api/status")["height"].as_u64().unwrap() >= 3);
    // a newcomer joins through the seed and downloads the chain
    let late = start_node(&[
        "start",
        "--listen",
        "127.0.0.1:0",
        "--home",
        &s(&late_home),
        "--bits",
        "4",
        "--wallet-height",
        "4",
        "--no-seeds",
        "--no-mine",
        "--seed",
        &seed.addr,
        "--sync-ms",
        "50",
    ]);
    wait_for("the newcomer to sync", || late.get("/api/status")["height"].as_u64().unwrap() >= 3);
    assert_eq!(late.get("/api/status")["mining"], false);
    assert_eq!(late.stop(), 0);
    assert_eq!(miner.stop(), 0);
    assert_eq!(seed.stop(), 0);
}

#[test]
fn node_flag_defaults_to_the_local_node() {
    // no --node given: it talks to 127.0.0.1:8333, so the answer depends on whether a node runs there;
    // either way the command must finish with a clear message rather than panic
    let w = tmpfile("dflt.json");
    cli(&["wallet", "new", &s(&w), "--scheme", "mldsa"]);
    let (code, out) = cli(&["balance", "--wallet", &s(&w)]);
    assert!((code == 0 && out.contains("balance:")) || (code == 1 && out.contains("error")), "{out}");
}

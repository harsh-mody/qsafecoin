//! Command-line interface. `run` is pure over (args, output, stop flag) so it is testable.
use crate::address;
use crate::block::Block;
use crate::chain::{Chain, Params};
use crate::error::{Error, Result};
use crate::http::client;
use crate::network;
use crate::node::{Msg, Node, now_secs, request};
use crate::qr;
use crate::storage;
use crate::tx::Tx;
use crate::util::{Addr, format_coins, parse_coins, to_hex};
use crate::wallet::{Scheme, Wallet};
use std::collections::HashMap;
use std::io::Write;
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

pub const HELP: &str = "QSafe Coin: a post-quantum, Bitcoin-style cryptocurrency (hash-based XMSS / ML-DSA signatures)

USAGE:
    qsafecoin <COMMAND> [OPTIONS]

JOIN THE NETWORK (start here):
    start     [--home ~/.qsafecoin] [--no-mine] [--seed HOST:PORT]...
                                                              one command: join the network, create a wallet, start mining,
                                                              and open the web wallet at http://127.0.0.1:8333
    seed      [--listen 0.0.0.0:8333] [--home DIR] [--seed HOST:PORT]...
                                                              run a PUBLIC node that others connect to (see https://harsh-mody.github.io/qsafecoin/run-a-seed.html)

TRY IT LOCALLY:
    demo      [--nodes 2] [--port 8333] [--home demo]    two connected miner nodes with web UIs, in ONE terminal
    ui        [--listen 127.0.0.1:8333] [--home DIR]     one node + web UI: create wallets, mine and send in the browser

WALLETS & PAYMENTS:
    wallet new <FILE> [--scheme xmss|mldsa] [--height 6]     create a wallet (the file holds your secret seed: back it up!)
    wallet show <FILE>                                        print a wallet's address and remaining one-time keys
    receive   --wallet FILE [--amount COINS] [--png FILE]     show a payment-request QR code (and optionally save it)
    send      --wallet FILE --node HOST:PORT (--to ADDRESS|URI | --qr IMAGE) [--amount COINS] [--fee COINS]
                                                              pay an address, a qsc: payment URI, or a scanned QR image
    scan      <IMAGE>                                         read a QR image and show the payment request inside (pays nothing)
    balance   --node HOST:PORT (ADDRESS | --wallet FILE)     show balance and pending mining rewards

MINING:
    miner     --node HOST:PORT --wallet FILE [--blocks N] [--threads N] [--refresh-ms 10000]
                                                              mine for a running node; rewards go to your wallet
    mine      --wallet FILE --data FILE [--blocks N]          solo-mine on a local chain file (offline)

RUN A NODE:
    node      [--listen 127.0.0.1:8333] [--wallet FILE] [--wallets-dir DIR] [--data FILE] [--peer HOST:PORT]... [--mine]
              [--advertise HOST:PORT] [--public] [--sync-ms 3000]

OTHER:
    bench                                                     time signing, verifying and mining on this machine
    help, --help, -h                                          show this help
    version, --version, -V                                    show the version

--node defaults to 127.0.0.1:8333 (the node `start` runs), so `qsafecoin send ...` and `qsafecoin miner ...` need no extra flags.
Nodes behind a home router work too: they only make outbound connections and poll their seeds for new blocks and payments.

COMMON OPTIONS:
    --chain fast|btc    fast (default): 10 s blocks for experiments; btc: Bitcoin's 10-minute / 2016-block schedule
    --bits N            override the starting difficulty (leading zero bits of the block hash)

Amounts are in coins (QSC) with up to 8 decimals, e.g. 1.5 or 0.00000123.
Examples:
    qsafecoin wallet new alice.json
    qsafecoin receive --wallet alice.json --amount 2.5 --png alice-qr.png
    qsafecoin send --wallet bob.json --node 127.0.0.1:8333 --qr alice-qr.png
";

struct Args {
    flags: HashMap<String, Vec<String>>,
    pos: Vec<String>,
}

impl Args {
    fn parse(raw: &[String]) -> Args {
        let (mut flags, mut pos) = (HashMap::<String, Vec<String>>::new(), Vec::new());
        let mut it = raw.iter().peekable();
        while let Some(a) = it.next() {
            match a.strip_prefix("--") {
                // boolean flag if no value follows
                Some(k) if it.peek().is_none_or(|n| n.starts_with("--")) => {
                    flags.entry(k.into()).or_default().push(String::new());
                }
                Some(k) => {
                    let v = it.next().expect("peeked");
                    flags.entry(k.into()).or_default().push(v.clone());
                }
                None => pos.push(a.clone()),
            }
        }
        Args { flags, pos }
    }

    fn default(&mut self, k: &str, v: &str) {
        self.flags.entry(k.into()).or_insert_with(|| vec![v.into()]);
    }

    fn opt(&self, k: &str) -> Option<&str> {
        self.flags.get(k).and_then(|v| v.last()).map(String::as_str)
    }

    /// The node to talk to: `--node`, or the local node that `start` runs.
    fn node(&self) -> &str {
        self.opt("node").unwrap_or("127.0.0.1:8333")
    }

    fn need(&self, k: &str) -> Result<&str> {
        self.opt(k).ok_or_else(|| Error::Usage(format!("missing --{k}")))
    }

    fn num<T: std::str::FromStr>(&self, k: &str, default: T) -> Result<T> {
        self.opt(k).map_or(Ok(default), |v| v.parse().map_err(|_| Error::Usage(format!("bad --{k}"))))
    }

    fn pos(&self, i: usize, what: &str) -> Result<&str> {
        self.pos.get(i).map(String::as_str).ok_or_else(|| Error::Usage(format!("missing {what}")))
    }
}

/// Bind with an error that says what to do when the port is taken (usually: a node is already running).
fn bind(addr: (&str, u16)) -> Result<TcpListener> {
    TcpListener::bind(addr).map_err(|e| Error::Usage(format!("cannot listen on {}:{} ({e}). Is another node already running? Stop it, or pick a free port (--listen / --port)", addr.0, addr.1)))
}

/// Print a line; a closed stdout is not an error worth aborting a command for.
fn say(out: &mut dyn Write, line: String) {
    let _ = writeln!(out, "{line}");
}

fn parse_addr(s: &str) -> Result<Addr> {
    address::parse(s).ok_or_else(|| Error::Usage("bad address".into()))
}

fn params(a: &Args) -> Result<Params> {
    let base = match a.opt("chain").unwrap_or("fast") {
        "fast" => Params::fast(),
        "btc" => Params::btc(),
        _ => return Err(Error::Usage("--chain must be fast or btc".into())),
    };
    Ok(Params { initial_bits: a.num("bits", base.initial_bits)?, ..base })
}

pub fn run(argv: &[String], out: &mut dyn Write, stop: &Arc<AtomicBool>) -> i32 {
    let first = argv.first().map(String::as_str);
    if matches!(first, Some("help" | "--help" | "-h")) || argv.iter().skip(1).any(|a| a == "--help" || a == "-h") {
        let _ = write!(out, "{HELP}");
        return 0;
    }
    if matches!(first, Some("version" | "--version" | "-V")) {
        let _ = writeln!(out, "qsafecoin {}", env!("CARGO_PKG_VERSION"));
        return 0;
    }
    match dispatch(argv, out, stop) {
        Ok(()) => 0,
        Err(e) => {
            let _ = writeln!(out, "error: {e}\n\nRun 'qsafecoin --help' for usage.");
            1
        }
    }
}

fn dispatch(argv: &[String], out: &mut dyn Write, stop: &Arc<AtomicBool>) -> Result<()> {
    let mut a = Args::parse(argv.get(1..).unwrap_or(&[]));
    match argv.first().map(String::as_str) {
        Some("wallet") => match a.pos(0, "wallet subcommand")? {
            "new" => wallet_new(&a, out),
            "show" => wallet_show(&a, out),
            _ => Err(Error::Usage("unknown wallet subcommand".into())),
        },
        Some("node") => run_node(&a, out, stop, Role::Node),
        Some(cmd @ ("start" | "seed")) => {
            let (role, dir) =
                if cmd == "start" { (Role::Start, ".qsafecoin") } else { (Role::Seed, ".qsafecoin-seed") };
            let default_home = network::default_home(network::user_home(), dir);
            let home = a.opt("home").map_or(default_home, PathBuf::from);
            std::fs::create_dir_all(&home)?;
            a.default("data", &home.join("chain.jsonl").to_string_lossy());
            if matches!(role, Role::Start) {
                a.default("wallets-dir", &home.join("wallets").to_string_lossy());
            }
            run_node(&a, out, stop, role)
        }
        Some("demo") => demo_cmd(&a, out, stop),
        Some("ui") => {
            let home = a.opt("home").unwrap_or(".").to_string();
            a.default("wallets-dir", &format!("{home}/wallets"));
            a.default("data", &format!("{home}/chain.jsonl"));
            run_node(&a, out, stop, Role::Node)
        }
        Some("send") => send_cmd(&a, out),
        Some("receive") => receive_cmd(&a, out),
        Some("scan") => scan_cmd(&a, out),
        Some("balance") => balance_cmd(&a, out),
        Some("miner") => miner_cmd(&a, out, stop),
        Some("mine") => mine_cmd(&a, out),
        Some("bench") => bench(out),
        Some(other) => Err(Error::Usage(format!("unknown command '{other}'"))),
        None => Err(Error::Usage("no command given".into())),
    }
}

fn wallet_new(a: &Args, out: &mut dyn Write) -> Result<()> {
    let path = PathBuf::from(a.pos(1, "wallet file")?);
    if path.exists() {
        return Err(Error::Wallet("wallet file already exists"));
    }
    let scheme = Scheme::parse(a.opt("scheme").unwrap_or("xmss"))?;
    let w = Wallet::random(scheme, a.num("height", 6u8)?)?;
    w.save(&path)?;
    say(
        out,
        format!(
            "Created {}\nAddress: {}\nThe file holds your secret seed: back it up and never share it.",
            path.display(),
            address::encode(&w.address())
        ),
    );
    Ok(())
}

fn wallet_show(a: &Args, out: &mut dyn Write) -> Result<()> {
    let w = Wallet::load(Path::new(a.pos(1, "wallet file")?))?;
    say(
        out,
        format!("address: {}\nhex: {}\nscheme: {:?}", address::encode(&w.address()), to_hex(&w.address()), w.scheme()),
    );
    if let Some(n) = w.remaining() {
        say(out, format!("one-time keys left: {n}"));
    }
    Ok(())
}

#[derive(Clone, Copy, PartialEq)]
enum Role {
    /// `node` / `ui`: a private node you configure yourself.
    Node,
    /// `start`: join the network, own a wallet, mine.
    Start,
    /// `seed`: a public node for others to connect to; no wallet, no mining, no admin endpoints.
    Seed,
}

fn run_node(a: &Args, out: &mut dyn Write, stop: &Arc<AtomicBool>, role: Role) -> Result<()> {
    let default_listen = if role == Role::Seed { "0.0.0.0:8333" } else { "127.0.0.1:8333" };
    let (host, port) = a
        .opt("listen")
        .unwrap_or(default_listen)
        .rsplit_once(':')
        .ok_or_else(|| Error::Usage("--listen must be HOST:PORT".into()))?;
    let listener = bind((host, port.parse().map_err(|_| Error::Usage("bad port in --listen".into()))?))?;
    let me = listener.local_addr()?.to_string();
    let wallet = match a.opt("wallet") {
        Some(p) => Some((Wallet::load(Path::new(p))?, PathBuf::from(p))),
        None => None,
    };
    let mut node = Node::new(params(a)?, &me, a.opt("data").map(PathBuf::from), wallet)?;
    node.wallet_dir = a.opt("wallets-dir").map(PathBuf::from);
    node.public = role == Role::Seed || a.flags.contains_key("public");
    node.advertise = a.opt("advertise").map(String::from);
    node.load_wallets()?;
    if role == Role::Start && node.active_address().is_err() {
        node.create_wallet(Scheme::Xmss, a.num("wallet-height", 10u8)?, "miner")?;
    }
    let node = Arc::new(node);

    // peers: --peer / --seed, plus the seeds shipped with this build for `start` and `seed`
    let mut peers: Vec<String> =
        ["peer", "seed"].iter().flat_map(|k| a.flags.get(*k).into_iter().flatten().cloned()).collect();
    if role != Role::Node && !a.flags.contains_key("no-seeds") {
        peers.extend(network::builtin_seeds());
    }
    for peer in &peers {
        node.pin_peer(peer);
        if let Some(public_addr) = &node.advertise {
            let _ = request(peer, &Msg::Hello { addr: public_addr.clone() });
        }
    }

    say(out, format!("node listening on http://{me}"));
    if role == Role::Seed {
        say(out, "public seed node: wallet, mining and admin endpoints are disabled".to_string());
    }
    if role == Role::Start {
        let wallet = node.active_address().map(|w| address::encode(&w))?;
        say(out, format!("wallet:  {wallet}\n         (keys are in the wallets folder of --home: back it up)"));
    }
    say(
        out,
        if peers.is_empty() {
            "network: no peers configured, so this node mines on its own chain. Join a network with --seed HOST:PORT"
                .to_string()
        } else {
            format!("network: following {} peer(s): {}", peers.len(), peers.join(", "))
        },
    );
    let _ = out.flush();

    let every = Duration::from_millis(a.num("sync-ms", 3000u64)?);
    let syncer = (!peers.is_empty()).then(|| {
        let (n, s) = (Arc::clone(&node), Arc::clone(stop));
        std::thread::spawn(move || n.run_sync(&s, every))
    });
    let mine = match role {
        Role::Start => !a.flags.contains_key("no-mine"),
        Role::Node => a.flags.contains_key("mine"),
        Role::Seed => false,
    };
    if mine {
        node.set_mining(true)?;
        say(out, "mining: on (rewards go to your wallet; open the URL above to watch it)".to_string());
    }
    node.serve(listener, stop);
    node.set_mining(false)?;
    if let Some(h) = syncer {
        let _ = h.join();
    }
    Ok(())
}

/// Run `--nodes` fully-connected miner nodes in this process, each with its own wallet,
/// chain file and web UI on consecutive ports. Runs until `stop` is set.
fn demo_cmd(a: &Args, out: &mut dyn Write, stop: &Arc<AtomicBool>) -> Result<()> {
    let count: u16 = a.num("nodes", 2)?;
    if !(1..=16).contains(&count) {
        return Err(Error::Usage("--nodes must be 1..=16".into()));
    }
    let base: u16 = a.num("port", 8333)?;
    let home = PathBuf::from(a.opt("home").unwrap_or("demo"));
    let cores = std::thread::available_parallelism().map_or(1, |p| p.get());
    let mut nodes = Vec::new();
    for i in 0..count {
        let listener = bind(("127.0.0.1", if base == 0 { 0 } else { base + i }))?;
        let me = listener.local_addr()?.to_string();
        let dir = home.join(format!("node{}", i + 1));
        std::fs::create_dir_all(&dir)?;
        let mut node = Node::new(params(a)?, &me, Some(dir.join("chain.jsonl")), None)?;
        node.wallet_dir = Some(dir.join("wallets"));
        node.load_wallets()?;
        if node.active_address().is_err() {
            node.create_wallet(Scheme::Xmss, 6, "miner")?;
        }
        node.threads = (cores / usize::from(count)).max(1); // share the CPU between the miners
        nodes.push((Arc::new(node), listener, dir));
    }
    let addrs: Vec<String> = nodes.iter().map(|(n, _, _)| n.me.clone()).collect();
    let mut handles = Vec::new();
    for (i, (node, listener, dir)) in nodes.into_iter().enumerate() {
        for addr in &addrs {
            node.add_peer(addr); // self is ignored
        }
        say(out, format!("node {} listening on http://{}  (data: {})", i + 1, node.me, dir.display()));
        node.set_mining(true)?;
        let s = Arc::clone(stop);
        handles.push(std::thread::spawn(move || {
            node.serve(listener, &s);
            let _ = node.set_mining(false);
        }));
    }
    let _ = out.flush();
    while !stop.load(Ordering::Relaxed) {
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    for addr in &addrs {
        let _ = TcpStream::connect(addr); // wake each accept loop so it notices `stop`
    }
    for h in handles {
        let _ = h.join();
    }
    Ok(())
}

fn send_cmd(a: &Args, out: &mut dyn Write) -> Result<()> {
    let (path, node) = (Path::new(a.need("wallet")?), a.node());
    let payload = match (a.opt("qr"), a.opt("to")) {
        (Some(image), _) => qr::decode_file(Path::new(image))?,
        (None, Some(to)) => to.to_string(),
        (None, None) => return Err(Error::Usage("say who to pay: --to ADDRESS|URI or --qr IMAGE".into())),
    };
    let (to, requested) = address::parse_uri(&payload)
        .ok_or_else(|| Error::Usage("that is not a QSafe Coin address or payment request".into()))?;
    let text = a
        .opt("amount")
        .map(str::to_string)
        .or(requested)
        .ok_or_else(|| Error::Usage("missing --amount (the payment request has none)".into()))?;
    let amount = parse_coins(&text).ok_or_else(|| Error::Usage(format!("bad amount '{text}'")))?;
    let fee = parse_coins(a.opt("fee").unwrap_or("0.00001")).ok_or_else(|| Error::Usage("bad --fee".into()))?;
    let mut w = Wallet::load(path)?;
    let from = w.address();
    // fail before burning a one-time key on something that could never confirm
    if amount == 0 {
        return Err(Error::BadAmount);
    }
    if to == from {
        return Err(Error::SelfSend);
    }
    let (code, body) = client(node, "GET", &format!("/api/account/{}", to_hex(&from)), "")?;
    let acct = serde_json::from_str::<serde_json::Value>(&body)?;
    let nonce = acct["next_nonce"].as_u64().filter(|_| code == 200).ok_or(Error::Net("node rejected account query"))?;
    if acct["balance"].as_u64().unwrap_or(0) < amount.saturating_add(fee) {
        return Err(Error::InsufficientFunds);
    }
    w.skip_to(acct["leaf"].as_u64().unwrap_or(0)); // never sign below the chain's one-time-key floor
    let tx = Tx::new_signed(&mut w, to, amount, fee, nonce)?;
    w.save(path)?; // burn the one-time key on disk before the signature leaves this process
    let (code, body) = client(node, "POST", "/api/tx", &serde_json::to_string(&tx)?)?;
    if code != 200 {
        return Err(Error::Usage(format!("the node refused the payment: {body}")));
    }
    say(
        out,
        format!(
            "Sent {} QSC to {} (fee {} QSC)\ntx {}\nIt is confirmed once a miner includes it in a block.",
            format_coins(amount),
            address::encode(&to),
            format_coins(fee),
            to_hex(&tx.id())
        ),
    );
    Ok(())
}

fn receive_cmd(a: &Args, out: &mut dyn Write) -> Result<()> {
    let addr = address::encode(&Wallet::load(Path::new(a.need("wallet")?))?.address());
    let amount =
        a.opt("amount").map(|t| parse_coins(t).ok_or_else(|| Error::Usage(format!("bad amount '{t}'")))).transpose()?;
    let uri = amount.map_or_else(|| format!("qsc:{addr}"), |n| format!("qsc:{addr}?amount={}", format_coins(n)));
    say(out, format!("Address: {addr}\nRequest: {uri}\n"));
    say(out, qr::terminal(&uri)?);
    if let Some(png) = a.opt("png") {
        qr::save_png(&uri, Path::new(png))?;
        say(out, format!("Saved the QR code to {png}. Whoever scans it can pay with: qsafecoin send --qr {png}"));
    }
    Ok(())
}

fn scan_cmd(a: &Args, out: &mut dyn Write) -> Result<()> {
    let text = qr::decode_file(Path::new(a.pos(0, "an image file")?))?;
    match address::parse_uri(&text) {
        Some((addr, amount)) => {
            let amount = amount.map_or_else(|| "(none: the payer chooses)".to_string(), |t| format!("{t} QSC"));
            say(out, format!("Payment request\n  address: {}\n  amount:  {amount}", address::encode(&addr)));
        }
        None => say(out, format!("The QR code contains text that is not a QSafe Coin address:\n  {text}")),
    }
    Ok(())
}

fn balance_cmd(a: &Args, out: &mut dyn Write) -> Result<()> {
    let node = a.node();
    let addr = match (a.opt("wallet"), a.pos.first()) {
        (Some(w), _) => Wallet::load(Path::new(w))?.address(),
        (None, Some(text)) => parse_addr(text)?,
        (None, None) => return Err(Error::Usage("give an ADDRESS or --wallet FILE".into())),
    };
    let (code, body) = client(node, "GET", &format!("/api/account/{}", to_hex(&addr)), "")?;
    let v = serde_json::from_str::<serde_json::Value>(&body)?;
    let units = |k: &str| v[k].as_u64().filter(|_| code == 200).ok_or(Error::Net("node rejected account query"));
    say(
        out,
        format!(
            "address:  {}\nbalance:  {} QSC\nmaturing: {} QSC (mining rewards not yet spendable)\nsent txs: {}",
            address::encode(&addr),
            format_coins(units("balance")?),
            format_coins(units("pending_rewards")?),
            units("nonce")?
        ),
    );
    Ok(())
}

/// Mine for a running node: fetch a block template, search for a nonce on all cores, submit the block.
/// The template is refreshed every `--refresh-ms` so the miner never works long on a stale tip.
fn miner_cmd(a: &Args, out: &mut dyn Write, stop: &Arc<AtomicBool>) -> Result<()> {
    let wallet = Wallet::load(Path::new(a.need("wallet")?))?;
    let node = a.node();
    let want: u32 = a.num("blocks", 0)?; // 0 = until stopped
    let refresh = Duration::from_millis(a.num("refresh-ms", 10_000u64)?);
    let threads: usize = a.num("threads", std::thread::available_parallelism().map_or(1, |p| p.get()))?;
    let miner = to_hex(&wallet.address());
    say(out, format!("Mining for {} on {node} with {threads} thread(s)", address::encode(&wallet.address())));
    let mut found = 0u32;
    while !stop.load(Ordering::Relaxed) && (want == 0 || found < want) {
        let (code, body) = client(node, "GET", &format!("/api/template?miner={miner}"), "")?;
        if code != 200 {
            return Err(Error::Net("the node would not give a block template"));
        }
        let mut block: Block = serde_json::from_str(&body)?;
        let (cancel, done, started) = (AtomicBool::new(false), AtomicBool::new(false), Instant::now());
        let won = std::thread::scope(|s| {
            s.spawn(|| {
                while !done.load(Ordering::Relaxed) && !stop.load(Ordering::Relaxed) && started.elapsed() < refresh {
                    std::thread::sleep(Duration::from_millis(20));
                }
                cancel.store(true, Ordering::Relaxed);
            });
            let won = block.mine(threads, &cancel);
            done.store(true, Ordering::Relaxed);
            won
        });
        if !won {
            say(out, "Refreshing the block template (the chain may have moved)...".to_string());
            continue;
        }
        let rate = (block.nonce + 1) as f64 / started.elapsed().as_secs_f64() / 1e6;
        let (code, reply) = client(node, "POST", "/api/block", &serde_json::to_string(&block)?)?;
        if code == 200 {
            found += 1;
            say(
                out,
                format!(
                    "Mined block #{} ({} bits) in {:.1}s ~{rate:.1} MH/s: accepted",
                    block.height,
                    block.bits,
                    started.elapsed().as_secs_f64()
                ),
            );
        } else {
            say(out, format!("Block #{} was rejected (someone else was first?): {reply}", block.height));
        }
    }
    Ok(())
}

fn mine_cmd(a: &Args, out: &mut dyn Write) -> Result<()> {
    let (wallet, data) = (Wallet::load(Path::new(a.need("wallet")?))?, Path::new(a.need("data")?));
    let mut chain: Chain = storage::load_chain(data, params(a)?)?;
    let threads = std::thread::available_parallelism().map_or(1, |p| p.get());
    for _ in 0..a.num("blocks", 1u32)? {
        let mut b: Block = chain.template(wallet.address(), vec![], now_secs());
        b.mine(threads, &AtomicBool::new(false));
        storage::append_block(data, &b)?;
        chain.add_block(b)?;
        say(out, format!("mined #{} {}", chain.height(), to_hex(&chain.tip_hash())));
    }
    Ok(())
}

fn bench(out: &mut dyn Write) -> Result<()> {
    let t = Instant::now();
    let mut x = Wallet::from_seed(Scheme::Xmss, [1; 32], 4, 0)?;
    say(out, format!("xmss keygen (16 leaves): {:?}", t.elapsed()));
    let t = Instant::now();
    let tx = Tx::new_signed(&mut x, [9; 32], 1, 1, 0)?;
    say(out, format!("xmss sign: {:?}", t.elapsed()));
    let t = Instant::now();
    tx.verify()?;
    say(out, format!("xmss verify: {:?}", t.elapsed()));
    let mut m = Wallet::from_seed(Scheme::MlDsa, [2; 32], 0, 0)?;
    let t = Instant::now();
    let tx = Tx::new_signed(&mut m, [9; 32], 1, 1, 0)?;
    say(out, format!("ml-dsa-44 sign: {:?}", t.elapsed()));
    let t = Instant::now();
    tx.verify()?;
    say(out, format!("ml-dsa-44 verify: {:?}", t.elapsed()));
    let mut b = Chain::new(Params::default()).template([0; 32], vec![], 0);
    b.bits = 18;
    let t = Instant::now();
    b.mine(std::thread::available_parallelism().map_or(1, |p| p.get()), &AtomicBool::new(false));
    say(out, format!("mining: ~{:.0} H/s", (b.nonce + 1) as f64 / t.elapsed().as_secs_f64()));
    Ok(())
}

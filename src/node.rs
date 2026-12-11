//! A full node: shared state, gossip, sync, mining. One TCP port speaks both
//! the line-delimited JSON peer protocol and HTTP (web UI + REST API).
use crate::block::Block;
use crate::chain::{Chain, Params};
use crate::error::{Error, Result};
use crate::mempool::Mempool;
use crate::storage;
use crate::tx::Tx;
use crate::util::Addr;
use crate::util::to_hex;
use crate::wallet::{Scheme, Wallet};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream, ToSocketAddrs};
use std::path::PathBuf;
use std::sync::atomic::AtomicUsize;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

pub const PAGE: usize = 200;
const TIMEOUT: Duration = Duration::from_secs(5);
/// Gossip must not stall on dead peers, so pushes use a shorter timeout and run in parallel.
const BROADCAST_TIMEOUT: Duration = Duration::from_secs(2);
/// A non-pinned peer that fails this many times in a row is dropped.
const MAX_FAILS: u32 = 5;
/// Transactions handed out per `GetPool` request.
const POOL_PAGE: usize = 200;
/// Default cap on simultaneous inbound connections.
pub const MAX_CONNS: usize = 256;
const MAX_LINE: u64 = 16 << 20;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum Msg {
    Hello { addr: String },
    Tx { tx: Tx, from: String },
    Block { block: Block, from: String },
    GetBlocks { from: u64 },
    Blocks { blocks: Vec<Block> },
    GetPool,
    Pool { txs: Vec<Tx> },
    Ack,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

pub fn now_secs() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

/// Send one message to `peer` and wait for its reply.
pub fn request(peer: &str, msg: &Msg) -> Result<Msg> {
    request_with(peer, msg, TIMEOUT)
}

pub fn request_with(peer: &str, msg: &Msg, timeout: Duration) -> Result<Msg> {
    let addr = peer.to_socket_addrs()?.next().ok_or(Error::Net("unresolvable peer"))?;
    let mut s = TcpStream::connect_timeout(&addr, timeout)?;
    s.set_read_timeout(Some(timeout))?;
    s.set_write_timeout(Some(timeout))?;
    let mut line = serde_json::to_vec(msg)?;
    line.push(b'\n');
    s.write_all(&line)?;
    let mut reply = String::new();
    BufReader::new(s.take(MAX_LINE)).read_line(&mut reply)?;
    Ok(serde_json::from_str(&reply)?)
}

pub struct Node {
    pub chain: Mutex<Chain>,
    pub pool: Mutex<Mempool>,
    /// All wallets this node can sign with; `active` indexes the one that mines and is shown first.
    pub wallet: Mutex<Vec<(Wallet, PathBuf)>>,
    pub active: AtomicUsize,
    pub wallet_dir: Option<PathBuf>,
    pub mining: AtomicBool,
    pub peers: Mutex<Vec<String>>,
    /// Peers that are never evicted for being unreachable (configured seeds and `--peer`s).
    pinned: Mutex<Vec<String>>,
    fails: Mutex<HashMap<String, u32>>,
    /// Public nodes serve the network (peers, miners, payments) but expose no wallet or mining controls.
    pub public: bool,
    /// Address other nodes can reach us on, if any. Without it we never announce ourselves.
    pub advertise: Option<String>,
    pub max_conns: usize,
    conns: AtomicUsize,
    pub me: String,
    pub data: Option<PathBuf>,
    pub threads: usize,
    pub cancel: AtomicBool,
}

impl Node {
    pub fn new(params: Params, me: &str, data: Option<PathBuf>, wallet: Option<(Wallet, PathBuf)>) -> Result<Node> {
        let chain = match &data {
            Some(p) => storage::load_chain(p, params)?,
            None => Chain::new(params),
        };
        Ok(Node {
            chain: Mutex::new(chain),
            pool: Mutex::new(Mempool::new(50_000)),
            wallet: Mutex::new(wallet.into_iter().collect()),
            active: AtomicUsize::new(0),
            wallet_dir: None,
            mining: AtomicBool::new(false),
            peers: Mutex::new(Vec::new()),
            pinned: Mutex::new(Vec::new()),
            fails: Mutex::new(HashMap::new()),
            public: false,
            advertise: None,
            max_conns: MAX_CONNS,
            conns: AtomicUsize::new(0),
            me: me.to_string(),
            data,
            threads: std::thread::available_parallelism().map_or(1, |p| p.get()),
            cancel: AtomicBool::new(false),
        })
    }

    pub fn active_address(&self) -> Result<Addr> {
        let ws = lock(&self.wallet);
        ws.get(self.active.load(Ordering::Relaxed)).map(|(w, _)| w.address()).ok_or(Error::Wallet("node has no wallet"))
    }

    /// Load every `*.json` wallet in `wallet_dir` (skipping ones already loaded).
    pub fn load_wallets(&self) -> Result<()> {
        let Some(dir) = &self.wallet_dir else { return Ok(()) };
        std::fs::create_dir_all(dir)?;
        let mut files: Vec<PathBuf> = std::fs::read_dir(dir)?
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|x| x == "json"))
            .collect();
        files.sort();
        let mut ws = lock(&self.wallet);
        for p in files {
            let w = Wallet::load(&p)?;
            if !ws.iter().any(|(x, _)| x.address() == w.address()) {
                ws.push((w, p));
            }
        }
        Ok(())
    }

    /// Create and persist a new wallet; the file is named after `name` (sanitised) or the address.
    pub fn create_wallet(&self, scheme: Scheme, height: u8, name: &str) -> Result<Addr> {
        let dir = self.wallet_dir.as_ref().ok_or(Error::Wallet("no wallet directory"))?;
        let w = Wallet::random(scheme, height)?;
        let addr = w.address();
        let mut stem: String = name.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_').collect();
        if stem.is_empty() {
            stem = to_hex(&addr)[..16].to_string();
        }
        let path = dir.join(format!("{stem}.json"));
        if path.exists() {
            return Err(Error::Wallet("wallet name already exists"));
        }
        std::fs::create_dir_all(dir)?;
        w.save(&path)?;
        lock(&self.wallet).push((w, path));
        Ok(addr)
    }

    pub fn select_wallet(&self, addr: &Addr) -> Result<()> {
        let i =
            lock(&self.wallet).iter().position(|(w, _)| w.address() == *addr).ok_or(Error::Wallet("unknown wallet"))?;
        self.active.store(i, Ordering::Relaxed);
        Ok(())
    }

    /// Start or stop continuous mining to the active wallet.
    pub fn set_mining(self: &Arc<Self>, on: bool) -> Result<()> {
        if !on {
            self.mining.store(false, Ordering::SeqCst);
            self.cancel.store(true, Ordering::Relaxed); // abort the in-flight attempt
            return Ok(());
        }
        self.active_address()?;
        if self.mining.swap(true, Ordering::SeqCst) {
            return Ok(()); // already running
        }
        let n = Arc::clone(self);
        std::thread::spawn(move || {
            while n.mining.load(Ordering::SeqCst) {
                if n.mine_one().is_err() {
                    n.mining.store(false, Ordering::SeqCst);
                }
            }
        });
        Ok(())
    }

    pub fn add_peer(&self, addr: &str) -> bool {
        let mut peers = lock(&self.peers);
        if addr == self.me || peers.iter().any(|p| p == addr) {
            return false;
        }
        peers.push(addr.to_string());
        true
    }

    /// Add a peer that is kept even when it is unreachable (a configured seed).
    pub fn pin_peer(&self, addr: &str) {
        lock(&self.pinned).push(addr.to_string());
        self.add_peer(addr);
    }

    /// Track consecutive failures; a peer that keeps failing is forgotten unless pinned.
    fn note(&self, peer: &str, ok: bool) {
        let mut fails = lock(&self.fails);
        if ok {
            fails.remove(peer);
            return;
        }
        let n = fails.entry(peer.to_string()).or_insert(0);
        *n += 1;
        if *n >= MAX_FAILS && !lock(&self.pinned).iter().any(|p| p == peer) {
            fails.remove(peer);
            lock(&self.peers).retain(|p| p != peer);
        }
    }

    /// Best-effort gossip to every peer in parallel; unreachable peers are skipped and eventually evicted.
    pub fn broadcast(&self, msg: &Msg, skip: &str) {
        let peers = lock(&self.peers).clone();
        std::thread::scope(|s| {
            for p in peers.iter().filter(|p| p.as_str() != skip) {
                s.spawn(move || {
                    let ok = request_with(p, msg, BROADCAST_TIMEOUT).is_ok();
                    self.note(p, ok);
                });
            }
        });
    }

    /// Pull new blocks and the peer's mempool. This is how a node behind NAT (which peers cannot
    /// connect to) stays current: it only ever makes outbound connections.
    pub fn pull(&self, peer: &str) -> Result<()> {
        self.sync_from(peer)?;
        let Msg::Pool { txs } = request(peer, &Msg::GetPool)? else {
            return Err(Error::Net("unexpected reply"));
        };
        for tx in txs {
            let _ = self.submit_tx(tx, peer);
        }
        Ok(())
    }

    /// Poll every peer each `every` until `stop` is set.
    pub fn run_sync(self: &Arc<Self>, stop: &Arc<AtomicBool>, every: Duration) {
        while !stop.load(Ordering::Relaxed) {
            // snapshot first: a guard held across the loop would block status requests and
            // deadlock `note()` when it evicts a peer
            let peers = lock(&self.peers).clone();
            for peer in peers {
                let ok = self.pull(&peer).is_ok();
                self.note(&peer, ok);
            }
            let started = Instant::now();
            while started.elapsed() < every && !stop.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(20));
            }
        }
    }

    pub fn submit_tx(&self, tx: Tx, from: &str) -> Result<bool> {
        let fresh = {
            let chain = lock(&self.chain);
            lock(&self.pool).add(tx.clone(), &chain)?
        };
        if fresh {
            self.broadcast(&Msg::Tx { tx, from: self.me.clone() }, from);
        }
        Ok(fresh)
    }

    /// Accept a block from a peer or the local miner. Returns whether it extended the chain.
    pub fn accept_block(&self, block: Block, from: &str) -> Result<bool> {
        {
            let mut chain = lock(&self.chain);
            chain.add_block(block.clone())?;
            lock(&self.pool).prune(&chain);
        }
        self.cancel.store(true, Ordering::Relaxed); // abort any in-flight mining on the old tip
        if let Some(p) = &self.data {
            storage::append_block(p, &block)?;
        }
        self.broadcast(&Msg::Block { block, from: self.me.clone() }, from);
        Ok(true)
    }

    /// Pull blocks from `peer`: incremental first, full re-org check on mismatch.
    pub fn sync_from(&self, peer: &str) -> Result<bool> {
        let mut changed = false;
        loop {
            let from = lock(&self.chain).height() + 1;
            let Msg::Blocks { blocks } = request(peer, &Msg::GetBlocks { from })? else {
                return Err(Error::Net("unexpected reply"));
            };
            if blocks.is_empty() {
                return Ok(changed);
            }
            for b in blocks {
                if self.accept_block(b, peer).is_err() {
                    return Ok(self.sync_full(peer)? || changed);
                }
                changed = true;
            }
        }
    }

    fn sync_full(&self, peer: &str) -> Result<bool> {
        let mut all = Vec::new();
        loop {
            let Msg::Blocks { blocks } = request(peer, &Msg::GetBlocks { from: all.len() as u64 })? else {
                return Err(Error::Net("unexpected reply"));
            };
            if blocks.is_empty() {
                break;
            }
            all.extend(blocks);
        }
        let replaced = {
            let mut chain = lock(&self.chain);
            match chain.try_replace(all)? {
                None => false,
                Some(orphans) => {
                    // transactions confirmed only on the abandoned branch go back to the mempool
                    let mut pool = lock(&self.pool);
                    for tx in orphans {
                        let _ = pool.add(tx, &chain);
                    }
                    pool.prune(&chain);
                    true
                }
            }
        };
        if replaced {
            self.cancel.store(true, Ordering::Relaxed);
            if let Some(p) = &self.data {
                storage::save_chain(p, &lock(&self.chain))?;
            }
        }
        Ok(replaced)
    }

    pub fn handle_msg(&self, msg: Msg) -> Msg {
        match msg {
            Msg::Hello { addr } => {
                if !self.public {
                    self.add_peer(&addr); // public nodes only talk to peers their operator configured
                }
            }
            Msg::Tx { tx, from } => {
                let _ = self.submit_tx(tx, &from);
            }
            Msg::Block { block, from } => {
                let ahead = block.height > lock(&self.chain).height();
                if self.accept_block(block, &from).is_err() && ahead {
                    let _ = self.sync_from(&from);
                }
            }
            Msg::GetBlocks { from } => {
                let blocks = lock(&self.chain).blocks_from(from, PAGE).to_vec();
                return Msg::Blocks { blocks };
            }
            Msg::GetPool => {
                let txs = lock(&self.pool).all().into_iter().take(POOL_PAGE).cloned().collect();
                return Msg::Pool { txs };
            }
            Msg::Blocks { .. } | Msg::Pool { .. } | Msg::Ack => {}
        }
        Msg::Ack
    }

    /// Mine one block on the current tip. `Ok(None)` if the tip moved first.
    pub fn mine_one(&self) -> Result<Option<Block>> {
        let miner: Addr = self.active_address()?;
        let mut block = {
            let chain = lock(&self.chain);
            let txs = lock(&self.pool).select(&chain, chain.params.max_txs);
            chain.template(miner, txs, now_secs())
        };
        self.cancel.store(false, Ordering::Relaxed);
        if !block.mine(self.threads, &self.cancel) {
            return Ok(None);
        }
        Ok(self.accept_block(block.clone(), "").ok().map(|_| block))
    }

    /// Serve connections until `stop` is set. Each connection gets a thread.
    pub fn serve(self: &Arc<Self>, listener: TcpListener, stop: &Arc<AtomicBool>) {
        for stream in listener.incoming().flatten() {
            if stop.load(Ordering::Relaxed) {
                return;
            }
            if self.conns.fetch_add(1, Ordering::SeqCst) >= self.max_conns {
                self.conns.fetch_sub(1, Ordering::SeqCst);
                continue; // over the connection cap: drop it rather than spawn without bound
            }
            let node = Arc::clone(self);
            std::thread::spawn(move || {
                let _ = node.handle_conn(stream);
                node.conns.fetch_sub(1, Ordering::SeqCst);
            });
        }
    }

    fn handle_conn(self: &Arc<Self>, stream: TcpStream) -> Result<()> {
        stream.set_read_timeout(Some(TIMEOUT))?;
        stream.set_write_timeout(Some(TIMEOUT))?;
        let mut reader = BufReader::new((&stream).take(MAX_LINE));
        let mut first = String::new();
        reader.read_line(&mut first)?;
        let mut w = &stream;
        if first.starts_with('{') {
            let reply = self.handle_msg(serde_json::from_str(&first)?);
            w.write_all(&serde_json::to_vec(&reply)?)?;
            w.write_all(b"\n")?;
            Ok(())
        } else {
            crate::http::handle(self, &first, &mut reader, &mut w)
        }
    }
}

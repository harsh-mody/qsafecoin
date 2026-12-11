//! Minimal HTTP/1.1: serves the web UI and a JSON REST API from the node port.
use crate::address;
use crate::block::Block;
use crate::error::{Error, Result};
use crate::node::Node;
use crate::tx::Tx;
use crate::util::{Addr, to_hex};
use crate::wallet::Scheme;
use serde::Deserialize;
use serde_json::{Value, json};
use std::io::{BufRead, Read, Write};
use std::net::TcpStream;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::MutexGuard;
use std::sync::atomic::Ordering;

const MAX_BODY: usize = 16 << 20; // a full block of ~2.5 KB transactions is several MB of JSON
const INDEX: &str = include_str!("../ui/index.html");
const QRCODE_JS: &str = include_str!("../ui/qrcode.js"); // qrcode-generator 1.4.4 (MIT)
const JSQR_JS: &str = include_str!("../ui/jsqr.js"); // jsQR 1.4.0 (Apache-2.0)

pub struct Resp {
    pub status: u16,
    pub ctype: &'static str,
    pub body: Vec<u8>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn json_resp(status: u16, v: &Value) -> Resp {
    Resp { status, ctype: "application/json", body: v.to_string().into_bytes() }
}

fn err_resp(status: u16, msg: &str) -> Resp {
    json_resp(status, &json!({ "error": msg }))
}

fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        400 => "Bad Request",
        403 => "Forbidden",
        404 => "Not Found",
        413 => "Payload Too Large",
        _ => "Unsupported Media Type",
    }
}

fn block_json(b: &Block) -> Value {
    json!({
        "height": b.height, "hash": to_hex(&b.hash()), "time": b.time, "bits": b.bits,
        "miner": to_hex(&b.miner), "txs": b.txs.len(),
    })
}

fn parse_addr(s: &str) -> Result<Addr> {
    address::parse(s).ok_or(Error::Usage("bad address".into()))
}

#[derive(Deserialize)]
struct SendReq {
    from: Option<String>,
    to: String,
    amount: u64,
    fee: u64,
}

#[derive(Deserialize)]
struct PeerReq {
    addr: String,
}

/// Snapshot of (address, scheme, remaining keys) for each wallet, taken before any chain lock
/// (lock order everywhere: chain -> pool, wallets never held across either).
fn wallet_info(node: &Node) -> Vec<(String, Addr, Scheme, Option<u64>)> {
    let ws = lock(&node.wallet);
    ws.iter()
        .map(|(w, p)| {
            (p.file_stem().unwrap_or_default().to_string_lossy().into_owned(), w.address(), w.scheme(), w.remaining())
        })
        .collect()
}

fn status(node: &Node) -> Value {
    let infos = wallet_info(node);
    let me = infos.get(node.active.load(Ordering::Relaxed));
    let chain = lock(&node.chain);
    let acc = me.map(|i| chain.account(&i.1));
    json!({
        "height": chain.height(), "next_bits": chain.next_bits(), "tip": to_hex(&chain.tip_hash()),
        "work": chain.work().to_string(), "subsidy": chain.subsidy(chain.height() + 1),
        "peers": *lock(&node.peers), "mempool": lock(&node.pool).len(),
        "mining": node.mining.load(Ordering::SeqCst), "wallets": infos.len(), "public": node.public,
        "address": me.map(|i| to_hex(&i.1)), "bech32": me.map(|i| address::encode(&i.1)),
        "scheme": me.map(|i| format!("{:?}", i.2)),
        "balance": acc.map(|a| a.balance), "remaining_keys": me.and_then(|i| i.3),
        "max_supply": chain.params.max_supply(), "maturity": chain.params.coinbase_maturity,
    })
}

fn wallets(node: &Node) -> Value {
    let infos = wallet_info(node);
    let active = node.active.load(Ordering::Relaxed);
    let chain = lock(&node.chain);
    Value::Array(
        infos
            .iter()
            .enumerate()
            .map(|(i, (name, addr, scheme, left))| {
                json!({
                    "name": name, "address": to_hex(addr), "bech32": address::encode(addr), "scheme": format!("{scheme:?}"),
                    "balance": chain.account(addr).balance, "pending_rewards": chain.immature(addr),
                    "remaining_keys": left, "active": i == active,
                })
            })
            .collect(),
    )
}

#[derive(Deserialize)]
struct NewWallet {
    #[serde(default)]
    scheme: Option<String>,
    #[serde(default)]
    height: Option<u8>,
    #[serde(default)]
    name: Option<String>,
}

#[derive(Deserialize)]
struct Select {
    address: String,
}

#[derive(Deserialize)]
struct Mining {
    on: bool,
}

fn account(node: &Node, hex: &str) -> Result<Value> {
    let addr = parse_addr(hex)?;
    let chain = lock(&node.chain);
    let a = chain.account(&addr);
    let next = lock(&node.pool).next_nonce(&addr, a.nonce);
    Ok(
        json!({ "balance": a.balance, "nonce": a.nonce, "next_nonce": next, "leaf": a.leaf, "pending_rewards": chain.immature(&addr) }),
    )
}

fn send(node: &Node, req: SendReq) -> Result<Value> {
    let to = parse_addr(&req.to)?;
    let (idx, from) = {
        let ws = lock(&node.wallet);
        let idx = match &req.from {
            Some(f) => {
                let a = parse_addr(f)?;
                ws.iter().position(|(w, _)| w.address() == a).ok_or(Error::Wallet("unknown wallet"))?
            }
            None => node.active.load(Ordering::Relaxed),
        };
        (idx, ws.get(idx).ok_or(Error::Wallet("node has no wallet"))?.0.address())
    };
    // Fail loudly *before* burning a one-time key on something that could never confirm.
    if req.amount == 0 {
        return Err(Error::BadAmount);
    }
    if from == to {
        return Err(Error::SelfSend);
    }
    let acc = lock(&node.chain).account(&from);
    let (queued, nonce) = {
        let pool = lock(&node.pool);
        (pool.pending_spend(&from), pool.next_nonce(&from, acc.nonce))
    };
    let need = req.amount.saturating_add(req.fee).saturating_add(queued);
    if acc.balance < need {
        return Err(Error::InsufficientFunds);
    }
    let tx = {
        let mut ws = lock(&node.wallet);
        let (wallet, path) = &mut ws[idx];
        wallet.skip_to(acc.leaf); // never sign below the chain's one-time-key floor
        let tx = Tx::new_signed(wallet, to, req.amount, req.fee, nonce)?;
        wallet.save(path)?; // persist the burned one-time key before releasing the signature
        tx
    };
    let id = to_hex(&tx.id());
    let accepted = node.submit_tx(tx, "")?;
    Ok(json!({ "id": id, "accepted": accepted }))
}

/// Confirmed activity plus queued transactions for one address, newest first.
fn history(node: &Node, hex: &str) -> Result<Value> {
    let addr = parse_addr(hex)?;
    let chain = lock(&node.chain);
    let tip = chain.height();
    let maturity = chain.params.coinbase_maturity;
    let mut items: Vec<Value> = lock(&node.pool)
        .all()
        .iter()
        .filter(|t| t.from == addr || t.to == addr)
        .map(|t| {
            let (kind, peer) = if t.from == addr { ("sent", t.to) } else { ("received", t.from) };
            json!({ "kind": kind, "status": "pending", "confirmations": 0, "amount": t.amount, "fee": t.fee,
                    "peer": address::encode(&peer), "height": null, "time": null })
        })
        .collect();
    items.extend(chain.history(&addr, 50).iter().map(|e| {
        let confirmations = tip - e.height + 1;
        let status = if e.kind == "mined" && confirmations <= maturity { "immature" } else { "confirmed" };
        json!({ "kind": e.kind, "status": status, "confirmations": confirmations, "amount": e.amount, "fee": e.fee,
                "peer": address::encode(&e.peer), "height": e.height, "time": e.time })
    }));
    Ok(Value::Array(items))
}

fn peer(node: &Node, req: PeerReq) -> Value {
    let added = node.add_peer(&req.addr);
    let hello = crate::node::Msg::Hello { addr: node.me.clone() };
    let reachable = crate::node::request(&req.addr, &hello).is_ok();
    let synced = reachable && node.sync_from(&req.addr).unwrap_or(false);
    json!({ "added": added, "reachable": reachable, "synced": synced })
}

/// Wallet, mining and peer controls: available on private nodes, disabled on public ones.
fn is_private_endpoint(method: &str, path: &str) -> bool {
    matches!(
        (method, path),
        ("GET", "/api/wallets")
            | (
                "POST",
                "/api/wallets" | "/api/wallets/select" | "/api/mining" | "/api/mine" | "/api/send" | "/api/peer"
            )
    )
}

fn api(node: &Arc<Node>, method: &str, path: &str, query: &str, body: &[u8]) -> Result<Value> {
    if node.public && is_private_endpoint(method, path) {
        return Err(Error::Forbidden);
    }
    match (method, path) {
        ("GET", "/api/status") => Ok(status(node)),
        ("GET", "/api/blocks") => {
            let n = query
                .split('&')
                .find_map(|kv| kv.strip_prefix("limit="))
                .and_then(|v| v.parse().ok())
                .unwrap_or(10usize)
                .min(100);
            let chain = lock(&node.chain);
            let all = chain.all_blocks();
            Ok(Value::Array(all[all.len().saturating_sub(n)..].iter().rev().map(block_json).collect()))
        }
        ("GET", "/api/mempool") => {
            let pool = lock(&node.pool);
            Ok(Value::Array(
                pool.all()
                    .iter()
                    .map(|t| json!({ "id": to_hex(&t.id()), "from": to_hex(&t.from), "to": to_hex(&t.to), "amount": t.amount, "fee": t.fee, "nonce": t.nonce }))
                    .collect(),
            ))
        }
        ("GET", "/api/template") => {
            let miner = match query.split('&').find_map(|kv| kv.strip_prefix("miner=")) {
                Some(m) => parse_addr(m)?,
                None => node.active_address()?,
            };
            let chain = lock(&node.chain);
            let txs = lock(&node.pool).select(&chain, chain.params.max_txs);
            Ok(serde_json::to_value(chain.template(miner, txs, crate::node::now_secs()))?)
        }
        ("POST", "/api/block") => {
            node.accept_block(serde_json::from_slice(body)?, "")?;
            Ok(json!({ "accepted": true, "height": lock(&node.chain).height() }))
        }
        ("POST", "/api/tx") => {
            let accepted = node.submit_tx(serde_json::from_slice(body)?, "")?;
            Ok(json!({ "accepted": accepted }))
        }
        ("GET", "/api/wallets") => Ok(wallets(node)),
        ("POST", "/api/wallets") => {
            let req: NewWallet = serde_json::from_slice(body)?;
            let scheme = Scheme::parse(req.scheme.as_deref().unwrap_or("xmss"))?;
            let addr = node.create_wallet(scheme, req.height.unwrap_or(6), req.name.as_deref().unwrap_or(""))?;
            Ok(json!({ "address": to_hex(&addr), "bech32": address::encode(&addr) }))
        }
        ("POST", "/api/wallets/select") => {
            let req: Select = serde_json::from_slice(body)?;
            node.select_wallet(&parse_addr(&req.address)?)?;
            Ok(json!({ "ok": true }))
        }
        ("POST", "/api/mining") => {
            let req: Mining = serde_json::from_slice(body)?;
            node.set_mining(req.on)?;
            Ok(json!({ "mining": req.on }))
        }
        ("POST", "/api/send") => send(node, serde_json::from_slice(body)?),
        ("POST", "/api/mine") => Ok(match node.mine_one()? {
            Some(b) => json!({ "mined": true, "block": block_json(&b) }),
            None => json!({ "mined": false }),
        }),
        ("POST", "/api/peer") => Ok(peer(node, serde_json::from_slice(body)?)),
        ("GET", p) if p.starts_with("/api/history/") => history(node, &p["/api/history/".len()..]),
        ("GET", p) if p.starts_with("/api/account/") => account(node, &p["/api/account/".len()..]),
        _ => Err(Error::Net("not found")),
    }
}

/// Pure request -> response routing (no sockets), so it is directly testable.
pub fn route(node: &Arc<Node>, method: &str, target: &str, json_body: bool, body: &[u8]) -> Resp {
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    if method == "GET" {
        let asset = match path {
            "/" => Some(("text/html; charset=utf-8", INDEX)),
            "/qrcode.js" => Some(("application/javascript", QRCODE_JS)),
            "/jsqr.js" => Some(("application/javascript", JSQR_JS)),
            _ => None,
        };
        if let Some((ctype, body)) = asset {
            return Resp { status: 200, ctype, body: body.as_bytes().to_vec() };
        }
    }
    if method == "POST" && !json_body {
        return err_resp(415, "POST requires Content-Type: application/json");
    }
    match api(node, method, path, query, body) {
        Ok(v) => json_resp(200, &v),
        Err(Error::Net("not found")) => err_resp(404, "not found"),
        Err(Error::Forbidden) => err_resp(403, &Error::Forbidden.to_string()),
        Err(e) => err_resp(400, &e.to_string()),
    }
}

pub fn handle<R: BufRead, W: Write>(node: &Arc<Node>, first: &str, reader: &mut R, w: &mut W) -> Result<()> {
    let mut parts = first.split_whitespace();
    let (method, target) = (parts.next().unwrap_or(""), parts.next().unwrap_or("/"));
    let (mut len, mut json_body) = (0usize, false);
    loop {
        let mut line = String::new();
        reader.read_line(&mut line)?;
        let line = line.trim().to_ascii_lowercase();
        if line.is_empty() {
            break;
        }
        if let Some(v) = line.strip_prefix("content-length:") {
            len = v.trim().parse().unwrap_or(0);
        } else if let Some(v) = line.strip_prefix("content-type:") {
            json_body = v.contains("application/json");
        }
    }
    let resp = if len > MAX_BODY {
        err_resp(413, "body too large")
    } else {
        let mut body = Vec::with_capacity(len);
        reader.take(len as u64).read_to_end(&mut body)?;
        route(node, method, target, json_body, &body)
    };
    let head = format!(
        "HTTP/1.1 {} {}\r\nContent-Type: {}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
        resp.status,
        reason(resp.status),
        resp.ctype,
        resp.body.len()
    );
    w.write_all(head.as_bytes())?;
    w.write_all(&resp.body)?;
    Ok(())
}

/// Tiny blocking HTTP client used by the CLI and tests: returns `(status, body)`.
pub fn client(addr: &str, method: &str, path: &str, body: &str) -> Result<(u16, String)> {
    let mut s = TcpStream::connect(addr)?;
    s.set_read_timeout(Some(std::time::Duration::from_secs(300)))?;
    let req = format!(
        "{method} {path} HTTP/1.1\r\nHost: {addr}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    s.write_all(req.as_bytes())?;
    let mut raw = String::new();
    s.read_to_string(&mut raw)?;
    let (head, body) = raw.split_once("\r\n\r\n").ok_or(Error::Net("malformed response"))?;
    let code = head.split_whitespace().nth(1).and_then(|c| c.parse().ok()).ok_or(Error::Net("malformed status"))?;
    Ok((code, body.to_string()))
}

# QSafe Coin

**A post-quantum, Bitcoin-style cryptocurrency.** Bitcoin's proof-of-work, 21 million cap and halving schedule, with ownership secured by **hash-based one-time signatures** (or **ML-DSA**, FIPS 204) instead of elliptic curves, so a quantum computer running Shor's algorithm cannot forge a payment.

[![CI](https://github.com/OWNER/qsafecoin/actions/workflows/ci.yml/badge.svg)](https://github.com/OWNER/qsafecoin/actions/workflows/ci.yml)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)

📄 **[White paper](https://OWNER.github.io/qsafecoin/whitepaper.html)** ([PDF](https://OWNER.github.io/qsafecoin/whitepaper.pdf)) · 🌐 **[Project site](https://OWNER.github.io/qsafecoin/)** · 📦 **[Releases](https://github.com/OWNER/qsafecoin/releases/latest)**

![The QSafe Coin web wallet](docs/assets/ui.png)

> [!WARNING]
> **Experimental.** This is a research prototype: it has not been audited, no public network exists, and the hash-chain construction is not a standardised scheme. **Do not use it to hold real value.** See [Limitations](#limitations).

## Contents
[Install](#install) · [Quick start](#quick-start) · [CLI reference](#cli-reference) · [QR payments](#qr-payments) · [Mining](#mining) · [How it works](#how-it-works) · [Limitations](#limitations) · [Development](#development)

## Install

Download a binary for your platform from the [latest release](https://github.com/OWNER/qsafecoin/releases/latest), or build from source with a recent stable Rust toolchain:

```bash
git clone https://github.com/OWNER/qsafecoin
cd qsafecoin
cargo build --release
./target/release/qsafecoin --help
```

## Quick start

The fastest way to see it work is the demo: two connected miner nodes, each with its own wallet and web UI, in **one terminal**.

```bash
qsafecoin demo
```

Open <http://127.0.0.1:8333> and <http://127.0.0.1:8334>. In each page you can create wallets, start or stop mining, send coins and see activity. To pay a wallet on the *other* node, click **Receive (QR)** there and scan the code (or copy the `qsc1…` address) in the first page.

For a single node with a persistent wallet folder:

```bash
qsafecoin ui --home ~/qsafecoin      # then open http://127.0.0.1:8333
```

> Both commands use the **fast** chain profile (10-second blocks) so you can see results immediately. Use `--chain btc` for Bitcoin's real 10-minute / 2016-block schedule. All nodes on a network must use the same profile.

## CLI reference

```text
qsafecoin demo      [--nodes 2] [--port 8333] [--home demo]    connected miner nodes + web UIs in one terminal
qsafecoin ui        [--listen 127.0.0.1:8333] [--home DIR]     one node + web UI

qsafecoin wallet new <FILE> [--scheme xmss|mldsa] [--height 6]
qsafecoin wallet show <FILE>
qsafecoin receive   --wallet FILE [--amount COINS] [--png FILE]       show / save a payment QR
qsafecoin scan      <IMAGE>                                           read a QR image (pays nothing)
qsafecoin send      --wallet FILE --node HOST:PORT (--to ADDRESS|URI | --qr IMAGE) [--amount COINS] [--fee COINS]
qsafecoin balance   --node HOST:PORT (ADDRESS | --wallet FILE)

qsafecoin miner     --node HOST:PORT --wallet FILE [--blocks N] [--threads N]
qsafecoin mine      --wallet FILE --data FILE [--blocks N]            solo-mine a local chain file
qsafecoin node      [--listen A] [--wallet F] [--wallets-dir D] [--data F] [--peer HOST:PORT]... [--mine]
qsafecoin bench                                                       time signing, verifying and mining
```

Amounts are in **coins (QSC)** with up to 8 decimals (`1.5`, `0.00000123`). Run `qsafecoin --help` for everything. `qsafecoin <command> --help` shows the same help.

### Wallets

```bash
qsafecoin wallet new alice.json                    # hash-based (XMSS-style): 64 one-time keys by default
qsafecoin wallet new bob.json --scheme mldsa       # ML-DSA-44: stateless, no key budget
qsafecoin wallet show alice.json
```

A wallet file holds your **secret seed** (file mode `0600`). Back it up, never share it, and never run two copies of a hash-based wallet, because reusing a one-time key weakens it (white paper §3.3).

## QR payments

Payments are exchanged as URIs, `qsc:ADDRESS?amount=1.5`, rendered as QR codes.

```bash
# receiver: show a request in the terminal and save it as an image
qsafecoin receive --wallet alice.json --amount 2.5 --png pay-me.png

# anyone: inspect what a QR image asks for, without paying
qsafecoin scan pay-me.png

# payer: pay by scanning the image (the amount comes from the QR)
qsafecoin send --wallet bob.json --node 127.0.0.1:8333 --qr pay-me.png

# or pay a URI / address directly
qsafecoin send --wallet bob.json --node 127.0.0.1:8333 --to qsc1... --amount 0.5
```

In the web UI, **Receive (QR)** draws the code and **Scan QR** reads one with your webcam (or **Upload QR image**). Browsers only allow camera access on `localhost` or HTTPS, so camera scanning works on the machine running the node; elsewhere use the image upload or the CLI.

Addresses are Bech32m (`qsc1…`), whose checksum catches typos. `send` checks the destination, your balance and the amount *before* it burns a one-time key.

## Mining

```bash
# 1. run a node (it needs no wallet of its own)
qsafecoin node --listen 127.0.0.1:8333 --data chain.jsonl

# 2. mine for it from any machine that can reach it; rewards go to YOUR wallet
qsafecoin wallet new miner.json
qsafecoin miner --node 127.0.0.1:8333 --wallet miner.json

# check what you've earned (rewards mature after a few blocks, like Bitcoin)
qsafecoin balance --node 127.0.0.1:8333 --wallet miner.json
```

`miner` fetches a block template, searches for a nonce on all cores (about 110 MH/s on one laptop; the first 64 header bytes are hashed once so each attempt is a single compression) and submits the block. It refreshes the template periodically so it never works long on a stale tip. `qsafecoin node --mine` / the web UI's *Start mining* mine to a wallet the node itself holds.

## How it works

| | |
|---|---|
| **Consensus** | SHA-256 proof-of-work, most cumulative work wins, difficulty retargeted every N blocks (max 4× per step), reorgs return orphaned payments to the mempool |
| **Money** | 50 QSC subsidy halving every 210,000 blocks → 2,099,999,997,690,000 base units (20,999,999.9769 QSC, Bitcoin's exact cap); 8 decimals; coinbase maturity |
| **Accounts** | balance + nonce + one-time-key floor per address (not UTXOs) |
| **Signatures** | WOTS+-style Winternitz one-time signatures under a Merkle tree (2,356 B at 64 keys), or ML-DSA-44 (3,732 B incl. public key) |
| **Addresses** | hash commitment to the Merkle root (or ML-DSA key), shown as Bech32m `qsc1…` |
| **Network** | line-delimited JSON over TCP with acknowledgements; HTTP + web UI on the same port |

The [white paper](https://OWNER.github.io/qsafecoin/whitepaper.html) explains the design, the attacker-success tables, the size/speed trade-offs and the known weaknesses in the style of Bitcoin's.

## Limitations

- **Unaudited prototype; no public network.** The hash-chain function follows WOTS+ in structure but is *not* RFC 8391 XMSS or any standardised scheme.
- **Stateful keys.** Hash-based addresses can sign only `2^h` times and must never reuse a key. Restoring an old wallet backup can cause reuse.
- **Big transactions** (2.4–3.8 KB). Throughput on the `btc` profile is ≈1.7 tx/s.
- Wallet seeds are not encrypted at rest; the peer protocol is unauthenticated with no peer discovery or rate limiting; block timestamps have no future-time limit; light clients cannot verify balances yet.
- The web UI has no authentication: keep nodes on `127.0.0.1`.

Full list: white paper §12 and [SECURITY.md](SECURITY.md).

## Development

```bash
cargo test                                   # 68 tests: unit, integration, live multi-node network
cargo clippy --all-targets -- -D warnings
cargo fmt --check
cargo llvm-cov --ignore-filename-regex 'main.rs|tests/'    # needs cargo-llvm-cov; 100% lines & functions
node tests/js/qr_roundtrip.js qsc1...        # checks the web UI's QR generator + scanner agree
./scripts/build-whitepaper.sh                # rebuild docs/whitepaper.pdf (needs Chrome/Chromium)
```

Layout: `src/` (library + CLI), `ui/` (single-file web wallet and bundled QR libraries), `tests/`, `docs/` (GitHub Pages site and white paper), `.github/workflows/` (CI, release, Pages). See [CONTRIBUTING.md](CONTRIBUTING.md).

## License

MIT, see [LICENSE](LICENSE). Bundled third-party code is listed in [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md).

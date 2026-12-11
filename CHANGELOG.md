# Changelog

All notable changes to this project are documented here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and the project uses [Semantic Versioning](https://semver.org/).

## [0.1.0] - 2026-12-11

First public release (prototype, unaudited).

### Added
- Proof-of-work chain with fork choice by cumulative work, proportional difficulty retargeting (max 4× per step), halving subsidy with Bitcoin's exact 21M cap, and coinbase maturity.
- Two signature schemes: WOTS+-style hash-based one-time signatures under a Merkle tree, and ML-DSA-44 (FIPS 204). The chain enforces a per-account one-time-key floor.
- Bech32m `qsc1…` addresses and `qsc:` payment URIs.
- CLI: `demo`, `ui`, `node`, `wallet`, `receive`, `scan`, `send`, `balance`, `miner`, `mine`, `bench`.
- QR payments in the CLI (terminal QR, PNG export, scan from image) and in the web wallet (receive QR, webcam / image scan).
- Web wallet: create wallets, mine, send, activity feed with confirmation status.
- External-miner API (`/api/template`, `/api/block`).
- White paper and GitHub Pages site.

### Fixed
- Payments confirmed only on an abandoned branch are returned to the mempool after a reorg instead of being lost.
- A lost hash-based payment no longer freezes its wallet: the one-time key index is independent of the nonce.
- Sending to yourself or a zero amount is rejected up front instead of queueing forever.

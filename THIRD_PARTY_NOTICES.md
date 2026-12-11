# Third-party notices

QSafe Coin is MIT licensed (see `LICENSE`). It bundles and depends on the following.

## Bundled in the web UI (`ui/`)

| File | Project | Version | License |
|---|---|---|---|
| `ui/qrcode.js` | [qrcode-generator](https://github.com/kazuhikoarase/qrcode-generator) by Kazuhiko Arase | 1.4.4 | MIT |
| `ui/jsqr.js` | [jsQR](https://github.com/cozmo/jsQR) by Cosmo Wolfe | 1.4.0 | Apache-2.0 |

Both are served by the node itself, so the web UI never loads code from a CDN.

## Rust dependencies

Resolved by `Cargo.lock`; all are permissively licensed (MIT and/or Apache-2.0, plus BSD/ISC variants).
Notable ones: [`fips204`](https://crates.io/crates/fips204) (ML-DSA, FIPS 204), [`sha2`](https://crates.io/crates/sha2),
[`serde`](https://crates.io/crates/serde), [`qrcode`](https://crates.io/crates/qrcode), [`rqrr`](https://crates.io/crates/rqrr),
[`image`](https://crates.io/crates/image).
Run `cargo install cargo-about && cargo about generate` for a full per-crate license report.

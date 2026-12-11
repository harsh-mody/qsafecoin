# Contributing

Thanks for helping! This is a research prototype, so review of the **design** is as valuable as code.

## Before you open a pull request

```bash
cargo fmt
cargo clippy --all-targets -- -D warnings
cargo test
cargo llvm-cov --ignore-filename-regex 'main.rs|tests/' --fail-under-lines 100   # optional locally; enforced in CI
```

- Every new line of library code needs a test; the project keeps **100% line and function coverage**.
- Consensus changes (anything in `chain.rs`, `block.rs`, `tx.rs`, `xmss.rs`) need a test for the accepting *and* the rejecting side, and a note in the white paper if they change the rules.
- Keep wallet and key handling conservative: never write a secret without `0600` permissions, and never release a signature before the one-time-key counter is saved.
- Do not commit wallet files, chain data or `demo/` output (see `.gitignore`).

## Reporting security issues

Please do **not** open a public issue for a vulnerability. See [SECURITY.md](SECURITY.md).

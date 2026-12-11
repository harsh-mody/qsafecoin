# Security policy

QSafe Coin is an **unaudited research prototype**. Do not use it to hold real value.

## Reporting a vulnerability

Use GitHub's private vulnerability reporting ("Security" tab → "Report a vulnerability") for this repository. Please include steps to reproduce and the affected version. We aim to acknowledge reports within a week.

## Known limitations (not vulnerabilities)

These are documented in white paper §12 and are tracked as future work:

- The hash-chain construction is not a standardised scheme and has not been independently analysed.
- Hash-based wallets are stateful; restoring or copying a wallet file can cause one-time-key reuse.
- Wallet seeds are stored unencrypted (file mode `0600` on Unix).
- The peer protocol is unauthenticated and has no peer discovery or rate limiting.
- Block timestamps have no future-time limit or median-time-past rule.
- The web UI / API has no authentication; bind nodes to `127.0.0.1` only.

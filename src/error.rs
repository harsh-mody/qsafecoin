use std::fmt;

#[derive(Debug, PartialEq)]
pub enum Error {
    BadSignature,
    BadNonce,
    BadAmount,
    Overflow,
    InsufficientFunds,
    SelfSend,
    PoolFull,
    Forbidden,
    KeyReuse,
    WalletExhausted,
    Block(&'static str),
    Wallet(&'static str),
    Net(&'static str),
    Usage(String),
    Io(String),
    Json(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::BadSignature => f.write_str("invalid signature"),
            Error::BadNonce => f.write_str("wrong transaction number (nonce) for this account"),
            Error::BadAmount => f.write_str("the amount must be greater than zero"),
            Error::Overflow => f.write_str("amount overflow"),
            Error::InsufficientFunds => f.write_str("insufficient funds (payments already pending count too)"),
            Error::SelfSend => f.write_str("you can't send coins to yourself"),
            Error::PoolFull => f.write_str("the node's mempool is full"),
            Error::Forbidden => f.write_str("this endpoint is disabled on public nodes"),
            Error::KeyReuse => {
                f.write_str("this one-time signing key was already used (wallet out of sync with the chain)")
            }
            Error::WalletExhausted => {
                f.write_str("this wallet has used all its one-time keys; create a new wallet and move your coins")
            }
            Error::Block(m) | Error::Wallet(m) | Error::Net(m) => f.write_str(m),
            Error::Usage(m) => f.write_str(m),
            Error::Io(m) => write!(f, "i/o error: {m}"),
            Error::Json(m) => write!(f, "malformed data: {m}"),
        }
    }
}

impl std::error::Error for Error {}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Error::Io(e.to_string())
    }
}

impl From<serde_json::Error> for Error {
    fn from(e: serde_json::Error) -> Self {
        Error::Json(e.to_string())
    }
}

pub type Result<T> = std::result::Result<T, Error>;

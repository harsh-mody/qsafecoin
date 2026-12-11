//! Hashing, hex and small parallelism helpers shared by every module.
use sha2::{Digest, Sha256};

pub type Hash = [u8; 32];
pub type Addr = Hash;

/// SHA-256 over the concatenation of `parts` (no intermediate allocation).
pub fn sha(parts: &[&[u8]]) -> Hash {
    let mut h = Sha256::new();
    for p in parts {
        h.update(p);
    }
    h.finalize().into()
}

pub fn to_hex(b: &[u8]) -> String {
    const D: &[u8; 16] = b"0123456789abcdef";
    let mut s = String::with_capacity(b.len() * 2);
    for &x in b {
        s.push(D[(x >> 4) as usize] as char);
        s.push(D[(x & 15) as usize] as char);
    }
    s
}

fn nib(c: u8) -> Option<u8> {
    match c {
        b'0'..=b'9' => Some(c - b'0'),
        b'a'..=b'f' => Some(c - b'a' + 10),
        b'A'..=b'F' => Some(c - b'A' + 10),
        _ => None,
    }
}

pub fn from_hex(s: &str) -> Option<Vec<u8>> {
    let b = s.as_bytes();
    if !b.len().is_multiple_of(2) {
        return None;
    }
    b.chunks(2).map(|c| Some(nib(c[0])? << 4 | nib(c[1])?)).collect()
}

pub fn hash_from_hex(s: &str) -> Option<Hash> {
    from_hex(s)?.try_into().ok()
}

/// Base units per coin (8 decimals, like Bitcoin).
pub const COIN: u64 = 100_000_000;

/// Parse a decimal coin amount such as `12`, `0.5` or `.00000123` into base units.
pub fn parse_coins(s: &str) -> Option<u64> {
    let (whole, frac) = s.trim().split_once('.').unwrap_or((s.trim(), ""));
    let digits = whole.bytes().chain(frac.bytes());
    if (whole.is_empty() && frac.is_empty()) || frac.len() > 8 || !digits.into_iter().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let w: u64 = if whole.is_empty() { 0 } else { whole.parse().ok()? };
    let f: u64 = format!("{frac:0<8}").parse().ok()?; // "5" -> "50000000"
    w.checked_mul(COIN)?.checked_add(f)
}

/// Format base units as a coin amount without trailing zeros (`1250000000` -> `12.5`).
pub fn format_coins(n: u64) -> String {
    let (w, f) = (n / COIN, n % COIN);
    if f == 0 { w.to_string() } else { format!("{w}.{f:08}").trim_end_matches('0').to_string() }
}

pub fn leading_zero_bits(h: &Hash) -> u32 {
    let mut n = 0;
    for &b in h {
        n += b.leading_zeros();
        if b != 0 {
            break;
        }
    }
    n
}

/// Run `f(0..n)` across all cores, preserving order.
pub fn par_map<T: Send, F: Fn(usize) -> T + Sync>(n: usize, f: F) -> Vec<T> {
    if n <= 1 {
        return (0..n).map(f).collect();
    }
    let threads = std::thread::available_parallelism().map_or(1, |p| p.get()).min(n);
    let chunk = n.div_ceil(threads);
    let f = &f;
    std::thread::scope(|s| {
        let handles: Vec<_> = (0..n)
            .step_by(chunk)
            .map(|lo| s.spawn(move || (lo..(lo + chunk).min(n)).map(f).collect::<Vec<T>>()))
            .collect();
        handles.into_iter().flat_map(|h| h.join().expect("worker panicked")).collect()
    })
}

/// Serde adapter: `Vec<u8>` <-> hex string.
pub mod hexvec {
    use serde::{Deserialize, Deserializer, Serializer, de::Error};
    pub fn serialize<S: Serializer>(v: &[u8], s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&super::to_hex(v))
    }
    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<u8>, D::Error> {
        let s = String::deserialize(d)?;
        super::from_hex(&s).ok_or_else(|| D::Error::custom("bad hex"))
    }
}

/// Serde adapter: 32-byte hash <-> hex string.
pub mod hexhash {
    use super::Hash;
    use serde::{Deserialize, Deserializer, Serializer, de::Error};
    pub fn serialize<S: Serializer>(v: &Hash, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&super::to_hex(v))
    }
    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Hash, D::Error> {
        let s = String::deserialize(d)?;
        super::hash_from_hex(&s).ok_or_else(|| D::Error::custom("bad hash"))
    }
}

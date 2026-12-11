//! Human-friendly addresses: Bech32m (BIP-350) with prefix `qsc`, e.g. `qsc1…`.
//! The checksum catches typos, and the all-lowercase alphabet is QR-friendly.
use crate::util::{Addr, hash_from_hex};

pub const HRP: &str = "qsc";
const CHARSET: &[u8; 32] = b"qpzry9x8gf2tvdw0s3jn54khce6mua7l";
const BECH32M: u32 = 0x2bc8_30a3;

fn polymod(values: &[u8]) -> u32 {
    const GEN: [u32; 5] = [0x3b6a_57b2, 0x2650_8e6d, 0x1ea1_19fa, 0x3d42_33dd, 0x2a14_62b3];
    let mut chk = 1u32;
    for &v in values {
        let top = chk >> 25;
        chk = (chk & 0x01ff_ffff) << 5 ^ u32::from(v);
        for (i, g) in GEN.iter().enumerate() {
            if (top >> i) & 1 == 1 {
                chk ^= g;
            }
        }
    }
    chk
}

fn expand(hrp: &str) -> Vec<u8> {
    let b = hrp.as_bytes();
    b.iter().map(|c| c >> 5).chain([0]).chain(b.iter().map(|c| c & 31)).collect()
}

/// Regroup bits (`from` -> `to` bits per value). With `pad`, a short tail is zero-padded;
/// without it, leftover bits must be zero and fewer than `from`.
fn convert(data: &[u8], from: u32, to: u32, pad: bool) -> Option<Vec<u8>> {
    let (mut acc, mut bits, mut out) = (0u32, 0u32, Vec::new());
    for &v in data {
        acc = acc << from | u32::from(v);
        bits += from;
        while bits >= to {
            bits -= to;
            out.push(((acc >> bits) & ((1 << to) - 1)) as u8);
        }
    }
    if pad && bits > 0 {
        out.push(((acc << (to - bits)) & ((1 << to) - 1)) as u8);
    } else if !pad && (bits >= from || (acc << (to - bits)) & ((1 << to) - 1) != 0) {
        return None;
    }
    Some(out)
}

/// Raw Bech32m encode of 5-bit `data`.
pub fn bech32m_encode(hrp: &str, data: &[u8]) -> String {
    let mut values = expand(hrp);
    values.extend_from_slice(data);
    values.extend([0; 6]);
    let chk = polymod(&values) ^ BECH32M;
    let tail = (0..6).map(|i| ((chk >> (5 * (5 - i))) & 31) as u8);
    let body: String = data.iter().copied().chain(tail).map(|d| CHARSET[d as usize] as char).collect();
    format!("{hrp}1{body}")
}

/// Raw Bech32m decode: returns `(hrp, 5-bit data)` if the checksum is valid.
pub fn bech32m_decode(s: &str) -> Option<(String, Vec<u8>)> {
    if s.chars().any(|c| c.is_ascii_uppercase()) && s.chars().any(|c| c.is_ascii_lowercase()) {
        return None; // mixed case is invalid
    }
    let s = s.to_ascii_lowercase();
    let (hrp, body) = s.rsplit_once('1')?;
    let data: Vec<u8> =
        body.bytes().map(|c| CHARSET.iter().position(|&x| x == c).map(|p| p as u8)).collect::<Option<_>>()?;
    if hrp.is_empty() || data.len() < 6 {
        return None;
    }
    let mut values = expand(hrp);
    values.extend_from_slice(&data);
    (polymod(&values) == BECH32M).then(|| (hrp.to_string(), data[..data.len() - 6].to_vec()))
}

pub fn encode(addr: &Addr) -> String {
    bech32m_encode(HRP, &convert(addr, 8, 5, true).expect("8->5 with padding never fails"))
}

pub fn decode(s: &str) -> Option<Addr> {
    let (hrp, data) = bech32m_decode(s.trim())?;
    (hrp == HRP).then_some(())?;
    convert(&data, 5, 8, false)?.try_into().ok()
}

/// Accept either a `qsc1…` address or the raw 64-character hex form.
pub fn parse(s: &str) -> Option<Addr> {
    let s = s.trim();
    decode(s).or_else(|| hash_from_hex(s))
}

/// Parse a payment request: `qsc:ADDRESS[?amount=1.5]` or a bare address.
/// Returns the address and the optional amount text.
pub fn parse_uri(s: &str) -> Option<(Addr, Option<String>)> {
    let s = s.trim();
    let rest = s.strip_prefix("qsc:").unwrap_or(s);
    let (addr, query) = rest.split_once('?').unwrap_or((rest, ""));
    let amount = query.split('&').find_map(|kv| kv.strip_prefix("amount=")).map(str::to_string);
    Some((parse(addr)?, amount))
}

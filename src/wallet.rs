//! Wallets: stateful hash-based (XMSS/WOTS+) or stateless ML-DSA-44 (FIPS 204).
use crate::error::{Error, Result};
use crate::tx::Signature;
use crate::util::{Addr, Hash, hexhash, sha};
use crate::xmss::XmssKey;
use fips204::ml_dsa_44::{KG, PrivateKey, PublicKey};
use fips204::traits::{KeyGen, SerDes, Signer, Verifier};
use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Scheme {
    Xmss,
    MlDsa,
}

impl Scheme {
    pub fn parse(s: &str) -> Result<Scheme> {
        match s {
            "xmss" => Ok(Scheme::Xmss),
            "mldsa" => Ok(Scheme::MlDsa),
            _ => Err(Error::Usage(format!("unknown scheme '{s}' (xmss|mldsa)"))),
        }
    }
}

enum Kind {
    Xmss { key: Box<XmssKey>, next: u64 },
    MlDsa { pk: Vec<u8>, sk: Box<PrivateKey> }, // boxed: a 12 KB key would bloat every `Kind`
}

pub struct Wallet {
    seed: Hash,
    height: u8,
    kind: Kind,
}

#[derive(Serialize, Deserialize)]
struct File {
    scheme: Scheme,
    #[serde(with = "hexhash")]
    seed: Hash,
    height: u8,
    next_leaf: u64,
}

pub fn mldsa_address(pk: &[u8]) -> Addr {
    sha(&[&[0x11], pk])
}

/// Verify an ML-DSA-44 signature; returns the signer's address.
pub fn mldsa_verify(msg: &Hash, pk: &[u8], sig: &[u8]) -> Option<Addr> {
    let pkey = PublicKey::try_from_bytes(pk.try_into().ok()?).ok()?;
    pkey.verify(msg, sig.try_into().ok()?, &[]).then(|| mldsa_address(pk))
}

impl Wallet {
    pub fn random(scheme: Scheme, height: u8) -> Result<Wallet> {
        let mut seed = [0u8; 32];
        getrandom::fill(&mut seed).expect("OS randomness");
        Wallet::from_seed(scheme, seed, height, 0)
    }

    pub fn from_seed(scheme: Scheme, seed: Hash, height: u8, next_leaf: u64) -> Result<Wallet> {
        let kind = match scheme {
            Scheme::Xmss => {
                if !(1..=crate::xmss::MAX_HEIGHT).contains(&height) {
                    return Err(Error::Wallet("height must be 1..=16"));
                }
                Kind::Xmss { key: Box::new(XmssKey::new(&seed, height)), next: next_leaf }
            }
            Scheme::MlDsa => {
                let (pk, sk) = KG::keygen_from_seed(&seed);
                Kind::MlDsa { pk: pk.into_bytes().to_vec(), sk: Box::new(sk) }
            }
        };
        Ok(Wallet { seed, height, kind })
    }

    pub fn scheme(&self) -> Scheme {
        match self.kind {
            Kind::Xmss { .. } => Scheme::Xmss,
            Kind::MlDsa { .. } => Scheme::MlDsa,
        }
    }

    pub fn address(&self) -> Addr {
        match &self.kind {
            Kind::Xmss { key, .. } => key.address(),
            Kind::MlDsa { pk, .. } => mldsa_address(pk),
        }
    }

    /// One-time keys left (XMSS) or `None` for stateless ML-DSA.
    pub fn remaining(&self) -> Option<u64> {
        match &self.kind {
            Kind::Xmss { key, next } => Some(key.capacity().saturating_sub(*next)),
            Kind::MlDsa { .. } => None,
        }
    }

    /// Never sign with a one-time key index below `leaf` (the chain's floor for this account).
    pub fn skip_to(&mut self, leaf: u64) {
        if let Kind::Xmss { next, .. } = &mut self.kind {
            *next = (*next).max(leaf);
        }
    }

    /// Sign `msg`. XMSS burns the next one-time key; the caller must persist the wallet
    /// (`save`) before releasing the signature, or a crash could make it reuse the key.
    pub fn sign(&mut self, msg: &Hash) -> Result<Signature> {
        match &mut self.kind {
            Kind::Xmss { key, next } => {
                if *next >= key.capacity() {
                    return Err(Error::WalletExhausted);
                }
                let data = key.sign(msg, *next as u32);
                *next += 1;
                Ok(Signature::Xmss { data })
            }
            Kind::MlDsa { pk, sk } => {
                let sig = sk.try_sign(msg, &[]).expect("ML-DSA signing");
                Ok(Signature::Mldsa { pk: pk.clone(), sig: sig.to_vec() })
            }
        }
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        let next_leaf = match &self.kind {
            Kind::Xmss { next, .. } => *next,
            Kind::MlDsa { .. } => 0,
        };
        let file = File { scheme: self.scheme(), seed: self.seed, height: self.height, next_leaf };
        let tmp = path.with_extension("tmp");
        std::fs::write(&tmp, serde_json::to_vec_pretty(&file).expect("plain struct serializes"))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600))?; // seed is a secret: owner-only
        }
        std::fs::rename(&tmp, path)?; // atomic: never a half-written key state
        Ok(())
    }

    pub fn load(path: &Path) -> Result<Wallet> {
        let f: File = serde_json::from_slice(&std::fs::read(path)?)?;
        Wallet::from_seed(f.scheme, f.seed, f.height, f.next_leaf)
    }
}

//! Transactions and the two signature schemes they can carry.
use crate::error::{Error, Result};
use crate::util::{Addr, Hash, hexhash, hexvec, sha};
use crate::wallet::{Wallet, mldsa_verify};
use crate::xmss;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "scheme", rename_all = "lowercase")]
pub enum Signature {
    Xmss {
        #[serde(with = "hexvec")]
        data: Vec<u8>,
    },
    Mldsa {
        #[serde(with = "hexvec")]
        pk: Vec<u8>,
        #[serde(with = "hexvec")]
        sig: Vec<u8>,
    },
}

impl Signature {
    /// Verify over `msg`; returns the signer's address.
    pub fn verify(&self, msg: &Hash) -> Option<Addr> {
        match self {
            Signature::Xmss { data } => {
                let (ps, root, _) = xmss::root_from_sig(msg, data)?;
                Some(xmss::address(&ps, &root))
            }
            Signature::Mldsa { pk, sig } => mldsa_verify(msg, pk, sig),
        }
    }

    /// The one-time key index an XMSS signature used (`None` for stateless schemes).
    pub fn leaf(&self) -> Option<u64> {
        match self {
            Signature::Xmss { data } => data.first_chunk::<4>().map(|b| u64::from(u32::from_be_bytes(*b))),
            Signature::Mldsa { .. } => None,
        }
    }

    pub fn digest(&self) -> Hash {
        match self {
            Signature::Xmss { data } => sha(&[&[1], data]),
            Signature::Mldsa { pk, sig } => sha(&[&[2], pk, sig]),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Tx {
    #[serde(with = "hexhash")]
    pub from: Addr,
    #[serde(with = "hexhash")]
    pub to: Addr,
    pub amount: u64,
    pub fee: u64,
    pub nonce: u64,
    pub sig: Signature,
}

impl Tx {
    /// The signed message: everything except the signature itself.
    pub fn signing_digest(from: &Addr, to: &Addr, amount: u64, fee: u64, nonce: u64) -> Hash {
        sha(&[&[0x20], from, to, &amount.to_be_bytes(), &fee.to_be_bytes(), &nonce.to_be_bytes()])
    }

    pub fn new_signed(w: &mut Wallet, to: Addr, amount: u64, fee: u64, nonce: u64) -> Result<Tx> {
        let from = w.address();
        let sig = w.sign(&Tx::signing_digest(&from, &to, amount, fee, nonce))?;
        Ok(Tx { from, to, amount, fee, nonce, sig })
    }

    /// Transaction id; commits to the signature too.
    pub fn id(&self) -> Hash {
        sha(&[
            &[0x21],
            &Tx::signing_digest(&self.from, &self.to, self.amount, self.fee, self.nonce),
            &self.sig.digest(),
        ])
    }

    pub fn leaf(&self) -> Option<u64> {
        self.sig.leaf()
    }

    /// Stateless validity: the signature must belong to `from`.
    pub fn verify(&self) -> Result<()> {
        let msg = Tx::signing_digest(&self.from, &self.to, self.amount, self.fee, self.nonce);
        match self.sig.verify(&msg) {
            Some(addr) if addr == self.from => Ok(()),
            _ => Err(Error::BadSignature),
        }
    }
}

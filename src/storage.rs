//! Append-only JSON-lines chain store with atomic full rewrites.
use crate::block::Block;
use crate::chain::{Chain, Params};
use crate::error::{Error, Result};
use std::io::Write;
use std::path::Path;

pub fn append_block(path: &Path, b: &Block) -> Result<()> {
    let mut f = std::fs::OpenOptions::new().create(true).append(true).open(path)?;
    f.write_all(serde_json::to_string(b)?.as_bytes())?;
    f.write_all(b"\n")?;
    f.sync_data()?;
    Ok(())
}

pub fn save_chain(path: &Path, c: &Chain) -> Result<()> {
    let tmp = path.with_extension("tmp");
    let mut out = Vec::new();
    for b in &c.all_blocks()[1..] {
        serde_json::to_writer(&mut out, b)?;
        out.push(b'\n');
    }
    std::fs::write(&tmp, out)?;
    std::fs::rename(&tmp, path)?;
    Ok(())
}

/// Load and fully re-validate. A missing file is an empty chain.
pub fn load_chain(path: &Path, params: Params) -> Result<Chain> {
    let mut chain = Chain::new(params);
    if !path.exists() {
        return Ok(chain);
    }
    for line in std::fs::read_to_string(path)?.lines() {
        chain.add_block(serde_json::from_str(line)?).map_err(|_| {
            Error::Block("saved chain does not follow the current rules (different --chain/--bits, or a corrupt file)")
        })?;
    }
    Ok(chain)
}

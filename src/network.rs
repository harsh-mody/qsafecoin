//! Seed nodes and local data directories used by `qsafecoin start` / `seed`.
use std::ffi::OsString;
use std::path::PathBuf;

/// Seed nodes shipped with this build (`network/seeds.txt`).
pub fn builtin_seeds() -> Vec<String> {
    parse_seeds(include_str!("../network/seeds.txt"))
}

/// One `HOST:PORT` per line; blank lines and `#` comments are ignored.
pub fn parse_seeds(text: &str) -> Vec<String> {
    text.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')).map(String::from).collect()
}

/// `~/<name>` (or `./<name>` when no home directory is known).
pub fn default_home(home: Option<OsString>, name: &str) -> PathBuf {
    home.map_or_else(|| PathBuf::from(name), |h| PathBuf::from(h).join(name))
}

/// The current user's home directory from the environment (`HOME`, or `USERPROFILE` on Windows).
pub fn user_home() -> Option<OsString> {
    std::env::var_os("HOME").or(std::env::var_os("USERPROFILE"))
}

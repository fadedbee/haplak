//! Whether stopped nodes' databases agree: each file's position in the log and its
//! full-state hash (the hash its dump would end with, see [`crate::core::dump`]), the same
//! on every node at the same slot. Databases stopped at the same slot must hold exactly the
//! same.

use crate::core::digest::hex;
use std::path::{Path, PathBuf};

/// One database file's position and state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileState {
    pub path: PathBuf,
    /// The next slot and command index it would apply.
    pub next_slot: u64,
    pub next_index: u64,
    /// Its full-state hash, in hex.
    pub hash: String,
}

/// Every file's state, and whether they all agree.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Verified {
    pub files: Vec<FileState>,
}

impl Verified {
    /// Every file is at the same slot with the same contents.
    pub fn agree(&self) -> bool {
        self.files.windows(2).all(|w| (w[0].next_slot, &w[0].hash) == (w[1].next_slot, &w[1].hash))
    }

    /// A line per file, and with several, whether they agree.
    pub fn report(&self) -> String {
        let mut out: Vec<String> = self.files.iter().map(|f| format!("{}: next slot {}, next index {}, state {}", f.path.display(), f.next_slot, f.next_index, f.hash)).collect();
        if self.files.len() > 1 {
            out.push(if self.agree() {
                format!("agree: all {} databases are at slot {} with identical contents", self.files.len(), self.files[0].next_slot)
            } else {
                "DIFFER: the databases are not all at the same slot with the same contents".to_string()
            });
        }
        out.join("\n")
    }
}

/// Reads each database file (opened read-only: its node must be stopped). Fails on the
/// first file that can't be read, naming it.
pub fn verify(files: &[impl AsRef<Path>]) -> Result<Verified, String> {
    let mut states = Vec::new();
    for file in files {
        let file = file.as_ref();
        let dumped = redb::ReadOnlyDatabase::open(file)
            .map_err(|e| e.to_string())
            .and_then(|db| crate::dump::state_hash(&db).map_err(|e| e.to_string()))
            .map_err(|e| format!("{}: {e}", file.display()))?;
        states.push(FileState { path: file.to_path_buf(), next_slot: dumped.header.slot, next_index: dumped.header.index, hash: hex(&dumped.hash) });
    }
    Ok(Verified { files: states })
}

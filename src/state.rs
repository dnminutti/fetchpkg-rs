//! Resume state, stored in the same format as the original C# application.

use crate::manifest::Manifest;
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeSet,
    fmt::Write as _,
    fs::{self, File},
    io::Write as _,
    path::{Path, PathBuf},
};
use url::Url;

const VERSION: u32 = 2;

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Document {
    version: u32,
    manifest_url: String,
    manifest_fingerprint: String,
    total_size: u64,
    output_initialized: bool,
    completed_segments: BTreeSet<String>,
}

pub struct State {
    path: PathBuf,
    document: Document,
}

pub fn state_path(output: &Path) -> PathBuf {
    let mut path = output.as_os_str().to_owned();
    path.push(".fetchpkg.state.json");
    path.into()
}

fn read(output: &Path) -> Option<Document> {
    serde_json::from_slice(&fs::read(state_path(output)).ok()?).ok()
}

/// Whether `output` is a partial download of `source`.
pub fn belongs_to(output: &Path, source: &Url) -> bool {
    read(output).is_some_and(|document| document.manifest_url == source.as_str())
}

impl State {
    /// Returns the state of an interrupted download if it matches the manifest exactly.
    pub fn resume(output: &Path, manifest: &Manifest) -> Option<Self> {
        let document = read(output)?;
        let matches = document.version == VERSION
            && document.manifest_url == manifest.source.as_str()
            && document.total_size == manifest.size
            && document.output_initialized
            && document.manifest_fingerprint == fingerprint(manifest);
        matches.then(|| Self { path: state_path(output), document })
    }

    pub fn create(output: &Path, manifest: &Manifest) -> Result<Self> {
        let state = Self {
            path: state_path(output),
            document: Document {
                version: VERSION,
                manifest_url: manifest.source.to_string(),
                manifest_fingerprint: fingerprint(manifest),
                total_size: manifest.size,
                output_initialized: true,
                completed_segments: BTreeSet::new(),
            },
        };
        state.save()?;
        Ok(state)
    }

    pub fn is_completed(&self, key: &str) -> bool {
        self.document.completed_segments.contains(key)
    }

    pub fn mark_completed(&mut self, key: String) -> Result<()> {
        self.document.completed_segments.insert(key);
        self.save()
    }

    pub fn clear_piece(&mut self, index: usize) -> Result<()> {
        let prefix = format!("{index}:");
        self.document.completed_segments.retain(|key| !key.starts_with(&prefix));
        self.save()
    }

    pub fn delete(&self) -> Result<()> {
        fs::remove_file(&self.path).context("Could not delete the resume state")
    }

    /// Written to a temporary file and renamed, so a crash never leaves a torn state.
    fn save(&self) -> Result<()> {
        let mut temporary = self.path.clone().into_os_string();
        temporary.push(".tmp");
        let write = || -> std::io::Result<()> {
            let mut file = File::create(&temporary)?;
            file.write_all(&serde_json::to_vec(&self.document)?)?;
            file.sync_data()?;
            drop(file);
            replace(temporary.as_ref(), &self.path)
        };
        write().context("Could not save the resume state")
    }
}

/// On Windows, an antivirus or indexer reading the old file blocks the rename for a moment.
fn replace(from: &Path, to: &Path) -> std::io::Result<()> {
    let mut attempts = if cfg!(windows) { 10 } else { 1 };
    loop {
        attempts -= 1;
        match fs::rename(from, to) {
            Err(error) if attempts > 0 && error.kind() == std::io::ErrorKind::PermissionDenied => {
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            result => return result,
        }
    }
}

fn fingerprint(manifest: &Manifest) -> String {
    let mut text = format!("{}\n{}\n", manifest.source, manifest.size);
    for piece in &manifest.pieces {
        let hash = piece.hash.as_deref().unwrap_or_default();
        let _ = writeln!(text, "{}|{}|{}|{}|{hash}", piece.index, piece.url, piece.offset, piece.len);
    }
    hex(&Sha256::digest(text))
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02X}")).collect()
}

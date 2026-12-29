//! Resumable multi-connection download that merges every piece into the final PKG.

use crate::{
    disk,
    manifest::{self, Manifest, Piece},
    state::{self, State},
};
use anyhow::{Context, Result, anyhow, bail};
use futures_util::{StreamExt, TryStreamExt, stream};
use reqwest::{Client, StatusCode, header};
use sha1::Sha1;
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File, OpenOptions, TryLockError},
    io,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering::Relaxed},
    },
    time::Duration,
};
use tokio::{sync::watch, task::spawn_blocking};
use tokio_util::sync::CancellationToken;
use url::Url;

const ATTEMPTS: u32 = 5;
const WRITE_BUFFER: usize = 1024 * 1024;
const USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 \
                          (KHTML, like Gecko) Chrome/140.0.0.0 Safari/537.36";

#[derive(Clone)]
pub struct Options {
    pub connections: usize,
    pub segment_size: u64,
    pub sparse: bool,
    pub verify: bool,
    pub ignore_ssl: bool,
    pub proxy: Option<String>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Stage {
    Preparing,
    Downloading,
    Verifying,
}

/// Live progress, read by the interface while the download runs.
pub struct Progress {
    pub done: AtomicU64,
    pub total: AtomicU64,
    pub stage: Mutex<(Stage, String)>,
}

impl Default for Progress {
    fn default() -> Self {
        Self {
            done: AtomicU64::new(0),
            total: AtomicU64::new(0),
            stage: Mutex::new((Stage::Preparing, "Loading manifest".into())),
        }
    }
}

impl Progress {
    fn set(&self, stage: Stage, details: String) {
        *self.stage.lock().unwrap() = (stage, details);
    }
}

pub struct Outcome {
    pub pieces: usize,
    pub resumed: bool,
}

#[derive(Clone)]
struct Segment {
    piece: Arc<Piece>,
    start: u64,
    len: u64,
}

impl Segment {
    fn key(&self) -> String {
        format!("{}:{}:{}", self.piece.index, self.start, self.len)
    }

    fn is_whole_piece(&self) -> bool {
        self.start == 0 && self.len == self.piece.len
    }
}

struct Transfer {
    http: Client,
    file: Arc<File>,
    state: Arc<Mutex<State>>,
    progress: Arc<Progress>,
    paused: watch::Receiver<bool>,
    connections: usize,
}

pub fn client(options: &Options) -> Result<Client> {
    // HTTP/1.1 on purpose: HTTP/2 would multiplex every range over a single TCP connection.
    let mut builder = Client::builder()
        .user_agent(USER_AGENT)
        .http1_only()
        .connect_timeout(Duration::from_secs(30))
        .read_timeout(Duration::from_secs(60))
        .tls_danger_accept_invalid_certs(options.ignore_ssl);
    if let Some(proxy) = &options.proxy {
        builder = builder.proxy(reqwest::Proxy::all(proxy).context("Invalid proxy URL")?);
    }
    builder.build().context("Could not create the HTTP client")
}

/// Downloads `source` into `output`. Returns `None` when cancelled, in which case the partial
/// file and its resume state are kept.
pub async fn run(
    source: &Url,
    output: &Path,
    options: &Options,
    progress: Arc<Progress>,
    paused: watch::Receiver<bool>,
    cancel: CancellationToken,
) -> Result<Option<Outcome>> {
    let work = download(source, output, options, progress, paused, &cancel);
    match cancel.run_until_cancelled(work).await {
        None => Ok(None),
        Some(Err(_)) if cancel.is_cancelled() => Ok(None),
        Some(result) => result.map(Some),
    }
}

async fn download(
    source: &Url,
    output: &Path,
    options: &Options,
    progress: Arc<Progress>,
    mut paused: watch::Receiver<bool>,
    cancel: &CancellationToken,
) -> Result<Outcome> {
    let http = client(options)?;
    let manifest = Arc::new(manifest::load(&http, source).await?);

    let (file, state, resumed) = {
        let (manifest, output, sparse) = (manifest.clone(), output.to_owned(), options.sparse);
        spawn_blocking(move || open_output(&manifest, output, sparse)).await??
    };

    let segments = split(&manifest.pieces, options.segment_size.max(1024 * 1024));
    let (completed, pending): (Vec<_>, Vec<_>) =
        segments.iter().cloned().partition(|segment| state.is_completed(&segment.key()));
    progress.total.store(manifest.pieces.iter().map(|piece| piece.len).sum(), Relaxed);
    progress.done.store(completed.iter().map(|segment| segment.len).sum(), Relaxed);

    let transfer = Transfer {
        http,
        file: Arc::new(file),
        state: Arc::new(Mutex::new(state)),
        progress: progress.clone(),
        paused: paused.clone(),
        connections: options.connections.clamp(1, 64),
    };
    let count = manifest.pieces.len();
    progress.set(Stage::Downloading, format!("{count} piece(s)"));
    transfer.fetch_all(pending).await?;

    if options.verify {
        for piece in &manifest.pieces {
            if piece.hash.is_none() {
                continue;
            }
            unpaused(&mut paused).await;
            let number = piece.index + 1;
            progress.set(Stage::Verifying, format!("Piece {number} of {count}"));
            if verify(&transfer.file, piece, cancel).await? {
                continue;
            }

            progress.set(Stage::Downloading, format!("Hash mismatch: retrying piece {number}"));
            transfer.state.lock().unwrap().clear_piece(piece.index)?;
            progress.done.fetch_sub(piece.len, Relaxed);
            let retry = segments.iter().filter(|s| s.piece.index == piece.index).cloned().collect();
            transfer.fetch_all(retry).await?;
            progress.set(Stage::Verifying, format!("Rechecking piece {number}"));
            if !verify(&transfer.file, piece, cancel).await? {
                // Do not let a later resume treat the bad data as complete.
                transfer.state.lock().unwrap().clear_piece(piece.index)?;
                bail!("Hash verification failed for piece {number} after a complete retry.");
            }
        }
    }

    let (file, state) = (transfer.file.clone(), transfer.state.clone());
    spawn_blocking(move || {
        file.sync_all().context("Could not flush the package to disk")?;
        state.lock().unwrap().delete()
    })
    .await??;
    Ok(Outcome { pieces: count, resumed })
}

fn open_output(manifest: &Manifest, output: PathBuf, sparse: bool) -> Result<(File, State, bool)> {
    if let Some(parent) = output.parent() {
        fs::create_dir_all(parent).with_context(|| format!("Could not create {}", parent.display()))?;
    }
    let length = fs::metadata(&output).ok().map(|metadata| metadata.len());
    let state_path = state::state_path(&output);
    if length.is_some() && !state_path.exists() {
        bail!("{} already exists and is not a partial download.", output.display());
    }

    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&output)
        .with_context(|| format!("Could not open {}", output.display()))?;
    // Filesystems without lock support are still usable.
    if let Err(TryLockError::WouldBlock) = file.try_lock() {
        bail!("Another process is already downloading {}.", output.display());
    }

    let state = (length == Some(manifest.size)).then(|| State::resume(&output, manifest)).flatten();
    if let Some(state) = state {
        return Ok((file, state, true));
    }

    // Drop the stale state first, so it can never describe the emptied file.
    if state_path.exists() {
        fs::remove_file(&state_path).context("Could not delete the old resume state")?;
    }
    let prepared = file.set_len(0).and_then(|()| {
        disk::prepare(&file, manifest.size, sparse)?;
        file.set_len(manifest.size)
    });
    let created = prepared
        .with_context(|| format!("Could not create a {} byte file", manifest.size))
        .and_then(|()| State::create(&output, manifest));
    match created {
        Ok(state) => Ok((file, state, false)),
        Err(error) => {
            // Leave no empty file behind that would block the next attempt.
            let _ = fs::remove_file(&output);
            Err(error)
        }
    }
}

fn split(pieces: &[Piece], size: u64) -> Vec<Segment> {
    let mut segments = Vec::new();
    for piece in pieces {
        let piece = Arc::new(piece.clone());
        let step = if piece.ranges { size } else { piece.len };
        let mut start = 0;
        while start < piece.len {
            let len = step.min(piece.len - start);
            segments.push(Segment { piece: piece.clone(), start, len });
            start += len;
        }
    }
    segments
}

async fn unpaused(paused: &mut watch::Receiver<bool>) {
    // An error means the sender is gone, so nobody can pause any more.
    let _ = paused.wait_for(|paused| !paused).await;
}

impl Transfer {
    async fn fetch_all(&self, segments: Vec<Segment>) -> Result<()> {
        stream::iter(segments)
            .map(|segment| self.fetch(segment))
            .buffer_unordered(self.connections)
            .try_collect::<()>()
            .await
    }

    async fn fetch(&self, segment: Segment) -> Result<()> {
        let mut attempt = 1;
        loop {
            let mut received = 0;
            match self.fetch_once(&segment, &mut received).await {
                Ok(()) => break,
                Err(error) => {
                    self.progress.done.fetch_sub(received, Relaxed);
                    let disk_full = error
                        .chain()
                        .filter_map(|cause| cause.downcast_ref::<io::Error>())
                        .any(|cause| cause.kind() == io::ErrorKind::StorageFull);
                    if attempt == ATTEMPTS || disk_full {
                        return Err(error.context(format!(
                            "Failed to download piece {} at byte {} after {attempt} attempt(s)",
                            segment.piece.index + 1,
                            segment.start
                        )));
                    }
                    tokio::time::sleep(Duration::from_secs(1 << (attempt - 1).min(3))).await;
                    attempt += 1;
                }
            }
        }
        let state = self.state.clone();
        spawn_blocking(move || state.lock().unwrap().mark_completed(segment.key())).await?
    }

    async fn fetch_once(&self, segment: &Segment, received: &mut u64) -> Result<()> {
        let mut paused = self.paused.clone();
        unpaused(&mut paused).await;

        let piece = &segment.piece;
        let last = segment.start + segment.len - 1;
        let mut request = self.http.get(piece.url.clone()).header(header::ACCEPT_ENCODING, "identity");
        if piece.ranges {
            request = request.header(header::RANGE, format!("bytes={}-{last}", segment.start));
        }
        let mut response = manifest::ensure_success(request.send().await?).await?;
        if !segment.is_whole_piece() {
            let valid = response.status() == StatusCode::PARTIAL_CONTENT
                && manifest::content_range(&response).is_some_and(|(from, to, total)| {
                    from == segment.start && to == last && total.is_none_or(|total| total == piece.len)
                });
            if !valid {
                bail!("The server returned an invalid Content-Range for {}.", piece.url);
            }
        }

        let mut buffer = Vec::with_capacity(WRITE_BUFFER + 64 * 1024);
        while let Some(chunk) = response.chunk().await? {
            *received += chunk.len() as u64;
            self.progress.done.fetch_add(chunk.len() as u64, Relaxed);
            if *received > segment.len {
                bail!("The server sent more than the expected {} bytes.", segment.len);
            }
            buffer.extend_from_slice(&chunk);
            if buffer.len() >= WRITE_BUFFER {
                let offset = piece.offset + segment.start + *received - buffer.len() as u64;
                buffer = self.write(buffer, offset).await?;
            }
            unpaused(&mut paused).await;
        }
        if *received != segment.len {
            bail!("The connection ended after {received} of {} bytes.", segment.len);
        }
        let offset = piece.offset + segment.start + segment.len - buffer.len() as u64;
        self.write(buffer, offset).await?;
        Ok(())
    }

    /// Writes the buffer and hands it back empty for reuse.
    async fn write(&self, mut buffer: Vec<u8>, offset: u64) -> Result<Vec<u8>> {
        let file = self.file.clone();
        spawn_blocking(move || {
            disk::write_at(&file, &buffer, offset).context("Could not write the package")?;
            buffer.clear();
            Ok(buffer)
        })
        .await?
    }
}

async fn verify(file: &Arc<File>, piece: &Piece, cancel: &CancellationToken) -> Result<bool> {
    let (file, piece, cancel) = (file.clone(), piece.clone(), cancel.clone());
    spawn_blocking(move || {
        let expected = piece.hash.as_deref().unwrap_or_default();
        let actual = match expected.len() {
            40 => digest::<Sha1>(&file, &piece, &cancel)?,
            64 => digest::<Sha256>(&file, &piece, &cancel)?,
            // Unknown algorithm: nothing to compare against.
            _ => return Ok(true),
        };
        Ok(actual == expected)
    })
    .await?
}

fn digest<D: Digest>(file: &File, piece: &Piece, cancel: &CancellationToken) -> Result<String> {
    let mut hasher = D::new();
    let mut buffer = vec![0; WRITE_BUFFER];
    let mut position = 0;
    while position < piece.len {
        if cancel.is_cancelled() {
            return Err(anyhow!("Cancelled"));
        }
        let wanted = (piece.len - position).min(WRITE_BUFFER as u64) as usize;
        disk::read_at(file, &mut buffer[..wanted], piece.offset + position)
            .context("Could not read the package back")?;
        hasher.update(&buffer[..wanted]);
        position += wanted as u64;
    }
    Ok(state::hex(&hasher.finalize()))
}

//! End-to-end downloads against a local HTTP server.

use crate::{
    download::{self, Options, Progress},
    state,
};
use sha2::{Digest, Sha256};
use std::{
    fs,
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering::SeqCst},
    },
    thread,
    time::Duration,
};
use tiny_http::{Header, Method, Request, Response, Server, StatusCode};
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;
use url::Url;

const MIB: usize = 1024 * 1024;

#[derive(Default)]
struct Faults {
    ranges_unsupported: bool,
    /// Serve corrupted data for this many ranges.
    corrupt: AtomicUsize,
    /// Answer this many range requests with an error.
    fail: AtomicUsize,
    /// Reject this many HEAD requests, which forces the one-byte GET probe.
    fail_head: AtomicUsize,
    delay: Duration,
    served: AtomicUsize,
}

struct Site {
    base: Url,
    data: Arc<Vec<u8>>,
    faults: Arc<Faults>,
}

fn take(counter: &AtomicUsize) -> bool {
    counter.try_update(SeqCst, SeqCst, |n| n.checked_sub(1)).is_ok()
}

/// Serves a 5 MiB package as a manifest with a 3 MiB piece and a 2 MiB piece.
fn serve(faults: Faults) -> Site {
    crate::init_tls();
    let data: Vec<u8> = (0..5 * MIB as u32).map(|i| (i.wrapping_mul(2_654_435_761) >> 24) as u8).collect();
    let data = Arc::new(data);
    let faults = Arc::new(faults);
    let server = Arc::new(Server::http("127.0.0.1:0").unwrap());
    let base = Url::parse(&format!("http://{}/app/info/1/f_x/", server.server_addr())).unwrap();
    for _ in 0..8 {
        let (server, data, faults) = (server.clone(), data.clone(), faults.clone());
        thread::spawn(move || {
            while let Ok(request) = server.recv() {
                respond(request, &data, &faults);
            }
        });
    }
    Site { base, data, faults }
}

fn respond(request: Request, data: &[u8], faults: &Faults) {
    let split = 3 * MIB;
    let body = match request.url().rsplit('/').next().unwrap() {
        "GAME.json" => {
            let piece = |name: &str, offset: usize, bytes: &[u8]| {
                serde_json::json!({ "url": format!("../../../pkg/{name}"), "fileOffset": offset,
                    "fileSize": bytes.len(), "hashValue": state::hex(&Sha256::digest(bytes)).to_lowercase() })
            };
            let manifest = serde_json::json!({ "originalFileSize": data.len(), "pieces": [
                piece("GAME_0.pkg", 0, &data[..split]), piece("GAME_1.pkg", split, &data[split..])] });
            let _ = request.respond(Response::from_data(manifest.to_string()));
            return;
        }
        "GAME_0.pkg" => &data[..split],
        "GAME_1.pkg" => &data[split..],
        "full.pkg" => data,
        _ => {
            let _ = request.respond(Response::empty(404));
            return;
        }
    };
    let header = |name: &str, value: String| Header::from_bytes(name, value).unwrap();
    if *request.method() == Method::Head {
        if take(&faults.fail_head) {
            let _ = request.respond(Response::empty(503));
            return;
        }
        let mut response = Response::from_data(body).with_chunked_threshold(usize::MAX);
        if !faults.ranges_unsupported {
            response = response.with_header(header("Accept-Ranges", "bytes".into()));
        }
        let _ = request.respond(response);
        return;
    }
    let range = request.headers().iter().find(|h| h.field.equiv("Range")).map(|h| h.value.to_string());
    let Some(range) = range.filter(|_| !faults.ranges_unsupported) else {
        let _ = request.respond(Response::from_data(body).with_chunked_threshold(usize::MAX));
        return;
    };
    thread::sleep(faults.delay);
    if take(&faults.fail) {
        let _ = request.respond(Response::empty(503));
        return;
    }
    let (from, to) = range.strip_prefix("bytes=").unwrap().split_once('-').unwrap();
    let (from, to): (usize, usize) = (from.parse().unwrap(), to.parse().unwrap());
    let mut part = body[from..=to].to_vec();
    if take(&faults.corrupt) {
        part[0] ^= 0xFF;
    }
    faults.served.fetch_add(1, SeqCst);
    let response = Response::from_data(part)
        .with_chunked_threshold(usize::MAX)
        .with_status_code(StatusCode(206))
        .with_header(header("Content-Range", format!("bytes {from}-{to}/{}", body.len())));
    let _ = request.respond(response);
}

fn options() -> Options {
    Options {
        connections: 4,
        segment_size: MIB as u64,
        sparse: true,
        verify: true,
        ignore_ssl: false,
        proxy: None,
    }
}

struct Running {
    progress: Arc<Progress>,
    pause: watch::Sender<bool>,
    cancel: CancellationToken,
    task: tokio::task::JoinHandle<anyhow::Result<Option<download::Outcome>>>,
}

fn start(site: &Site, file: &str, output: &Path, options: Options) -> Running {
    let (pause, paused) = watch::channel(false);
    let (progress, cancel) = (Arc::new(Progress::default()), CancellationToken::new());
    let (source, output) = (site.base.join(file).unwrap(), output.to_owned());
    let (p, c) = (progress.clone(), cancel.clone());
    let task = tokio::spawn(async move { download::run(&source, &output, &options, p, paused, c).await });
    Running { progress, pause, cancel, task }
}

#[cfg(unix)]
fn is_sparse(output: &Path, size: usize) -> bool {
    use std::os::unix::fs::MetadataExt;
    fs::metadata(output).unwrap().blocks() * 512 < size as u64
}

#[cfg(windows)]
fn is_sparse(output: &Path, _: usize) -> bool {
    use std::os::windows::fs::MetadataExt;
    const FILE_ATTRIBUTE_SPARSE_FILE: u32 = 0x200;
    fs::metadata(output).unwrap().file_attributes() & FILE_ATTRIBUTE_SPARSE_FILE != 0
}

fn check_complete(site: &Site, output: &Path) {
    assert!(fs::read(output).unwrap() == *site.data, "the package differs from the original");
    assert!(!state::state_path(output).exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn merges_pieces_and_survives_errors() {
    let site = serve(Faults { fail: 2.into(), fail_head: 1.into(), corrupt: 1.into(), ..Default::default() });
    let folder = tempfile::tempdir().unwrap();
    let output = folder.path().join("new/GAME.pkg");
    let run = start(&site, "GAME_sc.pkg", &output, options());
    let progress = run.progress.clone();
    let outcome = run.task.await.unwrap().unwrap().unwrap();
    assert_eq!(outcome.pieces, 2);
    check_complete(&site, &output);
    assert_eq!(progress.done.load(SeqCst), site.data.len() as u64);
}

#[tokio::test(flavor = "multi_thread")]
async fn resumes_after_cancel() {
    let site = serve(Faults { delay: Duration::from_millis(80), ..Default::default() });
    let folder = tempfile::tempdir().unwrap();
    let output = folder.path().join("GAME.pkg");
    let one = Options { connections: 1, ..options() };
    let run = start(&site, "GAME.json", &output, one.clone());
    while site.faults.served.load(SeqCst) < 3 {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    run.cancel.cancel();
    assert!(run.task.await.unwrap().unwrap().is_none());
    assert!(state::state_path(&output).exists());
    assert!(is_sparse(&output, site.data.len()), "the file is not sparse");

    let before = site.faults.served.load(SeqCst);
    let outcome = start(&site, "GAME.json", &output, one).task.await.unwrap().unwrap().unwrap();
    assert!(outcome.resumed);
    assert!(site.faults.served.load(SeqCst) - before < 5, "finished segments were downloaded again");
    check_complete(&site, &output);
}

#[tokio::test(flavor = "multi_thread")]
async fn pause_stops_the_transfer() {
    let site = serve(Faults { delay: Duration::from_millis(50), ..Default::default() });
    let folder = tempfile::tempdir().unwrap();
    let output = folder.path().join("GAME.pkg");
    let run = start(&site, "GAME.json", &output, Options { connections: 1, ..options() });
    while site.faults.served.load(SeqCst) < 1 {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    run.pause.send_replace(true);
    tokio::time::sleep(Duration::from_millis(200)).await;
    let done = run.progress.done.load(SeqCst);
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(run.progress.done.load(SeqCst), done);
    run.pause.send_replace(false);
    run.task.await.unwrap().unwrap().unwrap();
    check_complete(&site, &output);
}

#[tokio::test(flavor = "multi_thread")]
async fn direct_package_without_ranges_or_sparse() {
    let site = serve(Faults { ranges_unsupported: true, ..Default::default() });
    let folder = tempfile::tempdir().unwrap();
    let output = folder.path().join("full.pkg");
    let run = start(&site, "full.pkg", &output, Options { sparse: false, ..options() });
    run.task.await.unwrap().unwrap().unwrap();
    check_complete(&site, &output);
}

#[tokio::test(flavor = "multi_thread")]
async fn never_overwrites_a_finished_file() {
    let site = serve(Faults::default());
    let folder = tempfile::tempdir().unwrap();
    let output = folder.path().join("GAME.pkg");
    fs::write(&output, "mine").unwrap();
    assert!(start(&site, "GAME.json", &output, options()).task.await.unwrap().is_err());
    assert_eq!(fs::read(&output).unwrap(), b"mine");
}

#[tokio::test(flavor = "multi_thread")]
async fn permanent_corruption_is_an_error() {
    let site = serve(Faults { corrupt: 1000.into(), ..Default::default() });
    let folder = tempfile::tempdir().unwrap();
    let output = folder.path().join("GAME.pkg");
    let error = start(&site, "GAME.json", &output, options()).task.await.unwrap().err().unwrap();
    assert!(format!("{error:#}").contains("Hash verification failed"));
    let missing = start(&site, "nothing.json", &folder.path().join("n.pkg"), options()).task.await.unwrap();
    assert!(format!("{:#}", missing.err().unwrap()).contains("404"));
}

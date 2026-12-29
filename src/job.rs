//! Download queue: jobs run one after another on a background runtime.

use crate::{
    download::{self, Options, Progress, Stage},
    urls,
};
use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex, atomic::Ordering::Relaxed},
    time::{Duration, Instant},
};
use tokio::{
    runtime::Runtime,
    sync::{mpsc, watch},
};
use tokio_util::sync::CancellationToken;
use url::Url;

#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Status {
    Added,
    Waiting,
    Running,
    Completed(String),
    Cancelled,
    Failed(String),
}

/// One start of a job. Restarting a job creates a new run.
struct Run {
    progress: Arc<Progress>,
    status: Arc<Mutex<Status>>,
    cancel: CancellationToken,
    pause: watch::Sender<bool>,
    /// Sample used for the speed: time, bytes, smoothed bytes per second.
    sample: Option<(Instant, u64, f64)>,
}

pub struct Job {
    pub id: u64,
    pub source: Url,
    pub output: PathBuf,
    run: Option<Run>,
}

/// What the table shows for a job.
pub struct View {
    pub status: &'static str,
    pub fraction: f32,
    pub speed: Option<f64>,
    pub eta: Option<Duration>,
    pub details: String,
}

impl Job {
    pub fn new(id: u64, source: Url, output: PathBuf) -> Self {
        Self { id, source, output, run: None }
    }

    pub fn name(&self) -> String {
        self.output.file_name().unwrap_or_default().to_string_lossy().into_owned()
    }

    pub fn status(&self) -> Status {
        self.run.as_ref().map_or(Status::Added, |run| run.status.lock().unwrap().clone())
    }

    pub fn is_active(&self) -> bool {
        matches!(self.status(), Status::Waiting | Status::Running)
    }

    pub fn set_paused(&self, paused: bool) {
        if let Some(run) = &self.run
            && self.is_active()
        {
            run.pause.send_replace(paused);
        }
    }

    pub fn cancel(&self) {
        if let Some(run) = &self.run {
            run.cancel.cancel();
            // A job still waiting in the queue is cancelled right away.
            let mut status = run.status.lock().unwrap();
            if *status == Status::Waiting {
                *status = Status::Cancelled;
            }
        }
    }

    pub fn view(&mut self) -> View {
        let status = self.status();
        let Some(run) = &mut self.run else {
            return View {
                status: "Added",
                fraction: 0.0,
                speed: None,
                eta: None,
                details: self.source.host_str().unwrap_or_default().into(),
            };
        };
        let done = run.progress.done.load(Relaxed);
        let total = run.progress.total.load(Relaxed);
        let (stage, details) = run.progress.stage.lock().unwrap().clone();
        let mut view = View {
            status: "",
            fraction: if total == 0 { 0.0 } else { (done as f64 / total as f64).min(1.0) as f32 },
            speed: None,
            eta: None,
            details,
        };
        match status {
            Status::Added => view.status = "Added",
            Status::Waiting => {
                view.status = "Waiting";
                view.details = String::new();
            }
            Status::Completed(details) => {
                view.status = "Completed";
                view.fraction = 1.0;
                view.details = details;
            }
            Status::Cancelled => {
                view.status = "Cancelled";
                view.details = "Partial data was kept. Start again to resume.".into();
            }
            Status::Failed(error) => {
                view.status = "Error";
                view.details = error;
            }
            Status::Running if *run.pause.borrow() => {
                view.status = "Paused";
                run.sample = None;
            }
            Status::Running => {
                view.status = match stage {
                    Stage::Preparing => "Preparing",
                    Stage::Downloading => "Downloading",
                    Stage::Verifying => "Verifying",
                };
                if stage == Stage::Downloading {
                    let speed = sample_speed(&mut run.sample, done);
                    if speed > 1.0 {
                        view.speed = Some(speed);
                        let seconds = total.saturating_sub(done) as f64 / speed;
                        view.eta = Some(Duration::from_secs(seconds.min(1e9) as u64));
                    }
                }
            }
        }
        view
    }
}

fn sample_speed(sample: &mut Option<(Instant, u64, f64)>, done: u64) -> f64 {
    let now = Instant::now();
    let Some((time, bytes, speed)) = *sample else {
        *sample = Some((now, done, 0.0));
        return 0.0;
    };
    let elapsed = now.duration_since(time).as_secs_f64();
    if elapsed < 0.5 {
        return speed;
    }
    let current = done.saturating_sub(bytes) as f64 / elapsed;
    // Exponential average over roughly the last five seconds.
    let weight = if speed == 0.0 { 1.0 } else { 1.0 - (-elapsed / 5.0).exp() };
    let speed = speed + (current - speed) * weight;
    *sample = Some((now, done, speed));
    speed
}

fn describe(error: &anyhow::Error) -> String {
    let text = format!("{error:#}");
    if !text.contains("invalid peer certificate") {
        return text;
    }
    // Sony signs some download hosts with a private authority that no system trusts.
    format!(
        "The server's certificate is not trusted. Sony's PS5 servers use a private certificate authority: \
         to download from them, tick \"Ignore SSL errors (unsafe)\" and start again. ({text})"
    )
}

struct Request {
    source: Url,
    output: PathBuf,
    options: Options,
    progress: Arc<Progress>,
    status: Arc<Mutex<Status>>,
    cancel: CancellationToken,
    paused: watch::Receiver<bool>,
}

pub struct Queue {
    sender: mpsc::UnboundedSender<Request>,
    runtime: Option<Runtime>,
}

impl Queue {
    /// `changed` is called whenever a job starts or finishes.
    pub fn new(changed: impl Fn() + Send + 'static) -> std::io::Result<Self> {
        let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(4).enable_all().build()?;
        let (sender, mut receiver) = mpsc::unbounded_channel::<Request>();
        runtime.spawn(async move {
            while let Some(request) = receiver.recv().await {
                {
                    let mut status = request.status.lock().unwrap();
                    if *status != Status::Waiting {
                        continue;
                    }
                    *status = Status::Running;
                }
                changed();
                let result = download::run(
                    &request.source,
                    &request.output,
                    &request.options,
                    request.progress,
                    request.paused,
                    request.cancel,
                )
                .await;
                *request.status.lock().unwrap() = match result {
                    Ok(Some(outcome)) => Status::Completed(format!(
                        "{}{} piece(s)",
                        if outcome.resumed { "Resumed; " } else { "" },
                        outcome.pieces
                    )),
                    Ok(None) => Status::Cancelled,
                    Err(error) => Status::Failed(describe(&error)),
                };
                changed();
            }
        });
        Ok(Self { sender, runtime: Some(runtime) })
    }

    pub fn start(&self, job: &mut Job, options: Options) {
        if job.is_active() || matches!(job.status(), Status::Completed(_)) {
            return;
        }
        let (pause, paused) = watch::channel(false);
        let run = Run {
            progress: Arc::default(),
            status: Arc::new(Mutex::new(Status::Waiting)),
            cancel: CancellationToken::new(),
            pause,
            sample: None,
        };
        let _ = self.sender.send(Request {
            source: job.source.clone(),
            output: job.output.clone(),
            options,
            progress: run.progress.clone(),
            status: run.status.clone(),
            cancel: run.cancel.clone(),
            paused,
        });
        job.run = Some(run);
    }
}

impl Drop for Queue {
    fn drop(&mut self) {
        // Lets writes in progress finish; the resume state is already on disk.
        if let Some(runtime) = self.runtime.take() {
            runtime.shutdown_timeout(Duration::from_secs(5));
        }
    }
}

/// Picks the output file: the partial download of the same source, or an unused name.
pub fn output_path(directory: &Path, source: &Url, taken: impl Fn(&Path) -> bool) -> PathBuf {
    let name = urls::suggest_file_name(source);
    let stem = &name[..name.len() - ".pkg".len()];
    (1..)
        .map(|index| match index {
            1 => directory.join(&name),
            _ => directory.join(format!("{stem} ({index}).pkg")),
        })
        .find(|path| !taken(path) && (!path.exists() || crate::state::belongs_to(path, source)))
        .unwrap()
}

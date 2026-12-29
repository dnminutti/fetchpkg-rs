use crate::{
    browser,
    download::Options,
    job::{Job, Queue, Status, View, output_path},
    settings::Settings,
    urls,
};
use eframe::egui::{self, Align, Button, Color32, Key, Layout, RichText, TextEdit};
use egui_extras::{Column, TableBuilder};
use std::{
    collections::HashSet,
    fs,
    io::{BufRead, BufReader},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        Arc, Mutex,
        mpsc::{Receiver, Sender, channel},
    },
    thread,
    time::Duration,
};
use url::Url;

#[cfg(windows)]
const ENGINE: &str = "Microsoft Edge WebView2 Runtime";
#[cfg(not(windows))]
const ENGINE: &str = "WebKitGTK (libwebkit2gtk-4.1 or 4.0)";

const GUIDE: [&str; 5] = [
    "Pulsa el botón «PROSPEROPatches…», arriba a la derecha.",
    "Busca el juego y abre la actualización que te interese.",
    "Haz clic en «SC», el botón marcado en rojo:",
    "La actualización se añade a la cola, pero no empieza sola. Ya puedes cerrar la ventana del navegador.",
    "Selecciona la actualización en la lista y pulsa «Start selected», abajo a la izquierda.",
];
/// Index of the step that the picture illustrates.
const GUIDE_IMAGE_AFTER: usize = 2;

enum Event {
    Folder(PathBuf),
    Link(String),
    BrowserClosed { unavailable: bool },
}

struct App {
    settings: Settings,
    queue: Queue,
    jobs: Vec<Job>,
    selected: HashSet<u64>,
    /// Row where a Shift selection starts.
    anchor: usize,
    next_id: u64,
    input: String,
    message: String,
    /// Title and text of the open notice.
    notice: Option<(String, String)>,
    guide_open: bool,
    /// Picture of the guide, loaded when it first opens.
    guide_image: Option<egui::TextureHandle>,
    confirm_close: bool,
    closing: bool,
    choosing_folder: bool,
    browser: Option<Arc<Mutex<std::process::Child>>>,
    sender: Sender<Event>,
    events: Receiver<Event>,
}

pub fn run(links: Vec<String>) -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("FetchPkg")
            .with_app_id("fetchpkg-gui")
            .with_icon(
                eframe::icon_data::from_png_bytes(include_bytes!("../packaging/fetchpkg-gui.png"))
                    .expect("the icon is a valid PNG"),
            )
            .with_inner_size([1180.0, 700.0])
            .with_min_inner_size([860.0, 420.0]),
        ..Default::default()
    };
    eframe::run_native(
        "fetchpkg-gui",
        options,
        Box::new(move |creation| {
            let context = creation.egui_ctx.clone();
            let (sender, events) = channel();
            let settings = Settings::load();
            let mut app = App {
                guide_open: settings.show_guide,
                guide_image: None,
                settings,
                queue: Queue::new(move || context.request_repaint())?,
                jobs: Vec::new(),
                selected: HashSet::new(),
                anchor: 0,
                next_id: 0,
                input: String::new(),
                message: "Ready".into(),
                notice: None,
                confirm_close: false,
                closing: false,
                choosing_folder: false,
                browser: None,
                sender,
                events,
            };
            app.add_text(&links.join("\n"));
            Ok(Box::new(app))
        }),
    )
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _: &mut eframe::Frame) {
        let context = ui.ctx().clone();
        self.handle_events();
        self.handle_dropped_files(&context);
        self.handle_close(&context);

        egui::Panel::top("source").show(ui, |ui| {
            ui.add_space(6.0);
            self.source_row(ui);
            ui.add_space(4.0);
            self.settings_rows(ui);
            ui.add_space(6.0);
        });
        egui::Panel::bottom("commands").show(ui, |ui| {
            ui.add_space(6.0);
            self.command_row(ui);
            ui.add_space(2.0);
            ui.label(RichText::new(&self.message).weak());
            ui.add_space(4.0);
        });
        egui::CentralPanel::default().show(ui, |ui| self.table(ui));
        self.dialogs(&context);

        if self.jobs.iter().any(Job::is_active) {
            context.request_repaint_after(Duration::from_millis(250));
        }
    }

    fn on_exit(&mut self, _: Option<&eframe::glow::Context>) {
        self.save_settings();
        for job in &self.jobs {
            job.cancel();
        }
        if let Some(browser) = self.browser.take() {
            let _ = browser.lock().unwrap().kill();
        }
    }
}

impl App {
    fn source_row(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.label("Manifest or PKG URL:");
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let browse = ui
                    .add_enabled(self.browser.is_none(), Button::new("PROSPEROPatches…"))
                    .on_hover_text("Search a game and pick its updates");
                if browse.clicked() {
                    self.open_browser(ui.ctx());
                }
                let add = ui.button("Add").clicked();
                let input = TextEdit::singleline(&mut self.input)
                    .hint_text("Paste one or more links and press Enter")
                    .desired_width(f32::INFINITY);
                let response = ui.add(input);
                let enter = response.lost_focus() && ui.input(|input| input.key_pressed(Key::Enter));
                if add || enter {
                    let text = std::mem::take(&mut self.input);
                    self.add_text(&text);
                }
            });
        });
    }

    fn settings_rows(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.label("Output folder:");
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.add_enabled(!self.choosing_folder, Button::new("Browse…")).clicked() {
                    self.choose_folder(ui.ctx());
                }
                ui.add(
                    TextEdit::singleline(&mut self.settings.output_directory).desired_width(f32::INFINITY),
                );
            });
        });
        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| {
            let settings = &mut self.settings;
            ui.label("Connections:");
            ui.add(egui::DragValue::new(&mut settings.connections).range(1..=64));
            ui.label("Segment MiB:");
            ui.add(egui::DragValue::new(&mut settings.segment_mib).range(1..=1024));
            ui.checkbox(&mut settings.sparse, "Sparse files")
                .on_hover_text("Use disk space only as data arrives, instead of reserving it all first");
            ui.checkbox(&mut settings.verify, "Verify piece hashes");
            ui.checkbox(&mut settings.ignore_ssl, "Ignore SSL errors (unsafe)");
            ui.label("Proxy:");
            ui.add(
                TextEdit::singleline(&mut settings.proxy)
                    .hint_text("http:// or socks5://")
                    .desired_width(200.0),
            );
        });
    }

    fn command_row(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            let any = !self.selected.is_empty();
            let start = if any { "Start selected" } else { "Start all" };
            if ui.add_enabled(!self.jobs.is_empty(), Button::new(start)).clicked() {
                self.start();
            }
            let mut button = |text| ui.add_enabled(any, Button::new(text)).clicked();
            if button("Pause") {
                self.selected_jobs().for_each(|job| job.set_paused(true));
            }
            if button("Resume") {
                self.selected_jobs().for_each(|job| job.set_paused(false));
            }
            if button("Cancel") {
                self.selected_jobs().for_each(|job| job.cancel());
            }
            let remove = button("Remove");
            if button("Open folder")
                && let Some(job) = self.selected_jobs().next()
            {
                open_folder(&job.output);
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                self.guide_open |= ui.button("Guía").clicked();
            });
            if remove {
                self.jobs.retain(|job| !self.selected.contains(&job.id) || job.is_active());
                self.selected.retain(|id| self.jobs.iter().any(|job| job.id == *id));
            }
        });
    }

    fn table(&mut self, ui: &mut egui::Ui) {
        if self.jobs.is_empty() {
            ui.centered_and_justified(|ui| {
                ui.label(RichText::new("Paste a link above or open PROSPEROPatches to find one.").weak());
            });
            return;
        }
        // Otherwise the labels capture the clicks that select a row.
        ui.style_mut().interaction.selectable_labels = false;
        let views: Vec<View> = self.jobs.iter_mut().map(Job::view).collect();
        let mut clicked = None;
        TableBuilder::new(ui)
            .striped(true)
            .resizable(true)
            .sense(egui::Sense::click())
            .cell_layout(Layout::left_to_right(Align::Center))
            .column(Column::initial(330.0).at_least(120.0).clip(true))
            .column(Column::initial(95.0).at_least(80.0).clip(true))
            .column(Column::initial(130.0).at_least(80.0).clip(true))
            .column(Column::initial(95.0).at_least(80.0).clip(true))
            .column(Column::initial(75.0).at_least(60.0).clip(true))
            .column(Column::remainder().at_least(120.0).clip(true))
            .header(22.0, |mut header| {
                for title in ["File", "Status", "Progress", "Speed", "ETA", "Details"] {
                    header.col(|ui| {
                        ui.strong(title);
                    });
                }
            })
            .body(|body| {
                body.rows(24.0, views.len(), |mut row| {
                    let index = row.index();
                    let (job, view) = (&self.jobs[index], &views[index]);
                    row.set_selected(self.selected.contains(&job.id));
                    row.col(|ui| {
                        ui.label(job.name()).on_hover_text(job.source.as_str());
                    });
                    row.col(|ui| {
                        ui.label(match view.status {
                            "Error" => RichText::new("Error").color(ui.visuals().error_fg_color),
                            "Completed" => RichText::new("Completed").color(Color32::from_rgb(70, 160, 90)),
                            status => RichText::new(status),
                        });
                    });
                    row.col(|ui| {
                        let text = format!("{:.1}%", view.fraction * 100.0);
                        ui.add(egui::ProgressBar::new(view.fraction).text(text));
                    });
                    row.col(|ui| {
                        ui.label(view.speed.map_or("—".into(), format_speed));
                    });
                    row.col(|ui| {
                        ui.label(view.eta.map_or("—".into(), format_duration));
                    });
                    row.col(|ui| {
                        ui.label(&view.details).on_hover_text(&view.details);
                    });
                    let response = row.response();
                    if response.double_clicked() {
                        open_folder(&job.output);
                    } else if response.clicked() {
                        clicked = Some((index, response.ctx.input(|input| input.modifiers)));
                    }
                });
            });
        if let Some((index, modifiers)) = clicked {
            self.select(index, modifiers);
        }
    }

    fn select(&mut self, index: usize, modifiers: egui::Modifiers) {
        let id = self.jobs[index].id;
        if modifiers.shift {
            let anchor = self.anchor.min(self.jobs.len() - 1);
            let range = anchor.min(index)..=anchor.max(index);
            self.selected = self.jobs[range].iter().map(|job| job.id).collect();
            return;
        }
        self.anchor = index;
        if modifiers.command {
            if !self.selected.remove(&id) {
                self.selected.insert(id);
            }
        } else {
            self.selected = HashSet::from([id]);
        }
    }

    fn selected_jobs(&self) -> impl Iterator<Item = &Job> {
        self.jobs.iter().filter(|job| self.selected.contains(&job.id))
    }

    fn add_text(&mut self, text: &str) {
        let mut errors = Vec::new();
        for word in text.split_whitespace() {
            match Url::parse(word) {
                Ok(url) => errors.extend(self.add(url).err()),
                Err(_) => errors.push(format!("Not a valid URL: {word}")),
            }
        }
        if !errors.is_empty() {
            self.notice = Some(("Link not added".into(), errors.join("\n\n")));
        }
    }

    fn add(&mut self, source: Url) -> Result<(), String> {
        if let Some(reason) = urls::rejection(&source) {
            return Err(format!("{reason}\n{source}"));
        }
        let source = urls::manifest_url(&source).unwrap_or(source);
        if self.jobs.iter().any(|job| job.source == source) {
            self.message = "That package is already in the queue.".into();
            return Ok(());
        }
        let directory = expand_home(self.settings.output_directory.trim());
        if !directory.is_absolute() {
            return Err("Choose an output folder with an absolute path first.".into());
        }
        let output = output_path(&directory, &source, |path| self.jobs.iter().any(|job| job.output == path));
        let job = Job::new(self.next_id, source, output);
        self.next_id += 1;
        self.message = format!("Added {}", job.name());
        self.jobs.push(job);
        Ok(())
    }

    fn start(&mut self) {
        self.save_settings();
        let settings = &self.settings;
        let proxy = settings.proxy.trim();
        let options = Options {
            connections: settings.connections,
            segment_size: settings.segment_mib * 1024 * 1024,
            sparse: settings.sparse,
            verify: settings.verify,
            ignore_ssl: settings.ignore_ssl,
            proxy: (!proxy.is_empty()).then(|| proxy.to_owned()),
        };
        let all = self.selected.is_empty();
        let mut started = 0;
        for job in &mut self.jobs {
            if (all || self.selected.contains(&job.id))
                && !job.is_active()
                && !matches!(job.status(), Status::Completed(_))
            {
                self.queue.start(job, options.clone());
                started += 1;
            }
        }
        self.message = match started {
            0 => "Nothing to start.".into(),
            count => format!("{count} download(s) queued. They run one after another."),
        };
    }

    fn save_settings(&mut self) {
        if let Err(error) = self.settings.save() {
            self.message = format!("Could not save the settings: {error}");
        }
    }

    fn handle_events(&mut self) {
        while let Ok(event) = self.events.try_recv() {
            match event {
                Event::Folder(path) => {
                    self.choosing_folder = false;
                    if !path.as_os_str().is_empty() {
                        self.settings.output_directory = path.to_string_lossy().into_owned();
                    }
                }
                Event::Link(link) => self.add_text(&link),
                Event::BrowserClosed { unavailable } => {
                    self.browser = None;
                    if unavailable {
                        open(browser::HOME.as_ref());
                        self.notice = Some((
                            "Using your web browser".into(),
                            format!(
                                "The built-in browser needs {ENGINE}, which is not installed or could not \
                                 start. PROSPEROPatches was opened in your web browser instead: copy the \
                                 JSON or SC link of an update and paste it here."
                            ),
                        ));
                    }
                }
            }
        }
    }

    fn handle_dropped_files(&mut self, context: &egui::Context) {
        for file in context.input(|input| input.raw.dropped_files.clone()) {
            // `.url` and `.desktop` shortcuts both store the target as `URL=`.
            let small = Some(file.path())
                .filter(|path| fs::metadata(path).is_ok_and(|m| m.is_file() && m.len() < 64 * 1024));
            let text = small.and_then(|path| fs::read_to_string(path).ok()).unwrap_or_default();
            match text.lines().find_map(|line| line.trim().strip_prefix("URL=")) {
                Some(link) => self.add_text(link),
                None => self.message = "Only link shortcuts (.url, .desktop) can be dropped here.".into(),
            }
        }
    }

    fn handle_close(&mut self, context: &egui::Context) {
        let requested = context.input(|input| input.viewport().close_requested());
        if requested && !self.closing && self.jobs.iter().any(Job::is_active) {
            context.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.confirm_close = true;
        }
    }

    fn guide(&mut self, context: &egui::Context) {
        let image = self.guide_image.get_or_insert_with(|| {
            let png = eframe::icon_data::from_png_bytes(include_bytes!("../packaging/guide.png"))
                .expect("the guide picture is a valid PNG");
            let size = [png.width as usize, png.height as usize];
            let pixels = egui::ColorImage::from_rgba_unmultiplied(size, &png.rgba);
            // Without mipmaps, thin lines fade when the picture is reduced.
            let options = egui::TextureOptions::LINEAR.with_mipmap_mode(Some(egui::TextureFilter::Linear));
            context.load_texture("guide", pixels, options)
        });
        let settings = &mut self.settings;
        let modal = egui::Modal::new(egui::Id::unique("guide")).show(context, |ui| {
            ui.set_width(620.0);
            ui.heading("Cómo descargar una actualización");
            ui.add_space(6.0);
            // Leaves room for the title and the buttons in small windows.
            let height = (context.content_rect().height() - 130.0).max(120.0);
            egui::ScrollArea::vertical().max_height(height).show(ui, |ui| {
                for (number, step) in GUIDE.iter().enumerate() {
                    ui.label(format!("{}. {step}", number + 1));
                    if number == GUIDE_IMAGE_AFTER {
                        ui.add_space(4.0);
                        ui.vertical_centered(|ui| ui.add(egui::Image::new(&*image).max_width(500.0)));
                        ui.add_space(4.0);
                    }
                }
            });
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                let mut hide = !settings.show_guide;
                ui.checkbox(&mut hide, "No volver a mostrar");
                settings.show_guide = !hide;
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| ui.button("Entendido").clicked())
                    .inner
            })
            .inner
        });
        if modal.inner || modal.should_close() {
            self.guide_open = false;
            self.save_settings();
        }
    }

    fn dialogs(&mut self, context: &egui::Context) {
        if self.confirm_close {
            let modal = egui::Modal::new(egui::Id::unique("close")).show(context, |ui| {
                ui.set_width(380.0);
                ui.heading("Downloads are still active");
                ui.add_space(6.0);
                ui.label("Stop them and close? They can be resumed later by adding the same link.");
                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    if ui.button("Stop and close").clicked() {
                        self.closing = true;
                        context.send_viewport_cmd(egui::ViewportCommand::Close);
                    }
                    ui.button("Keep downloading").clicked()
                })
                .inner
            });
            if modal.inner || modal.should_close() {
                self.confirm_close = false;
            }
        } else if let Some((title, text)) = &self.notice {
            let modal = egui::Modal::new(egui::Id::unique("notice")).show(context, |ui| {
                ui.set_width(480.0);
                ui.heading(title);
                ui.add_space(6.0);
                egui::ScrollArea::vertical().max_height(300.0).show(ui, |ui| ui.label(text));
                ui.add_space(10.0);
                ui.button("OK").clicked()
            });
            if modal.inner || modal.should_close() {
                self.notice = None;
            }
        } else if self.guide_open {
            self.guide(context);
        }
    }

    fn choose_folder(&mut self, context: &egui::Context) {
        self.choosing_folder = true;
        let (sender, context) = (self.sender.clone(), context.clone());
        let directory = expand_home(self.settings.output_directory.trim());
        thread::spawn(move || {
            let chosen = rfd::FileDialog::new()
                .set_title("Select the folder for downloaded PKG files")
                .set_directory(directory)
                .pick_folder();
            let _ = sender.send(Event::Folder(chosen.unwrap_or_default()));
            context.request_repaint();
        });
    }

    fn open_browser(&mut self, context: &egui::Context) {
        let mut child = match browser::spawn(self.settings.ignore_ssl) {
            Ok(child) => child,
            Err(error) => {
                self.notice = Some(("Browser error".into(), error.to_string()));
                return;
            }
        };
        let output = child.stdout.take().expect("standard output is piped");
        let child = Arc::new(Mutex::new(child));
        self.browser = Some(child.clone());
        let (sender, context) = (self.sender.clone(), context.clone());
        thread::spawn(move || {
            for link in BufReader::new(output).lines().map_while(Result::ok) {
                let _ = sender.send(Event::Link(link));
                context.request_repaint();
            }
            // The output is closed, so the process is exiting and this does not block for long.
            let status = child.lock().unwrap().wait();
            let unavailable = status.is_ok_and(|status| status.code() == Some(browser::UNAVAILABLE));
            let _ = sender.send(Event::BrowserClosed { unavailable });
            context.request_repaint();
        });
    }
}

fn expand_home(path: &str) -> PathBuf {
    match (path.strip_prefix('~'), dirs::home_dir()) {
        (Some(rest), Some(home)) if rest.is_empty() || rest.starts_with(std::path::is_separator) => {
            home.join(rest.trim_start_matches(std::path::is_separator))
        }
        _ => path.into(),
    }
}

/// Opens a folder or web page with the desktop's default application.
fn open(target: &std::ffi::OsStr) {
    let program = if cfg!(windows) { "explorer.exe" } else { "xdg-open" };
    if let Ok(mut child) =
        Command::new(program).arg(target).stdout(Stdio::null()).stderr(Stdio::null()).spawn()
    {
        thread::spawn(move || child.wait());
    }
}

/// Shows the file in the file manager, or opens its folder if that is not possible.
fn open_folder(file: &Path) {
    let file = file.to_owned();
    thread::spawn(move || {
        if file.exists() && show_in_file_manager(&file) {
            return;
        }
        if let Some(folder) = file.parent().filter(|folder| folder.is_dir()) {
            open(folder.as_os_str());
        }
    });
}

#[cfg(windows)]
fn show_in_file_manager(file: &Path) -> bool {
    use std::os::windows::process::CommandExt;
    // Explorer has its own quoting rules. A Windows path cannot contain quotes.
    let argument = format!("/select,\"{}\"", file.display());
    // The exit status is always 1, so only the start can be checked.
    Command::new("explorer.exe").raw_arg(argument).spawn().is_ok()
}

#[cfg(not(windows))]
fn show_in_file_manager(file: &Path) -> bool {
    let Ok(url) = Url::from_file_path(file) else {
        return false;
    };
    // dbus-send separates array items with commas.
    let items = format!("array:string:{}", url.as_str().replace(',', "%2C"));
    Command::new("dbus-send")
        .args(["--session", "--print-reply", "--dest=org.freedesktop.FileManager1"])
        .args(["/org/freedesktop/FileManager1", "org.freedesktop.FileManager1.ShowItems"])
        .args([items.as_str(), "string:"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

fn format_speed(bytes: f64) -> String {
    const MIB: f64 = 1024.0 * 1024.0;
    match bytes {
        b if b >= 1024.0 * MIB => format!("{:.2} GiB/s", b / (1024.0 * MIB)),
        b if b >= MIB => format!("{:.2} MiB/s", b / MIB),
        b => format!("{:.0} KiB/s", b / 1024.0),
    }
}

fn format_duration(duration: Duration) -> String {
    let seconds = duration.as_secs();
    match seconds {
        3600.. => format!("{}h {}m", seconds / 3600, seconds % 3600 / 60),
        60.. => format!("{}m {}s", seconds / 60, seconds % 60),
        _ => format!("{seconds}s"),
    }
}

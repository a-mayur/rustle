//! `rustle-desktop`: the Rustle app. The download engine runs inside this process.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod format;
mod prefs;
mod system;
mod view;

use std::cell::{Cell, RefCell};
use std::fs::{File, TryLockError};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use rustle_api::{AppState, Auth};
use rustle_core::{Engine, EngineConfig, Error, Job, JobStatus, Manager};
use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel};

use prefs::Prefs;
use view::{Tracked, Tracker};

slint::include_modules!();

const USAGE: &str = "usage: rustle-desktop [--hidden]
  --hidden   start in the tray, without opening the window";
/// The browser extension connects here.
const API_ADDR: &str = "127.0.0.1:8760";
const TICK: Duration = Duration::from_millis(500);

/// The running app. It lives until the process ends and stays on the UI thread.
struct App {
    ui: MainWindow,
    manager: Arc<Manager>,
    rt: tokio::runtime::Handle,
    data: PathBuf,
    prefs: RefCell<Prefs>,
    clipboard: Arc<system::Clipboard>,
    tracker: RefCell<Tracker>,
    segments: RefCell<std::collections::HashMap<i64, Vec<Tracked>>>,
    last_tick: Cell<Instant>,
    downloads: Rc<VecModel<Download>>,
    ranges: Rc<VecModel<Segment>>,
}

impl App {
    fn state(&self) -> State<'_> {
        self.ui.global::<State>()
    }

    fn show_error(&self, e: impl ToString) {
        self.state().set_error(e.to_string().into());
    }

    fn show_window(&self) {
        if let Err(e) = self.ui.show() {
            eprintln!("rustle-desktop: cannot open the window: {e}");
        }
        self.ui.window().set_minimized(false);
    }

    /// Run a download action in the background, then update the window.
    fn run<F>(&'static self, action: F)
    where
        F: Future<Output = Result<(), Error>> + Send + 'static,
    {
        self.state().set_error("".into());
        let task = self.rt.spawn(action);
        slint::spawn_local(async move {
            match task.await.expect("download action panicked") {
                Ok(()) => {}
                Err(Error::CannotResume(id)) => {
                    self.state().set_selected(id as i32);
                    self.state().set_dialog(Dialog::Pause);
                }
                Err(e) => self.show_error(e),
            }
            self.refresh();
        })
        .expect("the event loop is running");
    }

    /// Twice a second: measure speeds, announce finished downloads, redraw.
    fn tick(&self) {
        // Written by a second start of the app, see `run`.
        if std::fs::remove_file(self.data.join("desktop.show")).is_ok() {
            self.show_window();
        }
        let jobs = match self.manager.list() {
            Ok(jobs) => jobs,
            Err(e) => return self.show_error(e),
        };
        let seconds = self.last_tick.replace(Instant::now()).elapsed();
        let mut tracker = self.tracker.borrow_mut();
        *self.segments.borrow_mut() = tracker.segments(&jobs, seconds.as_secs_f64());
        tracker.record_speed(jobs.iter().map(|j| j.speed).sum());
        for job in tracker.ended(&jobs) {
            if job.status == JobStatus::Done {
                system::notify("Download finished", job.file_name.clone());
            } else {
                let why = job.error.as_deref().unwrap_or_default();
                system::notify("Download failed", format!("{}: {why}", job.file_name));
            }
        }
        drop(tracker);
        self.draw(&jobs);
    }

    fn refresh(&self) {
        match self.manager.list() {
            Ok(jobs) => self.draw(&jobs),
            Err(e) => self.show_error(e),
        }
    }

    fn draw(&self, jobs: &[Job]) {
        let state = self.state();
        let count = |s| jobs.iter().filter(|j| j.status == s).count() as i32;
        state.set_counts(ModelRc::new(VecModel::from(vec![
            jobs.len() as i32,
            count(JobStatus::Running),
            count(JobStatus::Paused),
            count(JobStatus::Failed),
            count(JobStatus::Done),
        ])));

        let (filter, query) = (state.get_filter(), state.get_query());
        let rows = jobs
            .iter()
            .rev()
            .filter(|j| view::matches(j, &filter, &query));
        update(&self.downloads, rows.map(row).collect());
        self.draw_summary(jobs);

        match jobs.iter().find(|j| j.id as i32 == state.get_selected()) {
            Some(job) => {
                let segments = self.segments.borrow();
                let segments = segments.get(&job.id).map_or(&[][..], Vec::as_slice);
                state.set_details(details(job, segments, &self.manager.downloads_dir()));
                update(&self.ranges, map(job, segments));
            }
            None => state.set_selected(0),
        }
    }

    fn draw_summary(&self, jobs: &[Job]) {
        let tracker = self.tracker.borrow();
        let (line, area) = tracker.chart();
        let limit = match self.manager.settings() {
            Ok(s) => s.speed_limit,
            Err(e) => return self.show_error(e),
        };
        self.state().set_summary(Summary {
            speed: format::speed(jobs.iter().map(|j| j.speed).sum()).into(),
            connections: jobs
                .iter()
                .map(|j| j.active_connections)
                .sum::<usize>()
                .to_string()
                .into(),
            time_left: view::time_left(jobs).into(),
            peak: format::speed(tracker.peak()).into(),
            limit: limit
                .map_or("No speed limit".into(), |l| {
                    format!("Limit {}", format::speed(l))
                })
                .into(),
            line: line.into(),
            area: area.into(),
        });
    }

    /// Put the stored settings into the dialogs' fields.
    fn load_settings(&self) -> Result<(), String> {
        let s = self.manager.settings().map_err(|e| e.to_string())?;
        let mb = |l: u64| (l as f64 / 1e6).to_string();
        self.state().set_settings(Settings {
            limit: s.speed_limit.map_or(String::new(), mb).into(),
            folder: text(&self.manager.downloads_dir()),
            connections: s.connections.to_string().into(),
            autostart: system::autostart()?
                .is_enabled()
                .map_err(|e| format!("cannot read the start at login setting: {e}"))?,
            clipboard: self.prefs.borrow().watch_clipboard,
        });
        Ok(())
    }

    fn save_settings(&self, form: &Settings) -> Result<(), String> {
        let mut s = self.manager.settings().map_err(|e| e.to_string())?;
        s.speed_limit = view::parse_limit(&form.limit)?;
        s.connections = view::parse_connections(&form.connections)?;
        let prefs = Prefs {
            downloads_dir: PathBuf::from(form.folder.as_str()),
            watch_clipboard: form.clipboard,
        };
        let auto = system::autostart()?;
        let failed = |e| format!("cannot change the start at login setting: {e}");
        if auto.is_enabled().map_err(failed)? != form.autostart {
            if form.autostart {
                auto.enable().map_err(failed)?;
            } else {
                auto.disable().map_err(failed)?;
            }
        }
        self.clipboard.watch(prefs.watch_clipboard)?;
        self.manager.set_settings(&s).map_err(|e| e.to_string())?;
        self.manager
            .set_downloads_dir(&prefs.downloads_dir)
            .map_err(|e| e.to_string())?;
        prefs::save(&self.data.join("desktop.json"), &prefs)?;
        *self.prefs.borrow_mut() = prefs;
        self.refresh();
        Ok(())
    }

    fn open_dialog(&self, dialog: Dialog) {
        match self.load_settings() {
            Ok(()) => self.state().set_dialog(dialog),
            Err(e) => self.show_error(e),
        }
    }

    fn add(&self, url: &str, name: &str, folder: &str, connections: &str) -> Result<(), String> {
        let connections = view::parse_connections(connections)?;
        let name = Some(name.trim()).filter(|n| !n.is_empty());
        // Windows users type `\` between folders.
        let folder = folder.trim().replace('\\', "/");
        let job = self
            .manager
            .add(url.trim(), name, Some(&folder), Some(connections))
            .map_err(|e| e.to_string())?;
        let state = self.state();
        state.set_filter("all".into());
        state.set_query("".into());
        state.set_selected(job.id as i32);
        self.refresh();
        Ok(())
    }

    fn check_link(&'static self, url: SharedString) {
        let probe = |busy, error: String, size: String, note: &str| Probe {
            busy,
            error: error.into(),
            size: size.into(),
            note: note.into(),
        };
        let blank = String::new;
        if url.trim().is_empty() {
            return self.state().set_probe(probe(false, blank(), blank(), ""));
        }
        self.state().set_probe(probe(true, blank(), blank(), ""));
        let manager = self.manager.clone();
        let target = url.trim().to_string();
        let task = self
            .rt
            .spawn(async move { manager.engine().probe(&target).await });
        slint::spawn_local(async move {
            let answer = task.await.expect("link check panicked");
            // The text changed meanwhile: a newer check is on its way.
            if self.state().get_add_url() != url {
                return;
            }
            self.state().set_probe(match answer {
                Err(e) => probe(false, e.to_string(), blank(), ""),
                Ok(p) => {
                    let size = p.total.map_or("Unknown size".into(), format::size);
                    probe(false, blank(), size, format::link_note(&p))
                }
            });
        })
        .expect("the event loop is running");
    }

    /// Pause every running download, except those that would lose their data.
    fn pause_all(&'static self) {
        let m = self.manager.clone();
        self.run(async move {
            let mut kept = Vec::new();
            for j in m.list()? {
                if j.status == JobStatus::Running {
                    match m.pause(j.id, false).await {
                        // It finished a moment ago.
                        Err(Error::Invalid(_)) => {}
                        Err(Error::CannotResume(_)) => kept.push(j.file_name),
                        r => drop(r?),
                    }
                }
            }
            if kept.is_empty() {
                return Ok(());
            }
            let message = format!(
                "Not paused, because that would delete their data: {}",
                kept.join(", ")
            );
            // The tray menu is used while the window, which shows the error, is closed.
            system::notify("Some downloads go on", message.clone());
            Err(Error::Invalid(message))
        });
    }

    /// Resume every paused download. Failed ones are resumed one by one.
    fn resume_all(&'static self) {
        let m = self.manager.clone();
        self.run(async move {
            for j in m.list()? {
                if j.status == JobStatus::Paused {
                    m.resume(j.id)?;
                }
            }
            Ok(())
        });
    }

    fn toggle(&'static self, id: i64) {
        let m = self.manager.clone();
        self.run(async move {
            if m.get(id)?.status == JobStatus::Running {
                m.pause(id, false).await?;
            } else {
                m.resume(id)?;
            }
            Ok(())
        });
    }

    fn open_folder(&self, id: i64) -> Result<(), String> {
        let job = self.manager.get(id).map_err(|e| e.to_string())?;
        let folder = view::folder(&self.manager.downloads_dir(), &job);
        opener::open(&folder).map_err(|e| format!("cannot open {}: {e}", folder.display()))
    }

    fn choose_folder(&'static self) {
        let dialog = rfd::AsyncFileDialog::new()
            .set_title("Save downloads in")
            .set_directory(self.state().get_settings().folder.as_str())
            .set_parent(&self.ui.window().window_handle());
        slint::spawn_local(async move {
            if let Some(folder) = dialog.pick_folder().await {
                let mut s = self.state().get_settings();
                s.folder = text(folder.path());
                self.state().set_settings(s);
            }
        })
        .expect("the event loop is running");
    }

    fn connect(&'static self) {
        // Clicking the Dock icon brings back a minimized window, but not a closed one.
        #[cfg(target_os = "macos")]
        self.ui.window().on_close_requested(|| {
            self.ui.window().set_minimized(true);
            slint::CloseRequestResponse::KeepWindowShown
        });
        let logic = self.ui.global::<Logic>();
        logic.on_refresh(|| self.refresh());
        logic.on_open_add(|url| {
            self.state().set_add_url(url.clone());
            self.check_link("".into());
            self.open_dialog(Dialog::Add);
        });
        logic.on_open_settings(|| self.open_dialog(Dialog::Settings));
        logic.on_toggle(|id| self.toggle(id.into()));
        logic.on_pause_anyway(|id| {
            let m = self.manager.clone();
            self.run(async move { m.pause(id.into(), true).await.map(drop) });
        });
        logic.on_pause_all(|| self.pause_all());
        logic.on_resume_all(|| self.resume_all());
        logic.on_probe(|url| self.check_link(url));
        logic.on_name_from_url(|url| {
            rustle_core::file_name_from_url(url.trim())
                .unwrap_or_default()
                .into()
        });
        logic.on_add(|url, name, folder, connections| {
            message(self.add(&url, &name, &folder, &connections))
        });
        logic.on_save_settings(|form| message(self.save_settings(&form)));
        logic.on_choose_folder(|| self.choose_folder());
        logic.on_remove(|id, delete_file| {
            let m = self.manager.clone();
            self.run(async move { m.remove(id.into(), delete_file).await });
        });
        logic.on_copy(|url| {
            if let Err(e) = self.clipboard.copy(&url) {
                self.show_error(e);
            }
        });
        logic.on_open_folder(|id| {
            if let Err(e) = self.open_folder(id.into()) {
                self.show_error(e);
            }
        });
        logic.on_quit(quit);
    }

    /// Offer a link copied in another program.
    fn watch_clipboard(&self) {
        let ui = self.ui.as_weak();
        self.clipboard.start(move |url| {
            let _ = ui.upgrade_in_event_loop(move |ui| {
                if ui.global::<State>().get_dialog() == Dialog::None {
                    let _ = ui.show();
                    ui.window().set_minimized(false);
                    ui.global::<Logic>().invoke_open_add(url.into());
                }
            });
        });
    }
}

fn quit() {
    // Progress is saved every second, so at most a second of it is lost.
    slint::quit_event_loop().expect("the event loop is running");
}

fn message(r: Result<(), String>) -> SharedString {
    r.err().unwrap_or_default().into()
}

fn text(path: &Path) -> SharedString {
    path.to_string_lossy().as_ref().into()
}

/// Change only the rows that differ, so the list keeps its scroll position and focus.
fn update<T: Clone + PartialEq + 'static>(model: &VecModel<T>, new: Vec<T>) {
    while model.row_count() > new.len() {
        model.remove(model.row_count() - 1);
    }
    for (i, item) in new.into_iter().enumerate() {
        match model.row_data(i) {
            None => model.push(item),
            Some(old) if old != item => model.set_row_data(i, item),
            Some(_) => {}
        }
    }
}

fn status(s: JobStatus) -> Status {
    match s {
        JobStatus::Running => Status::Running,
        JobStatus::Paused => Status::Paused,
        JobStatus::Failed => Status::Failed,
        JobStatus::Done => Status::Done,
    }
}

fn row(job: &Job) -> Download {
    let progress = format::progress(job);
    Download {
        id: job.id as i32,
        name: job.file_name.as_str().into(),
        kind: format::kind(&job.file_name).into(),
        status: status(job.status),
        progress: match (progress, job.status) {
            (Some(p), _) => p as f32,
            (None, JobStatus::Running) => -1.0,
            (None, _) => 0.0,
        },
        percent: match (job.status, progress) {
            (JobStatus::Done, _) => "Done".into(),
            (_, Some(p)) => format!("{}%", (p * 100.0).floor()).into(),
            (_, None) => "".into(),
        },
        info: format::info(job).into(),
    }
}

fn details(job: &Job, segments: &[Tracked], root: &Path) -> Details {
    let running = job.status == JobStatus::Running;
    let done = job.status == JobStatus::Done;
    let only = |show: bool, s: String| if show { s.into() } else { SharedString::new() };
    let state = match job.status {
        JobStatus::Running => "Downloading",
        JobStatus::Paused => "Paused",
        JobStatus::Failed => "Failed",
        JobStatus::Done => "Done",
    };
    let percent = format::progress(job)
        .filter(|_| !done)
        .map_or(String::new(), |p| format!(" · {:.1}%", p * 100.0));
    let active = segments
        .iter()
        .filter(|s| s.range.pos < s.range.end)
        .count();
    let server = reqwest::Url::parse(&job.url)
        .ok()
        .and_then(|u| u.host_str().map(str::to_string));
    let added = chrono::DateTime::from_timestamp(job.created_at, 0)
        .map(|t| t.with_timezone(&chrono::Local).format("%Y-%m-%d %H:%M"));
    Details {
        id: job.id as i32,
        name: job.file_name.as_str().into(),
        status: status(job.status),
        state: format!("{state}{percent}").into(),
        error: job.error.as_deref().unwrap_or_default().into(),
        connections: only(active > 0, format!("Connections ({active})")),
        size: job.total.map_or("Unknown".into(), format::size).into(),
        downloaded: only(!done, format::size(job.downloaded)),
        speed: only(running, format::speed(job.speed)),
        time_left: only(
            running,
            format::eta(job).map_or(format::UNKNOWN.into(), format::duration),
        ),
        folder: text(&view::folder(root, job)),
        server: server.unwrap_or_default().into(),
        added: added.map_or(String::new(), |t| t.to_string()).into(),
        url: job.url.as_str().into(),
    }
}

/// The file map. Positions mean something only when the size is known.
fn map(job: &Job, segments: &[Tracked]) -> Vec<Segment> {
    let Some(total) = job.total.filter(|&t| t > 0) else {
        return Vec::new();
    };
    let part = |bytes: u64| (bytes as f64 / total as f64) as f32;
    segments
        .iter()
        .map(|s| Segment {
            start: part(s.range.start),
            end: part(s.range.end),
            pos: part(s.range.pos),
            color: s.color,
            active: s.range.pos < s.range.end,
            from: format::size(s.range.start).into(),
            left: format::size(s.range.end - s.range.pos).into(),
            speed: format::speed(s.speed).into(),
        })
        .collect()
}

/// Serve the API for the browser extension to programs on this computer.
fn start_api(rt: &tokio::runtime::Handle, state: Arc<AppState>) -> Result<(), String> {
    let listener = rt
        .block_on(tokio::net::TcpListener::bind(API_ADDR))
        .map_err(|e| format!("The browser extension cannot connect: {API_ADDR}: {e}"))?;
    rt.spawn(async move {
        if let Err(e) = axum::serve(listener, rustle_api::router(state)).await {
            eprintln!("rustle-desktop: the local API stopped: {e}");
        }
    });
    Ok(())
}

fn run(hidden: bool) -> Result<(), String> {
    let data = rustle_core::data_dir().ok_or("cannot find your data folder")?;
    let failed = |e: std::io::Error| format!("cannot write to {}: {e}", data.display());
    std::fs::create_dir_all(&data).map_err(failed)?;
    let lock = File::create(data.join("desktop.lock")).map_err(failed)?;
    match lock.try_lock() {
        Ok(()) => {}
        // Rustle is running already: ask it to show its window. Two running apps would
        // write to the same files.
        Err(TryLockError::WouldBlock) => {
            return std::fs::write(data.join("desktop.show"), "").map_err(failed);
        }
        Err(TryLockError::Error(e)) => return Err(failed(e)),
    }

    let prefs = prefs::load(&data.join("desktop.json"))?;
    let db = data.join("desktop.db");
    let rt = tokio::runtime::Runtime::new().map_err(|e| e.to_string())?;
    let _guard = rt.enter();
    let engine = Engine::new(rustle_core::http_client(), &db, EngineConfig::default())
        .map_err(|e| e.to_string())?;
    let manager = Manager::new(engine, &prefs.downloads_dir).map_err(|e| e.to_string())?;
    manager.restore().map_err(|e| e.to_string())?;
    let auth = Auth::open(&db).map_err(|e| format!("cannot open the state database: {e}"))?;
    let api = start_api(
        rt.handle(),
        Arc::new(AppState {
            manager: manager.clone(),
            auth: Arc::new(auth),
        }),
    );

    let window = |e: slint::PlatformError| format!("cannot open the window: {e}");
    let ui = MainWindow::new().map_err(window)?;
    slint::set_xdg_app_id("rustle-desktop").map_err(window)?;
    let app: &'static App = Box::leak(Box::new(App {
        ui,
        manager,
        rt: rt.handle().clone(),
        data,
        prefs: RefCell::new(prefs),
        clipboard: Arc::default(),
        tracker: RefCell::default(),
        segments: RefCell::default(),
        last_tick: Cell::new(Instant::now()),
        downloads: Rc::default(),
        ranges: Rc::default(),
    }));
    let state = app.state();
    state.set_downloads(app.downloads.clone().into());
    state.set_segments(app.ranges.clone().into());
    if let Err(e) = api {
        state.set_api_error(e.as_str().into());
        app.show_error(e);
    }
    if let Err(e) = app.clipboard.watch(app.prefs.borrow().watch_clipboard) {
        app.show_error(e);
    }
    app.connect();
    app.watch_clipboard();
    app.tick();

    let tray = Tray::new().map_err(window)?;
    tray.on_open(|| app.show_window());
    tray.on_pause_all(|| app.pause_all());
    tray.on_resume_all(|| app.resume_all());
    tray.on_quit(quit);
    tray.show().map_err(window)?;

    let timer = slint::Timer::default();
    timer.start(slint::TimerMode::Repeated, TICK, || app.tick());
    // macOS starts minimized instead, for the reason given in `connect`.
    if !hidden || cfg!(target_os = "macos") {
        app.ui.show().map_err(window)?;
        app.ui.window().set_minimized(hidden);
    }
    // Closing the window keeps the app in the tray, so downloads go on.
    slint::run_event_loop_until_quit().map_err(window)?;
    rt.shutdown_background();
    Ok(())
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let hidden = match args.as_slice() {
        [] => false,
        [a] if a == "--hidden" => true,
        _ => {
            eprintln!("{USAGE}");
            return ExitCode::from(2);
        }
    };
    match run(hidden) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            system::fatal(&e);
            ExitCode::FAILURE
        }
    }
}

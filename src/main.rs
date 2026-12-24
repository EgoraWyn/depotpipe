#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod cli;
mod config;
#[cfg(target_os = "linux")]
mod desktop;
mod job;
mod steamcmd;
mod update;
mod vdf;

use anyhow::Result;
use config::{Config, Depot, Game};
use slint::{ComponentHandle, Model, ModelRc, SharedString, Timer, TimerMode, VecModel};
use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::Duration;
use steamcmd::{Event, Level, Outcome, Prompt, Run};

slint::include_modules!();

const GAME_URL: &str = "https://store.steampowered.com/app/2780750/Limbival/";
const GITHUB_URL: &str = "https://github.com/EgoraWyn";
const REPO_URL: &str = "https://github.com/EgoraWyn/depotpipe";
const RELEASES_URL: &str = "https://github.com/EgoraWyn/depotpipe/releases/latest";
const MAX_LOG_LINES: usize = 5000;

struct App {
    ui: slint::Weak<AppWindow>,
    config: Config,
    config_file: PathBuf,
    data_dir: PathBuf,
    #[cfg(target_os = "linux")]
    menu_dir: PathBuf,
    /// False when the saved config could not be read, so it is never overwritten.
    can_save: bool,
    dirty: bool,
    current: Option<usize>,
    games: Rc<VecModel<GameItem>>,
    log: Rc<VecModel<LogItem>>,
    tx: Sender<Event>,
    run: Option<Run>,
    /// Held while SteamCMD is in use, so the command line waits its turn.
    lock: Option<std::fs::File>,
    installing: bool,
    /// Kept for the whole run, because the user may switch games during an upload.
    uploading: Game,
    update: Option<update::Release>,
    /// The updated program, started after this one has closed.
    restart: Option<PathBuf>,
    builds_url: String,
}

type Shared = Rc<RefCell<App>>;

impl App {
    fn ui(&self) -> AppWindow {
        self.ui.upgrade().expect("window is gone")
    }

    fn status(&self, level: Level, text: impl Into<SharedString>) {
        let ui = self.ui();
        ui.set_status_level(level as i32);
        ui.set_status(text.into());
    }

    fn add_log(&self, level: Level, text: &str) {
        for line in text.lines() {
            if self.log.row_count() >= MAX_LOG_LINES {
                self.log.remove(0);
            }
            self.log.push(LogItem { text: line.into(), level: level as i32 });
        }
    }

    fn fail(&self, text: &str) {
        self.add_log(Level::Bad, text);
        self.status(Level::Bad, text);
    }

    fn save(&mut self) {
        if !std::mem::take(&mut self.dirty) || !self.can_save {
            return;
        }
        if let Err(e) = self.config.save(&self.config_file) {
            self.fail(&format!("Could not save your settings: {e:#}"));
        }
    }

    fn managed_exe(&self) -> PathBuf {
        job::managed_exe(&self.data_dir)
    }

    fn exe(&self) -> PathBuf {
        job::exe(&self.config, &self.data_dir)
    }

    fn show_steamcmd(&self) {
        let (ui, exe) = (self.ui(), self.exe());
        ui.set_steamcmd_ready(exe.is_file());
        ui.set_steamcmd_custom(self.config.steamcmd.is_some());
        ui.set_steamcmd_removable(self.managed_exe().is_file());
        ui.set_steamcmd_path(exe.to_string_lossy().as_ref().into());
    }

    fn show_games(&self) {
        self.games.set_vec(
            self.config
                .games
                .iter()
                .map(|g| GameItem { name: g.name.as_str().into(), app_id: g.app_id.as_str().into() })
                .collect::<Vec<_>>(),
        );
    }

    fn select(&mut self, index: Option<usize>) {
        self.current = index.filter(|&i| i < self.config.games.len());
        let ui = self.ui();
        ui.set_current(self.current.map_or(-1, |i| i as i32));
        if let Some(game) = self.current.map(|i| &self.config.games[i]) {
            ui.set_game_name(game.name.as_str().into());
            ui.set_app_id(game.app_id.as_str().into());
            ui.set_description(game.description.as_str().into());
            ui.set_branch(game.branch.as_str().into());
        }
        self.show_depots();
    }

    /// A new model recreates the rows, so fields the user typed in refresh too.
    fn show_depots(&self) {
        let rows: Vec<DepotItem> = self
            .current
            .map(|i| self.config.games[i].depots.as_slice())
            .unwrap_or_default()
            .iter()
            .map(|d| DepotItem {
                name: d.name.as_str().into(),
                id: d.id.as_str().into(),
                path: d.path.as_str().into(),
                exclusions: d.exclusions.as_str().into(),
            })
            .collect();
        self.ui().set_depots(ModelRc::new(VecModel::from(rows)));
    }

    fn game(&mut self) -> Option<&mut Game> {
        self.current.map(|i| &mut self.config.games[i])
    }

    fn add_game(&mut self, game: Game) {
        self.config.games.push(game);
        self.dirty = true;
        self.show_games();
        self.select(Some(self.config.games.len() - 1));
    }

    fn set_busy(&self, busy: bool) {
        let ui = self.ui();
        ui.set_busy(busy);
        if !busy {
            ui.set_prompt("".into());
        }
    }

    /// Reserves SteamCMD. Explains why when it is taken.
    fn claim(&mut self) -> bool {
        if self.lock.is_none() {
            match job::lock(&self.data_dir) {
                Ok(lock) => self.lock = Some(lock),
                Err(e) => self.fail(&format!("{e:#}")),
            }
        }
        self.lock.is_some()
    }

    fn start(&mut self, args: &[String], is_build: bool, status: &str) {
        if !self.claim() {
            return;
        }
        self.set_busy(true);
        self.status(Level::Info, status);
        self.add_log(Level::Info, status);
        match Run::start(&self.exe(), args, is_build, self.tx.clone()) {
            Ok(run) => self.run = Some(run),
            Err(e) => {
                self.lock = None;
                self.set_busy(false);
                self.fail(&format!("{e:#}"));
            }
        }
    }

    fn update_steamcmd(&mut self) {
        self.start(&["+quit".into()], false, "Updating SteamCMD");
    }

    fn check_for_update(&self, asked: bool) {
        let tx = self.tx.clone();
        update::check(asked, move |event| {
            let _ = tx.send(Event::Update(event));
        });
    }

    fn install_update(&mut self) {
        let Some(release) = self.update.clone() else { return };
        if self.run.is_some() || self.installing {
            return;
        }
        let Some(target) = update::replaceable() else {
            if let Err(e) = open::that_detached(RELEASES_URL) {
                self.fail(&format!("Could not open {RELEASES_URL}: {e}"));
            }
            return;
        };
        self.installing = true;
        self.set_busy(true);
        self.status(Level::Info, format!("Downloading DepotPipe {}", release.version()));
        update::install(release, target, self.tx.clone());
    }

    fn handle_update(&mut self, event: update::Event) {
        match event {
            update::Event::Checked { result: Ok(Some(release)), asked } => {
                self.ui().set_update_version(release.version().into());
                if asked {
                    self.status(Level::Good, format!("DepotPipe {} is available", release.version()));
                }
                self.update = Some(release);
            }
            // The check at launch stays quiet, for example without internet.
            update::Event::Checked { asked: false, .. } => {}
            update::Event::Checked { result: Ok(None), .. } => {
                self.status(Level::Good, "You have the newest version of DepotPipe")
            }
            update::Event::Checked { result: Err(e), .. } => self.fail(&e),
            update::Event::Installed(result) => {
                self.installing = false;
                self.set_busy(false);
                match result {
                    Ok(exe) => {
                        self.restart = Some(exe);
                        let _ = slint::quit_event_loop();
                    }
                    Err(e) => self.fail(&e),
                }
            }
        }
    }

    fn upload(&mut self, preview: bool) {
        if self.run.is_some() || self.installing {
            return;
        }
        let Some(game) = self.game().map(|g| g.clone()) else { return };
        self.ui().set_build_link("".into());
        let mut problems = game.problems();
        let setup_problem = job::setup_problem(&self.config, &self.data_dir);
        problems.splice(0..0, setup_problem.map(String::from));
        if !problems.is_empty() {
            problems.iter().for_each(|p| self.add_log(Level::Bad, p));
            let more = if problems.len() > 1 { format!(" ({} more in the log)", problems.len() - 1) } else { String::new() };
            self.status(Level::Bad, format!("{}{more}", problems[0]));
            if setup_problem.is_some() {
                self.ui().set_tab(1);
            }
            return;
        }
        if !self.claim() {
            return;
        }
        let args = match job::prepare(&self.config, &self.data_dir, &game, preview) {
            Ok(args) => args,
            Err(e) => {
                self.lock = None;
                return self.fail(&format!("{e:#}"));
            }
        };
        self.uploading = game.clone();
        let verb = if preview { "Testing" } else { "Uploading" };
        self.start(&args, true, &format!("{verb} {}", game.name));
    }

    fn handle(&mut self, event: Event) {
        let ui = self.ui();
        match event {
            Event::Log(level, line) => {
                self.add_log(level, &line);
                // Replaces an answered login notice and shows which depot is being worked on.
                if let Some((_, id)) = line.split_once("Building depot ") {
                    let id = id.trim_end_matches('.');
                    if let Some((i, depot)) = self.uploading.depots.iter().enumerate().find(|(_, d)| d.id.trim() == id) {
                        self.status(Level::Info, format!("Building {}", depot.label(i)));
                    }
                } else if level == Level::Good && line.starts_with("Logging in") {
                    self.status(Level::Info, "Logged in");
                }
            }
            Event::Prompt(prompt) => {
                ui.set_prompt_secret(prompt == Prompt::Password);
                ui.set_prompt(match prompt {
                    Prompt::Password => format!("Enter the Steam password for {}", self.config.username.trim()).into(),
                    Prompt::EmailCode => "Enter the Steam Guard code from your email".into(),
                    Prompt::AppCode => "Enter the code from your Steam Mobile app".into(),
                });
            }
            Event::Update(event) => self.handle_update(event),
            Event::ConfirmOnPhone => self.status(Level::Ask, "Confirm the login in your Steam Mobile app"),
            Event::Unpacked(result) => {
                self.installing = false;
                self.show_steamcmd();
                match result {
                    Ok(_) => self.update_steamcmd(),
                    Err(e) => {
                        self.lock = None;
                        self.set_busy(false);
                        self.fail(&e);
                    }
                }
            }
            Event::Finished(outcome) => {
                self.run = None;
                self.lock = None;
                self.set_busy(false);
                match outcome {
                    Outcome::Done => self.status(Level::Good, "SteamCMD is ready and up to date"),
                    Outcome::Previewed => self.status(Level::Good, "Test passed. Nothing was uploaded."),
                    Outcome::Cancelled => self.status(Level::Info, "Cancelled"),
                    Outcome::Failed(why) => self.fail(&why),
                    Outcome::Uploaded { build_id } => {
                        self.builds_url = job::builds_url(&self.uploading);
                        ui.set_build_link(self.builds_url.as_str().into());
                        self.status(Level::Good, format!("Uploaded. Build ID {build_id}"));
                    }
                }
            }
        }
    }
}

fn poll(app: &Shared, rx: &Receiver<Event>) {
    let mut app = app.borrow_mut();
    let before = app.log.row_count();
    let mut any = false;
    // Follows new lines unless the user scrolled up, but always shows what needs attention.
    let mut follow = app.ui().invoke_log_at_end();
    while let Ok(event) = rx.try_recv() {
        any = true;
        follow |= !matches!(event, Event::Log(Level::Info | Level::Warn, _));
        app.handle(event);
    }
    if any || app.log.row_count() != before {
        let text: Vec<String> = app.log.iter().map(|l| l.text.to_string()).collect();
        let ui = app.ui();
        ui.set_log_columns(text.iter().map(|l| l.chars().count()).max().unwrap_or(0) as i32);
        ui.set_log_text(text.join("\n").into());
        if follow {
            ui.invoke_scroll_log();
        }
    }
}

fn import_file(app: &Shared, path: &std::path::Path) {
    let mut app = app.borrow_mut();
    match vdf::import(path) {
        Ok((game, notes)) => {
            let count = game.depots.len();
            app.add_game(game);
            notes.iter().for_each(|n| app.add_log(Level::Bad, n));
            if notes.is_empty() {
                app.status(Level::Good, format!("Imported {count} {}. Give the game a name.", if count == 1 { "depot" } else { "depots" }));
            } else {
                app.status(Level::Bad, "Imported, but some settings were skipped. See the log.");
            }
        }
        Err(e) => app.fail(&format!("{e:#}")),
    }
}

fn connect(ui: &AppWindow, app: &Shared) {
    // Runs a method on the shared state from a UI callback.
    macro_rules! on {
        ($setter:ident, |$a:ident $(, $arg:ident)*| $body:expr) => {{
            let app = app.clone();
            ui.$setter(move |$($arg),*| {
                #[allow(unused_mut)]
                let mut $a = app.borrow_mut();
                $body;
            });
        }};
    }
    let weak = ui.as_weak();
    ui.on_minimize(move || {
        if let Some(ui) = weak.upgrade() {
            ui.window().set_minimized(true);
        }
    });
    let weak = ui.as_weak();
    ui.on_toggle_maximize(move || {
        if let Some(ui) = weak.upgrade() {
            let window = ui.window();
            window.set_maximized(!window.is_maximized());
        }
    });
    ui.on_close_window(|| {
        let _ = slint::quit_event_loop();
    });
    on!(on_select_game, |a, i| a.select(usize::try_from(i).ok()));
    on!(on_new_game, |a| a.add_game(Game::new()));
    on!(on_delete_game, |a| if let Some(i) = a.current {
        a.config.games.remove(i);
        a.dirty = true;
        a.show_games();
        let next = i.min(a.config.games.len().saturating_sub(1));
        a.select(Some(next));
    });
    on!(on_game_edited, |a| {
        let ui = a.ui();
        a.config.username = ui.get_username().into();
        a.dirty = true;
        if let Some(i) = a.current {
            let game = &mut a.config.games[i];
            game.name = ui.get_game_name().into();
            game.app_id = ui.get_app_id().into();
            game.description = ui.get_description().into();
            game.branch = ui.get_branch().into();
            let item = GameItem { name: ui.get_game_name(), app_id: ui.get_app_id() };
            a.games.set_row_data(i, item);
        }
    });
    on!(on_add_depot, |a| {
        if let Some(game) = a.game() {
            game.depots.push(Depot::default());
        }
        a.dirty = true;
        a.show_depots()
    });
    on!(on_remove_depot, |a, i| {
        if let Some(game) = a.game().filter(|g| (i as usize) < g.depots.len()) {
            game.depots.remove(i as usize);
        }
        a.dirty = true;
        a.show_depots()
    });
    on!(on_depot_edited, |a, i, name, id, path, exclusions| {
        if let Some(depot) = a.game().and_then(|g| g.depots.get_mut(i as usize)) {
            *depot = Depot { name: name.into(), id: id.into(), path: path.into(), exclusions: exclusions.into() };
        }
        a.dirty = true
    });
    on!(on_upload, |a, preview| a.upload(preview));
    on!(on_update_steamcmd, |a| a.update_steamcmd());
    on!(on_install, |a| if a.claim() {
        a.installing = true;
        a.set_busy(true);
        a.status(Level::Info, "Installing SteamCMD");
        steamcmd::install(a.data_dir.join("steamcmd"), a.tx.clone())
    });
    on!(on_use_managed, |a| {
        a.config.steamcmd = None;
        a.dirty = true;
        a.show_steamcmd()
    });
    on!(on_remove_steamcmd, |a| if a.run.is_none() && !a.installing && a.claim() {
        match steamcmd::remove(&a.data_dir.join("steamcmd")) {
            Ok(()) => a.status(Level::Good, "SteamCMD was removed"),
            Err(e) => a.fail(&format!("{e:#}")),
        }
        a.lock = None;
        a.show_steamcmd()
    });
    on!(on_cancel, |a| if let Some(run) = &a.run {
        run.cancel();
        a.status(Level::Info, "Stopping SteamCMD")
    });
    on!(on_answer, |a, text| {
        a.ui().set_prompt("".into());
        a.status(Level::Info, "Waiting for Steam");
        if let Some(Err(e)) = a.run.as_ref().map(|r| r.answer(&text)) {
            a.fail(&format!("Could not send that to SteamCMD: {e:#}"));
        }
    });
    on!(on_open_link, |a, which| {
        let url = match which.as_str() {
            "game" => GAME_URL,
            "github" => GITHUB_URL,
            "repo" => REPO_URL,
            _ => a.builds_url.as_str(),
        };
        if let Err(e) = open::that_detached(url) {
            a.fail(&format!("Could not open {url}: {e}"));
        }
    });

    on!(on_check_update, |a| {
        a.status(Level::Info, "Checking for updates");
        a.check_for_update(true)
    });
    on!(on_install_update, |a| a.install_update());
    on!(on_set_auto_update, |a, enabled| {
        a.config.skip_update_check = !enabled;
        a.dirty = true
    });

    #[cfg(target_os = "linux")]
    on!(on_toggle_menu_entry, |a| {
        let entry = desktop::MenuEntry::new(&a.menu_dir);
        let result = if entry.exists() { entry.remove() } else { desktop::current_exe().and_then(|exe| entry.add(&exe)) };
        match result {
            Ok(()) if entry.exists() => a.status(Level::Good, "Added to the app menu. Restart DepotPipe to see its taskbar icon."),
            Ok(()) => a.status(Level::Good, "Removed from the app menu"),
            Err(e) => a.fail(&format!("{e:#}")),
        }
        a.ui().set_menu_entry(entry.exists())
    });

    // File pickers must not hold the state while they are open.
    let shared = app.clone();
    ui.on_browse_depot(move |i| {
        let app = shared.clone();
        let _ = slint::spawn_local(async move {
            let (game, start) = {
                let mut a = app.borrow_mut();
                let Some(game) = a.current else { return };
                let Some(depot) = a.game().and_then(|g| g.depots.get(i as usize)) else { return };
                (game, PathBuf::from(&depot.path))
            };
            let mut dialog = rfd::AsyncFileDialog::new().set_title("Choose the build folder");
            if start.is_dir() {
                dialog = dialog.set_directory(start);
            }
            let Some(folder) = dialog.pick_folder().await else { return };
            let mut a = app.borrow_mut();
            if a.current != Some(game) {
                return;
            }
            if let Some(depot) = a.game().and_then(|g| g.depots.get_mut(i as usize)) {
                depot.path = folder.path().to_string_lossy().into_owned();
            }
            a.dirty = true;
            a.show_depots();
        });
    });
    let shared = app.clone();
    ui.on_import_game(move || {
        let app = shared.clone();
        let _ = slint::spawn_local(async move {
            let dialog = rfd::AsyncFileDialog::new().set_title("Choose an app build script (.vdf)").add_filter("Steam build script", &["vdf"]);
            if let Some(file) = dialog.pick_file().await {
                import_file(&app, file.path());
            }
        });
    });
    let shared = app.clone();
    ui.on_pick_steamcmd(move || {
        let app = shared.clone();
        let _ = slint::spawn_local(async move {
            let title = format!("Choose {}", steamcmd::EXE_NAME);
            let Some(file) = rfd::AsyncFileDialog::new().set_title(title).pick_file().await else { return };
            let mut a = app.borrow_mut();
            if file.file_name() != steamcmd::EXE_NAME {
                return a.fail(&format!("That is not {}. In the SDK it is inside tools/ContentBuilder.", steamcmd::EXE_NAME));
            }
            a.config.steamcmd = Some(file.path().to_path_buf());
            a.dirty = true;
            a.show_steamcmd();
            a.status(Level::Good, "Using your own SteamCMD");
        });
    });
}

fn main() -> Result<()> {
    // Older versions of macOS add -psn_ when an app is opened from Finder.
    let args: Vec<String> = std::env::args_os().skip(1).map(|a| a.to_string_lossy().into_owned()).filter(|a| !a.starts_with("-psn_")).collect();
    if !args.is_empty() {
        std::process::exit(cli::run(&args));
    }

    let data_dir = job::data_dir()?;
    let config_file = job::config_file()?;
    let loaded = Config::load(&config_file);

    let ui = AppWindow::new()?;
    // Desktops match this with depotpipe.desktop to find the taskbar icon. Must
    // come after the first window is created and before it is shown.
    #[cfg(target_os = "linux")]
    slint::set_xdg_app_id(desktop::APP_ID)?;
    let (tx, rx) = channel();
    let app = Rc::new(RefCell::new(App {
        ui: ui.as_weak(),
        can_save: loaded.is_ok(),
        config: loaded.as_ref().cloned().unwrap_or_default(),
        config_file,
        #[cfg(target_os = "linux")]
        menu_dir: data_dir.parent().unwrap_or(&data_dir).to_path_buf(),
        data_dir,
        dirty: false,
        current: None,
        games: Rc::default(),
        log: Rc::default(),
        tx,
        run: None,
        lock: None,
        installing: false,
        uploading: Game::default(),
        update: None,
        restart: None,
        builds_url: String::new(),
    }));
    {
        let mut a = app.borrow_mut();
        ui.set_version(env!("CARGO_PKG_VERSION").into());
        ui.set_games(ModelRc::from(a.games.clone()));
        ui.set_log(ModelRc::from(a.log.clone()));
        ui.set_username(a.config.username.as_str().into());
        ui.set_requirement(steamcmd::missing_requirement().unwrap_or_default().into());
        a.show_games();
        a.select(Some(0));
        a.show_steamcmd();
        update::clean_up();
        ui.set_auto_update(!a.config.skip_update_check);
        if !a.config.skip_update_check {
            a.check_for_update(false);
        }
        #[cfg(target_os = "linux")]
        {
            let entry = desktop::MenuEntry::new(&a.menu_dir);
            if let Err(e) = desktop::current_exe().and_then(|exe| entry.refresh(&exe)) {
                a.add_log(Level::Warn, &format!("Could not update the app menu entry: {e:#}"));
            }
            ui.set_menu_supported(true);
            ui.set_menu_entry(entry.exists());
        }
        if !a.exe().is_file() {
            ui.set_tab(1);
            a.status(Level::Info, "Install SteamCMD to get started");
        }
        if let Err(e) = &loaded {
            a.fail(&format!("{e:#}. Changes will not be saved until you fix or delete that file."));
        }
    }
    connect(&ui, &app);

    let events = Timer::default();
    let shared = app.clone();
    events.start(TimerMode::Repeated, Duration::from_millis(60), move || poll(&shared, &rx));
    let saver = Timer::default();
    let shared = app.clone();
    saver.start(TimerMode::Repeated, Duration::from_secs(1), move || shared.borrow_mut().save());

    #[cfg(debug_assertions)]
    let _demo = dev::snapshot_mode(&ui, &app);

    ui.run()?;
    let mut a = app.borrow_mut();
    a.save();
    if let Some(run) = &a.run {
        run.cancel();
    }
    if let Some(exe) = &a.restart {
        update::restart(exe)?;
    }
    Ok(())
}

/// Debug builds can render themselves to a file: DEPOTPIPE_SNAPSHOT=out.ppm.
#[cfg(debug_assertions)]
mod dev {
    use super::*;

    pub fn snapshot_mode(ui: &AppWindow, app: &Shared) -> Option<Timer> {
        let out = std::env::var_os("DEPOTPIPE_SNAPSHOT")?;
        let steps = std::env::var("DEPOTPIPE_STEPS").unwrap_or_default();
        let (weak, app) = (ui.as_weak(), app.clone());
        let steps: Vec<String> = steps.split(';').filter(|s| !s.is_empty()).map(String::from).collect();
        let next = std::cell::Cell::new(0);
        let pace = std::env::var("DEPOTPIPE_STEP_MS").ok().and_then(|v| v.parse().ok()).unwrap_or(700);
        let timer = Timer::default();
        timer.start(TimerMode::Repeated, Duration::from_millis(pace), move || {
            let Some(ui) = weak.upgrade() else { return };
            let i = next.replace(next.get() + 1);
            if let Some(step) = steps.get(i) {
                let (name, arg) = step.split_once('=').unwrap_or((step, ""));
                match name {
                    "tab" => ui.set_tab(arg.parse().unwrap()),
                    "import" => import_file(&app, arg.as_ref()),
                    "new" => ui.invoke_new_game(),
                    "add-depot" => ui.invoke_add_depot(),
                    "install" => ui.invoke_install(),
                    "check-update" => ui.invoke_check_update(),
                    "install-update" => ui.invoke_install_update(),
                    "menu" => ui.invoke_toggle_menu_entry(),
                    "remove-steamcmd" => ui.invoke_remove_steamcmd(),
                    "upload" => ui.invoke_upload(arg == "test"),
                    "answer" => ui.invoke_answer(arg.into()),
                    "click" => {
                        let (x, y) = arg.split_once(',').unwrap();
                        let position = slint::LogicalPosition::new(x.parse().unwrap(), y.parse().unwrap());
                        let button = slint::platform::PointerEventButton::Left;
                        for event in [
                            slint::platform::WindowEvent::PointerMoved { position },
                            slint::platform::WindowEvent::PointerPressed { position, button },
                            slint::platform::WindowEvent::PointerReleased { position, button },
                        ] {
                            ui.window().dispatch_event(event);
                        }
                    }
                    "hover" => {
                        let (x, y) = arg.split_once(',').unwrap();
                        let position = slint::LogicalPosition::new(x.parse().unwrap(), y.parse().unwrap());
                        ui.window().dispatch_event(slint::platform::WindowEvent::PointerMoved { position });
                    }
                    "size" => {
                        let (w, h) = arg.split_once(',').unwrap();
                        ui.window().set_size(slint::LogicalSize::new(w.parse().unwrap(), h.parse().unwrap()));
                    }
                    "wait" => {}
                    "wait-prompt" => {
                        if ui.get_busy() && ui.get_prompt().is_empty() {
                            next.set(i);
                        }
                    }
                    "wait-idle" => {
                        if ui.get_busy() {
                            next.set(i);
                        }
                    }
                    other => panic!("unknown step {other}"),
                }
                return;
            }
            let image = ui.window().take_snapshot().expect("snapshot");
            let mut ppm = format!("P6\n{} {}\n255\n", image.width(), image.height()).into_bytes();
            image.as_slice().iter().for_each(|p| ppm.extend([p.r, p.g, p.b]));
            std::fs::write(&out, ppm).expect("write snapshot");
            println!("status: {}", ui.get_status());
            if std::env::var_os("DEPOTPIPE_PRINT_LOG").is_some() {
                println!("{}", ui.get_log_text());
            }
            let _ = slint::quit_event_loop();
        });
        Some(timer)
    }
}

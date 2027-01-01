mod lab;
mod menu;
mod update;

use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::RwLock;
use tauri::{AppHandle, Manager, RunEvent, State, WindowEvent};
use tauri_plugin_global_shortcut::{GlobalShortcutExt, ShortcutState};
use zenbu_core::{engine, engine::checked_path, privacy, Config, Engine, Request, Response, Status};

struct App {
    /// `None` until the user has answered the welcome screen.
    engine: RwLock<Option<Result<Engine, String>>>,
    notice: Option<String>,
    config: Config,
    lab: lab::Lab,
}

impl App {
    /// (Re)starts the engine. Without permission it stays out of protected places.
    fn start(&self) {
        let mut slot = self.engine.write().unwrap();
        if let Some(Ok(old)) = slot.take() {
            old.stop();
        }
        let config = self.config.clone();
        let config = if allowed(&config) { config } else { privacy::without_protected(config, Path::new(&engine::home())) };
        *slot = Some(Engine::start(config).map_err(|e| format!("起動できません: {e}")));
        drop(slot);
        self.start_lab();
    }
}

fn allowed(config: &Config) -> bool {
    has_full_disk_access() || !privacy::needs_permission(config, Path::new(&engine::home()))
}

// Commands run off the main thread so the window never waits for them.

#[derive(serde::Serialize)]
struct Access {
    allowed: bool,
    hotkey: String,
}

#[tauri::command(async)]
fn access(app: State<App>) -> Access {
    Access { allowed: allowed(&app.config), hotkey: app.config.hotkey.clone() }
}

#[tauri::command(async)]
fn start(app: State<App>) {
    app.start();
}

#[tauri::command(async)]
fn search(app: State<App>, request: Request) -> Response {
    match &*app.engine.read().unwrap() {
        Some(Ok(e)) => e.search(&request),
        Some(Err(e)) => Response { error: Some(e.clone()), ..Default::default() },
        None => Response::default(),
    }
}

#[tauri::command(async)]
fn status(app: State<App>) -> Status {
    let mut s = match &*app.engine.read().unwrap() {
        Some(Ok(e)) => e.status(),
        Some(Err(e)) => Status { error: Some(e.clone()), ..Default::default() },
        None => Status::default(),
    };
    s.error = s.error.or_else(|| app.notice.clone());
    s
}

#[tauri::command(async)]
fn rescan(app: State<App>) {
    if let Some(Ok(e)) = &*app.engine.read().unwrap() {
        e.rescan();
    }
}

#[tauri::command(async)]
fn act(app: State<App>, action: &str, path: &str) -> Result<(), String> {
    match action {
        "settings" => return run("open", &["-t", &app.config.data_dir.join("config.json").to_string_lossy()]),
        "permission" => {
            return run("open", &["x-apple.systempreferences:com.apple.preference.security?Privacy_AllFiles"])
        }
        _ => {}
    }
    // An absolute path starts with '/', so it can never be read as an option.
    let path = checked_path(path)?.to_string_lossy();
    match action {
        "open" if cfg!(target_os = "macos") => run("open", &[&path]),
        "open" => run("xdg-open", &[&path]),
        "reveal" => run("open", &["-R", &path]),
        "preview" => run("qlmanage", &["-p", &path]),
        _ => Err(format!("unknown action: {action}")),
    }
}

/// Starts a program directly; no shell is involved.
fn run(program: &str, args: &[&str]) -> Result<(), String> {
    let mut child = Command::new(format!("/usr/bin/{program}"))
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("{program}: {e}"))?;
    std::thread::spawn(move || child.wait());
    Ok(())
}

/// Without Full Disk Access macOS hides parts of the home folder from us.
/// This file always exists and is readable only with that permission. Trying
/// raises no dialog, and makes macOS list Zenbu in the settings.
fn has_full_disk_access() -> bool {
    if !cfg!(target_os = "macos") {
        return true;
    }
    let probe = format!("{}/Library/Application Support/com.apple.TCC/TCC.db", engine::home());
    !matches!(std::fs::File::open(probe), Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied)
}

#[tauri::command]
fn hide(app: AppHandle) {
    #[cfg(target_os = "macos")]
    let _ = app.hide(); // Returns focus to the previous app.
    #[cfg(not(target_os = "macos"))]
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.hide();
    }
}

fn show(app: &AppHandle) {
    #[cfg(target_os = "macos")]
    let _ = app.show();
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.show();
        let _ = w.unminimize();
        let _ = w.set_focus();
    }
}

fn toggle(app: &AppHandle) {
    let focused = app.get_webview_window("main").is_some_and(|w| w.is_focused().unwrap_or(false));
    if focused {
        hide(app.clone());
    } else {
        show(app);
    }
}

fn main() {
    let (config, mut notice) = match Config::load() {
        Ok(c) => (c, None),
        Err(e) => (Config::default(), Some(format!("設定を読めないため既定値で動作中: {e}"))),
    };
    tauri::Builder::default()
        .plugin(
            tauri_plugin_global_shortcut::Builder::new()
                .with_handler(|app, _, event| {
                    if event.state == ShortcutState::Pressed {
                        toggle(app);
                    }
                })
                .build(),
        )
        .plugin(tauri_plugin_updater::Builder::new().build())
        .setup(move |app| {
            if let Err(e) = app.global_shortcut().register(config.hotkey.as_str()) {
                notice.get_or_insert(format!("ホットキー {} を登録できません: {e}", config.hotkey));
            }
            let state = App { engine: RwLock::new(None), notice, config, lab: lab::Lab::default() };
            if allowed(&state.config) {
                state.start();
            }
            app.manage(state);
            #[cfg(target_os = "macos")]
            menu::install(app.handle())?;
            Ok(())
        })
        .on_window_event(|window, event| {
            // As usual on macOS, closing the window keeps the app (and its index) alive.
            if let WindowEvent::CloseRequested { api, .. } = event {
                if cfg!(target_os = "macos") {
                    api.prevent_close();
                    let _ = window.hide();
                }
            }
        })
        .invoke_handler(tauri::generate_handler![
            access,
            start,
            search,
            status,
            rescan,
            act,
            hide,
            update::auto_update,
            update::update_check,
            update::update_install,
            lab::lab_status,
            lab::lab_set,
            lab::lab_download,
            lab::lab_remove,
            lab::guess
        ])
        .build(tauri::generate_context!())
        .expect("failed to start")
        .run(|app, event| match event {
            RunEvent::Exit => {
                if let Some(app) = app.try_state::<App>() {
                    app.stop_lab();
                    if let Some(Ok(e)) = &*app.engine.read().unwrap() {
                        e.stop();
                    }
                }
            }
            #[cfg(target_os = "macos")]
            RunEvent::Reopen { .. } => show(app),
            _ => {}
        });
}

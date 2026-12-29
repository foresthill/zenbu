use std::process::{Command, Stdio};
use tauri::{AppHandle, Manager, RunEvent, State, WindowEvent};
use tauri_plugin_global_shortcut::{GlobalShortcutExt, ShortcutState};
use zenbu_core::{engine::checked_path, Config, Engine, Request, Response, Status};

struct App {
    engine: Result<Engine, String>,
    notice: Option<String>,
    config: Config,
}

// Commands run off the main thread so the window never waits for them.

#[tauri::command(async)]
fn search(app: State<App>, request: Request) -> Response {
    match &app.engine {
        Ok(e) => e.search(&request),
        Err(e) => Response { error: Some(e.clone()), ..Default::default() },
    }
}

#[tauri::command(async)]
fn status(app: State<App>) -> Status {
    let mut s = match &app.engine {
        Ok(e) => e.status(),
        Err(e) => Status { error: Some(e.clone()), ..Default::default() },
    };
    s.error = s.error.or_else(|| app.notice.clone());
    s
}

#[tauri::command(async)]
fn rescan(app: State<App>) {
    if let Ok(e) = &app.engine {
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
/// This file always exists and is readable only with that permission.
#[tauri::command(async)]
fn has_full_disk_access() -> bool {
    if !cfg!(target_os = "macos") {
        return true;
    }
    let probe = format!("{}/Library/Application Support/com.apple.TCC/TCC.db", zenbu_core::engine::home());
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
        .setup(move |app| {
            if let Err(e) = app.global_shortcut().register(config.hotkey.as_str()) {
                notice.get_or_insert(format!("ホットキー {} を登録できません: {e}", config.hotkey));
            }
            let engine = Engine::start(config.clone()).map_err(|e| format!("起動できません: {e}"));
            app.manage(App { engine, notice, config });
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
        .invoke_handler(tauri::generate_handler![search, status, rescan, act, has_full_disk_access, hide])
        .build(tauri::generate_context!())
        .expect("failed to start")
        .run(|app, event| match event {
            RunEvent::Exit => {
                if let Some(App { engine: Ok(e), .. }) = app.try_state::<App>().as_deref() {
                    e.stop();
                }
            }
            #[cfg(target_os = "macos")]
            RunEvent::Reopen { .. } => show(app),
            _ => {}
        });
}

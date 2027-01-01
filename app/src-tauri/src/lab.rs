//! Lab: guesses by meaning. Off until turned on from the menu.
//!
//! Goes online once, when the user agrees to it, to fetch the model from this
//! project's GitHub releases. The file must match the checksum below.

use crate::App;
use sha2::{Digest, Sha256};
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, RwLock};
use std::time::Duration;
use tauri::{AppHandle, Manager, State};
use zenbu_core::guess::{Guesser, Guesses};
use zenbu_core::{engine, model::Model};

const URL: &str = "https://github.com/foresthill/zenbu/releases/download/guess-model-1/guess-model-1.bin";
const SIZE: u64 = 49_130_643;
const SHA256: &str = "89813caece86621ccdb11a2153d6d5418930cd8530a8fc45944c50a172d9b84b";
/// Vectors made by another model are not comparable; bump together with the file.
const TAG: u32 = 1;

#[derive(Default)]
pub struct Lab {
    guesser: RwLock<Option<Guesser>>,
    downloading: AtomicBool,
    received: AtomicU64,
    error: Mutex<Option<String>>,
}

#[derive(serde::Serialize)]
pub struct LabStatus {
    on: bool,
    downloaded: bool,
    ready: bool,
    megabytes: u64,
    /// Of the download, while it runs.
    percent: Option<u64>,
    done: usize,
    total: usize,
    skipped: usize,
    error: Option<String>,
}

impl App {
    fn lab_file(&self, name: &str) -> PathBuf {
        self.config.data_dir.join(name)
    }

    /// On while this file exists.
    fn lab_marker(&self) -> PathBuf {
        self.lab_file("lab-guess")
    }

    fn model_file(&self) -> PathBuf {
        self.lab_file("guess-model-1.bin")
    }

    /// Call after the engine has (re)started, and when the switch changes.
    pub fn start_lab(&self) {
        // Dropping the old one waits for its thread, so do that first.
        *self.lab.guesser.write().unwrap() = None;
        if !self.lab_marker().exists() {
            return;
        }
        let Some(Ok(reader)) = self.engine.read().unwrap().as_ref().map(|e| e.as_ref().map(|e| e.reader())) else { return };
        match std::fs::read(self.model_file()).and_then(|b| Model::load(&b)) {
            Ok(model) => {
                let g = Guesser::start(reader, engine::home().into(), Box::new(model), TAG, self.lab_file("guess.bin"));
                *self.lab.guesser.write().unwrap() = Some(g);
            }
            Err(e) => self.lab_fail(format!("類推のデータを読めません: {e}")),
        }
    }

    pub fn stop_lab(&self) {
        *self.lab.guesser.write().unwrap() = None;
    }

    fn lab_fail(&self, message: String) {
        *self.lab.error.lock().unwrap() = Some(message);
    }
}

#[tauri::command(async)]
pub fn lab_status(app: State<App>) -> LabStatus {
    let p = app.lab.guesser.read().unwrap().as_ref().map(Guesser::progress);
    let received = app.lab.received.load(Ordering::Relaxed);
    LabStatus {
        on: app.lab_marker().exists(),
        downloaded: app.model_file().exists(),
        ready: p.is_some(),
        megabytes: SIZE / 1_000_000,
        percent: app.lab.downloading.load(Ordering::Relaxed).then(|| received * 100 / SIZE),
        done: p.map_or(0, |p| p.done),
        total: p.map_or(0, |p| p.total),
        skipped: p.map_or(0, |p| p.skipped),
        error: app.lab.error.lock().unwrap().clone(),
    }
}

#[tauri::command(async)]
pub fn guess(app: State<App>, phrase: &str) -> Guesses {
    app.lab.guesser.read().unwrap().as_ref().map(|g| g.guess(phrase)).unwrap_or_default()
}

#[tauri::command(async)]
pub fn lab_set(handle: AppHandle, on: bool) -> Result<(), String> {
    let app = handle.state::<App>();
    let r = if on { std::fs::write(app.lab_marker(), "") } else { std::fs::remove_file(app.lab_marker()) };
    app.start_lab();
    crate::menu::show_lab(&handle, app.lab_marker().exists());
    r.map_err(|e| format!("設定を保存できません: {e}"))
}

/// Deletes only what the lab itself made or fetched.
#[tauri::command(async)]
pub fn lab_remove(app: State<App>) -> Result<(), String> {
    app.stop_lab();
    for f in [app.model_file(), app.lab_file("guess.bin")] {
        match std::fs::remove_file(f) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(format!("データを消せません: {e}")),
            _ => {}
        }
    }
    Ok(())
}

#[tauri::command]
pub async fn lab_download(handle: AppHandle) -> Result<(), String> {
    let app = handle.state::<App>();
    if app.lab.downloading.swap(true, Ordering::Relaxed) {
        return Ok(());
    }
    app.lab.received.store(0, Ordering::Relaxed);
    *app.lab.error.lock().unwrap() = None;
    let r = fetch(&app).await;
    let r = match r {
        Ok(()) => lab_set(handle.clone(), true),
        Err(e) => Err(format!("類推のデータをダウンロードできませんでした: {e}")),
    };
    if let Err(e) = r {
        app.lab_fail(e);
    }
    app.lab.downloading.store(false, Ordering::Relaxed);
    Ok(()) // The page learns the outcome from lab_status.
}

async fn fetch(app: &App) -> Result<(), String> {
    let text = |e: &dyn std::fmt::Display| e.to_string();
    // The updater brings TLS without choosing who does the cryptography.
    #[allow(deprecated)] // The same provider as the updater, so only one is compiled in.
    let _ = rustls::crypto::ring::default_provider().install_default();
    let client = reqwest::Client::builder()
        .https_only(true)
        .connect_timeout(Duration::from_secs(20))
        .read_timeout(Duration::from_secs(30))
        .build()
        .map_err(|e| text(&e))?;
    let mut response = client.get(URL).send().await.and_then(|r| r.error_for_status()).map_err(|e| text(&e))?;
    let part = app.lab_file("guess-model-1.part");
    let mut file = std::fs::File::create(&part).map_err(|e| text(&e))?;
    let (mut hash, mut received) = (Sha256::new(), 0);
    while let Some(chunk) = response.chunk().await.map_err(|e| text(&e))? {
        received += chunk.len() as u64;
        if received > SIZE {
            break;
        }
        hash.update(&chunk);
        file.write_all(&chunk).map_err(|e| text(&e))?;
        app.lab.received.store(received, Ordering::Relaxed);
    }
    let got: String = hash.finalize().iter().map(|b| format!("{b:02x}")).collect();
    if received != SIZE || got != SHA256 {
        let _ = std::fs::remove_file(&part);
        return Err("届いたデータが正しくありません".into());
    }
    std::fs::rename(part, app.model_file()).map_err(|e| text(&e))
}

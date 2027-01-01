//! The menu bar, in Japanese like the rest of the app.
#![cfg_attr(not(target_os = "macos"), allow(dead_code))]

use crate::{run, show, update};
use tauri::menu::{CheckMenuItem, Menu, MenuItem, PredefinedMenuItem as P, Submenu};
use tauri::{AppHandle, Manager};

struct LabItem(CheckMenuItem<tauri::Wry>);

/// The menu shows what is, not what was clicked: turning it on may need a download first.
pub fn show_lab(app: &AppHandle, on: bool) {
    if let Some(item) = app.try_state::<LabItem>() {
        let _ = item.0.set_checked(on);
    }
}

pub fn install(app: &AppHandle) -> tauri::Result<()> {
    let item = |id, text, key: Option<&str>| MenuItem::with_id(app, id, text, true, key);
    let line = || P::separator(app);
    let auto = CheckMenuItem::with_id(app, "auto-update", "1日1回、自動で確認", true, update::is_automatic(app), None::<&str>)?;

    let on = app.state::<crate::App>().config.data_dir.join("lab-guess").exists();
    let lab = CheckMenuItem::with_id(app, "lab", "類推でも探す（ラボ）", true, on, None::<&str>)?;
    app.manage(LabItem(lab.clone()));

    let zenbu = Submenu::with_items(
        app,
        "Zenbu",
        true,
        &[
            &P::about(app, Some("Zenbuについて"), None)?,
            &line()?,
            &item("update", "アップデートを確認…", None)?,
            &auto,
            &line()?,
            &item("settings", "設定ファイルを開く…", Some("Cmd+,"))?,
            &line()?,
            &P::hide(app, Some("Zenbuを隠す"))?,
            &P::hide_others(app, Some("ほかを隠す"))?,
            &P::show_all(app, Some("すべてを表示"))?,
            &line()?,
            &P::quit(app, Some("Zenbuを終了"))?,
        ],
    )?;
    let edit = Submenu::with_items(
        app,
        "編集",
        true,
        &[
            &P::undo(app, Some("取り消す"))?,
            &P::redo(app, Some("やり直す"))?,
            &line()?,
            &P::cut(app, Some("カット"))?,
            &P::copy(app, Some("コピー"))?,
            &P::paste(app, Some("ペースト"))?,
            &P::select_all(app, Some("すべてを選択"))?,
        ],
    )?;
    let view = Submenu::with_items(app, "表示", true, &[&item("rescan", "再スキャン", Some("Cmd+R"))?, &line()?, &lab])?;
    let window = Submenu::with_items(
        app,
        "ウインドウ",
        true,
        &[&P::minimize(app, Some("しまう"))?, &P::maximize(app, Some("拡大/縮小"))?, &P::close_window(app, Some("閉じる"))?],
    )?;
    let help = Submenu::with_items(
        app,
        "ヘルプ",
        true,
        &[&item("help", "使い方", Some("Cmd+Shift+/"))?, &item("report", "見つからない・動かないときは…", None)?],
    )?;
    app.set_menu(Menu::with_items(app, &[&zenbu, &edit, &view, &window, &help])?)?;

    app.on_menu_event(move |app, event| match event.id().as_ref() {
        "update" => page(app, "checkUpdate(true)"),
        "auto-update" => {
            let on = !update::is_automatic(app);
            let _ = update::set_automatic(app, on);
            let _ = auto.set_checked(update::is_automatic(app));
            if on {
                page(app, "checkUpdate(true)");
            }
        }
        "lab" => {
            show_lab(app, app.state::<crate::App>().config.data_dir.join("lab-guess").exists());
            page(app, "toggleLab().catch((e) => notice(String(e)))");
        }
        "settings" => page(app, "act('settings')"),
        "rescan" => page(app, "$('rescan').click()"),
        "help" => page(app, "$('help').click()"),
        "report" => {
            let _ = run("open", &["https://github.com/foresthill/zenbu/issues/new/choose"]);
        }
        _ => {}
    });
    Ok(())
}

/// The page already knows how to do these things; `script` is always a constant.
fn page(app: &AppHandle, script: &'static str) {
    show(app);
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.eval(script);
    }
}

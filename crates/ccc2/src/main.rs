//! ccc2: Task Board を中心にしたエージェント・オーケストレーション。
//!
//! 使い方: ccc2 [--account <ID>]
//! - 起動するとアカウントを選ぶ画面を出す（`--account` を付けるとそのアカウントを直接開く）
//! - アプリは 1 つのプロセスで、アカウントごとにウィンドウを持つ。2 つ目以降のウィンドウは
//!   メニューの「新しいウィンドウを開く」（⌘N）か Dock のアイコンの右クリックから開く
//! - 画面を開かないコマンド（`ccc2 exec` / `ccc2 secret` / `ccc2 statusline` / `ccc2 --help-migration`）は cli.rs

mod answer;
mod auth;
mod cli;
mod config;
mod launch;
mod levels;
mod links;
mod msg;
mod orchestrator;
mod profile;
mod prompt;
mod relay_exec;
mod screen_reader;
mod search_path;
mod stack;
mod statusline;
mod tray;
mod typer;
mod ui;

use gpui::{App, KeyBinding, Menu, MenuItem, actions, prelude::*};
use ui::workspace::{self, Workspace};

actions!(ccc2, [Quit, NewWindow, OpenSettings]);

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if let Some(code) = cli::dispatch(&args) {
        std::process::exit(code);
    }
    record_panics();
    launch::import_login_env();
    // 設定で PATH に足すディレクトリを、ccc2 が起動するもの（実行基盤・git など）に効かせる
    search_path::init();
    let wanted = args
        .iter()
        .position(|a| a == "--account")
        .and_then(|i| args.get(i + 1))
        .cloned();

    let app = gpui_platform::application();
    // Dock のアイコンを押したとき、開いているウィンドウが無ければアカウントを選ぶ画面を出す
    app.on_reopen(|cx| {
        if cx.windows().is_empty() {
            workspace::open_chooser(cx);
        }
    });
    app.run(move |cx: &mut App| {
        // アカウントのレベルを起動時の値で固定し、起動中の書き換えは戻す
        levels::init();
        cx.spawn(async move |cx| {
            loop {
                cx.background_executor()
                    .timer(std::time::Duration::from_secs(2))
                    .await;
                for m in levels::check() {
                    eprintln!("ccc2: {m}");
                }
            }
        })
        .detach();
        // 保存したテーマ（無ければ Light）を、最初のウィンドウを開く前に読む
        ui::theme::load();
        ui::text_input::bind_keys(cx);
        ui::selectable::bind_keys(cx);
        workspace::init(cx);
        cx.bind_keys([
            KeyBinding::new("cmd-q", Quit, None),
            KeyBinding::new("cmd-n", NewWindow, None),
            KeyBinding::new("cmd-,", OpenSettings, None),
        ]);
        cx.on_action(|_: &Quit, cx| cx.quit());
        // ccc2 の終了（メニュー・⌘Q・Dock の「終了」・メニューバーのアイコン）では、エージェントもすべて止める
        cx.on_app_quit(|cx| {
            workspace::stop_all(cx);
            async {}
        })
        .detach();
        // メニューバーのアイコン（ウィンドウを閉じても常駐する）
        tray::install();
        tray::set_accounts(&workspace::tray_accounts(cx));
        cx.spawn(async move |cx| {
            let mut shown: Vec<(String, bool)> = vec![];
            loop {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(300))
                    .await;
                cx.update(|cx| {
                    for ev in tray::take_events() {
                        match ev {
                            tray::TrayEvent::Open(id) => {
                                if let Err(e) = workspace::open_account(&id, cx) {
                                    eprintln!("ccc2: {e}");
                                }
                            }
                            tray::TrayEvent::Chooser => workspace::open_chooser(cx),
                            tray::TrayEvent::Settings => workspace::open_settings(None, cx),
                            tray::TrayEvent::Quit => cx.quit(),
                        }
                    }
                    // アカウントや動いているものが変わったらメニューを作り直す
                    let now = workspace::tray_accounts(cx);
                    let key: Vec<(String, bool)> =
                        now.iter().map(|a| (a.label.clone(), a.running)).collect();
                    if key != shown {
                        tray::set_accounts(&now);
                        shown = key;
                    }
                });
            }
        })
        .detach();
        cx.on_action(|_: &NewWindow, cx| workspace::open_chooser(cx));
        cx.on_action(|_: &OpenSettings, cx| workspace::open_settings(None, cx));
        cx.set_menus([
            Menu {
                name: "ccc2".into(),
                items: vec![
                    MenuItem::action("設定…", OpenSettings),
                    MenuItem::separator(),
                    MenuItem::action("ccc2 を終了（エージェントもすべて止める）", Quit),
                ],
                disabled: false,
            },
            Menu {
                name: "ファイル".into(),
                items: vec![MenuItem::action("新しいウィンドウを開く", NewWindow)],
                disabled: false,
            },
        ]);
        cx.set_dock_menu(vec![MenuItem::action("新しいウィンドウを開く", NewWindow)]);

        match wanted.as_deref() {
            Some(id) => {
                if let Err(e) = workspace::open_account(id, cx) {
                    eprintln!("ccc2: {e}");
                    workspace::open_chooser(cx);
                }
            }
            None => workspace::open_chooser(cx),
        }
        dev_loop(cx);
        cx.activate(true);
    });
}

/// panic の内容を `~/.ccc2/logs/panic.log` に足す（所有者だけが読める）。
/// Finder から起動すると標準エラーは捨てられ、落ちた理由が残らないため。
fn record_panics() {
    let prev = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        use std::io::Write;
        use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
        let dir = config::root().join("logs");
        let _ = std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&dir);
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .mode(0o600)
            .open(dir.join("panic.log"))
        {
            let thread = std::thread::current();
            let _ = writeln!(
                f,
                "---- {} ccc2 {} thread={}\n{info}\n{}",
                ccc2_board::now_ms(),
                env!("CARGO_PKG_VERSION"),
                thread.name().unwrap_or("?"),
                std::backtrace::Backtrace::force_capture()
            );
        }
        prev(info);
    }));
}

/// 開発・画面確認用。
/// - `CCC2_DEV_CMD=<ファイル>`: そこに書かれた命令を実行する（読んだら空にする）。
///   `open <ID>` / `close <ID>` / `chooser` / `settings [ID]` / `theme` / `quit` はアプリ全体への命令、それ以外は最後に開いたアカウントの画面への命令
/// - `CCC2_SNAPSHOT=<path.png>`: 全ウィンドウを描いて書き出す。最後に開いたアカウントの画面は `<path>.png`、
///   ほかは `<path>-<ID>.png` / `<path>-chooser.png` / `<path>-settings.png` / `<path>-other<n>.png`
fn dev_loop(cx: &mut App) {
    let snap = std::env::var_os("CCC2_SNAPSHOT").map(std::path::PathBuf::from);
    let cmd = std::env::var_os("CCC2_DEV_CMD").map(std::path::PathBuf::from);
    if snap.is_none() && cmd.is_none() {
        return;
    }
    cx.spawn(async move |cx| {
        loop {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(700))
                .await;
            let lines: Vec<String> = cmd
                .as_ref()
                .and_then(|p| {
                    let s = std::fs::read_to_string(p).ok()?;
                    if s.trim().is_empty() {
                        return None;
                    }
                    let _ = std::fs::write(p, "");
                    Some(s.lines().map(str::to_string).collect())
                })
                .unwrap_or_default();
            for l in &lines {
                let l = l.clone();
                cx.update(|cx| dev_command(&l, cx));
            }
            let Some(snap) = snap.clone() else { continue };
            let targets = cx.update(|cx| snapshot_targets(&snap, cx));
            for (h, path) in targets {
                let _ = cx.update_window(h, |_root, window, cx| {
                    window.refresh();
                    window.draw(cx).clear(cx);
                    match window.render_to_image() {
                        Ok(img) => {
                            let tmp = path.with_extension("tmp.png");
                            if img.save(&tmp).is_ok() {
                                let _ = std::fs::rename(&tmp, &path);
                            }
                        }
                        Err(e) => eprintln!("ccc2: snapshot: {e}"),
                    }
                });
            }
        }
    })
    .detach();
}

fn dev_command(line: &str, cx: &mut App) {
    let (a, rest) = line.split_once(' ').unwrap_or((line, ""));
    match a {
        "open" => {
            if let Err(e) = workspace::open_account(rest.trim(), cx) {
                eprintln!("ccc2: {e}");
            }
        }
        "chooser" => workspace::open_chooser(cx),
        // テーマを切り替える（Light ⇔ Dark。保存もする）
        "theme" => ui::theme::toggle(cx),
        // メニューの「ccc2 を終了」と同じ（エージェントもすべて止める）
        "quit" => cx.quit(),
        // アカウントを選ぶ画面でクリックしたのと同じ
        "choose" => {
            if let Some(h) = cx.global::<Workspace>().chooser {
                let id = rest.trim().to_string();
                let _ = h.update(cx, |v, window, cx| v.open(&id, window, cx));
            }
        }
        // xp <命令>: 開いている Explorer の窓への命令（ui/explorer.rs の dev_command）
        "xp" => {
            for h in cx.windows() {
                if let Some(w) = h.downcast::<ui::explorer::Explorer>() {
                    let _ = w.update(cx, |v, _, cx| v.dev_command(rest, cx));
                }
            }
        }
        // dr <命令>: 開いている Diff のレビューの窓への命令（ui/diff_review.rs の dev_command）
        "dr" => {
            for h in cx.windows() {
                if let Some(w) = h.downcast::<ui::diff_review::DiffReview>() {
                    let _ = w.update(cx, |v, window, cx| v.dev_command(rest, window, cx));
                }
            }
        }
        "settings" => {
            let focus = (!rest.trim().is_empty()).then(|| rest.trim().to_string());
            workspace::open_settings(focus, cx);
        }
        "close" => {
            if let Some(w) = cx
                .global::<Workspace>()
                .open
                .get(rest.trim())
                .and_then(|o| o.window)
            {
                let _ = w.update(cx, |_, window, _| window.remove_window());
            }
        }
        _ => {
            let ws = cx.global::<Workspace>();
            let Some(w) = ws
                .last
                .as_ref()
                .and_then(|id| ws.open.get(id))
                .and_then(|o| o.window)
            else {
                eprintln!("ccc2: 開いているアカウントがありません: {line}");
                return;
            };
            let line = line.to_string();
            let _ = w.update(cx, |view, window, cx| {
                if !view.dev_window_command(&line, window, cx) {
                    view.dev_command(&line, cx)
                }
            });
        }
    }
}

fn snapshot_targets(
    snap: &std::path::Path,
    cx: &mut App,
) -> Vec<(gpui::AnyWindowHandle, std::path::PathBuf)> {
    let stem = snap
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "snap".into());
    let named = |suffix: &str| snap.with_file_name(format!("{stem}-{suffix}.png"));
    let ws = cx.global::<Workspace>();
    let mut out = vec![];
    let mut known = std::collections::HashSet::new();
    for (id, o) in &ws.open {
        let Some(w) = o.window else { continue };
        let h: gpui::AnyWindowHandle = w.into();
        known.insert(h.window_id());
        let path = if ws.last.as_deref() == Some(id.as_str()) {
            snap.to_path_buf()
        } else {
            named(id)
        };
        out.push((h, path));
    }
    if let Some(c) = ws.chooser {
        let h: gpui::AnyWindowHandle = c.into();
        known.insert(h.window_id());
        out.push((h, named("chooser")));
    }
    if let Some(s) = ws.settings {
        let h: gpui::AnyWindowHandle = s.into();
        known.insert(h.window_id());
        out.push((h, named("settings")));
    }
    let mut n = 0;
    for h in cx.windows() {
        if !known.contains(&h.window_id()) {
            n += 1;
            out.push((h, named(&format!("other{n}"))));
        }
    }
    out
}

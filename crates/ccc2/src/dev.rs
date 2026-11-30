//! 開発・画面確認用の命令とスナップショット（`CCC2_DEV_CMD` / `CCC2_SNAPSHOT`）。

use crate::ui;
use crate::ui::workspace::{self, Workspace};
use gpui::{App, prelude::*};

/// 開発・画面確認用。
/// - `CCC2_DEV_CMD=<ファイル>`: そこに書かれた命令を実行する（読んだら空にする）。
///   `open <ID>` / `close <ID>` / `chooser` / `settings [ID]` / `theme` / `quit` はアプリ全体への命令、それ以外は最後に開いたアカウントの画面への命令
/// - `CCC2_SNAPSHOT=<path.png>`: 全ウィンドウを描いて書き出す。最後に開いたアカウントの画面は `<path>.png`、
///   ほかは `<path>-<ID>.png` / `<path>-chooser.png` / `<path>-settings.png` / `<path>-other<n>.png`
pub fn dev_loop(cx: &mut App) {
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
        // テーマを切り替える（`theme` は次へ、`theme soft` などはそのテーマへ。保存もする）
        "theme" => match ui::theme::Mode::parse(rest) {
            Some(m) => ui::theme::select(m, cx),
            None => ui::theme::cycle(cx),
        },
        // メニューの「ccc2 を終了」と同じ（エージェントもすべて止める）
        "quit" => cx.quit(),
        // アカウントを選ぶ画面でクリックしたのと同じ
        "choose" => {
            if let Some(h) = cx.global::<Workspace>().chooser {
                let id = rest.trim().to_string();
                let _ = h.update(cx, |v, window, cx| v.open(&id, window, cx));
            }
        }
        // xp-open <根> [ファイル]: アカウントの画面を通さずに Explorer を開く（プレビューの見た目の確かめ用）
        "xp-open" => {
            let mut it = rest.split_whitespace();
            if let Some(root) = it.next() {
                let file = it.next().map(std::path::PathBuf::from);
                ui::explorer::open_at(root.to_string(), file, 0x6c7086, None, cx);
            }
        }
        // xp <命令>: 開いている Explorer の窓への命令（ui/explorer/mod.rs の dev_command）
        "xp" => {
            for h in cx.windows() {
                if let Some(w) = h.downcast::<ui::explorer::Explorer>() {
                    let _ = w.update(cx, |v, _, cx| v.dev_command(rest, cx));
                }
            }
        }
        // dr <命令>: 開いている Diff のレビューの窓への命令（ui/diff_review/mod.rs の dev_command）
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

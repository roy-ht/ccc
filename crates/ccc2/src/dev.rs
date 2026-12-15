//! 開発・画面確認用の命令とスナップショット（`CCC2_DEV_CMD` / `CCC2_SNAPSHOT`）。

use crate::ui;
use crate::ui::workspace::{self, Workspace};
use gpui::{App, prelude::*};

/// 開発・画面確認用。
/// - `CCC2_DEV_CMD=<ファイル>`: そこに書かれた命令を実行する（読んだら空にする）。
///   `open <ID>` / `close <ID>` / `chooser` / `settings [ID]` / `theme` / `quit` / `quit-ask` / `quit-app` はアプリ全体への命令、それ以外は最後に開いたアカウントの画面への命令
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
        // すべて終了（エージェントもすべて止める。開発用なので確かめの窓は出さない）
        "quit" => crate::quit::quit_all_now(cx),
        // ⌘Q と同じ（動いているエージェントがあれば確かめの窓を出す）
        "quit-ask" => crate::quit::quit_all(cx),
        // メニューバーの「アプリだけ終了」と同じ（エージェントは動き続ける）
        "quit-app" => crate::quit::quit_app_only(cx),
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
        // wb-open <ボード> [受け渡しのディレクトリ]: アカウントの画面を通さずにホワイトボードの窓を開く
        // （受け渡しのディレクトリを付けると、board_* の道具の頼みもそこで受ける。docs/ccc2-whiteboard.md 9 章）
        "wb-open" => {
            let mut it = rest.split_whitespace();
            if let Some(p) = it.next().map(std::path::PathBuf::from) {
                let root = p.parent().map(|d| d.to_path_buf()).unwrap_or_default();
                let opener = ui::whiteboard::Opener {
                    owner: None,
                    account_dir: it.next().map(std::path::PathBuf::from),
                    root,
                };
                if let Err(e) = ui::whiteboard::open(p, opener, cx) {
                    eprintln!("ccc2: {e}");
                }
            }
        }
        // wb-eval <JS>: 開いているホワイトボードの窓で JS を走らせる（取り消しなどの確かめ用）
        "wb-eval" => ui::whiteboard::eval_all(rest),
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
        // settings-<命令>: アカウントを開いていなくても、開いている設定の窓へ渡す（架空の CCC2_HOME で画面を確かめるとき）
        cmd if cmd.starts_with("settings-")
            && cx.global::<Workspace>().open.is_empty()
            && cx.global::<Workspace>().settings.is_some() =>
        {
            if let Some(h) = cx.global::<Workspace>().settings {
                let sub = cmd.trim_start_matches("settings-").to_string();
                let _ = h.update(cx, |v, _, cx| v.dev_command(&sub, rest.trim(), cx));
            }
        }
        // perf-type <回数> [mark|newline|stream]: Main session の入力欄に 1 文字ずつ入れ、そのたびに窓を描き直す時間を測って標準エラーに出す
        // （打鍵の遅れの測り。mark なら日本語入力の変換中として入れる。newline なら打鍵ごとに入力欄の行の数を 1 行・2 行と変える。
        // stream なら打鍵ごとに、書いている途中の返答（架空）に文字を足す）
        "perf-type" => perf_type(rest, cx),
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

fn perf_type(arg: &str, cx: &mut App) {
    let mut it = arg.split_whitespace();
    let n: usize = it.next().and_then(|n| n.parse().ok()).unwrap_or(30);
    let mode = it.next().unwrap_or("");
    let mark = mode == "mark";
    let ws = cx.global::<Workspace>();
    let Some(w) = ws
        .last
        .as_ref()
        .and_then(|id| ws.open.get(id))
        .and_then(|o| o.window)
    else {
        eprintln!("ccc2: perf-type: 開いているアカウントがありません");
        return;
    };
    // 1 回目は描いた結果を作り直すことがあるので、先に 1 度描いておく
    let _ = cx.update_window(w.into(), |_, window, cx| window.draw(cx).clear(cx));
    let mut times = vec![];
    let mut composed = String::new();
    for k in 0..n {
        // 変換中なら、変換中の文字を 1 文字ずつ伸ばす（IME が送るのと同じく、毎回変換中の文字の全体を入れ直す）
        let ch = if mark {
            composed.push('あ');
            composed.clone()
        } else {
            ["a", "b", "c", "\u{3042}"][k % 4].to_string()
        };
        let _ = w.update(cx, |v, window, cx| match mode {
            // 行が増える・減る打鍵（入力欄の高さが変わり、会話の欄の高さも変わる）
            "newline" => v.dev_set_main(if k % 2 == 0 { "a\nb" } else { "a" }, window, cx),
            // 返答の差分が届いた直後の打鍵
            "stream" => {
                v.dev_stream_main(&format!("流れている返答の文字 {k}。"), cx);
                v.dev_type_main(&ch, false, window, cx)
            }
            _ => v.dev_type_main(&ch, mark, window, cx),
        });
        let t = std::time::Instant::now();
        let _ = cx.update_window(w.into(), |_, window, cx| window.draw(cx).clear(cx));
        times.push(t.elapsed().as_secs_f64() * 1000.0);
    }
    times.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let avg = times.iter().sum::<f64>() / times.len().max(1) as f64;
    let at = |q: f64| {
        times
            .get(((times.len() as f64 - 1.0) * q) as usize)
            .copied()
            .unwrap_or(0.0)
    };
    let text = w.read(cx).map(|v| v.dev_main_text(cx)).unwrap_or_default();
    eprintln!(
        "ccc2: perf-type n={n} mode={mode} avg={avg:.2}ms p50={:.2}ms p90={:.2}ms max={:.2}ms text_chars={}",
        at(0.5),
        at(0.9),
        at(1.0),
        text.chars().count()
    );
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

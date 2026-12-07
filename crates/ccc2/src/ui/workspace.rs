//! アプリ全体の状態: 開いているアカウントのウィンドウ、アカウントを選ぶ画面、設定画面。
//!
//! - アプリは 1 つのプロセスで、アカウントごとにウィンドウを持つ
//! - アカウントごとに、実行基盤・Task Board・claude の設定・保存場所・オーケストレーターを分ける
//! - 同じアカウントを別の ccc2 で二重に開けない（アカウントの印 `lock`）。このプロセスで開いていれば前に出す
//! - ccc2 は常駐する。ウィンドウを閉じても、そのアカウントのオーケストレーターとエージェントは動き続ける
//!   （開き直すと、動いているものにつながる）
//! - 終了は 2 つ（crate::quit・docs/ccc2-app-restart.md）。ふつうの終了（⌘Q・Dock の「終了」）は、動いているエージェントの
//!   数を出して確かめてから、すべてのアカウントのエージェントを止める（`stop_all`）。メニューバーの「アプリだけ終了」は
//!   エージェントを動かしたまま終え、開き直すと、実行基盤が動いているアカウントを引き継ぐ（`resume_running`）

use super::app::BoardApp;
use super::chooser::Chooser;
use super::settings::Settings;
use crate::config::{self, Account, Config, Paths};
use crate::orchestrator::{Cmd, Orchestrator, Shared, SharedRef};
use gpui::{
    AnyWindowHandle, App, Bounds, Global, TitlebarOptions, WindowBounds, WindowHandle,
    WindowOptions, prelude::*, px, size,
};
use std::collections::HashMap;
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};

/// ccc2 の中で動いているアカウント（ウィンドウは閉じていてもよい）。
pub struct OpenAccount {
    pub account: Account,
    pub paths: Paths,
    pub shared: SharedRef,
    pub tx: Sender<Cmd>,
    /// 開いているウィンドウ（閉じていれば None）
    pub window: Option<WindowHandle<BoardApp>>,
    /// 二重に開かないための印（ccc2 が終わるまで持つ）
    _lock: std::fs::File,
}

#[derive(Default)]
pub struct Workspace {
    pub open: HashMap<String, OpenAccount>,
    pub chooser: Option<WindowHandle<Chooser>>,
    pub settings: Option<WindowHandle<Settings>>,
    /// 最後に開いたアカウント（開発用の命令の宛先）
    pub last: Option<String>,
}

impl Global for Workspace {}

pub fn init(cx: &mut App) {
    cx.set_global(Workspace::default());
    // ウィンドウを閉じても、そのアカウントのオーケストレーターは止めない（ccc2 は常駐する）
    cx.on_window_closed(|cx, id| {
        let ws = cx.global_mut::<Workspace>();
        for o in ws.open.values_mut() {
            if o.window
                .is_some_and(|w| AnyWindowHandle::from(w).window_id() == id)
            {
                o.window = None;
            }
        }
        if ws
            .chooser
            .is_some_and(|h| AnyWindowHandle::from(h).window_id() == id)
        {
            ws.chooser = None;
        }
        if ws
            .settings
            .is_some_and(|h| AnyWindowHandle::from(h).window_id() == id)
        {
            ws.settings = None;
        }
    })
    .detach();
}

pub fn is_open(cx: &App, id: &str) -> bool {
    cx.global::<Workspace>().open.contains_key(id)
}

/// アカウントのウィンドウを開く（開いていれば前に出す）。
pub fn open_account(id: &str, cx: &mut App) -> Result<(), String> {
    if let Some(o) = cx.global::<Workspace>().open.get(id) {
        let (w, account, paths, shared, tx) = (
            o.window,
            o.account.clone(),
            o.paths.clone(),
            o.shared.clone(),
            o.tx.clone(),
        );
        cx.global_mut::<Workspace>().last = Some(id.to_string());
        if let Some(w) = w
            && w.update(cx, |_, window, _| window.activate_window())
                .is_ok()
        {
            return Ok(());
        }
        // ウィンドウだけ閉じていた。動いているオーケストレーターにつなぎ直す
        let window = open_board_window(&account, paths, shared, tx, cx)?;
        if let Some(o) = cx.global_mut::<Workspace>().open.get_mut(id) {
            o.window = Some(window);
        }
        cx.activate(true);
        return Ok(());
    }
    let config = Config::load()?;
    let mut account = config
        .accounts
        .iter()
        .find(|a| a.id == id)
        .cloned()
        .ok_or_else(|| format!("アカウント {id} が設定にありません"))?;
    // レベルは ccc2 の起動時に固定したものを使う
    if let Some(l) = crate::levels::level_of(&account.id) {
        account.level = l;
    }
    let paths = Paths::for_account(&account.id);
    ccc2_perm::create_private_dir(&paths.dir)
        .map_err(|e| format!("{}: {e}", paths.dir.display()))?;
    // 同じアカウントを別の ccc2 で開くと、エージェントの起動や送信が二重になる
    let lock = config::lock_account(&paths)?;
    let rt_bin = ccc2_rt::find_runtime_bin().ok_or_else(|| {
        "実行基盤（ccc2-runtime）が見つかりません。ccc2 と同じ場所に置くか CCC2_RUNTIME_BIN で指定してください"
            .to_string()
    })?;
    let runtime = ccc2_rt::Runtime::new(rt_bin, paths.runtime(), &config::sanitize(&account.id));
    let shared = Arc::new(Mutex::new(Shared::default()));
    let (orch, tx) = Orchestrator::new(account.clone(), paths.clone(), runtime, shared.clone())?;
    std::thread::Builder::new()
        .name(format!("ccc2-orchestrator-{}", account.id))
        .spawn(move || orch.run())
        .map_err(|e| e.to_string())?;
    // GitHub の PR 連携（連携を入れた Project があるときだけ GitHub と話す）
    crate::github::spawn(&account.id, paths.board_db());

    let window = open_board_window(&account, paths.clone(), shared.clone(), tx.clone(), cx)
        .inspect_err(|_| {
            let _ = tx.send(Cmd::Shutdown);
        })?;
    let ws = cx.global_mut::<Workspace>();
    ws.open.insert(
        account.id.clone(),
        OpenAccount {
            account: account.clone(),
            paths,
            shared,
            tx,
            window: Some(window),
            _lock: lock,
        },
    );
    ws.last = Some(account.id.clone());
    cx.activate(true);
    Ok(())
}

/// アカウントのウィンドウを作る（オーケストレーターは呼ぶ側が用意する）。
fn open_board_window(
    account: &Account,
    paths: Paths,
    shared: SharedRef,
    tx: Sender<Cmd>,
    cx: &mut App,
) -> Result<WindowHandle<BoardApp>, String> {
    let bounds = Bounds::centered(None, size(px(1480.), px(940.)), cx);
    let title = format!(
        "ccc2 — {}（レベル {}）",
        account.label(),
        account.level.label()
    );
    let acc2 = account.clone();
    let board = crate::orchestrator::open_board(&paths)?;
    cx.open_window(
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: Some(TitlebarOptions {
                title: Some(title.into()),
                ..Default::default()
            }),
            ..Default::default()
        },
        move |_, cx| cx.new(|cx| BoardApp::new(acc2, paths, board, shared, tx, cx)),
    )
    .map_err(|e| e.to_string())
}

/// ccc2 を終えるときに呼ぶ。「すべて終了」なら（`stop_agents`）エージェントも止め（`stop_all`）、
/// 「アプリだけ終了」ならオーケストレーターだけを止める（エージェントは実行基盤の中で動き続ける）。
pub fn on_quit(stop_agents: bool, cx: &mut App) {
    if stop_agents {
        stop_all(cx);
    } else {
        for o in cx.global::<Workspace>().open.values() {
            let _ = o.tx.send(Cmd::Shutdown);
        }
    }
}

/// 設定にあるアカウントの、動いているエージェント（アカウントの表示・端末の名前）。実行基盤に聞く。
pub fn running_agents() -> Vec<(String, Vec<String>)> {
    let Some(bin) = ccc2_rt::find_runtime_bin() else {
        return vec![];
    };
    let accounts = Config::load().map(|c| c.accounts).unwrap_or_default();
    // 並べて聞く（固まった実行基盤があっても、ほかを待たせない）
    let handles: Vec<_> = accounts
        .into_iter()
        .map(|a| {
            let bin = bin.clone();
            std::thread::spawn(move || {
                let paths = Paths::for_account(&a.id);
                if !paths.runtime().exists() {
                    return None;
                }
                let rt = ccc2_rt::Runtime::new(bin, paths.runtime(), &config::sanitize(&a.id));
                let names: Vec<String> = rt
                    .live_terminals()
                    .into_iter()
                    .map(|t| t.name.unwrap_or(t.address))
                    .collect();
                (!names.is_empty()).then(|| (a.label().to_string(), names))
            })
        })
        .collect();
    handles
        .into_iter()
        .filter_map(|h| h.join().ok().flatten())
        .collect()
}

/// 「すべて終了」の確認の文（見出し・本文）。動いているエージェントが無ければ None（確かめずに終える）。
pub fn quit_all_message(running: &[(String, Vec<String>)]) -> Option<(String, String)> {
    let total: usize = running.iter().map(|(_, n)| n.len()).sum();
    if total == 0 {
        return None;
    }
    let lines: Vec<String> = running
        .iter()
        .map(|(label, names)| {
            let main = names.iter().filter(|n| *n == crate::launch::MAIN).count();
            let others = names.len() - main;
            let mut parts = vec![];
            if main > 0 {
                parts.push("Main session".to_string());
            }
            if others > 0 {
                parts.push(format!("Epic Agent など {others} 件"));
            }
            format!("・{label}: {}", parts.join("・"))
        })
        .collect();
    Some((
        format!("動いているエージェント {total} 件をすべて止めて、ccc2 を終了しますか？"),
        format!(
            "{}\n\n作業の途中のエージェントは中断されます（開き直すと、待機中の Epic から起動し直します）。\nエージェントを動かしたままアプリだけを終えるときは、メニューバーの ccc2 のアイコンから「アプリだけ終了」を選んでください。",
            lines.join("\n")
        ),
    ))
}

/// 起動したとき、実行基盤でエージェントが動いているアカウントを開いて引き継ぐ（アプリだけを終えて開き直したとき）。
/// 開いたアカウントの数を返す。
pub fn resume_running(cx: &mut App) -> usize {
    let Some(bin) = ccc2_rt::find_runtime_bin() else {
        return 0;
    };
    let ids: Vec<String> = Config::load()
        .map(|c| c.accounts.into_iter().map(|a| a.id).collect())
        .unwrap_or_default();
    let mut opened = 0;
    for id in ids {
        if is_open(cx, &id) {
            continue;
        }
        let paths = Paths::for_account(&id);
        if !paths.runtime().exists() {
            continue;
        }
        let rt = ccc2_rt::Runtime::new(bin.clone(), paths.runtime(), &config::sanitize(&id));
        if rt.live_terminals().is_empty() {
            continue;
        }
        match open_account(&id, cx) {
            Ok(()) => opened += 1,
            Err(e) => eprintln!("ccc2: 動いているアカウント {id} を引き継げません: {e}"),
        }
    }
    opened
}

/// ccc2 を終えるときに呼ぶ。動いているオーケストレーターを止め、設定にあるすべてのアカウントの
/// 実行基盤（Main session と Epic Agent）を止める。
pub fn stop_all(cx: &mut App) {
    for o in cx.global::<Workspace>().open.values() {
        let _ = o.tx.send(Cmd::Shutdown);
    }
    let Some(bin) = ccc2_rt::find_runtime_bin() else {
        return;
    };
    let ids: Vec<String> = Config::load()
        .map(|c| c.accounts.into_iter().map(|a| a.id).collect())
        .unwrap_or_default();
    // 並べて止める（1 つずつだと終了に時間がかかる）
    let handles: Vec<_> = ids
        .into_iter()
        .map(|id| {
            let bin = bin.clone();
            std::thread::spawn(move || {
                let paths = Paths::for_account(&id);
                if paths.runtime().exists() {
                    let rt = ccc2_rt::Runtime::new(bin, paths.runtime(), &config::sanitize(&id));
                    let _ = rt.stop();
                }
            })
        })
        .collect();
    for h in handles {
        let _ = h.join();
    }
}

/// メニューバーに並べるアカウント。
pub fn tray_accounts(cx: &App) -> Vec<crate::tray::TrayAccount> {
    let ws = cx.global::<Workspace>();
    Config::load()
        .map(|c| c.accounts)
        .unwrap_or_default()
        .into_iter()
        .map(|a| {
            let level = crate::levels::level_of(&a.id).unwrap_or(a.level);
            crate::tray::TrayAccount {
                running: ws.open.contains_key(&a.id),
                label: format!("{}（レベル {}）", a.label(), level.label()),
                id: a.id,
            }
        })
        .collect()
}

/// アカウントを選ぶ画面を開く（開いていれば前に出す）。
pub fn open_chooser(cx: &mut App) {
    if let Some(h) = cx.global::<Workspace>().chooser
        && h.update(cx, |_, w, _| w.activate_window()).is_ok()
    {
        return;
    }
    let bounds = Bounds::centered(None, size(px(620.), px(520.)), cx);
    let h = cx
        .open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(TitlebarOptions {
                    title: Some("ccc2 — アカウントを選ぶ".into()),
                    ..Default::default()
                }),
                ..Default::default()
            },
            |_, cx| cx.new(Chooser::new),
        )
        .ok();
    cx.global_mut::<Workspace>().chooser = h;
    cx.activate(true);
}

/// 設定画面を開く（開いていれば前に出す）。`focus` のアカウントのタブを選ぶ。
pub fn open_settings(focus: Option<String>, cx: &mut App) {
    if let Some(h) = cx.global::<Workspace>().settings
        && h.update(cx, |v, w, cx| {
            if let Some(f) = &focus {
                v.select(f.clone(), cx);
            }
            w.activate_window()
        })
        .is_ok()
    {
        return;
    }
    let bounds = Bounds::centered(None, size(px(980.), px(860.)), cx);
    let h = cx
        .open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(TitlebarOptions {
                    title: Some("ccc2 の設定".into()),
                    ..Default::default()
                }),
                ..Default::default()
            },
            move |_, cx| cx.new(|cx| Settings::new(focus, cx)),
        )
        .ok();
    cx.global_mut::<Workspace>().settings = h;
    cx.activate(true);
}

/// 設定ウィンドウを開き、セクションを選ぶ（Project の編集の「取り方を設定で直す」など）。
pub fn open_settings_section(
    focus: Option<String>,
    section: super::settings::Section,
    cx: &mut App,
) {
    open_settings(focus, cx);
    if let Some(h) = cx.global::<Workspace>().settings {
        let _ = h.update(cx, |v, _, cx| v.show(section, cx));
    }
}

/// オーケストレーターが積んだ macOS の通知を出す・消す（alerts.rs）。
/// そのアカウントのウィンドウを見ている（前にある）ときは出さない（画面で見ればよいため）。
pub fn deliver_mac_alerts(cx: &mut App) {
    let mut todo: Vec<(Option<WindowHandle<BoardApp>>, Vec<crate::alerts::MacAlert>)> = vec![];
    for o in cx.global::<Workspace>().open.values() {
        let v = std::mem::take(&mut o.shared.lock().unwrap().mac_alerts);
        if !v.is_empty() {
            todo.push((o.window, v));
        }
    }
    for (w, alerts) in todo {
        let looking = w.is_some_and(|w| {
            w.update(cx, |_, window, _| window.is_window_active())
                .unwrap_or(false)
        });
        for a in alerts {
            match a {
                crate::alerts::MacAlert::Show { tag, body } => {
                    if looking {
                        eprintln!("ccc2: 通知を出しません（ウィンドウを見ているため）: {tag}");
                        continue;
                    }
                    eprintln!("ccc2: macOS の通知を出します: {tag}");
                    cx.show_system_notification(gpui::SystemNotification {
                        tag: tag.into(),
                        title: "ccc2".into(),
                        body: body.into(),
                        actions: vec![gpui::SystemNotificationAction {
                            id: "open".into(),
                            label: "開く".into(),
                        }],
                    });
                }
                crate::alerts::MacAlert::Dismiss { tag } => {
                    eprintln!("ccc2: macOS の通知を消します: {tag}");
                    cx.dismiss_system_notification(&tag);
                }
            }
        }
    }
}

/// 通知を押したとき: そのアカウントのウィンドウを開き、対象（Epic・Change）を選ぶ。
pub fn open_from_notification(tag: &str, cx: &mut App) {
    let Some((account, kind, n)) = crate::alerts::parse_tag(tag) else {
        return;
    };
    if let Err(e) = open_account(&account, cx) {
        eprintln!("ccc2: {e}");
        return;
    }
    let Some(w) = cx
        .global::<Workspace>()
        .open
        .get(&account)
        .and_then(|o| o.window)
    else {
        return;
    };
    // 画面の選択は、画面確認の命令と同じ操作で行う（ui/app/dev.rs）
    let cmds: Vec<String> = match kind.as_str() {
        "epic" => vec!["view board".into(), format!("select epic {n}")],
        "change" => vec!["view stack".into(), format!("select change {n}")],
        // Bundle は外した（前に出した通知はブランチの画面を開くだけ）
        "bundle" => vec!["view stack".into()],
        "main" => vec!["side main".into()],
        _ => vec![],
    };
    let _ = w.update(cx, |app, window, cx| {
        for c in &cmds {
            app.dev_command(c, cx);
        }
        window.activate_window();
        cx.notify();
    });
    cx.activate(true);
}

#[cfg(test)]
mod tests {
    use super::quit_all_message;

    #[test]
    fn quit_all_message_counts_agents_per_account() {
        // 動いていなければ確かめない
        assert_eq!(quit_all_message(&[]), None);
        let running = vec![
            (
                "仕事".to_string(),
                vec![
                    "main".to_string(),
                    "epic-3".to_string(),
                    "epic-4".to_string(),
                ],
            ),
            ("個人".to_string(), vec!["epic-9".to_string()]),
        ];
        let (title, detail) = quit_all_message(&running).unwrap();
        assert!(title.contains("4 件"), "{title}");
        assert!(
            detail.contains("・仕事: Main session・Epic Agent など 2 件"),
            "{detail}"
        );
        assert!(detail.contains("・個人: Epic Agent など 1 件"), "{detail}");
        assert!(detail.contains("アプリだけ終了"), "{detail}");
    }
}

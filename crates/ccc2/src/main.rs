//! ccc2: Task Board を中心にしたエージェント・オーケストレーション。
//!
//! 使い方: ccc2 [--account <ID>]
//! - 起動するとアカウントを選ぶ画面を出す（`--account` を付けるとそのアカウントを直接開く）
//! - アプリは 1 つのプロセスで、アカウントごとにウィンドウを持つ。2 つ目以降のウィンドウは
//!   メニューの「新しいウィンドウを開く」（⌘N）か Dock のアイコンの右クリックから開く
//! - 画面を開かないコマンド（`ccc2 exec` / `ccc2 secret` / `ccc2 statusline` / `ccc2 --help-migration`）は cli.rs

mod account_ws;
mod alerts;
mod answer;
mod auth;
mod auth_retry;
mod branch_cleanup;
mod cache_keepalive;
mod cli;
mod config;
mod correction;
mod dev;
mod gateway;
mod github;
mod keep_awake;
mod launch;
mod levels;
mod links;
mod msg;
mod orchestrator;
mod plugins;
mod profile;
mod prompt;
mod quit;
mod relay_exec;
mod sandbox;
mod screen_reader;
mod search_path;
mod skills;
mod stack;
mod statusline;
mod strays;
mod token_sources;
mod tray;
mod typer;
mod ui;

use gpui::{App, KeyBinding, Menu, MenuItem, actions};
use ui::workspace;

actions!(ccc2, [Quit, QuitAppOnly, NewWindow, OpenSettings]);

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if let Some(code) = cli::dispatch(&args) {
        std::process::exit(code);
    }
    record_panics();
    // ~/.ccc2 の下の今あるものを、本人だけが読める権限に直す（docs/ccc2-file-permissions.md）
    restrict_data_root();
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
    // Keychain の秘密を、以前の形（secret ごとの項目）から 1 つの項目へ移す（ccc2-secrets の migrate）。
    // 画面を止めないよう別のスレッドで行う。移す前でも、エージェントの起動は古い項目を読めるので困らない
    std::thread::spawn(migrate_secrets);
    app.run(move |cx: &mut App| {
        // 通知を押したとき（ccc2 を終えた後に押して起動し直したときも、ここで受ける。ウィンドウを開くより前に登録する）
        cx.on_system_notification_response(|r, cx| {
            workspace::open_from_notification(&r.tag, cx);
        });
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
        // 終了は 2 つ（quit.rs）。⌘Q・Dock の「終了」は、動いているエージェントの数を出して確かめてから、すべて止める。
        // 「アプリだけ終了」は、エージェントを動かしたまま終える（アプリを入れ替えるとき）
        quit::install();
        cx.on_action(|_: &Quit, cx| quit::quit_all(cx));
        cx.on_action(|_: &QuitAppOnly, cx| quit::quit_app_only(cx));
        cx.on_app_quit(|cx| {
            // ccc2 が起動した ghtkn の agent は既定で止めない（設定で止めるとしたときだけ止める）
            github::ghtkn::on_quit();
            // keeper shell を終え、外せる workspace を外す（実行基盤を止める前に）
            account_ws::on_app_quit();
            workspace::on_quit(quit::stop_agents(), cx);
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
                            tray::TrayEvent::Quit => quit::quit_all(cx),
                            tray::TrayEvent::QuitAppOnly => quit::quit_app_only(cx),
                        }
                    }
                    // オーケストレーターが積んだ macOS の通知を出す・消す
                    workspace::deliver_mac_alerts(cx);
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
                    MenuItem::action(tray::QUIT_APP_ONLY_LABEL, QuitAppOnly),
                    MenuItem::action(tray::QUIT_LABEL, Quit),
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

        // アプリだけを終えて開き直したとき: エージェントが動いているアカウントを開いて引き継ぐ
        let resumed = workspace::resume_running(cx);
        match wanted.as_deref() {
            Some(id) => {
                if let Err(e) = workspace::open_account(id, cx) {
                    eprintln!("ccc2: {e}");
                    workspace::open_chooser(cx);
                }
            }
            None if resumed > 0 => {}
            None => workspace::open_chooser(cx),
        }
        dev::dev_loop(cx);
        cx.activate(true);
    });
}

/// panic の内容を `~/.ccc2/logs/panic.log` に足す（所有者だけが読める）。
/// Finder から起動すると標準エラーは捨てられ、落ちた理由が残らないため。
/// 起動のときに 1 回、データの場所（~/.ccc2）の権限を直す。
/// 中身を守る門になる `~/.ccc2`・`accounts`・`accounts/<ID>` はすぐに閉じ、残り（claude の会話の記録など数の多いもの）は
/// 画面を止めないよう別のスレッドで直す。直したもの・直せなかったものは `logs/permissions.log` に残す。
fn restrict_data_root() {
    let root = config::root();
    let accounts = root.join("accounts");
    let mut gates = vec![root.clone(), accounts.clone()];
    if let Ok(rd) = std::fs::read_dir(&accounts) {
        gates.extend(rd.flatten().map(|e| e.path()));
    }
    for g in &gates {
        let _ = ccc2_perm::restrict(g);
    }
    std::thread::spawn(move || {
        let r = ccc2_perm::sweep_data_root(&root);
        if r.changed == 0 && r.error_count == 0 {
            return;
        }
        let dir = root.join("logs");
        if ccc2_perm::create_dir_all(&dir).is_err() {
            return;
        }
        if let Ok(mut f) = ccc2_perm::append(dir.join("permissions.log")) {
            use std::io::Write;
            let _ = writeln!(
                f,
                "{} 権限を直しました: 変えた {} 件 / 見た {} 件 / 直せなかった {} 件{}",
                ccc2_board::now_ms(),
                r.changed,
                r.seen,
                r.error_count,
                r.errors
                    .iter()
                    .map(|e| format!("\n  {e}"))
                    .collect::<String>()
            );
        }
    });
}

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

/// Keychain の秘密を 1 つの項目へ移す（名前と件数だけを記録に出す。値は出さない）。
fn migrate_secrets() {
    match ccc2_secrets::Store::default().migrate() {
        Ok(r) => {
            if !r.moved.is_empty() {
                eprintln!(
                    "ccc2: Keychain の secret {} 件を 1 つの項目へ移しました: {}",
                    r.moved.len(),
                    r.moved.join(", ")
                );
            }
            if !r.conflicts.is_empty() {
                eprintln!(
                    "ccc2: 以前の形の secret のうち、新しい項目と値が違うものは消さずに残しました（新しい項目の値を使います）: {}",
                    r.conflicts.join(", ")
                );
            }
            if !r.not_deleted.is_empty() {
                eprintln!(
                    "ccc2: 移した secret の以前の項目を消せませんでした（次の起動でもう一度消します）: {}",
                    r.not_deleted.join(", ")
                );
            }
        }
        Err(e) => eprintln!(
            "ccc2: Keychain の secret を 1 つの項目へ移せません（以前の項目のまま使います）: {e}"
        ),
    }
}

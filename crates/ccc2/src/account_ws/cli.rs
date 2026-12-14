//! `ccc2 workspace <status|open|mount|close|umount> [--account <ID>] [--force] [--wait <秒>]`（人間の口。段 2〜4）。
//!
//! - status: 置き場所・暗号化するか・開いているか・使い手・Keeper のログインとハードリミットまでの残り・閉じる時刻・最後の操作
//! - open: 人間を使い手にして開き、Finder で見せる（画面の「Finder で開く」と同じ）。mount: 人間を使い手にして開くだけ。
//!   A・S は鍵を扱う本体（ccc2 の画面）に頼み、結果を待つ（Keeper にログインしていなければ、画面にログインの欄が出る）
//! - close・umount: 人間の分を終える。ほかに使い手（Agent）がいなければすぐ外す。`--force` で使い手がいても強制で外す
//!   （使っていた Agent に知らせる）。本体が動いていなければ、その場で `hdiutil detach` する
//! - `--account` が無ければ `CCC2_ACCOUNT`、それも無ければ config.json の `default_account`

use super::{Closed, Kind, Request, Status, Ws, clock_of, describe_users, left_of, now_ms, policy};
use crate::config::{Config, Paths};
use std::time::{Duration, Instant};

const USAGE: &str = "使い方: ccc2 workspace <status|open|mount|close|umount> [--account <ID>] [--force] [--wait <秒>]";

pub fn command(args: &[String]) -> i32 {
    let Some(op) = args.first().map(String::as_str) else {
        eprintln!("{USAGE}");
        return 2;
    };
    let (mut account, mut force, mut wait) = (None, false, 120u64);
    let mut it = args[1..].iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--account" => account = it.next().cloned(),
            "--force" => force = true,
            "--wait" => match it.next().and_then(|v| v.parse().ok()) {
                Some(n) => wait = n,
                None => {
                    eprintln!("--wait は秒の数です");
                    return 2;
                }
            },
            _ => {
                eprintln!("分からない指定です: {a}\n{USAGE}");
                return 2;
            }
        }
    }
    let ws = match resolve(account) {
        Ok(w) => w,
        Err(e) => {
            eprintln!("{e}");
            return 1;
        }
    };
    match op {
        "status" => status(&ws),
        "mount" => mount(&ws, Request::Open, Duration::from_secs(wait)),
        "open" => mount(&ws, Request::Finder, Duration::from_secs(wait)),
        "umount" | "unmount" | "close" => close(&ws, force, Duration::from_secs(wait.min(30))),
        _ => {
            eprintln!("{USAGE}");
            2
        }
    }
}

fn resolve(account: Option<String>) -> Result<Ws, String> {
    let cfg = Config::load()?;
    let id = account
        .or_else(|| std::env::var("CCC2_ACCOUNT").ok().filter(|s| !s.is_empty()))
        .or(cfg.default_account.clone())
        .ok_or("アカウントを --account で指定してください")?;
    let a = cfg
        .accounts
        .iter()
        .find(|a| a.id == id)
        .ok_or(format!("アカウント「{id}」が config.json にありません"))?;
    Ws::for_account(a, &Paths::for_account(&a.id)).ok_or(format!(
        "アカウント「{id}」は workspace を使う設定になっていません（config.json のアカウントに \"workspace\": {{}} を書きます）"
    ))
}

fn status(ws: &Ws) -> i32 {
    match ws.status() {
        Ok(s) => {
            print!("{}", describe(ws, &s));
            0
        }
        Err(e) => {
            eprintln!("{e}");
            1
        }
    }
}

/// 状態の文（コマンドの出力）。
pub fn describe(ws: &Ws, s: &Status) -> String {
    let mut t = String::new();
    t.push_str(&format!("アカウント: {}\n", ws.account));
    t.push_str(&format!("場所: {}\n", s.path.display()));
    t.push_str(&format!("種類: {}\n", s.kind.label()));
    let state = match (s.kind, s.exists, s.mounted) {
        (Kind::Plain, true, _) => "あり（暗号化しないので、いつも開いています）",
        (_, false, _) => "まだ作っていません（mount で作ります）",
        (Kind::Encrypted, true, true) => "マウントしています",
        (Kind::Encrypted, true, false) => "外しています",
    };
    t.push_str(&format!("状態: {state}\n"));
    let users = policy::Users {
        agents: s.state.agents.clone(),
        human: s.state.human,
    };
    t.push_str(&format!("使い手: {}\n", users.describe()));
    if s.kind == Kind::Encrypted {
        if s.mounted {
            let procs = super::hdiutil::users(&s.path).unwrap_or_default();
            if !procs.is_empty() {
                t.push_str(&format!("使っているプロセス: {}\n", describe_users(&procs)));
            }
            if let Some(z) = s.state.zero_since_ms.filter(|_| users.is_empty()) {
                let at = z + s.grace_min as i64 * 60_000;
                t.push_str(&format!(
                    "閉じる: 使い手が 0 になって {} 分（{}。あと約 {}）\n",
                    s.grace_min,
                    clock_of(at),
                    left_of(at - now_ms())
                ));
            }
        }
        match policy::hard_deadline(s.state.login_at_ms, s.hard_limit_hours as i64 * 3_600_000) {
            Some(d) => t.push_str(&format!(
                "Keeper: ログインしています（{} から。ハードリミット {}、あと {}）\n",
                clock_of(s.state.login_at_ms.unwrap_or_default()),
                clock_of(d),
                left_of(d - now_ms())
            )),
            None if s.state.login_at_ms.is_some() => t.push_str("Keeper: ログインしています\n"),
            None if s.state.need_login => t.push_str(
                "Keeper: ログインを待っています（ccc2 の画面の Keeper の欄で SSO のログインをしてください）\n",
            ),
            None => t.push_str("Keeper: ログインしていません（開くときにログインが要ります）\n"),
        }
        let st = &s.state.stats;
        if st.attaches > 0 {
            t.push_str(&format!(
                "開け閉め: attach {} 回・detach {} 回（{} から。最後の attach {:.1} 秒・detach {:.1} 秒）\n",
                st.attaches,
                st.detaches,
                clock_of(st.since_ms),
                st.last_attach_ms as f64 / 1000.0,
                st.last_detach_ms as f64 / 1000.0
            ));
        }
    }
    if let Some(o) = &s.state.last {
        t.push_str(&format!(
            "最後の操作: {}（{}）{}\n",
            o.op,
            if o.ok { "成功" } else { "失敗" },
            o.message
        ));
    }
    t
}

fn mount(ws: &Ws, how: Request, wait: Duration) -> i32 {
    if ws.kind == Kind::Plain {
        return match ws.open(None) {
            Ok(_) => {
                ws.update_state(|s| s.human = true);
                if how == Request::Finder {
                    let _ = std::process::Command::new("/usr/bin/open")
                        .arg(ws.mount_point())
                        .status();
                }
                println!("開きました: {}", ws.mount_point().display());
                0
            }
            Err(e) => {
                eprintln!("{e}");
                1
            }
        };
    }
    let before = ws.load_state().last.map(|o| o.at_ms).unwrap_or(0);
    if let Err(e) = ws.request(how) {
        eprintln!("{e}");
        return 1;
    }
    eprintln!(
        "ccc2 の画面（アカウント「{}」）に、開くのを頼みました（人間を使い手として数えます）。待っています…",
        ws.account
    );
    let until = Instant::now() + wait;
    let mut said_login = false;
    loop {
        std::thread::sleep(Duration::from_millis(500));
        let st = ws.load_state();
        if let Some(o) = st
            .last
            .as_ref()
            .filter(|o| o.at_ms > before && o.op == "mount")
        {
            if o.ok {
                println!(
                    "開いています: {}（使い終えたら ccc2 workspace close）",
                    ws.mount_point().display()
                );
                return 0;
            }
            eprintln!("マウントできません: {}", o.message);
            return 1;
        }
        if st.need_login && !said_login {
            eprintln!(
                "Keeper にログインしてください（ccc2 の画面の Keeper の欄で SSO のログイン。ログインするとマウントします）"
            );
            said_login = true;
        }
        if Instant::now() >= until {
            if ws.request_path().exists() {
                eprintln!(
                    "ccc2 の画面が頼みを受け取りません。アカウント「{}」の画面を開いてください（頼みは残してあります）",
                    ws.account
                );
            } else {
                eprintln!("まだマウントしていません（ccc2 workspace status で確かめられます）");
            }
            return 1;
        }
    }
}

fn close(ws: &Ws, force: bool, wait: Duration) -> i32 {
    let before = ws.load_state().last.map(|o| o.at_ms).unwrap_or(0);
    let how = if force {
        Request::ForceClose
    } else {
        Request::Close
    };
    if ws.kind == Kind::Plain {
        ws.update_state(|s| s.human = false);
        println!("暗号化しない workspace（B）なので、外すものはありません（人間の分を終えました）");
        return 0;
    }
    if let Err(e) = ws.request(how) {
        eprintln!("{e}");
        return 1;
    }
    let until = Instant::now() + wait;
    while Instant::now() < until {
        std::thread::sleep(Duration::from_millis(300));
        if let Some(o) = ws
            .load_state()
            .last
            .filter(|o| o.at_ms > before && matches!(o.op.as_str(), "umount" | "force-umount"))
        {
            if o.ok {
                println!("{}", o.message);
                return 0;
            }
            eprintln!("{}", o.message);
            return 1;
        }
    }
    // 本体が動いていない（頼みを受け取らない）: その場で外す
    let _ = std::fs::remove_file(ws.request_path());
    ws.update_state(|s| s.human = false);
    eprintln!("ccc2 の画面が頼みを受け取らないので、その場で外します");
    umount(ws, force)
}

fn umount(ws: &Ws, force: bool) -> i32 {
    match ws.close(force) {
        Ok(Closed::Unmounted) => {
            ws.record("umount", true, "外しました");
            println!("外しました");
            0
        }
        Ok(Closed::NotMounted) => {
            println!("マウントしていません");
            0
        }
        Ok(Closed::Plain) => {
            println!("暗号化しない workspace（B）なので、外すものはありません");
            0
        }
        Ok(Closed::Busy(u)) => {
            eprintln!(
                "使っているプロセスがあるので外しません: {}（終えてからもう一度。強制するなら --force）",
                describe_users(&u)
            );
            1
        }
        Err(e) => {
            ws.record("umount", false, e.clone());
            eprintln!("{e}");
            1
        }
    }
}

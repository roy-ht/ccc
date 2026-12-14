//! `ccc2 workspace <status|mount|umount> [--account <ID>] [--force] [--wait <秒>]`（人間の最低限の口。段 2）。
//!
//! - status: 置き場所・暗号化するか・マウントしているか・最後に使った時刻・使っているプロセス・最後の操作の結果
//! - mount: B（暗号化しない）はその場で作る。A・S は鍵を扱う本体（ccc2 の画面）に頼み、結果を待つ
//!   （本体が keeper shell から鍵を取り出す。Keeper にログインしていなければ、画面に「Keeper にログインしてください」が出る）
//! - umount: その場で `hdiutil detach` する（鍵は要らない）。使っているプロセスがあれば外さずに示す。`--force` で強制
//! - `--account` が無ければ `CCC2_ACCOUNT`、それも無ければ config.json の `default_account`

use super::{Closed, Kind, Status, Ws, describe_users, now_ms};
use crate::config::{Config, Paths};
use std::time::{Duration, Instant};

const USAGE: &str =
    "使い方: ccc2 workspace <status|mount|umount> [--account <ID>] [--force] [--wait <秒>]";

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
        "mount" | "open" => mount(&ws, Duration::from_secs(wait)),
        "umount" | "unmount" | "close" => umount(&ws, force),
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
    if s.kind == Kind::Encrypted {
        if s.mounted {
            let users = super::hdiutil::users(&s.path).unwrap_or_default();
            if !users.is_empty() {
                t.push_str(&format!("使っているプロセス: {}\n", describe_users(&users)));
            }
            if s.auto_unmount_min > 0 && s.state.last_used_ms > 0 {
                let left =
                    (s.state.last_used_ms + s.auto_unmount_min as i64 * 60_000 - now_ms()).max(0);
                t.push_str(&format!(
                    "自動で外す: 最後に使ってから {} 分（あと約 {} 分。作業中の Agent がいる間は外しません）\n",
                    s.auto_unmount_min,
                    (left + 59_999) / 60_000
                ));
            }
        }
        if s.state.need_login {
            t.push_str("Keeper: ログインを待っています（ccc2 の画面の Keeper の欄で SSO のログインをしてください）\n");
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

fn mount(ws: &Ws, wait: Duration) -> i32 {
    if ws.kind == Kind::Plain {
        return match ws.open(None) {
            Ok(_) => {
                println!("開きました: {}", ws.mount_point().display());
                0
            }
            Err(e) => {
                eprintln!("{e}");
                1
            }
        };
    }
    if ws.is_mounted().unwrap_or(false) {
        ws.touch();
        println!("マウントしています: {}", ws.mount_point().display());
        return 0;
    }
    let before = ws.load_state().last.map(|o| o.at_ms).unwrap_or(0);
    if let Err(e) = ws.request_open() {
        eprintln!("{e}");
        return 1;
    }
    eprintln!(
        "ccc2 の画面（アカウント「{}」）に、マウントを頼みました。待っています…",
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
                println!("マウントしました: {}", ws.mount_point().display());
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

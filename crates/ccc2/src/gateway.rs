//! MCP の gateway の ccc2 の側（docs/ccc2-mcp-gateway.md）。
//!
//! - `ccc2 gateway serve --account <ID>`: アカウントごとの常駐のプロセス（ccc2 の実行ファイルなので Keychain の ccc2 の項目を確認なしで読める）。
//!   ポートと鍵は `gw/state.json` に残し、起動し直しても同じものを使う（動いているエージェントがつなぎ直せるように）
//! - `ccc2 gateway start|stop|status|reload --account <ID>`: 人間・GUI が使う（`stop` が gateway を切る手）
//! - サーバーの定義はアカウントの台帳・選び・profile/mcp.json から作る（ccc2_board::plugins::gateway）。
//!   `${CLAUDE_PLUGIN_ROOT}`・`${CLAUDE_PLUGIN_DATA}`・`${ENV}`（アカウントの env と secret だけ）を展開する。
//!   ccc2 の環境変数を丸ごとは渡さない。展開できないものは「使えません」にして先へつながない
//! - GUI（オーケストレーター）は、gateway を使うアカウントで動いていなければ起動し、止まれば起動し直す

use crate::config::{Account, Config, Paths};
use ccc2_board::Level;
use ccc2_gateway::{ServerDef, ServerKey, State, Status, control};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

/// gateway を使うなら、アカウントの ID（束と起動の引数に渡す）。
pub fn enabled_id(account: &Account) -> Option<&str> {
    account.mcp_gateway.then_some(account.id.as_str())
}

/// `${NAME}`・`${NAME:-既定}` を展開する。決まらない変数があれば、その名前を返す。
pub fn expand(s: &str, var: &dyn Fn(&str) -> Option<String>) -> Result<String, String> {
    let mut out = String::new();
    let mut rest = s;
    while let Some(i) = rest.find("${") {
        out.push_str(&rest[..i]);
        let after = &rest[i + 2..];
        let Some(end) = after.find('}') else {
            return Err(after.to_string());
        };
        let inner = &after[..end];
        let (name, default) = match inner.split_once(":-") {
            Some((n, d)) => (n, Some(d)),
            None => (inner, None),
        };
        match var(name).or_else(|| default.map(str::to_string)) {
            Some(v) => out.push_str(&v),
            None => return Err(name.to_string()),
        }
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    Ok(out)
}

/// このアカウントの gateway に載せるサーバーの定義（展開した後）。
pub fn defs(paths: &Paths, account: &Account, level: Level) -> Vec<ServerDef> {
    let Some(root) = ccc2_board::plugins::root_of(&paths.dir) else {
        return vec![];
    };
    let secrets = ccc2_secrets::Store::default();
    let env_var = |name: &str| -> Option<String> {
        if let Some(v) = account.env.get(name) {
            return Some(v.clone());
        }
        let secret = account.secrets.get(name)?;
        secrets.get(secret).ok().flatten()
    };
    ccc2_board::plugins::gateway::servers_for(&root, &paths.dir, level, &account.id)
        .into_iter()
        .map(|s| {
            let data = paths
                .claude_dir()
                .join("plugins")
                .join("data")
                .join(format!("{}-inline", s.plugin));
            let var = |name: &str| -> Option<String> {
                match name {
                    "CLAUDE_PLUGIN_ROOT" => s.root.as_ref().map(|p| p.display().to_string()),
                    "CLAUDE_PLUGIN_DATA" => Some(data.display().to_string()),
                    _ => env_var(name),
                }
            };
            let key = ServerKey::new(&s.plugin, &s.server);
            let mut unusable = None;
            let raw_url = s.def["url"].as_str().unwrap_or("");
            let url = match expand(raw_url, &var) {
                Ok(u) => u,
                Err(n) => {
                    unusable = Some(format!("URL の変数 {n} が決まっていません"));
                    String::new()
                }
            };
            if unusable.is_none() && ccc2_gateway::upstream::check_url(&url).is_err() {
                unusable = Some("URL が https ではありません".into());
            }
            let mut headers = BTreeMap::new();
            if let Some(h) = s.def["headers"].as_object() {
                for (k, v) in h {
                    match expand(v.as_str().unwrap_or(""), &var) {
                        Ok(v) => {
                            headers.insert(k.clone(), v);
                        }
                        Err(n) => {
                            unusable.get_or_insert(format!(
                                "見出し {k} の変数 {n} が決まっていません（アカウントの環境変数か secret で渡してください）"
                            ));
                        }
                    }
                }
            }
            if s.def.get("headersHelper").is_some() || s.def.get("oauth").is_some_and(|o| o.get("clientId").is_some()) {
                unusable.get_or_insert("headersHelper・固定の OAuth client は gateway では未対応です".into());
            }
            let names: Vec<&str> = headers.keys().map(String::as_str).collect();
            ServerDef {
                fingerprint: ccc2_gateway::fingerprint("http", &url, &names),
                key,
                url,
                headers,
                unusable,
            }
        })
        .collect()
}

fn load_account(id: &str) -> Result<(Account, Paths), String> {
    let cfg = Config::load()?;
    let a = cfg
        .accounts
        .into_iter()
        .find(|a| a.id == id)
        .ok_or_else(|| format!("アカウント {id} がありません"))?;
    Ok((a, Paths::for_account(id)))
}

/// gateway のプロセスが使うレベル（起動時に固定した levels.json。読めなければ一番低い B）。
fn fixed_level(id: &str) -> Level {
    ccc2_board::files::read_levels(&crate::config::root())
        .ok()
        .and_then(|m| m.get(id).copied())
        .unwrap_or(Level::B)
}

/// 制御の socket に頼む。
pub fn call(paths: &Paths, req: Value, timeout: Duration) -> Result<Value, String> {
    control::call(&ccc2_gateway::socket_path(&paths.dir), &req, timeout)
}

/// 状態（動いていなければ None）。
pub fn status(paths: &Paths) -> Option<Status> {
    let s = ccc2_gateway::read_status(&paths.dir)?;
    ccc2_gateway::alive(s.pid).then_some(s)
}

/// 台帳・選びを読み直させる（動いていなければ何もしない）。
pub fn reload(paths: &Paths) {
    if status(paths).is_some() {
        let _ = call(paths, json!({"op": "reload"}), Duration::from_secs(10));
    }
}

/// 止める（gateway を切るとき）。
pub fn stop(paths: &Paths) -> Result<(), String> {
    call(paths, json!({"op": "stop"}), Duration::from_secs(5)).map(|_| ())
}

/// 動いていなければ起動し、制御の socket に答えるまで待つ。
pub fn ensure_running(paths: &Paths, account: &Account) -> Result<State, String> {
    // 試験では起動しない（自分の実行ファイルが試験の実行ファイルなので）
    if cfg!(test) {
        return State::read(&paths.dir).ok_or_else(|| "試験では gateway を起動しません".into());
    }
    if call(paths, json!({"op": "status"}), Duration::from_secs(3)).is_ok()
        && let Some(s) = State::read(&paths.dir)
    {
        return Ok(s);
    }
    let dir = ccc2_gateway::dir_of(&paths.dir);
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let log_path = dir.join("gateway.log");
    // 大きくなった記録は捨てる（中身は道具の名前と成否だけ）
    if std::fs::metadata(&log_path).is_ok_and(|m| m.len() > 5 * 1024 * 1024) {
        let _ = std::fs::remove_file(&log_path);
    }
    let log = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log_path)
        .map_err(|e| e.to_string())?;
    let mut cmd = std::process::Command::new(crate::launch::self_exe());
    cmd.args(["gateway", "serve", "--account", &account.id])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(log);
    {
        use std::os::unix::process::CommandExt;
        // GUI を閉じても動き続けるよう、別のセッションにする
        // SAFETY: fork の後に setsid だけを呼ぶ
        unsafe {
            cmd.pre_exec(|| {
                libc::setsid();
                Ok(())
            });
        }
    }
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("gateway を起動できません: {e}"))?;
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    let deadline = std::time::Instant::now() + Duration::from_secs(8);
    loop {
        if call(paths, json!({"op": "status"}), Duration::from_secs(2)).is_ok()
            && let Some(s) = State::read(&paths.dir)
        {
            return Ok(s);
        }
        if std::time::Instant::now() > deadline {
            return Err(format!(
                "gateway が起動しません（記録: {}）",
                log_path.display()
            ));
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// 同じアカウントの gateway を 2 つ動かさない（`gw/lock` を掴んだまま動く）。
fn lock(paths: &Paths) -> Result<std::fs::File, String> {
    use std::os::unix::io::AsRawFd;
    let dir = ccc2_gateway::dir_of(&paths.dir);
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let f = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(dir.join("lock"))
        .map_err(|e| e.to_string())?;
    // SAFETY: 開いているファイルの fd に flock を呼ぶだけ
    if unsafe { libc::flock(f.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
        return Err("このアカウントの gateway は既に動いています".into());
    }
    Ok(f)
}

fn token_backend() -> Arc<dyn ccc2_secrets::Backend> {
    if std::env::var("CCC2_SECRETS").as_deref() == Ok("memory") {
        return Arc::new(ccc2_secrets::Memory::default());
    }
    Arc::new(ccc2_secrets::Keychain)
}

/// `ccc2 gateway serve`: 常駐する。
fn serve(id: &str) -> i32 {
    let (account, paths) = match load_account(id) {
        Ok(x) => x,
        Err(e) => {
            eprintln!("ccc2 gateway: {e}");
            return 2;
        }
    };
    if !account.mcp_gateway {
        eprintln!("ccc2 gateway: アカウント {id} は gateway を使わない設定です");
        return 2;
    }
    let _lock = match lock(&paths) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("ccc2 gateway: {e}");
            return 0;
        }
    };
    let rt = match tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(e) => {
            eprintln!("ccc2 gateway: 起動できません: {e}");
            return 1;
        }
    };
    let prev = State::read(&paths.dir).unwrap_or_default();
    let key = if prev.key.len() >= 32 {
        prev.key.clone()
    } else {
        match ccc2_relay::random_hex(32) {
            Ok(k) => k,
            Err(e) => {
                eprintln!("ccc2 gateway: {e}");
                return 1;
            }
        }
    };
    let extra_ca = crate::config::extra_ca_certs_at(&crate::config::root());
    let mut roots = ccc2_relay::system_root_files(|k| std::env::var_os(k));
    roots.extend(extra_ca);
    let upstream = match ccc2_gateway::upstream::Upstream::new(
        ccc2_relay::Roots::Files(roots),
        Duration::from_secs(120),
    ) {
        Ok(u) => u,
        Err(e) => {
            eprintln!("ccc2 gateway: TLS の設定を作れません: {e}");
            return 1;
        }
    };
    let level = fixed_level(id);
    let id_s = id.to_string();
    rt.block_on(async move {
        let servers = {
            let (p, a) = (paths.clone(), account.clone());
            tokio::task::spawn_blocking(move || defs(&p, &a, level))
                .await
                .unwrap_or_default()
        };
        let n = servers.len();
        let started = ccc2_gateway::Gateway::start(ccc2_gateway::Config {
            account: id_s.clone(),
            key: key.clone(),
            port: prev.port,
            dir: ccc2_gateway::dir_of(&paths.dir),
            upstream,
            tokens: ccc2_gateway::tokens::Tokens::new(token_backend(), &id_s),
            servers,
        })
        .await;
        let (gw, task) = match started {
            Ok(x) => x,
            Err(e) => {
                eprintln!("ccc2 gateway: 待ち受けられません: {e}");
                return 1;
            }
        };
        let state = State {
            pid: std::process::id(),
            port: gw.port(),
            key,
            started_at: ccc2_board::now_ms(),
        };
        if let Err(e) = state.write(&paths.dir) {
            eprintln!("ccc2 gateway: state.json を書けません: {e}");
            return 1;
        }
        if prev.port != 0 && prev.port != gw.port() {
            eprintln!(
                "ccc2 gateway: 前のポートが使えないので変えました（動いているエージェントは起動し直しが要ります）"
            );
        }
        eprintln!(
            "ccc2 gateway: {id_s} を始めました（サーバー {n} 個・ポート {}）",
            gw.port()
        );
        let reload: control::Reload = {
            let id = id_s.clone();
            // 設定・保存場所を読めなければ None（全部を「外した」にしない）
            Arc::new(move || {
                let (a, p) = load_account(&id).ok()?;
                ccc2_board::plugins::root_of(&p.dir)?;
                Some(defs(&p, &a, fixed_level(&id)))
            })
        };
        let sock = ccc2_gateway::socket_path(&paths.dir);
        {
            let (gw, reload) = (gw.clone(), reload.clone());
            tokio::spawn(async move {
                if let Err(e) = control::serve(
                    &sock,
                    gw,
                    reload,
                    Arc::new(|| {
                        eprintln!("ccc2 gateway: 止めます");
                        std::process::exit(0)
                    }),
                )
                .await
                {
                    eprintln!("ccc2 gateway: 制御の socket を作れません: {e}");
                    std::process::exit(1);
                }
            });
        }
        // 台帳・選び・設定の変化を 30 秒ごとに見る（切られたら終わる）
        let id = id_s.clone();
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_secs(30)).await;
                // 止めるのは、設定を読めて、切られた（かアカウントが消えた）ときだけ（書き換えの途中で読めないときは続ける）
                let off = Config::load()
                    .is_ok_and(|c| !c.accounts.iter().any(|a| a.id == id && a.mcp_gateway));
                if off {
                    eprintln!("ccc2 gateway: 設定で切られたので止めます");
                    std::process::exit(0);
                }
                let r = reload.clone();
                if let Ok(Some(d)) = tokio::task::spawn_blocking(move || r()).await {
                    gw.set_servers(d).await;
                }
            }
        });
        let _ = task.await;
        0
    })
}

fn print_status(s: &Status) {
    println!(
        "gateway: アカウント {}・pid {}・ポート {}",
        s.account, s.pid, s.port
    );
    for x in &s.servers {
        println!(
            "  {}/{}  {}  {}{}",
            x.plugin,
            x.server,
            x.host,
            x.summary(),
            x.tools.map(|n| format!("・道具 {n}")).unwrap_or_default()
        );
    }
}

/// `ccc2 gateway <serve|start|stop|status|reload|reconnect|consent|args> --account <ID> [<plugin>/<server>]`。
pub fn command(args: &[String]) -> i32 {
    let sub = args.first().map(String::as_str).unwrap_or("");
    let id = args
        .iter()
        .position(|a| a == "--account")
        .and_then(|i| args.get(i + 1))
        .cloned();
    let Some(id) = id else {
        eprintln!(
            "使い方: ccc2 gateway <serve|start|stop|status|reload|reconnect|consent|args> --account <ID> [<plugin>/<server>]"
        );
        return 2;
    };
    let server = args
        .iter()
        .skip(1)
        .find(|a| a.contains('/') && !a.starts_with('-'))
        .cloned();
    if sub == "serve" {
        return serve(&id);
    }
    let (account, paths) = match load_account(&id) {
        Ok(x) => x,
        Err(e) => {
            eprintln!("ccc2 gateway: {e}");
            return 2;
        }
    };
    let r: Result<(), String> = match sub {
        "start" => {
            if !account.mcp_gateway {
                Err(
                    "このアカウントは gateway を使わない設定です（config.json の mcp_gateway）"
                        .into(),
                )
            } else {
                ensure_running(&paths, &account).map(|s| println!("gateway: ポート {}", s.port))
            }
        }
        "stop" => stop(&paths),
        "status" => call(&paths, json!({"op": "status"}), Duration::from_secs(5)).and_then(|v| {
            let s: Status = serde_json::from_value(v).map_err(|e| e.to_string())?;
            print_status(&s);
            Ok(())
        }),
        "reload" => call(&paths, json!({"op": "reload"}), Duration::from_secs(30)).map(|_| ()),
        // 束を作り、claude に渡す `--plugin-dir` の引数を出す（確かめ・試しの手順用。docs/ccc2-mcp-gateway.md）
        "args" => {
            let agent = if args.iter().any(|a| a == "worker") {
                ccc2_board::plugins::Agent::Worker
            } else {
                ccc2_board::plugins::Agent::Main
            };
            match ccc2_board::plugins::root_of(&paths.dir) {
                None => Err("ccc2 の保存場所が分かりません".into()),
                Some(root) => ccc2_board::plugins::bundle::build(
                    &root,
                    &paths.dir,
                    fixed_level(&id),
                    agent,
                    enabled_id(&account),
                )
                .map(|b| {
                    for (k, why) in &b.skipped {
                        eprintln!("束に入れません: {k}: {why}");
                    }
                    println!(
                        "{}",
                        ccc2_board::plugins::bundle::plugin_dir_args(&b).join(" ")
                    );
                }),
            }
        }
        "reconnect" | "consent" => match server {
            None => Err("<plugin>/<server> を書いてください".into()),
            Some(s) => {
                let op = if sub == "reconnect" {
                    "reconnect"
                } else {
                    "consent"
                };
                call(
                    &paths,
                    json!({"op": op, "server": s}),
                    Duration::from_secs(60),
                )
                .map(|v| {
                    if let Some(u) = v["url"].as_str() {
                        println!("ブラウザでこの URL を開いて同意してください:\n{u}");
                    } else if let Some(t) = v["text"].as_str() {
                        println!("{t}");
                    }
                })
            }
        },
        _ => Err(format!("分からない操作です: {sub}")),
    };
    match r {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("ccc2 gateway: {e}");
            1
        }
    }
}

/// `ccc2 exec --gateway <アカウントの保存場所>`: claude に渡す gateway の環境変数（ポート・鍵・エージェント）。
/// 動いていなければ、つながらないポートを入れる（`${…}` の文字のまま送らない。claude は「つながらない」と出す）。
pub fn exec_env(account_dir: &Path, agent: &str) -> Vec<(String, String)> {
    // ポートと鍵は起動し直しても保つので、落ちている間でも前のものを渡す（見張りが起動し直せば、claude が自分でつなぎ直す）
    let (port, key) = match State::read(account_dir) {
        Some(s) => {
            if !ccc2_gateway::alive(s.pid) {
                eprintln!(
                    "[ccc2] MCP の gateway が止まっています（ccc2 が起動し直すとつながります）"
                );
            }
            (s.port.to_string(), s.key)
        }
        None => {
            eprintln!("[ccc2] MCP の gateway が動いていません（gateway の MCP はつながりません）");
            ("9".to_string(), "none".to_string())
        }
    };
    vec![
        ("CCC2_GW_PORT".into(), port),
        ("CCC2_GW_KEY".into(), key),
        ("CCC2_AGENT".into(), agent.to_string()),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn variables_are_expanded_from_the_account_only() {
        let var = |n: &str| match n {
            "ACME_KEY" => Some("k".to_string()),
            _ => None,
        };
        assert_eq!(expand("Bearer ${ACME_KEY}", &var).unwrap(), "Bearer k");
        assert_eq!(expand("${NOPE:-x}/y", &var).unwrap(), "x/y");
        assert_eq!(expand("a ${NOPE} b", &var).unwrap_err(), "NOPE");
        assert_eq!(expand("plain", &var).unwrap(), "plain");
    }

    /// 束の .mcp.json の URL と gateway が読むパスは同じ形（ccc2-board と ccc2-gateway で別に書いているため）。
    #[test]
    fn bundle_routes_match_the_gateway() {
        for (a, p, s) in [
            ("work", "acme-bridge", "acme-bridge-wiki"),
            ("max_plan", "p q", "s/1"),
        ] {
            assert_eq!(
                ccc2_board::plugins::gateway::route(a, p, s),
                ccc2_gateway::route(a, &ServerKey::new(p, s))
            );
        }
    }

    #[test]
    fn defs_expand_plugin_root_and_mark_missing_variables() {
        use ccc2_board::plugins::{Catalog, CatalogEntry, Origin, Selection, Target};
        let t = tempfile::tempdir().unwrap();
        let root = t.path();
        let body = root.join("plugins/store/cache/acme-market/acme-bridge/0.6.0");
        std::fs::create_dir_all(body.join(".claude-plugin")).unwrap();
        std::fs::write(
            body.join(".claude-plugin/plugin.json"),
            json!({"name": "acme-bridge", "version": "0.6.0"}).to_string(),
        )
        .unwrap();
        std::fs::write(
            body.join(".mcp.json"),
            json!({"mcpServers": {
                "wiki": {"type": "http", "url": "https://wiki.example.invalid/mcp", "headers": {"X-Key": "${ACME_KEY}"}},
                "rooted": {"type": "http", "url": "http://127.0.0.1:9/${CLAUDE_PLUGIN_ROOT}"},
                "missing": {"type": "http", "url": "https://x.example.invalid/${NOPE}"},
                "plain": {"type": "http", "url": "http://mcp.example.invalid/mcp"},
                "local": {"command": "acme-local"}}})
            .to_string(),
        )
        .unwrap();
        let mut cat = Catalog::default();
        cat.plugins.insert(
            "acme-bridge@acme-market".into(),
            CatalogEntry {
                name: "acme-bridge".into(),
                marketplace: "acme-market".into(),
                version: "0.6.0".into(),
                path: body,
                git_sha: None,
                level: Level::A,
                first_account: "work".into(),
                origin: Origin::Store,
                added_at: 0,
                mcp: vec![],
            },
        );
        cat.save(root).unwrap();
        let paths = Paths {
            dir: root.join("accounts/work"),
        };
        let mut s = Selection::default();
        s.upsert("acme-bridge@acme-market", Target::Both);
        s.save(&paths.dir).unwrap();
        let mut account: Account =
            serde_json::from_value(json!({"id": "work", "mcp_gateway": true})).unwrap();
        account.env.insert("ACME_KEY".into(), "VALUE".into());
        let d = defs(&paths, &account, Level::A);
        let get = |n: &str| d.iter().find(|x| x.key.server == n).unwrap();
        assert_eq!(d.len(), 4, "stdio は載せない: {d:?}");
        assert_eq!(get("wiki").headers["X-Key"], "VALUE");
        assert!(get("wiki").unusable.is_none());
        assert!(get("rooted").url.contains("acme-bridge/0.6.0"));
        assert!(get("missing").unusable.as_ref().unwrap().contains("NOPE"));
        assert!(get("plain").unusable.as_ref().unwrap().contains("https"));
        assert!(
            !format!("{d:?}").contains("VALUE"),
            "見出しの値は Debug に出さない"
        );
        // レベルの低いアカウントには上のレベルの plugin のサーバーを載せない
        assert!(defs(&paths, &account, Level::B).is_empty());
    }
}

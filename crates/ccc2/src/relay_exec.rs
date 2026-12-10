//! `ccc2 exec --relay …`: claude の親プロセスとして API の中継を動かす（specs/ccc2/chat.md 2 章）。
//!
//! - 中継は claude と同じだけ生きる（実行基盤の core は再起動しうるので、core には置かない）
//! - claude の `--settings <ファイル>` に、中継の URL（合言葉つき）を ANTHROPIC_BASE_URL として書く。
//!   コマンドラインには載せない（ps で見えるため）。ファイルは所有者だけが読める
//! - 中継の CA の証明書を `NODE_EXTRA_CA_CERTS` で claude に信頼させる
//! - 応答から読み取った文章は画面へ socket で配り、トークン数は Task Board の利用量に足す
//! - 中継を起動できなければ、元の URL のまま claude を動かし、理由を状態ファイルに残す（一文字ずつの表示は無効）
//! - 認証のヘッダー（`ANTHROPIC_CUSTOM_HEADERS`）は claude の環境変数に入れず、中継が上流への要求に付ける。
//!   claude が会話を claude daemon（`--origin transient`）に移すと、移った先へこの環境変数が引き継がれず、
//!   すべての要求が 401 になるため（docs/ccc2-daemon-auth.md）。中継を使えないときだけ、今までどおり環境変数で渡す
//! - 中継が壊れたら claude も止める（壊れた中継のポートを別のプロセスが奪っても、claude は証明書で拒むが、
//!   動けない claude を残さないため）

use ccc2_board::{Board, Tokens};
use ccc2_relay::{Delta, Hub, Roots, Sink, Upstream};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

/// 中継の指定（`ccc2 exec` の引数から）。
pub struct RelayOpts {
    /// アカウントの保存場所（`~/.ccc2/accounts/<ID>`）
    pub account_dir: PathBuf,
    pub agent: String,
    pub epic: Option<i64>,
    /// 認証のヘッダー（`ANTHROPIC_CUSTOM_HEADERS` の値）。中継が付ける
    pub custom_headers: Option<String>,
}

/// 中継が預かる認証のヘッダーの環境変数。
pub const CUSTOM_HEADERS: &str = "ANTHROPIC_CUSTOM_HEADERS";

/// 預かったヘッダーを中継で付けられるか決める。付けられれば上流にヘッダーを持たせて、claude の環境変数から外す。
/// 付けられなければ（読めない形）、理由を返し、今までどおり claude の環境変数で渡す。
fn hand_headers(
    up: Upstream,
    raw: Option<String>,
    command: &mut std::process::Command,
) -> (Upstream, Option<String>) {
    let Some(raw) = raw else {
        return (up, None);
    };
    match ccc2_relay::parse_custom_headers(&raw) {
        Ok(h) => {
            command.env_remove(CUSTOM_HEADERS);
            (up.with_headers(h), None)
        }
        Err(why) => {
            command.env(CUSTOM_HEADERS, raw);
            (up, Some(why))
        }
    }
}

/// 中継まわりのファイルの場所。
pub struct RelayFiles {
    pub settings: PathBuf,
    pub ca: PathBuf,
    pub state: PathBuf,
}

impl RelayFiles {
    pub fn new(account_dir: &Path, agent: &str) -> RelayFiles {
        let dir = account_dir.join("relay");
        RelayFiles {
            settings: dir.join(format!("{agent}.settings.json")),
            ca: dir.join(format!("{agent}.ca.pem")),
            state: dir.join(format!("{agent}.state.json")),
        }
    }
}

/// 中継の状態（画面が読む）。理由に URL や秘密は含めない。
#[derive(serde::Serialize, serde::Deserialize, Debug, Clone, PartialEq)]
pub struct RelayState {
    pub enabled: bool,
    pub reason: Option<String>,
    pub pid: u32,
}

impl RelayState {
    pub fn read(account_dir: &Path, agent: &str) -> Option<RelayState> {
        let s = std::fs::read_to_string(RelayFiles::new(account_dir, agent).state).ok()?;
        serde_json::from_str(&s).ok()
    }
}

/// 上流（元の ANTHROPIC_BASE_URL）。claude の設定（CLAUDE_CONFIG_DIR の settings.json）の env を見て、
/// 無ければ既定の API。
fn upstream_url(config_dir: Option<&Path>) -> String {
    config_dir
        .and_then(|d| std::fs::read_to_string(d.join("settings.json")).ok())
        .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok())
        .and_then(|v| v["env"]["ANTHROPIC_BASE_URL"].as_str().map(str::to_string))
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| Upstream::DEFAULT.to_string())
}

/// 所有者だけが読める形でファイルを書く。
fn write_private(path: &Path, content: &str) -> std::io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
    }
    let tmp = path.with_extension("tmp");
    let _ = std::fs::remove_file(&tmp);
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&tmp)?;
    f.write_all(content.as_bytes())?;
    f.sync_all()?;
    std::fs::rename(&tmp, path)
}

/// トークン数と、それをモデルの単価で数えた料金を Task Board の利用量に足す（応答の終わりに 1 回）。
/// 中継は API の応答を 1 回ずつ見るので、jsonl の行の重複（1 応答が複数行）や、会話の移りで写された
/// 履歴、subagent の記録の数え方に左右されない（docs/ccc2-usage-cost.md）。
struct TokenRecorder {
    board: Mutex<Option<Board>>,
    agent: String,
    epic: Option<i64>,
    /// 応答ごとの（モデル, トークン数）
    open: Mutex<HashMap<u64, (String, Tokens)>>,
}

impl Sink for TokenRecorder {
    fn on_delta(&self, id: u64, d: Delta) {
        let mut open = self.open.lock().unwrap();
        match d {
            Delta::Start {
                model,
                input,
                cache_read,
                cache_write,
                cache_write_1h,
            } => {
                let (m, t) = open.entry(id).or_default();
                *m = model;
                t.input = input;
                t.cache_read = cache_read;
                t.cache_write = cache_write;
                t.cache_write_1h = cache_write_1h;
            }
            Delta::Output(n) => open.entry(id).or_default().1.output = n,
            Delta::Stop => {
                if let Some((model, t)) = open.remove(&id)
                    && let Some(b) = self.board.lock().unwrap().as_ref()
                {
                    let usd = ccc2_board::price::cost_usd(&model, &t);
                    let _ = b.add_tokens(&self.agent, self.epic, t, usd);
                }
            }
            _ => {}
        }
    }
}

/// 画面への配信と利用量の記録の両方へ渡す。
struct Both(Arc<Hub>, Arc<TokenRecorder>);

impl Sink for Both {
    fn on_delta(&self, id: u64, d: Delta) {
        self.1.on_delta(id, d.clone());
        self.0.on_delta(id, d);
    }
}

fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// core dump を無効にする（メモリの中身をファイルに残さない）。
fn no_core_dump() {
    let lim = libc::rlimit {
        rlim_cur: 0,
        rlim_max: 0,
    };
    // SAFETY: 有効な rlimit を渡すだけ
    unsafe { libc::setrlimit(libc::RLIMIT_CORE, &lim) };
}

/// 中継を動かしながら `command` を子として動かし、その終了コードを返す。
pub fn run(opts: RelayOpts, mut command: std::process::Command) -> i32 {
    no_core_dump();
    let rt = match tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(e) => {
            eprintln!("ccc2 exec: 起動できません: {e}");
            return 127;
        }
    };
    let files = RelayFiles::new(&opts.account_dir, &opts.agent);
    let config_dir = std::env::var_os("CLAUDE_CONFIG_DIR").map(PathBuf::from);
    let hub = Arc::new(Hub::default());
    let recorder = Arc::new(TokenRecorder {
        board: Mutex::new(Board::open(&opts.account_dir.join("board.db")).ok()),
        agent: opts.agent.clone(),
        epic: opts.epic,
        open: Mutex::new(HashMap::new()),
    });
    let sink: Arc<dyn Sink> = Arc::new(Both(hub.clone(), recorder));

    // ccc2 の設定で足した CA（`~/.ccc2/accounts/<ID>` の 2 つ上が `~/.ccc2`）
    let extra_ca = opts
        .account_dir
        .parent()
        .and_then(Path::parent)
        .map(crate::config::extra_ca_certs_at)
        .unwrap_or_default();
    let roots = root_files(|k| std::env::var_os(k), &extra_ca);
    // 利用者が信頼させたい CA（環境変数と ccc2 の設定）。claude にも渡す
    let user_ca = user_ca_pem(std::env::var_os("NODE_EXTRA_CA_CERTS"), &extra_ca);

    let custom_headers = opts.custom_headers;
    let started = rt.block_on(async {
        let up = Upstream::parse(&upstream_url(config_dir.as_deref())).map_err(str::to_string)?;
        let (up, why) = hand_headers(up, custom_headers.clone(), &mut command);
        if let Some(why) = why {
            eprintln!("[ccc2] {why}。認証のヘッダーは中継で付けず、claude に渡します");
        }
        let (relay, task) = ccc2_relay::start(up, Roots::Files(roots), sink, now())
            .await
            .map_err(|_| "中継を起動できません".to_string())?;
        hub.listen(&ccc2_relay::socket_path(&opts.account_dir, &opts.agent))
            .map_err(|_| "配信の socket を作れません".to_string())?;
        Ok::<_, String>((relay, task))
    });
    let (relay_task, state) = match started {
        Ok((relay, task)) => {
            // 元から信頼させている CA（会社の CA など）があれば、まとめて渡す
            let mut ca = user_ca.clone();
            ca.push_str(&relay.ca_pem);
            let settings = serde_json::json!({"env": {"ANTHROPIC_BASE_URL": relay.base_url()}});
            let written = write_private(&files.ca, &ca).and_then(|()| {
                write_private(&files.settings, &serde_json::to_string(&settings).unwrap())
            });
            match written {
                Ok(()) => {
                    command.env("NODE_EXTRA_CA_CERTS", &files.ca);
                    (
                        Some(task),
                        RelayState {
                            enabled: true,
                            reason: None,
                            pid: std::process::id(),
                        },
                    )
                }
                Err(_) => {
                    task.abort();
                    (None, disabled("中継の設定を書けません"))
                }
            }
        }
        Err(why) => (None, disabled(&why)),
    };
    if !state.enabled {
        // 元の URL のまま動かす（--settings のファイルは空の設定にする）
        let _ = write_private(&files.settings, "{}");
        // 認証のヘッダーは、中継が付けられないので claude に渡す（中継を起こせなかったときに外していても戻す）
        if let Some(raw) = custom_headers {
            command.env(CUSTOM_HEADERS, raw);
        }
        // claude が直接つなぐので、ccc2 の設定で足した CA は claude に渡す
        if !extra_ca.is_empty() && write_private(&files.ca, &user_ca).is_ok() {
            command.env("NODE_EXTRA_CA_CERTS", &files.ca);
        }
        eprintln!(
            "[ccc2] {}。一文字ずつの表示は無効のまま claude を起動します",
            state.reason.as_deref().unwrap_or("")
        );
    }
    let _ = write_private(&files.state, &serde_json::to_string(&state).unwrap());

    let code = rt.block_on(supervise(command, relay_task));
    let _ = std::fs::remove_file(&files.settings);
    let _ = std::fs::remove_file(&files.ca);
    let _ = std::fs::remove_file(&files.state);
    let _ = std::fs::remove_file(ccc2_relay::socket_path(&opts.account_dir, &opts.agent));
    code
}

/// 上流を確かめるのに使う PEM のファイル: macOS のルート証明書・環境変数で指定したファイル・ccc2 の設定で足したファイル。
fn root_files(var: impl Fn(&str) -> Option<std::ffi::OsString>, extra: &[PathBuf]) -> Vec<PathBuf> {
    let mut v = ccc2_relay::system_root_files(var);
    for p in extra {
        if !v.contains(p) {
            v.push(p.clone());
        }
    }
    v
}

/// 利用者が信頼させたい CA の PEM（`NODE_EXTRA_CA_CERTS` のファイルと ccc2 の設定のファイルをつなげたもの）。
/// 読めないファイルは飛ばす。
fn user_ca_pem(env: Option<std::ffi::OsString>, extra: &[PathBuf]) -> String {
    let mut files: Vec<PathBuf> = env
        .filter(|p| !p.is_empty())
        .map(PathBuf::from)
        .into_iter()
        .collect();
    for p in extra {
        if !files.contains(p) {
            files.push(p.clone());
        }
    }
    files
        .iter()
        .filter_map(|p| std::fs::read_to_string(p).ok())
        .map(|s| format!("{}\n", s.trim_end()))
        .collect()
}

fn disabled(why: &str) -> RelayState {
    RelayState {
        enabled: false,
        reason: Some(why.to_string()),
        pid: std::process::id(),
    }
}

/// 子を動かし、終わるのを待つ。届いたシグナルは子へ渡す。中継が壊れたら子を止める。
async fn supervise(
    command: std::process::Command,
    relay: Option<tokio::task::JoinHandle<()>>,
) -> i32 {
    use tokio::signal::unix::{SignalKind, signal};
    let mut command = tokio::process::Command::from(command);
    command.kill_on_drop(true);
    let mut child = match command.spawn() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("ccc2 exec: 起動できません: {e}");
            return 127;
        }
    };
    let pid = child.id().map(|p| p as i32);
    let forward = |sig: i32| {
        if let Some(p) = pid {
            // SAFETY: 自分が作った子プロセスにシグナルを送るだけ
            unsafe { libc::kill(p, sig) };
        }
    };
    let mut term = signal(SignalKind::terminate()).ok();
    let mut hup = signal(SignalKind::hangup()).ok();
    let mut int = signal(SignalKind::interrupt()).ok();
    let mut quit = signal(SignalKind::quit()).ok();
    let relay_down = async {
        match relay {
            Some(t) => {
                let _ = t.await;
            }
            None => std::future::pending::<()>().await,
        }
    };
    tokio::pin!(relay_down);
    loop {
        tokio::select! {
            st = child.wait() => {
                return match st {
                    Ok(s) => exit_code(s),
                    Err(_) => 1,
                };
            }
            () = recv(&mut term) => forward(libc::SIGTERM),
            () = recv(&mut hup) => forward(libc::SIGHUP),
            () = recv(&mut int) => forward(libc::SIGINT),
            () = recv(&mut quit) => forward(libc::SIGQUIT),
            () = &mut relay_down => {
                eprintln!("[ccc2] 中継が止まったため claude を止めます");
                forward(libc::SIGTERM);
                tokio::select! {
                    _ = child.wait() => {}
                    () = tokio::time::sleep(std::time::Duration::from_secs(5)) => {
                        let _ = child.kill().await;
                    }
                }
                return 1;
            }
        }
    }
}

/// シグナルを待つ（受け取れないシグナルは永久に来ない扱い）。
async fn recv(s: &mut Option<tokio::signal::unix::Signal>) {
    match s {
        Some(s) => {
            if s.recv().await.is_none() {
                std::future::pending::<()>().await
            }
        }
        None => std::future::pending::<()>().await,
    }
}

fn exit_code(s: std::process::ExitStatus) -> i32 {
    use std::os::unix::process::ExitStatusExt;
    s.code().unwrap_or_else(|| 128 + s.signal().unwrap_or(1))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn configured_ca_files_are_added_to_roots_and_to_claude() {
        let dir = tempfile::tempdir().unwrap();
        let (a, b) = (dir.path().join("a.pem"), dir.path().join("b.pem"));
        std::fs::write(&a, "A\n\n").unwrap();
        std::fs::write(&b, "B").unwrap();
        // 上流の確認: 環境変数のファイルと重ならないように足す
        let env_a = |k: &str| (k == "NODE_EXTRA_CA_CERTS").then(|| a.clone().into_os_string());
        let roots = root_files(env_a, &[a.clone(), b.clone()]);
        assert_eq!(
            roots,
            [
                PathBuf::from(ccc2_relay::SYSTEM_CERT_FILE),
                a.clone(),
                b.clone()
            ]
        );
        // claude に渡す PEM: 同じファイルは 1 回だけ、読めないファイルは飛ばす
        let missing = dir.path().join("none.pem");
        assert_eq!(
            user_ca_pem(Some(a.clone().into_os_string()), &[a.clone(), b, missing]),
            "A\nB\n"
        );
        assert_eq!(user_ca_pem(None, &[]), "");
    }

    #[test]
    fn upstream_comes_from_the_claude_settings() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(upstream_url(Some(dir.path())), Upstream::DEFAULT);
        std::fs::write(
            dir.path().join("settings.json"),
            r#"{"env":{"ANTHROPIC_BASE_URL":"https://proxy.example.com/x"}}"#,
        )
        .unwrap();
        assert_eq!(
            upstream_url(Some(dir.path())),
            "https://proxy.example.com/x"
        );
        assert_eq!(upstream_url(None), Upstream::DEFAULT);
    }

    #[test]
    fn tokens_are_added_to_the_board_when_a_response_ends() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("board.db");
        let r = TokenRecorder {
            board: Mutex::new(Some(Board::open(&db).unwrap())),
            agent: "main".into(),
            epic: None,
            open: Mutex::new(HashMap::new()),
        };
        r.on_delta(
            1,
            Delta::Start {
                model: "claude-opus-5-5".into(),
                input: 10,
                cache_read: 100,
                cache_write: 5,
                cache_write_1h: 2,
            },
        );
        r.on_delta(1, Delta::Output(3));
        r.on_delta(1, Delta::Output(40));
        r.on_delta(2, Delta::Output(1));
        r.on_delta(1, Delta::Stop);
        r.on_delta(1, Delta::Stop); // 2 回目は何もしない
        let b = Board::open(&db).unwrap();
        let day = &b.usage_days(1).unwrap()[0];
        assert_eq!(
            day.tokens,
            Tokens {
                input: 10,
                output: 40,
                cache_read: 100,
                cache_write: 5,
                cache_write_1h: 2,
            }
        );
        // Opus 5.5: 入力 $4・5 分の書き $5・1 時間の書き $8・読み $0.20・出力 $20 /MTok
        let want = (10.0 * 4.0 + 3.0 * 5.0 + 2.0 * 8.0 + 100.0 * 0.2 + 40.0 * 20.0) / 1e6;
        assert!((day.cost_usd - want).abs() < 1e-12, "{}", day.cost_usd);
    }

    #[test]
    fn private_files_are_owner_only() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let f = RelayFiles::new(dir.path(), "epic-1");
        write_private(&f.settings, "{}").unwrap();
        write_private(&f.settings, "{\"a\":1}").unwrap();
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&f.settings), 0o600);
        assert_eq!(mode(f.settings.parent().unwrap()), 0o700);
        assert_eq!(std::fs::read_to_string(&f.settings).unwrap(), "{\"a\":1}");
    }
}

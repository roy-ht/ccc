//! MCP の gateway の ccc2 の側（docs/ccc2-mcp-gateway.md）。
//!
//! - `ccc2 gateway serve --account <ID>`: アカウントごとの常駐のプロセス（ccc2 の実行ファイルなので Keychain の ccc2 の項目を確認なしで読める）。
//!   ポートと鍵は `gw/state.json` に残し、起動し直しても同じものを使う（動いているエージェントがつなぎ直せるように）
//! - `ccc2 gateway start|stop|status|reload --account <ID>`: 人間・GUI が使う（`stop` が gateway を切る手）
//! - サーバーの定義はアカウントの台帳・選び・profile/mcp.json から作る（ccc2_board::plugins::gateway）。
//!   `${CLAUDE_PLUGIN_ROOT}`・`${CLAUDE_PLUGIN_DATA}`・`${ENV}`（アカウントの env と secret だけ）を展開する。
//!   ccc2 の環境変数を丸ごとは渡さない。展開できないものは「使えません」にして先へつながない
//! - GUI（オーケストレーター）は、gateway を使うアカウントで動いていなければ起動し、止まれば起動し直す
//! - gateway は動かしている実行ファイルの印（`Build`）を status.json に書く。GUI は今のアプリの印と違えば
//!   （アプリを作り直した後も古いビルドが動いている）止めて同じポートと鍵で起動し直す（`freshness`・`replace`）

use crate::config::{Account, Config, Paths};
use ccc2_board::Level;
use ccc2_gateway::{Build, ServerDef, ServerKey, State, Status, StdioSpec, Transport, control};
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

/// stdio の子に渡す基本の環境変数（gateway のプロセスから。値に認証の情報を含まないもの）。
const BASE_ENV: &[&str] = &[
    "HOME", "USER", "LOGNAME", "SHELL", "LANG", "LC_ALL", "LC_CTYPE", "TMPDIR",
];

/// このアカウントの gateway に載せるサーバーの定義（展開した後）。
pub fn defs(paths: &Paths, account: &Account, level: Level) -> Vec<ServerDef> {
    let secrets = ccc2_secrets::Store::default();
    let secret_of = |name: &str| -> Option<String> { secrets.get(name).ok().flatten() };
    defs_with(paths, account, level, &secret_of)
}

/// `defs` の本体（secret の読み方を渡す。試験では Keychain を読まない）。
fn defs_with(
    paths: &Paths,
    account: &Account,
    level: Level,
    secret_of: &dyn Fn(&str) -> Option<String>,
) -> Vec<ServerDef> {
    let Some(root) = ccc2_board::plugins::root_of(&paths.dir) else {
        return vec![];
    };
    let env_var = |name: &str| -> Option<String> {
        if let Some(v) = account.env.get(name) {
            return Some(v.clone());
        }
        let secret = account.secrets.get(name)?;
        secret_of(secret)
    };
    // stdio の子の環境変数: 基本のもの・PATH（設定で足したもの）・アカウントの env と secret（claude が直接起動していたときと同じ）。
    // stdio のサーバーがあるときだけ作る（secret を要らないときに読まない）
    let child_env_cell: std::cell::OnceCell<BTreeMap<String, String>> = std::cell::OnceCell::new();
    let child_env = || {
        child_env_cell.get_or_init(|| {
            let mut e: BTreeMap<String, String> = BASE_ENV
                .iter()
                .filter_map(|k| Some((k.to_string(), std::env::var(k).ok()?)))
                .collect();
            for (k, v) in &account.env {
                e.insert(k.clone(), v.clone());
            }
            for k in account.secrets.keys() {
                if let Some(v) = env_var(k) {
                    e.insert(k.clone(), v);
                }
            }
            e.insert("PATH".into(), crate::launch::agent_path(account, paths));
            e
        })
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
            let kind = ccc2_board::plugins::gateway::kind_of(&s.def).to_string();
            if kind == "stdio" {
                let mut env = child_env().clone();
                env.insert("CLAUDE_PLUGIN_DATA".into(), data.display().to_string());
                if let Some(r) = &s.root {
                    env.insert("CLAUDE_PLUGIN_ROOT".into(), r.display().to_string());
                }
                let shared = account.mcp_shared.contains(&key.label());
                return stdio_def(key, &s.def, &var, env, data.clone(), shared);
            }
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
            let transport = if kind == "sse" { Transport::Sse } else { Transport::Http };
            ServerDef {
                fingerprint: ccc2_gateway::fingerprint(transport.kind(), &url, &names),
                transport,
                key,
                url,
                headers,
                unusable,
                quiet: false,
            }
        })
        .map(|mut d| {
            d.quiet = account.mcp_quiet_for(&d.key.plugin, &d.key.server);
            d
        })
        .collect()
}

/// stdio のサーバーの定義（command・args・env・cwd を展開する）。
/// 作業ディレクトリ: 定義に `cwd` があればそれ（相対パスは plugin のデータの場所から）。無ければ、セッションごとの子は
/// エージェントの作業ディレクトリ（gateway が `X-Ccc2-Cwd` から確かめる）、共有の子とそれが分からないときは plugin のデータの場所。
fn stdio_def(
    key: ServerKey,
    def: &Value,
    var: &dyn Fn(&str) -> Option<String>,
    mut env: BTreeMap<String, String>,
    data: std::path::PathBuf,
    shared: bool,
) -> ServerDef {
    let mut unusable: Option<String> = None;
    let mut ex = |what: &str, s: &str| -> String {
        expand(s, var).unwrap_or_else(|n| {
            unusable.get_or_insert(format!(
                "{what} の変数 {n} が決まっていません（アカウントの環境変数か secret で渡してください）"
            ));
            String::new()
        })
    };
    let raw_cmd = def["command"].as_str().unwrap_or("");
    let command = ex("command", raw_cmd);
    let raw_args: Vec<String> = def["args"]
        .as_array()
        .map(|a| {
            a.iter()
                .map(|x| {
                    x.as_str()
                        .map(str::to_string)
                        .unwrap_or_else(|| x.to_string())
                })
                .collect()
        })
        .unwrap_or_default();
    let args: Vec<String> = raw_args.iter().map(|a| ex("args", a)).collect();
    if let Some(m) = def["env"].as_object() {
        for (k, v) in m {
            let v = ex(&format!("env {k}"), v.as_str().unwrap_or(""));
            env.insert(k.clone(), v);
        }
    }
    let (cwd, cwd_fixed) = match def["cwd"].as_str() {
        Some(c) => (data.join(ex("cwd", c)), true),
        None => (data, false),
    };
    if command.is_empty() {
        unusable.get_or_insert("command がありません".into());
    }
    let mut names: Vec<&str> = def["env"]
        .as_object()
        .map(|m| m.keys().map(String::as_str).collect())
        .unwrap_or_default();
    names.sort_unstable();
    // 指紋は展開する前の command と args（値を含めない）
    let fp = ccc2_gateway::fingerprint(
        "stdio",
        &format!("{raw_cmd}\n{}", raw_args.join("\n")),
        &names,
    );
    ServerDef {
        key,
        transport: Transport::Stdio(StdioSpec {
            command,
            args,
            env,
            cwd,
            cwd_fixed,
            shared,
        }),
        url: String::new(),
        headers: BTreeMap::new(),
        fingerprint: fp,
        unusable,
        quiet: false,
    }
}

/// エージェントの作業ディレクトリとして gateway が受け付ける範囲: このアカウントの worktree・Main session の作業ディレクトリ・
/// board.db の Project のディレクトリ（その中のサブディレクトリも）。ほかの場所（鍵を持つ者が見出しを偽っても）では子を起動しない。
pub fn cwd_roots(paths: &Paths, account: &Account) -> Vec<std::path::PathBuf> {
    let mut v = vec![
        paths.worktrees(),
        account
            .main_cwd
            .as_ref()
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| paths.main_dir()),
    ];
    let db = paths.board_db();
    if db.exists()
        && let Ok(b) = ccc2_board::Board::open_read_only(&db)
        && let Ok(ps) = b.list_projects()
    {
        v.extend(
            ps.into_iter()
                .filter(|p| p.host.is_none())
                .map(|p| p.dir.into()),
        );
    }
    v
}

/// `X-Ccc2-Cwd` の値の形（パーセント符号化。見出しに ASCII でない文字を載せないため）。
fn enc_path(p: &Path) -> String {
    use std::os::unix::ffi::OsStrExt;
    let mut o = String::new();
    for &b in p.as_os_str().as_bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'/' | b'-' | b'_' | b'.' | b'~') {
            o.push(b as char);
        } else {
            o.push_str(&format!("%{b:02X}"));
        }
    }
    o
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
    ccc2_perm::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let log_path = dir.join("gateway.log");
    // 大きくなった記録は捨てる（中身は道具の名前と成否だけ）
    if std::fs::metadata(&log_path).is_ok_and(|m| m.len() > 5 * 1024 * 1024) {
        let _ = std::fs::remove_file(&log_path);
    }
    let log = ccc2_perm::append(&log_path).map_err(|e| e.to_string())?;
    // seatbelt を入れたアカウントでは、gateway（とそれが起こす MCP サーバー）も Worker の profile で囲む
    // （Epic Agent にも道具を出すので、Main の例外は持たせない。sandbox.rs）。
    // workspace を使う設定のアカウントでは、どの Epic から頼まれたか分からないので workspace/ も読めない profile にする
    let argv = crate::sandbox::maybe_wrap(
        crate::launch::sandbox_on(account, paths),
        &paths.dir,
        crate::launch::shared_worker_role(account, paths),
        vec![
            crate::launch::self_exe(),
            "gateway".into(),
            "serve".into(),
            "--account".into(),
            account.id.clone(),
        ],
    )?;
    let mut cmd = std::process::Command::new(&argv[0]);
    cmd.args(&argv[1..])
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

/// 今のアプリ（この実行ファイル）の印。gateway の起動もこの実行ファイルで行う（`ensure_running`）。
pub fn current_build() -> Option<Build> {
    Build::of(
        Path::new(&crate::launch::self_exe()),
        env!("CARGO_PKG_VERSION"),
    )
}

/// アプリを作り直している途中かもしれない間（実行ファイルの更新からこれだけ経つまでは入れ替えない）。
pub const SETTLE_MS: i64 = 15_000;

/// 動いている gateway が今のアプリと同じビルドか。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Freshness {
    /// 同じ実行ファイル
    Same,
    /// 違う（理由）。入れ替える
    Stale(String),
    /// 違うが、アプリの実行ファイルが書き換わったばかり（作り直しの途中かもしれない）。少し待つ
    Settling,
    /// 今のアプリの印を読めないので決められない（入れ替えない）
    Unknown,
}

/// 動いている gateway の印 `running` と今のアプリの印 `current` を比べる（`now` はミリ秒）。
pub fn freshness(running: Option<&Build>, current: Option<&Build>, now: i64) -> Freshness {
    let Some(cur) = current else {
        return Freshness::Unknown;
    };
    let why = match running {
        Some(r) if r.same_binary(cur) => return Freshness::Same,
        None => "実行ファイルの印を書かない古いビルドの gateway です".to_string(),
        Some(r) if r.exe != cur.exe => format!(
            "gateway は別の場所の実行ファイル（{}）から起動しています。今のアプリは {}",
            r.exe, cur.exe
        ),
        Some(r) => format!(
            "アプリが作り直されています（gateway は {} のビルド、今のアプリは {} のビルド）",
            crate::ui::ago_at(now, r.mtime),
            crate::ui::ago_at(now, cur.mtime)
        ),
    };
    if now - cur.mtime < SETTLE_MS {
        return Freshness::Settling;
    }
    Freshness::Stale(why)
}

/// 入れ替えの記録（`gw/replaced.json`。画面に出す。値・鍵は含めない）。
#[derive(Debug, Clone, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub struct Replaced {
    pub at: i64,
    /// 入れ替えられたか
    pub ok: bool,
    /// 入れ替えた理由（古いと判断したわけ）
    pub why: String,
    /// 入れ替えられなかった理由
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    pub old_pid: u32,
    #[serde(default)]
    pub new_pid: u32,
}

impl Replaced {
    fn path(paths: &Paths) -> std::path::PathBuf {
        ccc2_gateway::dir_of(&paths.dir).join("replaced.json")
    }
    pub fn read(paths: &Paths) -> Option<Replaced> {
        serde_json::from_str(&std::fs::read_to_string(Replaced::path(paths)).ok()?).ok()
    }
    pub fn write(&self, paths: &Paths) -> Result<(), String> {
        ccc2_gateway::write_private(
            &Replaced::path(paths),
            &serde_json::to_string_pretty(self).unwrap_or_default(),
        )
        .map_err(|e| e.to_string())
    }
    /// 記録の 1 行（ログ・画面）。
    pub fn line(&self) -> String {
        match &self.error {
            None => format!(
                "MCP の gateway を今のアプリのビルドに入れ替えました（pid {} → {}。同じポートと鍵なので、動いているエージェントは自分でつなぎ直します。理由: {}）",
                self.old_pid, self.new_pid, self.why
            ),
            Some(e) => format!(
                "MCP の gateway を今のアプリのビルドに入れ替えられません: {e}（古いと判断した理由: {}）",
                self.why
            ),
        }
    }
}

/// 画面の文の調子。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    Dim,
    Warn,
    Danger,
}

/// 設定 → plugin の MCP の欄に出す、gateway のビルドと入れ替えの行（`now` はミリ秒）。入れ替えの記録は 1 日まで出す。
pub fn build_notes(
    st: &Status,
    current: Option<&Build>,
    replaced: Option<&Replaced>,
    now: i64,
) -> Vec<(Tone, String)> {
    let mut out = vec![];
    let ver = |b: &Build| {
        format!(
            "バージョン {}・{} の更新のビルド",
            b.version,
            crate::ui::ago_at(now, b.mtime)
        )
    };
    out.push((
        Tone::Dim,
        format!(
            "動いている gateway: pid {}・{}",
            st.pid,
            st.build
                .as_ref()
                .map(ver)
                .unwrap_or_else(|| "ビルドの印なし（古いビルド）".into())
        ),
    ));
    match freshness(st.build.as_ref(), current, now) {
        Freshness::Stale(why) => out.push((
            Tone::Warn,
            match replaced {
                Some(r) if r.error.is_some() => format!("今のアプリと違うビルドです: {why}"),
                _ => format!("今のアプリと違うビルドです: {why}。ccc2 が入れ替えます"),
            },
        )),
        Freshness::Settling => out.push((
            Tone::Warn,
            "アプリの実行ファイルが書き換わったばかりです。落ち着いたら gateway を入れ替えます"
                .into(),
        )),
        Freshness::Same | Freshness::Unknown => {}
    }
    if let Some(r) = replaced.filter(|r| now - r.at < 86_400_000) {
        let when = crate::ui::ago_at(now, r.at);
        out.push(match &r.error {
            None => (
                Tone::Dim,
                format!(
                    "{when}に今のアプリのビルドへ入れ替えました（pid {} → {}。理由: {}）",
                    r.old_pid, r.new_pid, r.why
                ),
            ),
            Some(e) => (
                Tone::Danger,
                format!("{when}に入れ替えられませんでした: {e}"),
            ),
        });
    }
    out
}

/// 古いビルドの gateway（pid `old_pid`）を止めて、今のアプリで起動し直す（同じポートと鍵。トークンは Keychain、
/// 同意の知らせの設定は config.json にあるので、どちらも失わない）。`wait` は止まるのを待つ長さ。
pub fn replace(
    paths: &Paths,
    account: &Account,
    old_pid: u32,
    wait: Duration,
) -> Result<State, String> {
    // 制御の socket の stop（stdio の子を止めてから終わる）。答えなくても先へ進む
    let _ = stop(paths);
    if !wait_exit(old_pid, wait) {
        // 答えない古い gateway: SIGTERM で終わらせる（自分の利用者のプロセス）
        // SAFETY: pid にシグナルを送るだけ
        unsafe {
            libc::kill(old_pid as i32, libc::SIGTERM);
        }
        if !wait_exit(old_pid, wait) {
            return Err(format!(
                "古い gateway（pid {old_pid}）が止まりません（`kill {old_pid}` で止めると、ccc2 が起動し直します）"
            ));
        }
    }
    ensure_running(paths, account)
}

/// pid が終わるまで待つ（終わったら true）。
fn wait_exit(pid: u32, wait: Duration) -> bool {
    let deadline = std::time::Instant::now() + wait;
    while ccc2_gateway::alive(pid) {
        if std::time::Instant::now() > deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    true
}

/// 同じアカウントの gateway を 2 つ動かさない（`gw/lock` を掴んだまま動く）。
fn lock(paths: &Paths) -> Result<std::fs::File, String> {
    use std::os::unix::io::AsRawFd;
    let dir = ccc2_gateway::dir_of(&paths.dir);
    ccc2_perm::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let f = ccc2_perm::options()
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
        gw.set_cwd_roots(cwd_roots(&paths, &account));
        // 実行ファイルの印（GUI が古いビルドの gateway を見分けて入れ替えるため）
        gw.set_build(current_build());
        let reload: control::Reload = {
            let id = id_s.clone();
            let gw = gw.clone();
            // 設定・保存場所を読めなければ None（全部を「外した」にしない）
            Arc::new(move || {
                let (a, p) = load_account(&id).ok()?;
                // 作業ディレクトリの範囲も読み直す（Project が増えたとき）
                gw.set_cwd_roots(cwd_roots(&p, &a));
                ccc2_board::plugins::root_of(&p.dir)?;
                Some(defs(&p, &a, fixed_level(&id)))
            })
        };
        let sock = ccc2_gateway::socket_path(&paths.dir);
        {
            let (gw, reload) = (gw.clone(), reload.clone());
            let gw2 = gw.clone();
            tokio::spawn(async move {
                if let Err(e) = control::serve(
                    &sock,
                    gw,
                    reload,
                    Arc::new(move || {
                        eprintln!("ccc2 gateway: 止めます");
                        // stdio の子のプロセスを止めてから終わる
                        gw2.stop_children();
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
                    gw.stop_children();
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
    let now = ccc2_board::now_ms();
    match &s.build {
        Some(b) => println!(
            "  ビルド: {}（バージョン {}・{} の更新）",
            b.exe,
            b.version,
            crate::ui::ago_at(now, b.mtime)
        ),
        None => println!("  ビルド: （印なし）"),
    }
    if let Freshness::Stale(why) = freshness(s.build.as_ref(), current_build().as_ref(), now) {
        println!("  今のアプリと違うビルドです: {why}（GUI が入れ替えます）");
    }
    for x in &s.servers {
        println!(
            "  {}/{}  {}  {}  {}{}{}{}",
            x.plugin,
            x.server,
            x.kind,
            x.host,
            x.summary(),
            x.tools.map(|n| format!("・道具 {n}")).unwrap_or_default(),
            x.processes
                .map(|n| format!("・プロセス {n}"))
                .unwrap_or_default(),
            if x.shared { "・共有" } else { "" }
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
                    for (k, why) in &b.notes {
                        eprintln!("{k}: {why}");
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
        // エージェントの作業ディレクトリ（claude はここで起動する。分からなければ空: gateway は既定の場所を使う）
        (
            "CCC2_AGENT_CWD".into(),
            std::env::current_dir()
                .map(|d| enc_path(&d))
                .unwrap_or_default(),
        ),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn build(exe: &str, size: u64, mtime: i64) -> Build {
        Build {
            exe: exe.into(),
            size,
            mtime,
            version: "0.1.0".into(),
        }
    }

    const NOW: i64 = 1_800_000_000_000;
    const DAY: i64 = 86_400_000;

    /// 動いている gateway の印と今のアプリの印を比べる: 同じなら入れ替えない。印のない古い gateway・
    /// 作り直したアプリ（大きさか更新時刻が違う）・別の場所の実行ファイルなら入れ替える。
    /// アプリの実行ファイルが書き換わったばかりなら待つ。今のアプリを読めなければ決めない
    #[test]
    fn freshness_compares_the_running_build_with_the_app() {
        let app = "/Applications/ccc2.app/Contents/MacOS/ccc2";
        let cur = build(app, 100, NOW - DAY);
        assert_eq!(
            freshness(Some(&build(app, 100, NOW - DAY)), Some(&cur), NOW),
            Freshness::Same
        );
        // バージョンの文字だけ違っても同じ実行ファイル
        let mut v = cur.clone();
        v.version = "9".into();
        assert_eq!(freshness(Some(&v), Some(&cur), NOW), Freshness::Same);
        // 実際に起きたこと: 印を書かない古い gateway
        assert!(matches!(
            freshness(None, Some(&cur), NOW),
            Freshness::Stale(w) if w.contains("古いビルド")
        ));
        // 作り直した（更新時刻・大きさが違う）
        assert!(matches!(
            freshness(Some(&build(app, 100, NOW - 5 * DAY)), Some(&cur), NOW),
            Freshness::Stale(w) if w.contains("作り直され") && w.contains("5 日前")
        ));
        assert!(matches!(
            freshness(Some(&build(app, 99, NOW - DAY)), Some(&cur), NOW),
            Freshness::Stale(_)
        ));
        assert!(matches!(
            freshness(Some(&build("/src/ccc2/target/debug/ccc2", 100, NOW - DAY)), Some(&cur), NOW),
            Freshness::Stale(w) if w.contains("別の場所")
        ));
        // 書き換わったばかり（作り直しの途中かもしれない）
        let fresh = build(app, 100, NOW - 3_000);
        assert_eq!(freshness(None, Some(&fresh), NOW), Freshness::Settling);
        assert_eq!(
            freshness(None, Some(&fresh), NOW + SETTLE_MS),
            Freshness::Stale("実行ファイルの印を書かない古いビルドの gateway です".into())
        );
        assert_eq!(freshness(None, None, NOW), Freshness::Unknown);
    }

    /// 本物のファイルの印: 書き直すと変わる
    #[test]
    fn build_of_a_file_changes_when_rewritten() {
        let t = tempfile::tempdir().unwrap();
        let f = t.path().join("ccc2");
        std::fs::write(&f, b"old").unwrap();
        let a = Build::of(&f, "0.1.0").unwrap();
        assert!(a.same_binary(&Build::of(&f, "0.1.0").unwrap()));
        std::fs::write(&f, b"new build").unwrap();
        let b = Build::of(&f, "0.1.0").unwrap();
        assert!(!a.same_binary(&b));
        assert!(Build::of(&t.path().join("none"), "0.1.0").is_none());
        // status.json の形: 印のない古いものも読める
        let s: Status = serde_json::from_value(json!({
            "account": "work", "pid": 1, "port": 2, "started_at": 0, "updated_at": 0, "servers": []
        }))
        .unwrap();
        assert!(s.build.is_none());
        let s2 = Status {
            build: Some(b.clone()),
            ..s
        };
        let back: Status = serde_json::from_str(&serde_json::to_string(&s2).unwrap()).unwrap();
        assert_eq!(back.build, Some(b));
    }

    /// 入れ替え: 答えない古い gateway（偽のプロセス）でも SIGTERM で止めて、起動し直したもの（試験では state.json）を返す。
    /// 同じポート・鍵（state.json）を保ち、記録（replaced.json）が読める
    #[test]
    fn replace_stops_the_old_process_and_keeps_the_port_and_key() {
        let t = tempfile::tempdir().unwrap();
        let paths = Paths {
            dir: t.path().join("accounts/work"),
        };
        let state = State {
            pid: 1,
            port: 41234,
            key: "k".repeat(64),
            started_at: 0,
        };
        state.write(&paths.dir).unwrap();
        let account: Account = serde_json::from_value(json!({"id": "work"})).unwrap();
        // 偽の古い gateway（制御の socket に答えない）
        let mut child = std::process::Command::new("sleep")
            .arg("60")
            .spawn()
            .unwrap();
        let pid = child.id();
        let reaper = std::thread::spawn(move || child.wait());
        let got = replace(&paths, &account, pid, Duration::from_millis(500)).unwrap();
        assert_eq!((got.port, got.key), (state.port, state.key.clone()));
        reaper.join().unwrap().unwrap();
        assert!(!ccc2_gateway::alive(pid));

        let rec = Replaced {
            at: NOW,
            ok: true,
            why: "x".into(),
            error: None,
            old_pid: pid,
            new_pid: 7,
        };
        rec.write(&paths).unwrap();
        assert_eq!(Replaced::read(&paths), Some(rec.clone()));
        assert!(rec.line().contains("入れ替えました") && !rec.line().contains(&state.key));
    }

    /// 画面の行: 違うビルドなら warn で「入れ替えます」、入れ替えの記録（1 日まで）、入れ替えられない理由は danger
    #[test]
    fn build_notes_show_the_build_and_the_replacement() {
        let app = "/Applications/ccc2.app/Contents/MacOS/ccc2";
        let cur = build(app, 100, NOW - DAY);
        let st = Status {
            pid: 42,
            build: Some(cur.clone()),
            ..Default::default()
        };
        let n = build_notes(&st, Some(&cur), None, NOW);
        assert_eq!(n.len(), 1);
        assert!(n[0].1.contains("pid 42") && n[0].1.contains("バージョン 0.1.0"));

        let old = Status {
            pid: 42,
            ..Default::default()
        };
        let n = build_notes(&old, Some(&cur), None, NOW);
        assert_eq!(n[1].0, Tone::Warn);
        assert!(n[1].1.contains("ccc2 が入れ替えます"), "{n:?}");

        let failed = Replaced {
            at: NOW - 60_000,
            ok: false,
            why: "w".into(),
            error: Some("古い gateway（pid 42）が止まりません".into()),
            old_pid: 42,
            new_pid: 0,
        };
        let n = build_notes(&old, Some(&cur), Some(&failed), NOW);
        assert!(!n[1].1.contains("入れ替えます"));
        assert_eq!(n[2].0, Tone::Danger);
        assert!(n[2].1.contains("1 分前") && n[2].1.contains("止まりません"));

        let done = Replaced {
            ok: true,
            error: None,
            new_pid: 43,
            ..failed
        };
        let n = build_notes(&st, Some(&cur), Some(&done), NOW);
        assert_eq!(n[1].0, Tone::Dim);
        assert!(n[1].1.contains("42 → 43"));
        // 1 日より前の記録は出さない
        assert_eq!(
            build_notes(&st, Some(&cur), Some(&done), NOW + 2 * DAY).len(),
            1
        );
    }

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
    fn agent_cwd_is_encoded_and_roots_cover_worktrees_main_and_projects() {
        assert_eq!(
            enc_path(Path::new("/Users/acme/作業 1/x")),
            "/Users/acme/%E4%BD%9C%E6%A5%AD%201/x"
        );
        let t = tempfile::tempdir().unwrap();
        let paths = Paths {
            dir: t.path().join("accounts/work"),
        };
        std::fs::create_dir_all(&paths.dir).unwrap();
        let b = ccc2_board::Board::open(&paths.board_db()).unwrap();
        b.create_project(&ccc2_board::NewProject {
            name: "acme-app".into(),
            dir: "/src/acme-app".into(),
            ..Default::default()
        })
        .unwrap();
        drop(b);
        let mut account: Account = serde_json::from_value(json!({"id": "work"})).unwrap();
        let r = cwd_roots(&paths, &account);
        assert_eq!(
            r,
            vec![
                paths.worktrees(),
                paths.main_dir(),
                std::path::PathBuf::from("/src/acme-app")
            ]
        );
        account.main_cwd = Some("/src/main".into());
        assert_eq!(cwd_roots(&paths, &account)[1], Path::new("/src/main"));
    }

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
                "local": {"command": "${CLAUDE_PLUGIN_ROOT}/bin/acme-local", "args": ["--key", "${ACME_KEY}"], "env": {"ACME_MODE": "test"}},
                "local-missing": {"command": "acme-local", "env": {"X": "${NOPE}"}},
                "pinned": {"command": "acme-local", "cwd": "work"},
                "events": {"type": "sse", "url": "https://events.example.invalid/sse"}}})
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
        account
            .secrets
            .insert("ACME_SECRET".into(), "acme-secret".into());
        account.mcp_shared.push("acme-bridge/local-missing".into());
        let secret_of = |n: &str| (n == "acme-secret").then(|| "SECRET-VALUE".to_string());
        let d = defs_with(&paths, &account, Level::A, &secret_of);
        let get = |n: &str| d.iter().find(|x| x.key.server == n).unwrap();
        assert_eq!(d.len(), 8, "http・sse・stdio を載せる: {d:?}");
        assert!(matches!(get("events").transport, Transport::Sse));
        // stdio: command・args・env を展開し、子の環境変数はアカウントの env と secret・定義の env・基本のものだけ
        let Transport::Stdio(local) = &get("local").transport else {
            panic!("stdio ではない")
        };
        assert!(
            local.command.ends_with("acme-bridge/0.6.0/bin/acme-local"),
            "{}",
            local.command
        );
        assert_eq!(local.args, vec!["--key", "VALUE"]);
        assert_eq!(local.env["ACME_MODE"], "test");
        assert_eq!(local.env["ACME_KEY"], "VALUE");
        assert_eq!(local.env["ACME_SECRET"], "SECRET-VALUE");
        assert!(local.env.contains_key("PATH") && local.env.contains_key("CLAUDE_PLUGIN_ROOT"));
        assert!(
            local
                .cwd
                .ends_with("claude/plugins/data/acme-bridge-inline")
        );
        assert!(!local.shared, "既定はセッションごと");
        assert!(
            !local.cwd_fixed,
            "定義に cwd が無ければ、セッションごとの子はエージェントの作業ディレクトリ"
        );
        let Transport::Stdio(pinned) = &get("pinned").transport else {
            panic!("stdio ではない")
        };
        assert!(
            pinned.cwd_fixed && pinned.cwd.ends_with("acme-bridge-inline/work"),
            "相対の cwd はデータの場所から"
        );
        assert!(get("local").unusable.is_none());
        assert!(!format!("{:?}", get("local")).contains("VALUE"));
        let missing = get("local-missing");
        assert!(missing.unusable.as_ref().unwrap().contains("NOPE"));
        assert!(matches!(&missing.transport, Transport::Stdio(x) if x.shared));
        // 指紋は展開する前の定義から（secret の値が変わっても別のサーバーにしない）
        account.env.insert("ACME_KEY".into(), "OTHER".into());
        let d2 = defs_with(&paths, &account, Level::A, &secret_of);
        assert_eq!(
            d2.iter()
                .find(|x| x.key.server == "local")
                .unwrap()
                .fingerprint,
            get("local").fingerprint
        );
        assert_eq!(get("wiki").headers["X-Key"], "VALUE");
        assert!(get("wiki").unusable.is_none());
        assert!(get("rooted").url.contains("acme-bridge/0.6.0"));
        assert!(get("missing").unusable.as_ref().unwrap().contains("NOPE"));
        // 同意の知らせを止める（mcp_quiet）: サーバーごと・plugin のすべて（*）
        assert!(d.iter().all(|x| !x.quiet), "既定は知らせる");
        account.mcp_quiet = vec!["acme-bridge/wiki".into()];
        let d3 = defs_with(&paths, &account, Level::A, &secret_of);
        let quiet: Vec<&str> = d3
            .iter()
            .filter(|x| x.quiet)
            .map(|x| x.key.server.as_str())
            .collect();
        assert_eq!(quiet, vec!["wiki"]);
        account.mcp_quiet = vec!["acme-bridge/*".into()];
        let d3 = defs_with(&paths, &account, Level::A, &secret_of);
        assert!(d3.iter().all(|x| x.quiet));
        // 知らせの入り切りだけなら、先へのつなぎ方は同じ（gateway はつなぎ直さない）
        assert!(d3.iter().zip(&d2).all(|(a, b)| a.same_upstream(b)));
        assert!(get("plain").unusable.as_ref().unwrap().contains("https"));
        assert!(
            !format!("{d:?}").contains("VALUE"),
            "見出しの値は Debug に出さない"
        );
        // レベルの低いアカウントには上のレベルの plugin のサーバーを載せない
        assert!(defs_with(&paths, &account, Level::B, &secret_of).is_empty());
    }
}

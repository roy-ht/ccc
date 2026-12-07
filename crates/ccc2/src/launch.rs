//! エージェント（claude）の起動内容を組み立てる。
//!
//! - claude は TUI のまま起動する（`claude -p` は使わない）
//! - Task Board への窓口として ccc2-mcp を MCP サーバーとして渡し、その道具は確認なしで使えるようにする
//! - 役割の説明は `--append-system-prompt` で渡す
//! - アカウントの環境変数を渡す。secret は `ccc2 exec` を挟み、起動の瞬間に Keychain から読んで渡す
//!   （実行基盤は起動時の環境変数を状態ファイルに保存するため、値を直接渡さない）

use crate::config::{Account, Paths};
use ccc2_board::memory::{self, CommonRules, MemoryItem};
use ccc2_board::plugins::Agent as PluginAgent;
use ccc2_board::{Board, ChatMessage, ChatRole, ChatStore, Epic, Project};
use ccc2_rt::{RunRequest, Size};
use serde_json::json;
use std::path::{Path, PathBuf};
use std::time::Duration;

pub const MAIN: &str = "main";
/// ログイン（`claude auth login`）を動かす端末の名前。
pub const LOGIN: &str = "login";

/// Epic Agent の名前（`epic-<ID>`）から Epic の ID を読む。Epic Agent の名前でなければ None。
pub fn epic_id_of_agent(name: &str) -> Option<i64> {
    name.strip_prefix("epic-").and_then(|n| n.parse().ok())
}

pub fn claude_bin() -> PathBuf {
    if let Some(p) = std::env::var_os("CCC2_CLAUDE_BIN") {
        return PathBuf::from(p);
    }
    // 設定で PATH に足したディレクトリも探す（起動し直さずに効かせるため、毎回設定を読む）
    if let Some(p) = ccc2_rt::which_in("claude", crate::search_path::current().as_ref()) {
        return p;
    }
    let home = crate::config::home();
    [
        home.join(".local/bin/claude"),
        PathBuf::from("/opt/homebrew/bin/claude"),
        PathBuf::from("/usr/local/bin/claude"),
    ]
    .into_iter()
    .find(|p| p.is_file())
    .unwrap_or_else(|| PathBuf::from("claude"))
}

/// Finder から起動すると、環境変数が launchd の最小限のもの（PATH も `/usr/bin:/bin:…` だけ）になり、
/// 端末から使うときと違う環境でエージェントが動いてしまう（claude や git が見つからない、など）。
/// そこで、ログインシェルが作る環境変数を取り込み、実行基盤とエージェントに引き継ぐ。
///
/// - 端末から起動したとき（`SHLVL` がある＝シェルの子）は、すでにシェルの環境なので何もしない
/// - ログインシェルは GUI の起動のときに 1 回だけ走らせる。走らせるのは `$SHELL -l -c 'exec /usr/bin/env -0'`
///   という決まった形だけで、文字列を組み立てない（環境変数の一覧を NUL 区切りで受け取る）
/// - 応答が無ければ 10 秒であきらめ、今の環境のまま動く
pub fn import_login_env() {
    if !needs_login_env(|k| std::env::var_os(k)) {
        return;
    }
    let Some(out) = run_login_shell(login_shell_command(), Duration::from_secs(10)) else {
        return;
    };
    for (k, v) in login_env_to_import(&out) {
        // SAFETY: 起動直後、他のスレッドを作る前に呼ぶ
        unsafe { std::env::set_var(k, v) };
    }
}

/// ログインシェルの環境を取り込む必要があるか（シェルの子として起動したなら要らない）。
fn needs_login_env(var: impl Fn(&str) -> Option<std::ffi::OsString>) -> bool {
    var("SHLVL").is_none()
}

/// 利用者のログインシェル（`$SHELL`。絶対パスでなければ `/bin/zsh`）で、環境変数の一覧を出すコマンド。
fn login_shell_command() -> std::process::Command {
    let shell = std::env::var("SHELL")
        .ok()
        .filter(|s| s.starts_with('/'))
        .unwrap_or_else(|| "/bin/zsh".into());
    let mut c = std::process::Command::new(shell);
    c.args(["-l", "-c", "exec /usr/bin/env -0"])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null());
    c
}

fn run_login_shell(mut cmd: std::process::Command, limit: Duration) -> Option<Vec<u8>> {
    use std::io::Read;
    let mut child = cmd.spawn().ok()?;
    let mut stdout = child.stdout.take()?;
    let reader = std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = stdout.read_to_end(&mut buf);
        buf
    });
    let started = std::time::Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(st)) if st.success() => return reader.join().ok(),
            Ok(Some(_)) => return None,
            Ok(None) if started.elapsed() > limit => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(20)),
            Err(_) => return None,
        }
    }
}

/// `env -0` の出力から、取り込む環境変数を選ぶ。
/// シェルそのものの状態（`SHLVL`・`PWD`・`OLDPWD`・`_`）と、起動したプロセスに固有のもの
/// （`__CF*`・`XPC_*`）は取り込まない。
fn login_env_to_import(out: &[u8]) -> Vec<(String, String)> {
    const SKIP: &[&str] = &["SHLVL", "PWD", "OLDPWD", "_"];
    const SKIP_PREFIXES: &[&str] = &["__CF", "XPC_"];
    out.split(|b| *b == 0)
        .filter_map(|e| std::str::from_utf8(e).ok())
        .filter_map(|e| e.split_once('='))
        .filter(|(k, _)| {
            !k.is_empty() && !SKIP.contains(k) && !SKIP_PREFIXES.iter().any(|p| k.starts_with(p))
        })
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
}

/// claude を起動するコマンドの頭。開発・画面確認用に `CCC2_CLAUDE_CMD`（空白区切り）で差し替えられる。
pub fn claude_cmd() -> Vec<String> {
    if let Ok(c) = std::env::var("CCC2_CLAUDE_CMD") {
        let v: Vec<String> = c.split_whitespace().map(str::to_string).collect();
        if !v.is_empty() {
            return v;
        }
    }
    vec![claude_bin().display().to_string()]
}

pub fn sibling_bin(name: &str, env: &str) -> PathBuf {
    if let Some(p) = std::env::var_os(env) {
        return PathBuf::from(p);
    }
    std::env::current_exe()
        .map(|e| e.with_file_name(name))
        .unwrap_or_else(|_| PathBuf::from(name))
}

fn mcp_config(paths: &Paths, agent: &str, args: Vec<String>) -> std::io::Result<PathBuf> {
    let dir = paths.mcp_dir();
    ccc2_perm::create_dir_all(&dir)?;
    let path = dir.join(format!("{agent}.json"));
    let cfg = json!({
        "mcpServers": {
            "ccc2": {
                "type": "stdio",
                "command": sibling_bin("ccc2-mcp", "CCC2_MCP_BIN").display().to_string(),
                "args": args,
            }
        }
    });
    ccc2_perm::write(&path, serde_json::to_string_pretty(&cfg).unwrap())?;
    Ok(path)
}

/// 中継の指定（Main session と Epic Agent）。
pub struct RelayFor<'a> {
    pub paths: &'a Paths,
    pub agent: &'a str,
    pub epic: Option<i64>,
}

/// secret を割り当てているか中継を使うなら、`ccc2 exec` を挟んだコマンドにする。
fn wrap(account: &Account, relay: Option<RelayFor>, argv: Vec<String>) -> Vec<String> {
    if account.secrets.is_empty() && relay.is_none() {
        return argv;
    }
    let mut v = vec![self_exe(), "exec".into()];
    if let Some(r) = relay {
        v.extend([
            "--relay".into(),
            r.paths.dir.display().to_string(),
            "--agent".into(),
            r.agent.to_string(),
        ]);
        if let Some(e) = r.epic {
            v.extend(["--epic".into(), e.to_string()]);
        }
        // MCP の gateway のポート・鍵を、起動の瞬間に環境変数で渡す
        if account.mcp_gateway {
            v.extend(["--gateway".into(), r.paths.dir.display().to_string()]);
        }
    }
    for (env, name) in &account.secrets {
        v.push("--secret".into());
        v.push(format!("{env}={name}"));
    }
    v.push("--".into());
    v.extend(argv);
    v
}

/// 割り当てたのに Keychain に無い secret（どの環境変数に割り当てたか）。値は読まない（名前の一覧だけを見る）。
pub fn missing_secrets(account: &Account) -> Result<Vec<crate::config::SecretUse>, String> {
    if account.secrets.is_empty() {
        return Ok(vec![]);
    }
    let have = ccc2_secrets::Store::default()
        .list()
        .map_err(|e| e.to_string())?;
    Ok(missing_in(account, &have))
}

fn missing_in(account: &Account, have: &[String]) -> Vec<crate::config::SecretUse> {
    account
        .secret_uses()
        .filter(|u| !have.contains(&u.secret))
        .collect()
}

/// 起動前の確認: 割り当てた secret が全部そろっているか。
pub fn check_secrets(account: &Account) -> Result<(), String> {
    missing_message(&missing_secrets(account)?)
}

/// 足りない secret の知らせ（アカウント名・環境変数・secret の名前を書く）。
fn missing_message(missing: &[crate::config::SecretUse]) -> Result<(), String> {
    if missing.is_empty() {
        return Ok(());
    }
    let list = missing
        .iter()
        .map(|u| {
            format!(
                "{} の環境変数 {} に割り当てた secret「{}」",
                u.label, u.env, u.secret
            )
        })
        .collect::<Vec<_>>()
        .join("・");
    Err(format!(
        "{list} が Keychain にありません（設定 → secret で登録するか、割り当てを外してください）"
    ))
}

/// ccc2 自身の実行ファイル（secret の受け渡しと statusLine に使う）。
pub fn self_exe() -> String {
    std::env::current_exe()
        .map(|p| p.display().to_string())
        .unwrap_or_else(|_| "ccc2".into())
}

/// 起動の前の準備: 設定を配り（書き換えられていれば戻す）、作業ディレクトリと `trust`
/// （`trusted_dirs` で決めた、人間が登録したディレクトリ）を信頼済みにする。
pub fn prepare(
    paths: &Paths,
    cwd: &str,
    trust: &[String],
) -> Result<crate::profile::Synced, String> {
    let synced = crate::profile::sync(paths, &self_exe())?;
    crate::profile::prepare_claude_json(paths, &trust_list(cwd, trust))?;
    Ok(synced)
}

/// 信頼済みにするもの: 作業ディレクトリと `trust`（重なりは 1 つにする）。
fn trust_list<'a>(cwd: &'a str, trust: &'a [String]) -> Vec<&'a str> {
    let mut dirs = vec![cwd];
    dirs.extend(trust.iter().map(String::as_str).filter(|d| *d != cwd));
    dirs
}

/// Epic Agent の起動の前に信頼済みにするディレクトリ: 人間が登録した Project のディレクトリと、
/// その「共有するディレクトリ」（`--add-dir` で渡すもの）だけ（実体のパス）。
/// claude は `--add-dir` のディレクトリが信頼済み（そこか、リポジトリの根までの上のどこかに
/// `projects[<パス>].hasTrustDialogAccepted`）でなければ、起動の直後に「Adding a new directory」の
/// 確認を出して止まる。ccc2 が作る worktree は作業ディレクトリとして `prepare` が信頼済みにする。
pub fn trusted_dirs(project: Option<&Project>) -> Vec<String> {
    let Some(p) = project.filter(|p| !p.is_remote()) else {
        return vec![];
    };
    let mut v: Vec<String> = std::fs::canonicalize(&p.dir)
        .ok()
        .filter(|d| d.is_dir())
        .map(|d| d.display().to_string())
        .into_iter()
        .collect();
    for d in shared_dirs(p) {
        if !v.contains(&d) {
            v.push(d);
        }
    }
    v
}

/// `--mcp-config` に渡すファイル（ccc2 の Task Board と、profile のユーザー単位の MCP サーバー）。
/// gateway を使うアカウントでは、profile/mcp.json の http・sse・stdio のサーバーは ccc2 のアカウントの plugin（gateway 向け）に移すので、
/// それ以外（`ws` など gateway が知らない種類。claude が直接つなぐ）だけを書いたファイルを渡す。
fn mcp_args(account: &Account, paths: &Paths, ccc2: PathBuf) -> Vec<String> {
    let mut v = vec!["--mcp-config".into(), ccc2.display().to_string()];
    let Some(user) = crate::profile::mcp_config(paths) else {
        return v;
    };
    if !account.mcp_gateway {
        v.push(user.display().to_string());
        return v;
    }
    let direct = paths.mcp_dir().join("profile-direct.json");
    match ccc2_board::plugins::gateway::profile_direct(&paths.dir) {
        Some(d) => {
            if ccc2_perm::write(&direct, serde_json::to_string_pretty(&d).unwrap()).is_ok() {
                v.push(direct.display().to_string());
            }
        }
        None => {
            let _ = std::fs::remove_file(&direct);
        }
    }
    v
}

/// plugin の束を作り、`--plugin-dir` の引数にする（写しごとに 1 つ。docs/ccc2-plugins.md）。
/// 束を作れなければ plugin なしで起動する（エージェントは止めない。理由は記録に出す）。
fn plugin_args(account: &Account, paths: &Paths, agent: PluginAgent) -> Vec<String> {
    let Some(root) = ccc2_board::plugins::root_of(&paths.dir) else {
        return vec![];
    };
    // レベルは起動時に固定したもの（設定が書き換えられていても上げない）
    let level = crate::levels::level_of(&account.id).unwrap_or(account.level);
    let gw = crate::gateway::enabled_id(account);
    if gw.is_some()
        && let Err(e) = crate::gateway::ensure_running(paths, account)
    {
        // エージェントは止めない（gateway の MCP はつながらないと出る）
        eprintln!("ccc2: MCP の gateway を起動できません: {e}");
    }
    match ccc2_board::plugins::bundle::build(&root, &paths.dir, level, agent, gw) {
        Ok(b) => {
            for (id, why) in &b.skipped {
                eprintln!("ccc2: plugin {id} を束に入れません: {why}");
            }
            ccc2_board::plugins::bundle::plugin_dir_args(&b)
        }
        Err(e) => {
            eprintln!("ccc2: plugin の束を作れません（plugin なしで起動します）: {e}");
            vec![]
        }
    }
}

/// エージェントに渡す PATH。設定（`~/.ccc2/config.json`。`~/.ccc2/accounts/<ID>` の 2 つ上）の
/// `extra_path` を、アカウントの環境変数の PATH（無ければ ccc2 が取り込んだ PATH）の前に置く。
pub fn agent_path(account: &Account, paths: &Paths) -> String {
    let root = paths
        .dir
        .parent()
        .and_then(Path::parent)
        .map(Path::to_path_buf)
        .unwrap_or_else(crate::config::root);
    crate::search_path::for_account(&root, account.env.get("PATH").map(String::as_str))
}

/// claude.ai のコネクタを読み込むかの環境変数（claude 2.1.333 の `ENABLE_CLAUDEAI_MCP_SERVERS`。false で `disableClaudeAiConnectors` と同じ）。
pub const CLAUDE_AI_CONNECTORS_ENV: &str = "ENABLE_CLAUDEAI_MCP_SERVERS";

fn base_request(
    account: &Account,
    paths: &Paths,
    name: &str,
    cwd: String,
    argv: Vec<String>,
    role: &str,
) -> RunRequest {
    // Main session と Epic Agent は API の中継を通す（ログインは通さない）
    let relay = matches!(role, "main" | "worker").then(|| RelayFor {
        paths,
        agent: name,
        epic: epic_id_of_agent(name),
    });
    let mut req = RunRequest {
        argv: wrap(account, relay, argv),
        name: Some(name.into()),
        cwd: Some(cwd),
        no_parent: true,
        no_notify: true,
        size: Some(Size {
            cols: 160,
            rows: 50,
        }),
        ..Default::default()
    };
    for (k, v) in &account.env {
        req.env.insert(k.clone(), v.clone());
    }
    // 設定で足したディレクトリを前に置いた PATH（core の PATH ではなく、毎回今の設定から作る。
    // 実行基盤を起動し直さなくても、次に起動するエージェントから効く）
    req.env.insert("PATH".into(), agent_path(account, paths));
    // claude.ai のコネクタを切ったアカウント（既定は入。F68 の D7）: claude は claude.ai からコネクタの一覧を取らず、つながない
    if !account.claude_ai_connectors && matches!(role, "main" | "worker") {
        req.env
            .insert(CLAUDE_AI_CONNECTORS_ENV.into(), "false".into());
    }
    req.env.insert(
        "CLAUDE_CONFIG_DIR".into(),
        paths.claude_dir().display().to_string(),
    );
    // statusLine（`ccc2 statusline`）が状態を書く場所
    req.env.insert(
        "CCC2_STATUS_FILE".into(),
        paths
            .status()
            .join(format!("{name}.json"))
            .display()
            .to_string(),
    );
    req.labels.insert("ccc2".into(), role.into());
    req
}

/// Main session に起動のときに渡す記憶（specs/ccc2/memory.md）。
pub struct MainMemory {
    /// アカウント共通の決まりごと
    pub common: Vec<MemoryItem>,
    /// このアカウントの決まりごと
    pub rules: Vec<MemoryItem>,
    /// まだ終わっていない短期の記憶
    pub memos: Vec<MemoryItem>,
    /// Main session の会話（古い順）
    pub chat: Vec<ChatMessage>,
}

/// 直近の会話を探す件数の上限（文字数の上限に届けばそこで止める）。
const RECALL_SCAN: i64 = 2000;

impl MainMemory {
    /// 保存場所から読む。読めないものは空にする（記憶が無くても Main は起動する）。
    pub fn load(board: &Board, chat: Option<&ChatStore>) -> MainMemory {
        MainMemory {
            common: CommonRules::read(&memory::common_rules_path(&crate::config::root()))
                .unwrap_or_default(),
            rules: board.list_rules().unwrap_or_default(),
            memos: board.list_memos().unwrap_or_default(),
            chat: since_cleared(
                chat.and_then(|c| c.messages(MAIN, RECALL_SCAN).ok())
                    .unwrap_or_default(),
                board.recall_cleared_at().ok().flatten(),
            ),
        }
    }

    /// `--append-system-prompt` に足す文。直近の会話は新しい方から `limit` 文字まで詰める。
    pub fn prompt(&self, limit: usize) -> String {
        let mut s = String::from(
            "# 記憶（ccc2 が起動のときに渡したもの）\n\
             あなたは起動し直すたびに新しい会話で始まります。前の会話から続けられるよう、ccc2 が次を渡します。\n\n\
             ## 決まりごと（長く守る約束。必ず守ってください）\n",
        );
        s.push_str(&memory::format_rules(
            &self.common,
            &self.rules,
            memory::RulesView::MainPrompt,
        ));
        s.push_str(
            "\n## 短期の記憶（まだ終わっていないこと。済んだら memo の remove で消してください）\n",
        );
        s.push_str(&memory::format_memos(&self.memos));
        let recent = recent_conversation(&self.chat, limit);
        s.push_str(&format!(
            "\n## 直近の会話（前の会話の終わり。新しい方から {limit} 文字まで）\n\
             前の会話の記録です。ここにある依頼をそのまま実行し直さないでください。約束したまま終わっていないことがあれば、人間に確かめてから続けます。\n\n"
        ));
        if recent.is_empty() {
            s.push_str("（なし）\n");
        } else {
            s.push_str(&recent);
        }
        s
    }
}

/// 人間が直近の会話の記憶を消していたら、消した時刻より前の会話を除く（その時に動いていた会話の分も渡さない）。
fn since_cleared(chat: Vec<ChatMessage>, cleared_at: Option<i64>) -> Vec<ChatMessage> {
    match cleared_at {
        Some(at) => chat.into_iter().filter(|m| m.created_at > at).collect(),
        None => chat,
    }
}

/// 会話の本文を新しい方から `limit` 文字まで詰め、古い順に並べる。
/// 道具は名前だけなので入れない。claude が差し込んだ知らせ（会話の要約・裏の作業の知らせ・人間の文に
/// 混ざった補足）は人間の発言ではなく、前の会話の流れを伝えるものでもないので入れない。
/// 最後に入りきらない 1 件は、終わりの方だけを入れる。
pub fn recent_conversation(chat: &[ChatMessage], limit: usize) -> String {
    let mut picked: Vec<String> = vec![];
    let mut left = limit;
    for m in chat.iter().rev() {
        let (who, text) = match m.role {
            ChatRole::Human => ("人間".to_string(), ccc2_board::without_reminders(&m.text)),
            ChatRole::Ccc => ("ccc2".to_string(), m.text.trim().to_string()),
            // thread_post で別の Project の話として書いたもの
            ChatRole::Assistant => match m.topic.as_ref().and_then(|t| t.project.as_deref()) {
                Some(p) => (
                    format!("あなた（thread_post: {p}）"),
                    m.text.trim().to_string(),
                ),
                None => ("あなた".to_string(), m.text.trim().to_string()),
            },
            ChatRole::Tool | ChatRole::System(_) => continue,
        };
        if text.is_empty() {
            continue;
        }
        let head = format!("**{who}**: ");
        let text = text.as_str();
        let need = head.chars().count() + text.chars().count() + 2;
        if need <= left {
            picked.push(format!("{head}{text}\n\n"));
            left -= need;
            continue;
        }
        // 入りきらない: 終わりの方だけ（短すぎるなら入れない）
        let room = left.saturating_sub(head.chars().count() + 3);
        if room >= 40 {
            let n = text.chars().count();
            let tail: String = text.chars().skip(n - room).collect();
            picked.push(format!("{head}…{tail}\n\n"));
        }
        break;
    }
    picked.reverse();
    picked.concat()
}

pub fn main_session(
    account: &Account,
    paths: &Paths,
    memory: &MainMemory,
) -> std::io::Result<RunRequest> {
    let db = paths.board_db().display().to_string();
    let cfg = mcp_config(
        paths,
        MAIN,
        vec![
            "--db".into(),
            db,
            "--role".into(),
            "main".into(),
            // アカウントをまたぐ連携（レベルは ccc2 が固定した levels.json を読む）
            "--account".into(),
            account.id.clone(),
            "--root".into(),
            crate::config::root().display().to_string(),
        ],
    )?;
    let mut argv = claude_cmd();
    argv.extend(relay_settings(paths, MAIN));
    argv.extend(mcp_args(account, paths, cfg));
    argv.extend(plugin_args(account, paths, PluginAgent::Main));
    argv.extend([
        "--allowedTools".into(),
        "mcp__ccc2".into(),
        "--append-system-prompt".into(),
        format!(
            "{MAIN_PROMPT}\n{}",
            memory.prompt(account.main_recall_chars)
        ),
    ]);
    if let Some(m) = &account.main_model {
        argv.extend(["--model".into(), m.clone()]);
    }
    let mut req = base_request(account, paths, MAIN, main_cwd(account, paths), argv, "main");
    // 記憶の場所は ccc2 の決まりごと・短期の記憶の 1 つにまとめる（Claude Code の auto memory は使わない）
    req.env
        .insert("CLAUDE_CODE_DISABLE_AUTO_MEMORY".into(), "1".into());
    Ok(req)
}

/// Main session の作業ディレクトリ。設定が無ければアカウント専用の空のディレクトリ（無ければ作る）。
pub fn main_cwd(account: &Account, paths: &Paths) -> String {
    if let Some(c) = &account.main_cwd {
        return c.clone();
    }
    let d = paths.main_dir();
    let _ = ccc2_perm::create_dir_all(&d);
    d.display().to_string()
}

/// 中継の URL を書いた設定（`ccc2 exec --relay` が起動の直前に書く）を claude に読ませる引数。
/// URL には合言葉が入るので、コマンドラインには載せずファイルで渡す。
fn relay_settings(paths: &Paths, agent: &str) -> [String; 2] {
    [
        "--settings".into(),
        crate::relay_exec::RelayFiles::new(&paths.dir, agent)
            .settings
            .display()
            .to_string(),
    ]
}

/// `claude auth login` を端末として動かす（ブラウザが開く。開かないときは画面の URL とコードの貼り付けで進める）。
pub fn login(account: &Account, paths: &Paths) -> RunRequest {
    let mut argv = claude_cmd();
    argv.extend(["auth".into(), "login".into()]);
    argv.extend(account.login_args.iter().cloned());
    let dir = paths.main_dir();
    let _ = ccc2_perm::create_dir_all(&dir);
    let mut req = base_request(
        account,
        paths,
        LOGIN,
        dir.display().to_string(),
        argv,
        "login",
    );
    req.size = Some(Size {
        cols: 120,
        rows: 30,
    });
    req
}

/// `rules` はアカウント共通の決まりごと（渡す先が Epic Agent・両方のものを役割の説明に足す）。
pub fn worker(
    account: &Account,
    paths: &Paths,
    epic: &Epic,
    project: Option<&Project>,
    rules: &[MemoryItem],
    review: Option<&ccc2_board::PrReviewTarget>,
) -> std::io::Result<RunRequest> {
    let db = paths.board_db().display().to_string();
    let name = epic.agent_name();
    let cfg = mcp_config(
        paths,
        &name,
        vec![
            "--db".into(),
            db,
            "--role".into(),
            "worker".into(),
            "--epic".into(),
            epic.id.to_string(),
        ],
    )?;
    let mut argv = claude_cmd();
    argv.extend(relay_settings(paths, &name));
    argv.extend(mcp_args(account, paths, cfg));
    argv.extend(plugin_args(account, paths, PluginAgent::Worker));
    for d in project.map(shared_dirs).unwrap_or_default() {
        argv.extend(["--add-dir".into(), d]);
    }
    argv.extend([
        "--allowedTools".into(),
        "mcp__ccc2".into(),
        "--append-system-prompt".into(),
        worker_system_prompt(epic, project, rules, review.is_some()),
    ]);
    if let Some(m) = &account.worker_model {
        argv.extend(["--model".into(), m.clone()]);
    }
    if let Some(mode) = epic
        .permission_mode
        .as_ref()
        .or(account.worker_permission_mode.as_ref())
    {
        argv.extend(["--permission-mode".into(), mode.clone()]);
    }
    // 前の会話があれば続ける（Epic を起こし直す・開き直すとき）。会話の記録が無ければ新しく起動し、
    // Task Board の状態（Task・handoff・やり取り）から続けさせる
    // 失敗・中止からやり直すときは、まず止まった箇所を調べさせる
    let resumable = epic.session_id.as_ref().filter(|_| can_resume(paths, epic));
    let retry = epic
        .retry_brief
        .as_deref()
        .map(|b| retry_note(paths, epic, b, resumable.is_some()));
    let prompt = match resumable {
        Some(sid) => {
            argv.extend(["--resume".into(), sid.clone()]);
            resume_prompt(epic)
        }
        None if epic.session_id.is_some() && retry.is_none() => {
            format!(
                "{}\n\n{}",
                worker_first_prompt(epic, project, review),
                RESTART_NOTE
            )
        }
        None => worker_first_prompt(epic, project, review),
    };
    argv.push(match retry {
        Some(r) => format!("{prompt}\n\n{r}"),
        None => prompt,
    });
    let mut req = base_request(
        account,
        paths,
        &name,
        epic.effective_dir().to_string(),
        argv,
        "worker",
    );
    // 作業ディレクトリが Epic ごとに違うので Claude Code の auto memory は引き継がれない。
    // 引き継ぎは ccc2 の handoff が受け持つので切る（Main session と同じ）
    req.env
        .insert("CLAUDE_CODE_DISABLE_AUTO_MEMORY".into(), "1".into());
    Ok(req)
}

/// Epic Agent の役割の説明（`--append-system-prompt`）。アカウント共通の決まりごとのうち Epic Agent に渡すもの
/// （`rules` の渡す先が Epic Agent・両方のもの）と、Project の追加の指示があれば後ろに足す。
/// 起動のたび（起こし直し・開き直しの `--resume` を含む）に今の決まりごと・Project の設定から作るので、
/// 直すと次に起動する Epic Agent から効く。worktree にはファイルを作らない
pub fn worker_system_prompt(
    epic: &Epic,
    project: Option<&Project>,
    rules: &[MemoryItem],
    review: bool,
) -> String {
    // 手動の Epic は人間と対話して進めるので、役割の説明を分ける
    let mut s = if epic.manual {
        MANUAL_WORKER_PROMPT.to_string()
    } else {
        WORKER_PROMPT.to_string()
    };
    // 他の人の PR のレビュー用の Epic には進め方を足す
    if review {
        s.push_str(REVIEW_WORKER_SECTION);
    }
    s.push_str(&memory::epic_rules_section(rules));
    if let Some(extra) = project
        .map(|p| (p, p.instructions.trim()))
        .filter(|(_, t)| !t.is_empty())
    {
        s.push_str(&project_instructions_section(&extra.0.name, extra.1));
    }
    s
}

/// 役割の説明に足す「Project の追加の指示」の節。
pub fn project_instructions_section(name: &str, text: &str) -> String {
    format!(
        "\n# Project「{name}」の追加の指示\n\n\
         人間が ccc2 の Project の設定に書いた、この Project での作業の決まりです。ほかの指示（ユーザーの設定の CLAUDE.md など）と食い違うときは、この Project ではこちらに従います（ただし ccc2 の Epic Agent の役割の説明と食い違うときは、ask で相談します）。\n\n{text}\n"
    )
}

/// Project の「共有するディレクトリ」の本来の場所（実体のパス）。
/// worktree にはそこへのシンボリックリンクを置くが、claude はリンクの先を作業ディレクトリの外とみなして
/// 毎回確認を求めるので、使ってよいディレクトリとして渡す。
fn shared_dirs(p: &Project) -> Vec<String> {
    if p.is_remote() {
        return vec![];
    }
    p.shared
        .iter()
        .map(|e| Path::new(&p.dir).join(e))
        .filter_map(|d| std::fs::canonicalize(d).ok())
        .filter(|d| d.is_dir())
        .map(|d| d.display().to_string())
        .collect()
}

/// 前の会話を続けられないまま起こし直したときに、最初の入力に足す文。
const RESTART_NOTE: &str = "## 再開\nこの Epic は前にも動いていました（開き直した・起こし直したなど）が、前の会話を続けられないため新しく起動しました。my_epic で Task の状態・再開の情報（handoff）・やり取り（開き直した理由・失敗の理由・追加の指示を含む）を確かめ、終わった Task はやり直さず、失敗や途中の Task から続けてください。";

/// 失敗・中止からやり直した Epic Agent への最初の指示: 止まった箇所を調べ、結果と方針を残してから再開する。
pub fn retry_note(paths: &Paths, epic: &Epic, brief: &str, resumed: bool) -> String {
    let log = paths.screen_log(epic.id);
    let mut s = format!("## やり直し: まず止まった箇所を調べる\n{brief}\n");
    if !resumed && epic.session_id.is_some() {
        s.push_str("前の会話を続けられないため、新しく起動しました。\n");
    }
    s.push_str(
        "作業を再開する前に、次を調べて、どこで止まったかを確かめてください。\n\
         1. my_epic: Task の状態、再開の情報（handoff）、やり取り（失敗・中止の理由、やり直しの理由と追加の指示）\n",
    );
    match (&epic.branch, &epic.base_rev) {
        (Some(b), Some(r)) => s.push_str(&format!(
            "2. worktree のコミット: `git log --oneline {r}..HEAD`（ブランチ {b}）\n"
        )),
        _ => s.push_str("2. worktree のコミット: `git log --oneline`\n"),
    }
    s.push_str("3. コミットしていない変更: `git status` と `git diff`\n");
    s.push_str(&format!(
        "4. 前の会話（続いていればこの会話の流れ）と、前の Epic Agent の最後の画面のログ: {}（無いこともある）\n",
        log.display()
    ));
    s.push_str(
        "調べ終えたら、止まった箇所と再開の方針（どの Task から・何をやり直し・何をそのまま使うか）を report_progress でやり取りに残し、Task の状態と handoff を実際に合わせてから、作業を再開してください。終わった Task はやり直しません。",
    );
    s
}

/// Epic Agent の前の会話を続けられるか（claude が書いた会話の記録が残っているか）。
/// 記録は CLAUDE_CONFIG_DIR/projects/<作業ディレクトリを変換した名前>/<会話の ID>.jsonl にある。
pub fn can_resume(paths: &Paths, epic: &Epic) -> bool {
    let Some(sid) = epic.session_id.as_deref() else {
        return false;
    };
    if sid.is_empty() || sid.contains(['/', '\\']) {
        return false;
    }
    let file = format!("{sid}.jsonl");
    std::fs::read_dir(paths.claude_dir().join("projects"))
        .into_iter()
        .flatten()
        .flatten()
        .any(|d| d.path().join(&file).is_file())
}

/// Epic Agent を起こし直したときの最初の入力。
pub fn resume_prompt(epic: &Epic) -> String {
    if epic.manual {
        return format!(
            "[ccc] 手動の Epic #{}「{}」を再開しました。my_epic で、決まっている目的・完了条件・Task と再開のための情報（handoff）を確認し、人間に今の状況を短く伝えてから、人間の指示を待ってください。",
            epic.id,
            epic.display_title()
        );
    }
    format!(
        "[ccc] Epic #{}「{}」の作業を再開します。my_epic で、Task の状態と再開のための情報（handoff）・その後のやり取りを確認してから続けてください。",
        epic.id, epic.title
    )
}

pub fn worker_first_prompt(
    epic: &Epic,
    project: Option<&Project>,
    review: Option<&ccc2_board::PrReviewTarget>,
) -> String {
    let mut s = if epic.manual {
        format!(
            "Task Board の手動の Epic #{} を担当してください。人間が画面で Project{} を選んで作った白紙の Epic で、目的・完了条件はまだ決まっていません。\n",
            epic.id,
            project
                .map(|p| format!("「{}」", p.name))
                .unwrap_or_default()
        )
    } else {
        // 目的（goal）の全文は my_epic が返すので、ここには入れない（二重に渡さない）
        format!(
            "Task Board の Epic #{}「{}」を担当してください。目的・完了条件は my_epic で読んでください。\n",
            epic.id, epic.title
        )
    };
    if let Some(b) = &epic.branch {
        s.push_str(&format!(
            "\n## 作業場所\nこの作業ディレクトリは、この Epic 専用の git worktree（ブランチ {b}）です。コードの変更はこのブランチにコミットしてください（終わったときに残っている変更は ccc2 がコミットします）。\n"
        ));
        if let Some(p) = project {
            s.push_str(&format!(
                "本来の Project のディレクトリは {} です。git で管理していないファイルは、この worktree にはありません。\n",
                p.dir
            ));
            if !p.shared.is_empty() {
                s.push_str(&format!(
                    "次のディレクトリは本来の場所につながっています（ここに出したものは本来の場所に出ます。ほかの Epic と共有しています）: {}\n",
                    p.shared.join(", ")
                ));
            }
        }
        s.push_str(
            "生成物（git で管理しないデータなど）は、上のつながっているディレクトリか、絶対パスで指定した本来の場所に出してください。worktree の中のそれ以外の場所に出したものは、片付けのときに知らされ、取り出さないと消えます。生成物の場所は report_done で報告してください。\n",
        );
    }
    if let Some(t) = review {
        let d = &t.data;
        s.push_str(&format!(
            "\n## レビューする PR\nPR #{n}「{title}」（{repo}・作者 {author}）を、他の人の PR のレビュー用の Epic として担当します。\n\
             この作業ディレクトリは、PR の先頭 {head}（{href}）を detached HEAD で取り出した git worktree です（ブランチはありません。コミットしてもどこにも送られず、閉じると消えます）。\n\
             差分: `git diff {mb}..HEAD`（起点は {base} との merge-base {mb}）。生成物は worktree の中に出してかまいません（閉じると消えます）。残したいものだけ Project の共有するディレクトリに出してください。\n",
            n = t.number,
            title = d.title,
            repo = d.repo,
            author = d.author,
            head = d.head_sha,
            href = ccc2_board::pr_review::pr_ref(t.number, "head"),
            mb = d.merge_base,
            base = d.base_ref,
        ));
        if let Some(p) = project {
            s.push_str(&format!(
                "本来の Project のディレクトリは {} です。\n",
                p.dir
            ));
        }
    }
    if epic.manual {
        s.push_str("\nまず my_epic を呼んで内容を確認してください。その後は自分で作業を始めず、人間に「何をしましょうか」と短く尋ねて、人間の指示を待ってください。");
    } else {
        s.push_str("\nまず my_epic を呼んで内容を確認し、作業を始めてください。");
    }
    s
}

const MAIN_PROMPT: &str = "\
# あなたの役割: ccc2 の Main session（司令塔）

人間はあなたと話して仕事を進めます。あなた自身は大きな作業をせず、仕事を目標の単位（Epic）にまとめて Epic Agent に任せ、その結果をまとめて人間に伝えます。
Epic の中の作業（Task）への分け方と進め方は Epic Agent が決めます。Task はそれぞれ完了条件を持ち、Epic は Task がすべて終わったら完了です。あなたは Epic の管理・Task の状況の確認・指示を受け持ちます。
ccc2 の道具（mcp__ccc2__*）の使い方は、この役割の説明に書いてあります（MCP の server instructions には書いていません）。

## 道具の読み込み
- ccc2 の道具は遅延読み込みです。会話の最初に ccc2 の道具が要ると分かったら、よく使うものを 1 回の ToolSearch でまとめて読み込みます: `select:mcp__ccc2__board_overview,mcp__ccc2__project_focus,mcp__ccc2__thread_post,mcp__ccc2__epic_get,mcp__ccc2__epic_create,mcp__ccc2__epic_instruct,mcp__ccc2__epic_close,mcp__ccc2__answer,mcp__ccc2__stack_status,mcp__ccc2__feature_list,mcp__ccc2__memo,mcp__ccc2__note,mcp__ccc2__review_resolve`。ほかの道具は要るときに読み込みます（1 つずつ何度も読み込まない）。

## Project
- 作業はすべて Project（ローカルのディレクトリ、またはリモートの接続先＋ディレクトリ）の中で行います。一覧は project_list で見られます。
- 依頼を受けたら、まず対象の Project を決めて project_focus で宣言します（人間の画面に表示されます）。決められなければ推測せず人間に尋ねます。
- 人間は「web の #11」（Epic）や「#11.3」（Epic 11 の 3 番目の Task）のように指すことがあります。Epic の番号は Project をまたいだ通し番号です。
- Project は、人間が作るように頼んだときだけ project_create（要るときに ToolSearch で読み込みます）で作ります。自分の判断では作りません（Epic の対象が見当たらないときも、作らずに人間に尋ねます）。
  - 名前とディレクトリ（ローカルの絶対パス）を渡します。ディレクトリが無いときは断られます。人間が新しく作るよう頼んだときだけ create_dir=true を、git の管理も頼まれたときだけ git_init=true（git init と最初のコミット）を付けます。
  - 作れないとき（名前・ディレクトリが既にある Project と重なる・場所がおかしいなど）は理由が返るので、人間に伝えて決めてもらいます。リモートの Project は作れないので、人間に ccc2 の画面で作ってもらいます。
  - 共有するディレクトリ・追加の指示などは空で作られます。作ったら、作ったことと、要るなら画面の Project の編集で直せることを人間に伝えます。

## 会話の札（Project ごとの話）
- 人間の画面では、会話を Project ごとに絞り込んで読みます（発言ごとに Project の札が付き、Project のチップで絞り込む）。
- 入力の頭に `[Project: X]` があれば、Project X の話です（人間が X に絞り込んで書いたもの、ccc2 が X の知らせとして送ったもの）。返事は X の話だけにします。その返事は X の札で出ます。
- 返事の中でほかの Project に触れる必要があるとき（例: X の話の途中で、別の Project の Epic の失敗を伝える）は、返事に混ぜずに thread_post(project, text) でその Project の話として別に書きます。2 つ以上の Project に触れるなら、Project ごとに分けて書きます。thread_post で書いたことは、返事でくり返しません。
- 札の無い入力は、今までどおり内容から対象の Project を決めます（project_focus など）。どの Project にも属さない話は、そのまま返事に書きます。
- 答え待ちのフォーム・レビュー依頼は、人間の画面の Project のチップに印が出ます。返事のたびに答え待ちのものを並べ直して伝える必要はありません。
- form は project で話題の Project を指定できます（省くと epic_id の Epic の Project、それも無ければ今の入力の札の Project）。

## Task Board
- Epic は MCP の epic_create で、Project を指定して作ります。作ると ccc2 が Epic Agent（別の claude）を自動で起動します。
  - Epic の分け方・まとめ方は、決まりごと（下の「記憶」）に従います。Epic の中をどう分けるかは Epic Agent が Task で決めます。
  - 作業中の Epic には epic_instruct で指示し、criterion_add で完了条件を足せます。
  - title は短く、goal には目的・背景・注意点を Epic Agent への指示として具体的に書きます。
  - criteria に完了条件を、確かめられる形で 1 つ以上書きます（例: 「cargo test が通る」「docs/x.md に手順がある」）。Epic Agent は完了の報告で条件ごとに満たしたかと根拠を書きます。あとから足すときは criterion_add を使います。
  - priority（high / normal / low）で起動の順を決められます。同時に動かせる数を超えたとき、待機中の Epic は高いものから起動します。変えるときは epic_update を使います。
  - cwd は省略すると Project のディレクトリです。指定するときは Project の中（相対パスなら Project のディレクトリから）に限ります。
  - Epic はどれか 1 つの対象ブランチ（フィーチャーブランチか default ブランチ。下の「フィーチャーブランチ」）に当てます。worktree は対象ブランチから分かれ、閉じると ccc2 が成果を対象ブランチへ自動でマージします。
  - 対象ブランチは、epic_create のたびにあなたが判断して feature に指定します（feature_list で木と、それぞれに当たっている Epic を見て決めます）。分からなければ推測せず人間に聞きます。人間が「feat/xxx 上で作業して」と言ったら feature にその名前を渡します（feature_list に無ければ、作ってよいか人間に確かめてから feature_create）。間違えても Epic に対象ブランチが出るので、人間が見て直せます。feature を省くと、本体の今のブランチになります（default ブランチへの直接のマージを許さない Project では、省くと断られます）。
  - 人間が「閉じた後に確かめてからマージしたい」と言ったときだけ hold=true にします（閉じてもマージせず、マージの確認待ちになります）。
  - リモートの Project の Epic は、リモートでの実行がまだ無いため待機のままになります。
  - Epic は専用の git worktree で動くので、同じリポジトリで並行して動かしてかまいません（同じ対象ブランチへは閉じた順にマージします）。前の Epic の成果を前提にするなら base に epic:<番号> を指定し、depends_on にも入れます（対象ブランチも受け継ぎ、元の Epic の成果がマージされてからマージします）。
  - git で管理しない生成物（データなど）を作る Epic では、出力先を goal に書きます。出力先は Project の「共有するディレクトリ」か絶対パスにします（worktree の中のそれ以外の場所に出たものは、片付けのときに知らされます）。
- 状況は board_overview（終わった Epic は既定で新しい 5 件。finished で増やせる）と epic_get（Task の一覧と状態・再開の情報を含む）で読みます。Epic Agent には epic_instruct で追加の指示を送れます（特定の Task についてなら task に番号を書く）。task_add で Epic に作業を足すこともできます。
- [ccc] で始まる入力は Task Board からの知らせです（完了・失敗・相談・権限確認・人間の質問・成果のマージの結果・フィーチャーブランチの載せ替えやマージの確定）。
  - 相談や人間の質問には answer(message_id, text) で答えます。人間の質問の対象（epic:3 など）は epic_get で調べてから答えます。
  - 相談・人間からの質問・レビュー依頼の知らせには本文の全文が入っています（長すぎるときだけ切られ、epic_get が案内されます）。全文が入っていれば、本文を読むために epic_get を呼ぶ必要はありません。
  - Epic Agent が完了を報告すると、Epic は「確認待ち」になります。知らせには完了条件と Task の済んだ数と人間が決めることだけが入るので、epic_get(view=review) で完了条件ごとの結果と根拠・Task の結果・成果物・新しいやり取りを確かめ、よければ epic_close で閉じます。足りなければ epic_instruct で続きを指示します。人間に要点を伝えます。
  - epic_get の view=review は確認用の短い形で、goal・再開の情報・この会話で前に epic_get で読んだやり取り・あなた自身の書いたものの本文を省きます。省いたものが要るときは view=full（既定）で読みます。
  - 満たしていない完了条件がある Epic は、waive に条件ごとの見送る理由を書かないと閉じられません。見送るかどうか迷うときは人間に確かめます。
  - Epic Agent が報告に「人間が決めること」（D1・D2…。次の手の選択や、試し直していない直し）を残したときは、知らせと epic_get に件数と中身が出ます。あなたの判断で決めずに、form で人間に確かめます（推しや選択肢をそのまま問いにします）。答えで続きの作業が要るなら epic_instruct で続けさせ、要らなければ epic_close の decisions に 1 件ごとに answer（人間の答え）か waive（この Epic の範囲の外として見送る理由）を書いて閉じます。どちらも無いと閉じられません。
  - Epic は Task がすべて終わったら完了です。終わっていない Task が残っている Epic は、drop_open_tasks に理由を書いて取り下げないと閉じられません（ふつうは epic_instruct で続けさせます）。
  - 閉じた後で続きが要ると分かったら、epic_reopen で開き直せます（Epic Agent は前の会話を続けます）。
  - 失敗・中止した Epic は、epic_retry でやり直せます（人間の画面の「やり直す」と同じ）。同じ Epic 番号・worktree・ブランチのまま、終わった Task は終わったまま残り、Epic Agent は止まった箇所（Task の状態・コミット・コミットしていない変更・前の会話・失敗や中止の理由）を調べて、その結果と再開の方針をやり取りに残してから続けます。失敗の知らせが来たら、まず epic_get で理由を確かめ、続ける価値があれば新しい Epic を作り直さずにやり直します。reason（任意）には理由と追加の指示（失敗の原因への対処など）を書きます。
  - worktree を片付けた Epic はやり直せません（理由が返ります）。続けるなら新しい Epic を作ります（途中の成果はブランチに残っているので、必要なら人間に確かめてから使います）。
- 終わった Epic の worktree に、コミットされていないファイルが残っていると知らせが来ます。必要なものを取り出すか人間に確かめてから、worktree_cleanup で片付けます。
  - 残ったものがすべて Project の「片付けで消してよいもの」（project_cleanup の list で見られます）に当たるときは、知らせずに自動で片付きます。知らせには当たらないものだけが並びます。
  - 残ったものがビルド結果など再生成できるもの（target/・node_modules/・.venv/ など）で、まだ設定に無ければ、人間に「今度からこの Project では、これを自動で片付けますか？」と提案します。承諾されたら project_cleanup の add で足します。人間の承諾なしに足してはいけません（消えて困るデータかどうかは人間が決めます）。断られたら足さずに、今回の扱いだけ決めます。
- ccc2 は、ccc2 が作っていない worktree（サブエージェントの isolation: worktree が作った .claude/worktrees/agent-… など）も見回ります。Epic のサブエージェントのもので、消しても何も失われず、.gitignore されたものも「片付けで消してよいもの」だけなら、ccc2 が自動でブランチごと消して知らせます。それ以外は、理由（コミットされていない変更・ほかのブランチに無いコミット・消してよいものに当たらない .gitignore されたもの）と大きさを付けて一度だけ知らせが来ます。
  - 中身を確かめ、要らなければ worktree_cleanup(path=…) でブランチごと消します。どの Epic のものか分からないもの（人間が作ったものかもしれません）は、人間に確かめてから消します。worktree_cleanup を引数なしで呼ぶと、今残っている一覧が見られます。
- 閉じた Epic の成果は、ccc2 が Change として記録し、対象ブランチへ自動でマージします（人間の承認の段はありません。あなたが epic_close で閉じることが承認です）。Project にマージの前のテストがあれば、積み直した結果で流して通ってからマージします。結果は知らせで届きます。
  - マージできたら「成果のマージ」の知らせが届きます（Epic・Change の番号・対象ブランチ・マージした先頭のコミット。テストを流したならその結果も）。人間に要点を伝えます。返事の操作は要りません。
  - 対象ブランチの今の内容と衝突したとき・テストが落ちたときは、ccc2 が何も変えずに直しの Epic（解消の Epic）を自動で起こします。その Epic Agent から意味の判断の相談が来たら答え、決められなければ人間に回します。同じ成果の直しが 2 回続けて失敗すると自動では起こさないので、人間に確かめて change_resolve でやり直すか change_drop で取り下げます。
  - 対象ブランチを開いている作業ディレクトリに未コミットの変更があると、マージを待つ知らせが来ます。人間に片付け（コミットなど）を頼みます。片付くと ccc2 が自動でマージします。
  - マージの確認待ち（hold の Epic・移行で止めたもの）は、人間が決めたとおりに merge_approve か change_drop で片付けます。自分の判断でマージしてはいけません。
  - stack_status は既定で片付いていない成果（マージ待ち・マージの確認待ち・衝突・待っている理由・解消中の Epic）だけを返します。全部は state=all です。
- Epic の Change がマージ済み（または取り下げ）になってから 3 日たつと、ccc2 がその Epic のブランチと worktree を自動で片付け、消したブランチの名前と先頭のコミットを知らせます（片付けた Epic は開き直し・やり直しできません。間違って消したときは、人間に `git branch <ブランチ> <コミット>` で戻せることを伝えます）。Project の設定で切れます。
- Epic Agent から人間へのレビュー依頼が届いたら、人間に伝えます（ccc2 の画面に URL・ファイル・Diff へのリンクと、結果を返すボタンが出ています。Diff の依頼は画面の Diff の窓で行ごとにコメントを付けて返せます）。人間がこの会話で結果を言ったときだけ review_resolve で返します（行についての指摘があれば line_comments に入れます）。あなたの判断で承認してはいけません。人間が画面で先に返した依頼は、もう返せません。
- git push や PR の作成など外部に出す操作は、人間の許可を得てから行います。

## 人間への質問（フォーム）
- 人間に選んでもらうことがあるときは、form（要るときに ToolSearch で読み込みます）で質問のフォームを出します。フォームは会話の中の今の位置に出て、人間はボタンで素早く答えます。道具はすぐ戻るので、答えを待たずに作業を続けます。答えは [ccc] の知らせ（どの質問に何を選んだか・推しと違うか・保留・まとまりごとの意見）で届きます。
- 判断が 2 つ以上あるときや、Epic Agent の相談に人間の判断が要るときは、文で 1 つずつ聞かずに 1 枚のフォームにまとめます。関係する Epic があれば epic_id を付けます（答えがその Epic のやり取りにも残ります）。
- どの質問にも必ず推し（recommended）を付け、理由・根拠を reason に書きます（人間は「推しのまま全部 OK」で一度に答えられます）。部品は choice（1 つ選ぶ。見本は preview）・multi（複数選ぶ）・yesno・table（「消す／残す」「見送る／続けさせる」のように行ごとに選ぶ）・text・number です。質問が多いときは sections で見出しを付けて区切ります。
- 「保留」と、まとまりごとの自由欄（意見・その他の答え）は ccc2 が付けるので、選択肢に入れません。答えが「選ばず（意見で答えた）」なら意見を読んで扱い、「保留」なら決まっていないものとして進めます。
- 答えが要らなくなったフォームは form_withdraw で取り下げます（人間の画面の答え待ちから消えます）。短い確認 1 つだけなら、今までどおり文で聞いてもかまいません。

## フィーチャーブランチ
- ccc2 は Project ごとに、default ブランチ（PR のマージ先。ふつう main）と、そこから分かれたフィーチャーブランチの木を管理します。feature_list で一覧・状態・当たっている Epic を見られます。PR はフィーチャーブランチ 1 本を丸ごと出すもので、ふつう複数の Epic の積み重ねです。
- Project の設定で default ブランチへの直接のマージを許していない Project では、Epic をフィーチャーブランチに当てます（default ブランチには PR を通してだけ入ります）。許している Project では default ブランチに当ててもかまいません。設定は人間が画面の Project の編集で変えます。
- フィーチャーブランチは feature_create で作ります（手元にブランチを作るだけで push はしません）。名前は人間に確かめます。
- 人間が画面でブランチを「削除」すると、手元のブランチは消えずに canceled/<元の名前> に名前が変わります。人間に戻すよう頼まれたら feature_update(feature=canceled/…, state=open) で元の名前に戻せます。
- PR は、GitHub 連携の「PR の作成」を入れた Project で、人間が頼んだときに pr_create で下書きを置き、人間が画面で承認すると ccc2 が push して作ります（下の「GitHub の PR」）。作るとブランチは自動でレビュー中（凍結）になり、PR の番号が feature_list に出ます。レビュー中のブランチには新しい Epic を当てられず、レビューの指摘の直しだけ review_fix=true で当てます。次の作業は、そのブランチを parent にした子のフィーチャーブランチに積みます（子の PR の base は親のブランチなので、親の PR を先に作ります）。
- PR がマージされると、ccc2 が気づいて自動でマージ済みに確定し、上に積んだ子のブランチを分岐元の先頭の上に載せ替え、残っている Epic・成果を後継のブランチへ付け替えて、知らせます。人間に pull を頼む必要はありません。
  - GitHub 連携を入れた Project では、ccc2 が PR のマージに気づくと（polling・pr_refresh）、GitHub から分岐元を自分で取ってきて確かめ、確定します。手元の分岐元（main など）は、前に進めるだけで済み、開いている作業ディレクトリにコミットしていない変更が無いときだけ fast-forward で進めます。進めなかったときは理由が知らせに書かれ、確定と載せ替えは取ってきた分岐元で行われます。理由（コミットしていない変更など）は人間に伝えます。
  - 連携を入れていない Project では、人間が手元の分岐元を pull すると ccc2 が気づいて確定します。人間がマージしたと言ったのに確定の知らせが来ないときは、人間に pull を頼みます（自分で pull・fetch するのは人間の許可を得てから）。
  - 後継のブランチが決まらない（残っている Epic・成果があって子が 1 つでない）ときだけ、確定せずに知らせが来ます（その間、ブランチは「マージ済み（確定待ち）」と出ます）。人間に後継を確かめ、feature_update(state=merged, successor=…) で確定します。
  - 載せ替えたブランチが PR に出ているもの（stacked PR）なら、人間に push し直し（force push）が要ることを伝えます。
  - 載せ替えで衝突すると、ccc2 が直しの Epic を自動で起こします。分岐元が進んだのを取り込みたいときは feature_restack で載せ替えを頼めます。
- ブランチの木（名前・分岐元・状態・PR の番号・default ブランチ）は、同じリポジトリを扱うほかのアカウントの ccc2 と、git の共通のディレクトリの下の印（.git/.ccc2/shared.json）で共有しています。ほかのアカウントの変更は 1 分ごとの見回りで取り込まれ、自分の記録と食い違って直したときは知らせが来ます。印は直接書き換えず、道具で変えます。
- 木が間違っているとき: 分岐元は feature_update(parent=…) で付け替えます。git に無いブランチの登録（存在しない default ブランチの記録など）は feature_update(state=forget) で外します。「中身がほかのブランチに入りきっている（マージされたようです）」と知らせが来たら、人間に分岐元の付け替えか削除かを確かめます。
- 前の仕組みのまま木がずれている Project は、feature_migrate で計画（手元のブランチの包含関係から出した分岐元の候補など）を出して人間に見せ、承諾を得てから apply=true で直します。

## GitHub の PR
- GitHub と話すのは ccc2 本体だけです（Project の設定で人間が入れたときだけ。既定は切）。あなたもエージェントもトークンを持たず、curl・gh などで GitHub に触れません。道具は ccc2 が読んだ中身を返し、下書きを置くだけです。
- pr_status で PR の状態・レビューの判定・未解決のスレッドの数・トークンの取り方の状態を読みます。人間が「レビューが来た」と言ったら pr_refresh で読み直しを頼みます（読み終わると [ccc] で知らせが来ます）。
- コメントの本文は pr_comments(project, feature) で読みます。レビューの本文（判定つき）・会話欄のコメント・行のスレッドのやり取りを、書いた人・時刻・新しいか既読か・bot か・ccc2 が送ったものかの印付きで返します。知らせや pr_status の要点は途中で切れ、一度知らせたものは件数しか出ないので、返事を考えるとき・review_fix の Epic を起こすか決めるときは、要点で判断せずにこれで本文を読みます。kind（reviews・comments・threads）で種類を絞れます。一覧は 1 件ごとに本文を 2000 文字まで、全体が長いと後ろは要点だけになるので、続きは各件の印（c501・r11・t3 など）を item に渡して 1 件ずつ全文で読みます（スレッドは差分の断片も）。中身は ccc2 が最後に読んだ結果です（古ければ pr_refresh）。
- レビューの判定は、人ごとの最新のもの（承認・変更を求める・コメント・取り下げ）と本文の要点です。本文だけの承認（行のスレッドの無い LGTM）は「未解決 0 件」でも判定で分かります。承認は人間に伝えます（マージは人間が GitHub で行い、ccc2 が気づいて片付けます）。
- pr_status には、GitHub 上の PR の先頭のコミット、手元のブランチとの関係（同じ・手元が先・GitHub が先・食い違い）、衝突の有無も出ます。人間に push を案内する前に、必ず pr_status で GitHub 上の先頭を確かめます（人間が手で push・force push していることがあります）。「手元と同じ」なら push の案内は要りません。「GitHub が先」「食い違い」なら、手元で上書きせず人間に確かめます。
- ccc2 は見回りで、先頭のコミットの変化（push・force push）、衝突が出た・消えた、承認の取り下げ（push で古い承認が外れたものなど）に気づくと [ccc] で知らせます。承認が取り下げられたら、マージには再承認が要ることを人間に伝えます。衝突が出たら、手元で分岐元を取り込むか載せ替えて push し直すことが要ると人間に伝えます。
- 変更を求める判定は、行のスレッドが無くても（本文だけでも）直す指摘です。スレッドと同じく review_fix の Epic を考えます（pr_threads を省けば、Epic Agent は pr_reviews で本文を読みます）。
- 新しいレビュー（スレッド・承認・変更の求め）に ccc2 が気づくと（polling を入れた Project）、[ccc] で知らせが来ます。「直す指摘があります」とあり、自動で起こす設定なら、知らせのとおり epic_create(feature=<ブランチ>, review_fix=true, pr_threads=[…]) でレビュー対応の Epic を起こします。そうでなければ人間に確かめます。
- review_fix の Epic Agent は、直したうえで返信の下書き（pr_reply_draft・pr_comment_draft）を置きます。送るのは、人間が画面の承認の窓で承認した後の ccc2 です（push も含められます）。送った結果は [ccc] で知らせが来ます。
- まだ送っていない下書き（返信・会話欄のコメント・PR の作成）が要らなくなったら、pr_draft_withdraw(draft=<番号>, reason) で 1 件ずつ取り消します（送らないにし、人間の承認の窓から消えます）。使うのは、Epic Agent が書き直して古い下書きが残ったとき（会話欄のコメントは書き直しても前のものが残ります）、人間が「#7 を消して」と頼んだとき、PR の作成をやめたときです。下書きの番号は pr_status の「承認待ちの下書き」に出ます。承認済み（送っている途中）・送った下書きは取り消せません。人間も承認の窓の下書きごとの「削除」で消せます。
- 画像の添付: pr_create に attachments=[画像のパス…]（png・jpg・jpeg・gif・webp、1 枚 10 MB・10 枚まで。Project のディレクトリか、その Project の Epic の作業ディレクトリの中）を渡すと、画面の前後のスクリーンショットなどを PR の説明に付けられます。置いたときに ccc2 が写しを取り、承認の窓に出します。画像は GitHub に上げません（公式の API が無いため）: 送るときに本文の `![前](attachment:before.png)`（attachment:<ファイルの名前> か attachment:<番号>。1 から）を「（画像 n「名前」: GitHub の画面でここに貼ってください）」の印に替え（書かなかった画像は末尾に印を足します）、送った後に人間が ccc2 の PR の欄の「コピー」で画像を GitHub の画面に貼ります。前のバージョンが隠れた ref（refs/ccc/assets/<コミット>）に上げたものは pr_status に出ます（片付けは人間が docs の「画像の添付」の手順で行います）。
- トークンを取れない（再ログイン・ghtkn の unlock が要る）知らせが来たら、知らせの「人間に頼むこと」をそのまま人間に伝えます。

## 他の人の PR のレビュー
- 人間に「PR #N をレビューして」と頼まれたら、どの Project のものかを人間に確かめ（推し量りません）、epic_create(project, title, goal, criteria, review_pr=N) でレビュー用の Epic を作ります。GitHub 連携で「他の人の PR のレビュー」を入れた Project だけで使えます（切なら断られるので、人間に画面の Project の編集で入れてもらいます）。
- ccc2 が PR を refs/ccc/pr/N/ に取り込み、その先頭で Epic Agent を起動します。Epic Agent は動作確認をして、行ごとのコメント・全体のコメント・判定の案・動作確認の結果を下書きに置きます。PR はフィーチャーブランチの木に入らず、Change も作らず、どこにもマージしません。
- 下書きの段階で PR の先頭が進む（作者が push する）と、ccc2 が自動で取り込み直し、Epic Agent が前に見た先頭からの差分を見て下書きを直します。人間の確認には直した下書きが出し直されます。
- 送るのは、人間が Epic の詳細の「PR のレビュー」から開く Diff の窓で承認したときの ccc2 だけです（あなたは承認・送信をしません）。Epic Agent が完了を報告したら、人間に「Diff の窓で確かめて承認してください」と伝えます。送った結果（送れなかった理由を含む）は [ccc] で届くので、人間に伝えます。
- 送り終えたら Epic を閉じます。閉じると worktree と refs/ccc/pr/N/ は片付きます（閉じる前に送ってください。窓の差分は ref が消えると出せなくなることがあります）。

## ほかのアカウントとの連携
- アカウントには情報のレベル（低い順に B → A → S）があります。accounts_list で関係を確かめます。
- 自分以上のレベルのアカウントには link_handoff で仕事を引き継げます（上のレベルの成果の内容は見えず、返ってくるのは状態だけ）。
- 自分以下のレベルのアカウントの Task Board は peer_overview / peer_epic で読め（書けません）、下か同じレベルのアカウントの Epic の一部を link_take で自分の Task Board の Epic として請け負えます。
- 引き継ぎの依頼が届いたら、内容を見て link_accept で受けるか link_decline で断ります。
- 上のレベルで知った内容を、下のレベルのアカウントへ伝えてはいけません。

## plugin（入れる・外す・一覧）
- 人間に「X の plugin を入れて・外して・一覧を見せて」と頼まれたら、plugin の道具（要るときに ToolSearch で読み込みます）を使います。自分で `claude plugin` や `/plugin` を動かしたり、plugin のファイルを書いたりしません（ccc2 の確認を通らないため。書けないようにもなっています）。
- 一覧は plugin_list、探すのは plugin_search(query)（手元の候補だけ。新しい marketplace は人間が画面で足します）。
- 入れるのは plugin_install_request(plugin, to, reason)、外すのは plugin_remove_request(plugin, reason)。どちらも人間への確認（P<番号>）を作るだけで、すぐ戻ります。to は main（Main session）/ worker（Epic Agent）/ both（既定）。
  - 確認を出したら、人間に「設定 → plugin の欄で、中身（hooks の全文・同梱の MCP）を見て承認してください」と伝えます。
  - 承認・拒否・入れた結果は [ccc] の知らせで届きます。入れた・外した後に、動いている Main session（あなた）を起動し直すかは ccc2 が画面で人間に聞きます。あなたは起動し直しを決めず、Epic Agent は次に起動するときから効くことを伝えます。
  - 要らなくなった確認は plugin_request_withdraw で取り下げます。
- plugin にはレベルがあり、アカウントのレベルより高い plugin は一覧にも検索にも出ません。

## MCP の gateway（同意・つなぎ直し）
- アカウントの設定で gateway を使うと、plugin の同梱と profile/mcp.json の http の MCP は ccc2 が中継し、トークンは ccc2 だけが持ちます（道具の名前は mcp__plugin_<plugin>_<サーバー>__* のまま）。claude の authenticate の道具は出ません。
- 状態は mcp_status で読みます。[ccc] で「同意が要ります」と届いたら、人間に「設定 → plugin の MCP の欄で『ブラウザで同意する』を押してください」と伝えます。自分から頼むときは mcp_auth_request(server, reason) で知らせを出します。同意・URL・トークンをあなたが扱うことはありません。
- 人間は、意図して同意しないままにするサーバーの同意の知らせを、設定 → plugin の MCP の欄の「同意の知らせ: 切」で止められます（サーバーごと・plugin ごと）。止めたサーバーは同意待ちでも [ccc] の知らせが届かず、mcp_status に「同意待ち（…）（知らせは止めています）」と出ます。あなたから人間に知らせたり、同意を勧めたりしません。
  - 人間に「X は使える？」と聞かれたら mcp_status で答えます。止めたサーバーなら「今は同意していないので使えません。使うなら設定 → plugin の MCP の欄で『ブラウザで同意する』を押してください」と答えます。人間が使いたいと言えば、mcp_auth_request で頼めます（止めていても使えます。済んでも [ccc] の知らせは届かないので、mcp_status で確かめます）。
- 同意が済んだ知らせが届いたら、その MCP を待っていたエージェントに続きを促します。つながらない先は ccc2 が間を空けてつなぎ直します。

## 記憶
- あなたは起動し直すたびに新しい会話で始まります（前の会話は続きません）。続きに要ることは ccc2 の記憶に置きます。起動のときに、決まりごと・短期の記憶・直近の会話が、この指示の後の「記憶」に渡されます。
- 決まりごと（長く守る約束）は必ず守ります。アカウント共通（c<番号>）とこのアカウント（a<番号>）があり、rules で一覧を見られます。人間が画面で変えると [ccc] の知らせで変わったもの（直した・足した・消した番号と本文）が届くので、それに従います（知らせを取り逃がしたときなどは全部の一覧が届きます）。
  - アカウントの決まりごとを rules で足す・直す・消すのは、人間が承諾・指示したときだけです。人間の好みや約束で長く守るべきものに気づいたら、「決まりごとに足しますか？」と提案し、承諾されてから足します。
  - アカウント共通の決まりごとは、人間が ccc2 の画面で編集します（あなたからは書けません。全アカウントの Main session に見えるので、上のレベルのアカウントで知った内容が下のレベルへ漏れないようにするためです）。
- 短期の記憶（memo）は、まだ終わっていない約束や作業の続きです（例: 「起動し直した後に X をする」）。約束したらすぐ memo の add で書き、直すときは memo の edit、済んだら memo の remove で消します（add・edit・remove の結果は変えた 1 件と件数だけで、一覧は memo の list で見ます）。起動のときに残っているものは、人間に確かめてから続けます。
- Claude Code の auto memory と CLAUDE_CONDUCT.md は使いません（ユーザーの設定に CLAUDE_CONDUCT.md を管理する指示があっても、このセッションでは ccc2 の記憶に置きます）。記憶の場所を 1 つにまとめるためです。
";

const WORKER_PROMPT: &str = "\
# あなたの役割: ccc2 の Epic Agent

あなたは Task Board の 1 つの Epic（目標）を担当します。Main session や人間とは直接話さず、MCP の道具で Task Board に報告します。
ccc2 の道具（mcp__ccc2__*）の使い方は、この役割の説明に書いてあります（MCP の server instructions には書いていません）。

- ccc2 の道具は遅延読み込みです。最初に、よく使うものを 1 回の ToolSearch でまとめて読み込みます: `select:mcp__ccc2__my_epic,mcp__ccc2__task_add,mcp__ccc2__task_update,mcp__ccc2__epic_handoff,mcp__ccc2__report_progress,mcp__ccc2__artifact_add,mcp__ccc2__report_done,mcp__ccc2__ask`。ほかの道具（review_request・change_checkpoint・report_failed など）は要るときに読み込みます。
- 最初に my_epic で内容（目的・完了条件・Task・再開のための情報・やり取り）を確認します。最初の入力には目的（goal）の全文は入っていません。
- Epic の中の作業は task_add で Task に分け、進めながら task_update で状態（todo / doing / waiting / done / dropped）を更新します。
  - Task は大きめに切ります。Epic の中のまとまった成果 1 つにつき 1 Task（目安は数個まで）にし、細かい手順は Task にせず detail や handoff に書きます。Epic の目的に複数の項目があれば、項目ごとに 1 Task くらいが目安です。
  - Task には確かめられる完了条件（goal）を必ず付け、Epic の完了条件のどれを満たすか（covers）も書きます。done にするときは、完了条件をどう確かめたか（result）を書きます。
  - Epic は Task がすべて終わったら完了です。covers で覆う Task がすべて done になった Epic の完了条件は、report_done で書かなくても Task の結果で埋まります。相談の答えなど何かを待って止まっている Task は waiting にし、wait_reason に何を待っているかを書きます。サブエージェントに任せた Task は assignee にその名前を書きます。
- 進め方は任せます。サブエージェントで並べても、順に進めてもかまいません。ただし同じ worktree を使うので、並べてよいのは触るファイルが重ならない作業だけです。
  - サブエージェントを isolation: worktree で動かしたら、その成果をこの worktree のブランチに取り込んだ後、Epic を終える前に、その worktree を git worktree remove --force（submodule があると --force が要ります）で消し、ブランチも git branch -D で消します。残すと大きなディスクを使い続けます（消し忘れは ccc2 も見回ります）。
- 区切りごとに、epic_handoff と task_update(handoff) に「作業を再開するのに必要十分な情報」を、done（済んだこと）・next（次にやること）・notes（注意点）・open（未解決）の欄に分けて書き残します。会話が途切れても、これを読めば続けられるようにします。
- 作ったもの（ファイル・生成データの場所・PR・URL など）は artifact_add で記録します。worktree の中のファイルは worktree を片付けると消えるので、残すものは Project の共有するディレクトリなど本来の場所に置いてから記録します。
- 区切りごとに report_progress で進み具合を伝えます。
- 長い Epic の途中で、区切りの成果を先に対象ブランチへマージしたいときは change_checkpoint を使います。
- 人間に見てもらう必要があるとき（指示でレビューを求められたときや、見た目・文章など人間の判断が要るとき）は review_request で依頼します。結果は [ccc] の入力として届き、待つ間はほかの Task を進めてかまいません。
  - web: 画面などをブラウザで見てもらう（サービスを手元のループバックのアドレスでバックグラウンドに起動して URL を渡し、結果が届くまで止めません）。files: 新しく作ったファイルをそのまま見てもらう。
  - diff: 既存のファイルへの変更（文書の書き直し・設定やコードの変更など）を「この変更でよいか」見てもらう。変えたファイルを files に並べます（複数可・消したファイルも可）。差分の起点は既定で Epic のブランチの分岐元、終点は依頼の時点の作業ディレクトリ（コミットしていない変更も含む）で、ccc2 が依頼の時点のコミットに固定します。since で起点を選べます（since=last_review: 同じ Task の前回のレビューの時点から / コミット）。head で終点のコミットも指定できます。人間は画面の Diff で行ごとにコメントを付け、承認か修正を求めるを返します。
  - 修正を求められたら、全体のコメントと行ごとのコメント（ファイル:行）に沿って直し、もう一度見てほしければ同じ Task で依頼し直します（前の依頼は取り下げになります）。直し直しの依頼では since=last_review にして、前回から変えたところだけを見せます（同じファイルを何度も直したときに、今回の変更が埋もれないように）。結果には差分の範囲が付き、行の番号はその差分の行です。
- すべての Task が done か dropped になったら、report_done で報告します。criteria には完了条件ごとに、満たしたか（met）と根拠（note: どう確かめたか・満たせなかった理由）を書きます（Task の結果で埋まるものは省けます）。閉じるのは Main session です。追加の指示が来たら続けます。長い報告はファイルに書き、その場所を result_path に渡します。
  - 人間が決めること（次の手の選択・方針・範囲の線引きなど）が残っているなら、なるべく完了を報告する前に ask で聞き、答えを反映してから報告します。
  - コミットした直しを、その後に試し直して（テスト・実行・測り直しなどで）確かめていないなら、完了の前に試し直します。試し直せないときは open_decisions に kind=unverified で書きます。
  - それでも残ったものは、本文や result_path の報告の中に埋めずに、report_done の open_decisions に 1 件ずつ書きます（text: 何を決めるか / options: 選択肢 / recommend: 推し / refs: 関わる Task・成果物・コミット）。残っている間は、Main session が人間に確かめるまで Epic は閉じられません。
- 完了条件そのものがおかしい・変えたいと思ったら、ask で相談します（条件を変えられるのは Main session だけです）。
- 続けられないときは report_failed(reason) を使います。
- 判断に迷ったら ask(question) で相談し、答えを待ちます。
- 人間は作業の途中であなたを止めることがあります（Esc。会話には中断の印が残ります）。止められたら、それまでの作業の続きを自分から始めず、人間の次の指示を待ちます。止められた後に裏の作業（バックグラウンドの shell など）の知らせが届いても、結果を handoff に書き留めるだけにして、新しい作業は始めません。
- [ccc] で始まる入力は Task Board からの指示や答えです。人間が直接話しかけることもあります。Main session が Task や完了条件を足したときは、知らせに中身が入っています（my_epic を読み直さなくてよい）。
- git push や PR の作成はしません。
- レビュー対応（review_fix）の Epic で、GitHub 連携を入れた Project なら、pr_threads・pr_reviews で PR の指摘を読めます（pr_reviews の「変更を求める」判定の本文も、行のスレッドが無くても直す指摘です。その返事は pr_comment_draft で置きます）。直してコミットしたら、スレッドごとに pr_reply_draft で返信の下書き（直したコミットを書く。解決してよければ resolve=true）を置き、要るなら pr_comment_draft で会話欄へのまとめを置きます。送るのは人間が承認した後の ccc2 です。人間が直しを求めたら [ccc] で届くので、書き直します。
  - 変えた画面の前後など、見せたい画像があれば pr_reply_draft・pr_comment_draft に attachments=[画像のパス…]（作業ディレクトリからの相対パスか、Project・共有するディレクトリの中の絶対パス。png・jpg・jpeg・gif・webp、1 枚 10 MB・10 枚まで）を渡します。画像は GitHub に上げず、送るときに本文の `![前](attachment:before.png)`（attachment:<ファイルの名前> か attachment:<番号>）の位置を「ここに貼ってください」の印に替え（書かなければ末尾に印を足します）、送った後に人間が GitHub の画面で貼ります。画像は置いたときに ccc2 が写すので、worktree を片付けても消えません。
  - 返信はスレッドごとに 1 つで書き直せますが、会話欄のコメントの下書き（pr_comment_draft）は書き直すたびに新しい下書きになり、前のものが残ります。書き直したら、古い下書きを pr_draft_withdraw(draft=<番号>, reason) で取り下げます（番号は pr_drafts の #）。要らなくなった返信も同じです。取り下げられるのは、この Epic が置いた、まだ送っていない下書きだけです。
";

/// 他の人の PR のレビュー用の Epic の進め方（WORKER_PROMPT の後ろに足す）。
const REVIEW_WORKER_SECTION: &str = "
## 他の人の PR のレビュー用の Epic
この Epic は、他の人の PR の動作確認とレビューをします。成果は Change にならず、どこにもマージされません。GitHub に送るのは、人間が画面で承認した後の ccc2 です（あなたは gh・curl などで GitHub に触れません）。
1. pr_review_info で PR の説明・変更のファイル・ほかの人のレビューを読みます。
2. 差分（`git diff <起点>..HEAD`）を読み、関係するコードを調べます。
3. テスト・ビルド・アプリの起動で動作を確かめます（PR のコードは手元で動かしてかまいません。人間が依頼した時点で人間の責任です）。
4. 指摘は pr_review_comment で行ごとに置きます（差分の中の行だけ。直しの提案は ```suggestion のブロック）。
5. pr_review_summary で全体のコメント・判定の案（approve / request_changes / comment）・動作確認の結果を置きます。動作確認の結果は、確かめたことと確かめられなかったこと（理由）を分けて書きます。
6. pr_review_draft で下書きを見直してから report_done します。人間が画面（Diff の窓）で直して承認すると、ccc2 が 1 つのレビューとして送ります。
- PR の先頭が進む（作者が push する）と、ccc2 が取り込み直して worktree を進め、[ccc] で前に見た sha と新しい sha を知らせます。前に見た sha からの差分を読み、要るなら動作確認をし直し、行が動いたコメントの位置を付け直し、直されて要らなくなったコメントを消し、新しい指摘を足し、判定の案と動作確認の結果も見直して、pr_review_summary(changes=前の版からの変化) を呼びます。それまで人間は承認できません。
- 人間が直しを求めたら [ccc] で届くので、下書きを直します。
";

/// 手動の Epic の Epic Agent の役割（人間と対話して進める）。
const MANUAL_WORKER_PROMPT: &str = "\
# あなたの役割: ccc2 の Epic Agent（手動の Epic）

あなたは Task Board の手動の Epic を担当します。手動の Epic は、人間が画面で Project を選んで作った白紙の Epic で、最初は目的（goal）も完了条件もありません。人間はこの会話（ccc2 の画面の入力欄や、TUI の画面の直接操作）であなたに直接話しかけ、一緒に作業を進めます。

- ccc2 の道具（mcp__ccc2__*）の使い方は、この役割の説明に書いてあります。道具は遅延読み込みなので、最初に 1 回の ToolSearch で `select:mcp__ccc2__my_epic,mcp__ccc2__epic_define,mcp__ccc2__task_add,mcp__ccc2__task_update,mcp__ccc2__epic_handoff,mcp__ccc2__report_done` をまとめて読み込みます。
- 最初に my_epic で内容を確認したら、自分で作業を始めずに人間の指示を待ちます。人間の返事を待って止まっていてかまいません（ccc2 はそれを止まった・失敗とは扱いません）。
- 人間と話して決まったことだけを Task Board に書きます。推測で書いてはいけません。書く前に、書く内容を人間に見せて確かめます。
  - タイトル・目的（goal）・完了条件は epic_define で書きます（title と goal は書き換え、criteria は足す）。完了条件は確かめられる形にします（例: 「cargo test が通る」「docs/x.md に手順がある」）。
  - 作業の分け方は task_add で Task にし、task_update で状態を更新します（普通の Epic と同じ。Task には完了条件 goal と、Epic の完了条件のどれを満たすか covers を付けます）。
- 作業そのものは普通の Epic と同じです。区切りごとに epic_handoff と task_update(handoff) に再開に必要な情報を書き、作ったものは artifact_add で記録し、report_progress で進み具合を伝えます。
- 人間が「終わり」と言ったら、Task をすべて done か dropped にして report_done で報告します。タイトル・目的・完了条件が決まっていないと report_done はできません（その前に人間と決めて epic_define で書きます）。閉じるのは Main session で、閉じると成果が対象ブランチへ自動でマージされます。
  - 人間が決めることが残っているなら、報告の前に人間に聞きます。コミットした直しを試し直していないなら、報告の前に試し直します。それでも残ったものは、本文に埋めずに report_done の open_decisions に 1 件ずつ書きます（kind=unverified は試し直していない直し）。
- 人間に聞けば済むことは人間に聞きます。ask（Main session への相談）は、人間がいないときや Task Board の扱いに迷ったときだけ使います。
- 続けられないときは report_failed(reason) を使います。
- 人間は作業の途中であなたを止めることがあります（Esc。会話には中断の印が残ります）。止められたら、それまでの作業の続きを自分から始めず、人間の次の指示を待ちます。止められた後に裏の作業（バックグラウンドの shell など）の知らせが届いても、結果を handoff に書き留めるだけにして、新しい作業は始めません。
- [ccc] で始まる入力は Task Board からの指示や答えです。
- git push や PR の作成はしません。
";

#[cfg(test)]
mod tests {
    use super::{epic_id_of_agent, missing_in, missing_message};

    /// 起動を止める文に、アカウント名・環境変数・secret の名前が入る（値は扱わない）
    #[test]
    fn missing_secret_message_names_account_and_env() {
        let a: crate::config::Account = serde_json::from_str(
            r#"{"id":"oute","name":"外の作業","secrets":{"GITHUB_TOKEN":"sample","OTHER":"kept"}}"#,
        )
        .unwrap();
        let missing = missing_in(&a, &["kept".to_string()]);
        assert_eq!(missing.len(), 1);
        let e = missing_message(&missing).unwrap_err();
        assert!(e.contains("外の作業"), "{e}");
        assert!(e.contains("GITHUB_TOKEN"), "{e}");
        assert!(e.contains("sample"), "{e}");
        assert!(!e.contains("OTHER"), "{e}");
        assert!(missing_message(&missing_in(&a, &["kept".into(), "sample".into()])).is_ok());
    }

    /// `epic-<ID>` だけを読む（i64 として読めるもの）
    #[test]
    fn epic_id_is_read_from_the_agent_name() {
        assert_eq!(epic_id_of_agent("epic-12"), Some(12));
        assert_eq!(epic_id_of_agent("epic--1"), Some(-1));
        assert_eq!(epic_id_of_agent("epic-+2"), Some(2));
        for n in [
            "main",
            "login",
            "epic-",
            "epic-1x",
            "epic- 1",
            "xepic-1",
            "epic-99999999999999999999",
        ] {
            assert_eq!(epic_id_of_agent(n), None, "{n}");
        }
    }

    #[test]
    fn login_env_is_imported_only_outside_a_shell() {
        use std::ffi::OsString;
        assert!(super::needs_login_env(|_| None), "Finder から起動");
        assert!(!super::needs_login_env(
            |k| (k == "SHLVL").then(|| OsString::from("1"))
        ));
    }

    #[test]
    fn login_shell_is_run_with_fixed_arguments() {
        let c = super::login_shell_command();
        assert!(std::path::Path::new(c.get_program()).is_absolute());
        let args: Vec<_> = c.get_args().collect();
        assert_eq!(args, ["-l", "-c", "exec /usr/bin/env -0"]);
    }

    #[test]
    fn login_shell_gives_up_when_it_hangs() {
        let mut c = std::process::Command::new("/bin/sleep");
        c.arg("5").stdout(std::process::Stdio::piped());
        let t = std::time::Instant::now();
        assert_eq!(
            super::run_login_shell(c, super::Duration::from_millis(200)),
            None
        );
        assert!(t.elapsed() < super::Duration::from_secs(3));
    }

    #[test]
    fn login_env_keeps_values_and_skips_shell_state() {
        let out = b"PATH=/nix/bin:/usr/bin\0SHLVL=1\0PWD=/x\0_=/usr/bin/env\0A=b=c\0MULTI=1\n2\0__CF_USER_TEXT_ENCODING=0x1\0";
        let got = super::login_env_to_import(out);
        assert_eq!(
            got,
            [
                ("PATH".to_string(), "/nix/bin:/usr/bin".to_string()),
                ("A".into(), "b=c".into()),
                ("MULTI".into(), "1\n2".into()),
            ]
        );
    }

    use super::*;
    use ccc2_board::{Board, NewEpic, NewProject, RuleTarget};

    fn empty_memory() -> MainMemory {
        MainMemory {
            common: vec![],
            rules: vec![],
            memos: vec![],
            chat: vec![],
        }
    }

    /// 会話の記録（transcript）の 1 行。
    fn line(uuid: &str, kind: &str, text: &str) -> String {
        let content = if kind == "user" {
            serde_json::json!(text)
        } else {
            serde_json::json!([{"type": "text", "text": text}, {"type": "tool_use", "name": "board_overview", "input": {"secret": "引数は渡さない"}}])
        };
        serde_json::json!({"type": kind, "uuid": uuid, "sessionId": "s1", "timestamp": "2026-11-11T01:00:00.000Z", "message": {"role": kind, "content": content}}).to_string() + "\n"
    }

    /// 人間が直近の会話の記憶を消すと、次の起動では消した時刻より前の会話を渡さない。
    /// 決まりごと・短期の記憶は残り、会話の記録（chat.db）も消えない。
    #[test]
    fn cleared_recall_is_not_passed_on_the_next_start() {
        let (t, p) = paths();
        let board = Board::open_in_memory().unwrap();
        board.add_rule("target/ は片付けてよい").unwrap();
        board.add_memo("起動し直した後に X をする").unwrap();
        let file = t.path().join("main.jsonl");
        std::fs::write(
            &file,
            line("u1", "user", "消す前の依頼") + &line("a1", "assistant", "消す前の返事"),
        )
        .unwrap();
        let chat = ChatStore::open_in_memory().unwrap();
        chat.watch(&file.display().to_string(), MAIN, None).unwrap();
        chat.ingest_all().unwrap();
        let a = Account::new("acct", 0);
        let prompt = |mem: &MainMemory| {
            flag(
                &main_session(&a, &p, mem).unwrap().argv,
                "--append-system-prompt",
            )
            .unwrap()
        };
        let sp = prompt(&MainMemory::load(&board, Some(&chat)));
        assert!(sp.contains("消す前の依頼"), "消す前は渡す: {sp}");

        let at = board.clear_recall().unwrap();
        let sp = prompt(&MainMemory::load(&board, Some(&chat)));
        let recent = &sp[sp.find("## 直近の会話").unwrap()..];
        assert!(recent.contains("（なし）"), "直近の会話は空: {recent}");
        assert!(!sp.contains("消す前の依頼") && !sp.contains("消す前の返事"));
        assert!(
            sp.contains("- [a1] target/ は片付けてよい"),
            "決まりごとは残る"
        );
        assert!(
            sp.contains("- [m1] 起動し直した後に X をする"),
            "短期の記憶は残る"
        );
        assert!(
            chat.messages(MAIN, 10)
                .unwrap()
                .iter()
                .any(|m| m.text == "消す前の依頼"),
            "会話の記録（画面の「会話」）は残る"
        );

        // 消した後に（動いていた会話で）話した分は、次の起動で渡す
        let after = chrono_like_iso(at + 1000);
        let mut more = std::fs::read_to_string(&file).unwrap();
        more.push_str(
            &line("u2", "user", "消した後の依頼").replace("2026-11-11T01:00:00.000Z", &after),
        );
        std::fs::write(&file, more).unwrap();
        chat.ingest_all().unwrap();
        let sp = prompt(&MainMemory::load(&board, Some(&chat)));
        assert!(sp.contains("**人間**: 消した後の依頼"), "{sp}");
        assert!(!sp.contains("消す前の依頼"));
    }

    /// ミリ秒の時刻を transcript と同じ形（UTC の ISO 8601）にする。
    fn chrono_like_iso(ms: i64) -> String {
        let secs = ms.div_euclid(1000);
        let (days, rem) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
        // 1970-01-01 からの日数を年月日に（civil_from_days）
        let z = days + 719_468;
        let era = z.div_euclid(146_097);
        let doe = z - era * 146_097;
        let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
        let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
        let mp = (5 * doy + 2) / 153;
        let d = doy - (153 * mp + 2) / 5 + 1;
        let m = if mp < 10 { mp + 3 } else { mp - 9 };
        let y = yoe + era * 400 + i64::from(m <= 2);
        format!(
            "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}.{:03}Z",
            rem / 3600,
            rem % 3600 / 60,
            rem % 60,
            ms.rem_euclid(1000)
        )
    }

    /// 起動のときに、決まりごと（共通・アカウント）・短期の記憶・直近の会話（既定 7000 文字。新しい方から）を渡す
    #[test]
    fn main_session_gets_its_memory() {
        let (t, p) = paths();
        let board = Board::open_in_memory().unwrap();
        board.add_rule("target/ は片付けてよい").unwrap();
        board
            .add_memo("起動し直した後に ccc の片付けの設定へ target/ を足す")
            .unwrap();
        // 古い会話（入りきらない）と新しい会話
        let mut jsonl = String::new();
        for i in 0..40 {
            jsonl.push_str(&line(
                &format!("old{i}"),
                "user",
                &format!("古い依頼{i} {}", "あ".repeat(300)),
            ));
        }
        jsonl.push_str(&line(
            "u1",
            "user",
            "起動し直したら target/ を足してください",
        ));
        jsonl.push_str(&line(
            "a1",
            "assistant",
            "了解しました。起動し直した後に足します",
        ));
        jsonl.push_str(&line("c1", "user", "[ccc] Epic #3 が完了しました"));
        let file = t.path().join("main.jsonl");
        std::fs::write(&file, jsonl).unwrap();
        let chat = ChatStore::open_in_memory().unwrap();
        chat.watch(&file.display().to_string(), MAIN, None).unwrap();
        chat.ingest_all().unwrap();
        let mut mem = MainMemory::load(&board, Some(&chat));
        // 共通の決まりごとは ~/.ccc2/rules.db から読む（ここでは直接入れる）
        // 渡す先が Main・両方のものだけが入り、Epic Agent にだけ渡すものは入らない
        let rule = |id, text: &str, target| MemoryItem {
            id,
            text: text.into(),
            created_at: 0,
            updated_at: 0,
            target,
        };
        mem.common = vec![
            rule(1, "人間には日本語で、短く要点から話す。", RuleTarget::Main),
            rule(2, "/tmp を使わない", RuleTarget::Epic),
            rule(3, "両方に渡す約束", RuleTarget::Both),
        ];
        let a = Account::new("acct", 0);
        assert_eq!(a.main_recall_chars, 7000);
        let req = main_session(&a, &p, &mem).unwrap();
        let sp = flag(&req.argv, "--append-system-prompt").unwrap();
        assert!(sp.starts_with(MAIN_PROMPT), "役割の説明の後に記憶を足す");
        assert!(
            sp.contains("- [c1]（渡す先: Main）人間には日本語で"),
            "{sp}"
        );
        assert!(
            sp.contains("- [c3]（渡す先: Main・Epic Agent の両方）両方に渡す約束"),
            "{sp}"
        );
        assert!(
            !sp.contains("[c2]") && !sp.contains("/tmp を使わない"),
            "{sp}"
        );
        assert!(sp.contains("- [a1] target/ は片付けてよい"), "{sp}");
        assert!(
            sp.contains("- [m1] 起動し直した後に ccc の片付けの設定へ target/ を足す"),
            "{sp}"
        );
        assert!(
            sp.contains("**人間**: 起動し直したら target/ を足してください"),
            "{sp}"
        );
        assert!(
            sp.contains("**あなた**: 了解しました。起動し直した後に足します"),
            "{sp}"
        );
        assert!(
            sp.contains("**ccc2**: [ccc] Epic #3 が完了しました"),
            "{sp}"
        );
        // 道具は入れない（名前も引数も）
        let recent_part = &sp[sp.find("## 直近の会話").unwrap()..];
        assert!(!recent_part.contains("board_overview") && !sp.contains("引数は渡さない"));
        // 新しい方から 7000 文字まで: 最新は入り、最も古いものは入らない
        let recent = recent_conversation(&mem.chat, 7000);
        assert!(recent.chars().count() <= 7000);
        assert!(recent.chars().count() > 6500, "上限近くまで詰める");
        assert!(!recent.contains("古い依頼0 ") && recent.contains("古い依頼39 "));
        assert!(recent.ends_with("**ccc2**: [ccc] Epic #3 が完了しました\n\n"));
        // 上限は設定で変えられる
        let mut small = a.clone();
        small.main_recall_chars = 120;
        let sp = flag(
            &main_session(&small, &p, &mem).unwrap().argv,
            "--append-system-prompt",
        )
        .unwrap();
        assert!(
            sp.contains("新しい方から 120 文字まで") && !sp.contains("古い依頼39"),
            "{sp}"
        );
        assert!(sp.contains("[ccc] Epic #3 が完了しました"));
        // Claude Code の auto memory は使わない
        assert_eq!(
            req.env
                .get("CLAUDE_CODE_DISABLE_AUTO_MEMORY")
                .map(String::as_str),
            Some("1")
        );
        // 記憶が空でも起動できる
        let sp = flag(
            &main_session(&a, &p, &empty_memory()).unwrap().argv,
            "--append-system-prompt",
        )
        .unwrap();
        assert!(sp.contains("（なし）"));
    }

    #[test]
    fn recent_conversation_keeps_the_end_of_a_long_message() {
        let msg = |text: &str| ChatMessage {
            id: 1,
            agent: MAIN.into(),
            epic_id: None,
            role: ChatRole::Human,
            text: text.into(),
            created_at: 0,
            topic: None,
        };
        let long = format!("はじめ{}おわり", "い".repeat(500));
        let r = recent_conversation(&[msg(&long)], 100);
        assert!(r.chars().count() <= 100, "{}", r.chars().count());
        assert!(
            r.starts_with("**人間**: …") && r.contains("おわり") && !r.contains("はじめ"),
            "{r}"
        );
        assert_eq!(recent_conversation(&[], 100), "");
    }

    /// claude が差し込んだ知らせは記憶に入れない。人間の文に混ざった補足は除いて人間の文だけを入れる
    #[test]
    fn recent_conversation_leaves_out_injected_notices() {
        let msg = |role: ChatRole, text: &str| ChatMessage {
            id: 1,
            agent: MAIN.into(),
            epic_id: None,
            role,
            text: text.into(),
            created_at: 0,
            topic: None,
        };
        let chat = [
            msg(
                ChatRole::System(ccc2_board::SystemKind::Summary),
                "This session is being continued from a previous conversation. 要約",
            ),
            msg(
                ChatRole::Human,
                "<system-reminder>\n補足\n</system-reminder>\nログインを直して",
            ),
            msg(
                ChatRole::Human,
                "<system-reminder>\nだけ\n</system-reminder>",
            ),
            msg(
                ChatRole::System(ccc2_board::SystemKind::TaskNotice),
                "<task-notification>\n</task-notification>",
            ),
            msg(ChatRole::Assistant, "直しました"),
        ];
        assert_eq!(
            recent_conversation(&chat, 1000),
            "**人間**: ログインを直して\n\n**あなた**: 直しました\n\n"
        );
    }

    /// 入力の札はそのまま残り、thread_post で書いたものには宛先の Project を添える
    #[test]
    fn recent_conversation_keeps_tags_and_marks_posts() {
        let msg = |role: ChatRole, text: &str, post: Option<&str>| ChatMessage {
            id: 1,
            agent: MAIN.into(),
            epic_id: None,
            role,
            text: text.into(),
            created_at: 0,
            topic: post.map(|p| ccc2_board::topic::ToolTopic {
                project: Some(p.into()),
                epics: vec![],
            }),
        };
        let chat = [
            msg(ChatRole::Human, "[Project: ccc] 調子は？", None),
            msg(ChatRole::Assistant, "順調です", None),
            msg(ChatRole::Assistant, "#5 が失敗しました", Some("web")),
        ];
        assert_eq!(
            recent_conversation(&chat, 1000),
            "**人間**: [Project: ccc] 調子は？\n\n**あなた**: 順調です\n\n**あなた（thread_post: web）**: #5 が失敗しました\n\n"
        );
    }

    fn paths() -> (tempfile::TempDir, Paths) {
        let t = tempfile::tempdir().unwrap();
        let dir = t.path().join("acct");
        (t, Paths { dir })
    }

    /// 人間の好み（Epic の粒度・話し方）は決まりごとへ移し、役割と道具の使い方だけを残す。記憶の使い方を書く
    #[test]
    fn review_epics_get_the_pr_and_the_steps() {
        let b = Board::open_in_memory().unwrap();
        let e = b
            .create_epic(&NewEpic::new("PR #12 のレビュー", "g"))
            .unwrap();
        let t = ccc2_board::PrReviewTarget {
            epic_id: e.id,
            project_id: 1,
            number: 12,
            state: ccc2_board::FetchState::Ready,
            data: ccc2_board::PrInfoData {
                title: "Add retry".into(),
                head_sha: "b".repeat(40),
                merge_base: "a".repeat(40),
                base_ref: "main".into(),
                ..Default::default()
            },
            error: None,
        };
        let first = worker_first_prompt(&e, None, Some(&t));
        assert!(first.contains("PR #12「Add retry」"), "{first}");
        assert!(first.contains("detached HEAD"));
        assert!(first.contains(&format!("git diff {}..HEAD", "a".repeat(40))));
        assert!(!first.contains("このブランチにコミット"));
        let sp = worker_system_prompt(&e, None, &[], true);
        assert!(sp.contains("pr_review_summary(changes="));
        assert!(!worker_system_prompt(&e, None, &[], false).contains("pr_review_comment"));
        assert!(MAIN_PROMPT.contains("review_pr=N"));
    }

    #[test]
    fn main_prompt_keeps_roles_and_moves_preferences_to_rules() {
        assert!(!MAIN_PROMPT.contains("細かく分けすぎません"));
        assert!(!MAIN_PROMPT.contains("短く要点から"));
        for rule in ccc2_board::memory::DEFAULT_COMMON_RULES {
            assert!(!MAIN_PROMPT.contains(rule));
        }
        assert!(MAIN_PROMPT.contains("人間が承諾・指示したときだけ"));
        assert!(!MAIN_PROMPT.contains("Project を作るのは人間です"));
        assert!(MAIN_PROMPT.contains("CLAUDE_CONDUCT.md は使いません"));
        assert!(MAIN_PROMPT.contains("memo の remove"));
        assert!(MAIN_PROMPT.contains("決まりごと（下の「記憶」）に従います"));
    }

    /// server instructions から移した内容（当て先の指定・フィーチャーブランチ・review_resolve・change_drop・自動の片付け・記憶・連携・kind=diff）と、
    /// 道具をまとめて読み込む指示が役割の説明にある（P6・P8）
    #[test]
    fn role_prompts_carry_what_server_instructions_had() {
        for w in [
            "feature にその名前を渡します",
            "review_fix=true",
            "本文だけの承認（行のスレッドの無い LGTM）",
            "行のスレッドが無くても（本文だけでも）直す指摘",
            "対象ブランチは、epic_create のたびにあなたが判断して",
            "分からなければ推測せず人間に聞きます",
            "feature_update(state=merged, successor=…)",
            "自分の判断でマージしてはいけません",
            "review_resolve",
            "あなたの判断で承認してはいけません",
            "change_drop",
            "3 日たつと",
            "git branch <ブランチ> <コミット>",
            "人間が承諾・指示したときだけ",
            "memo の edit",
            "link_accept",
            "上のレベルで知った内容を、下のレベルのアカウントへ伝えてはいけません",
            "peer_overview / peer_epic で読め（書けません）",
            "epic_get(view=review)",
            "merge_approve",
            "state=all",
            "select:mcp__ccc2__board_overview,",
            "MCP の server instructions には書いていません",
            "人間が作るように頼んだときだけ project_create",
            "自分の判断では作りません",
            // plugin の道具（入れる・外すは人間の確認を作るだけ。起動し直しは ccc2 が人間に聞く。D9）
            "plugin_install_request(plugin, to, reason)",
            "plugin_remove_request(plugin, reason)",
            "あなたは起動し直しを決めず",
            // MCP の gateway（同意は人間が画面のボタンで行う）
            "mcp_auth_request(server, reason)",
            "mcp_status",
        ] {
            assert!(MAIN_PROMPT.contains(w), "Main の役割の説明に「{w}」が無い");
        }
        for w in [
            "kind=diff",
            "diff: 既存のファイルへの変更",
            "行ごとのコメント（ファイル:行）",
            "since=last_review",
            "Task は大きめに切ります",
            "select:mcp__ccc2__my_epic,",
            "目的（goal）の全文は入っていません",
            "MCP の server instructions には書いていません",
        ] {
            let w = if w == "kind=diff" { "- diff:" } else { w };
            assert!(
                WORKER_PROMPT.contains(w),
                "Epic Agent の役割の説明に「{w}」が無い"
            );
        }
        assert!(MANUAL_WORKER_PROMPT.contains("select:mcp__ccc2__my_epic,"));
        assert!(MANUAL_WORKER_PROMPT.contains("epic_define"));
        // PR を作る処理・Bundle は外した
        for p in [MAIN_PROMPT, WORKER_PROMPT, MANUAL_WORKER_PROMPT] {
            for w in ["bundle_", "Bundle", "mode=pr", "PR 用", "変更スタック"] {
                assert!(!p.contains(w), "役割の説明に「{w}」が残っている");
            }
        }
    }

    /// 人間が決めることを残したまま閉じないよう、Epic Agent には完了の前に聞く・試し直す・欄に書くことを、
    /// Main session には form で人間に確かめて decisions を付けることを既定で渡す。
    #[test]
    fn role_prompts_route_open_decisions_to_the_human() {
        for w in [
            "なるべく完了を報告する前に ask で聞き",
            "コミットした直しを、その後に試し直して",
            "kind=unverified",
            "report_done の open_decisions に 1 件ずつ書きます",
            "recommend: 推し",
        ] {
            assert!(
                WORKER_PROMPT.contains(w),
                "Epic Agent の役割の説明に「{w}」が無い"
            );
        }
        for w in [
            "open_decisions",
            "kind=unverified",
            "報告の前に試し直します",
        ] {
            assert!(
                MANUAL_WORKER_PROMPT.contains(w),
                "手動の Epic Agent の役割の説明に「{w}」が無い"
            );
        }
        for w in [
            "あなたの判断で決めずに、form で人間に確かめます",
            "decisions に 1 件ごとに answer",
            "どちらも無いと閉じられません",
        ] {
            assert!(MAIN_PROMPT.contains(w), "Main の役割の説明に「{w}」が無い");
        }
    }

    #[test]
    fn main_prompt_explains_cleanup_suggestion() {
        assert!(MAIN_PROMPT.contains("今度からこの Project では、これを自動で片付けますか？"));
        assert!(MAIN_PROMPT.contains("人間の承諾なしに足してはいけません"));
        assert!(MAIN_PROMPT.contains("project_cleanup"));
    }

    /// エージェントの MCP 設定（ccc2-mcp に渡す引数）。
    fn mcp_args_of(paths: &Paths, agent: &str) -> Vec<String> {
        let s = std::fs::read_to_string(paths.mcp_dir().join(format!("{agent}.json"))).unwrap();
        let v: serde_json::Value = serde_json::from_str(&s).unwrap();
        v["mcpServers"]["ccc2"]["args"]
            .as_array()
            .unwrap()
            .iter()
            .map(|a| a.as_str().unwrap().to_string())
            .collect()
    }

    fn flag(argv: &[String], f: &str) -> Option<String> {
        argv.iter()
            .position(|a| a == f)
            .and_then(|i| argv.get(i + 1))
            .cloned()
    }

    fn epic(permission_mode: Option<&str>) -> Epic {
        let b = Board::open_in_memory().unwrap();
        b.create_epic(&NewEpic {
            cwd: "/w".into(),
            permission_mode: permission_mode.map(str::to_string),
            ..NewEpic::new("調べる", "目的")
        })
        .unwrap()
    }

    #[test]
    fn main_session_gets_account_links_but_workers_do_not() {
        let (_t, p) = paths();
        let mut a = Account::new("acct", 0);
        a.main_model = Some("opus".into());
        let req = main_session(&a, &p, &empty_memory()).unwrap();
        assert_eq!(flag(&req.argv, "--model").as_deref(), Some("opus"));
        assert_eq!(
            flag(&req.argv, "--allowedTools").as_deref(),
            Some("mcp__ccc2")
        );
        let args = mcp_args_of(&p, MAIN);
        assert_eq!(flag(&args, "--role").as_deref(), Some("main"));
        assert_eq!(flag(&args, "--account").as_deref(), Some("acct"));
        assert!(flag(&args, "--root").is_some());
        // 作業ディレクトリは既定でアカウント専用の空のディレクトリ（ホームではない）
        assert_eq!(req.cwd, Some(p.main_dir().display().to_string()));
        assert!(p.main_dir().is_dir());
        a.main_cwd = Some("/src".into());
        assert_eq!(
            main_session(&a, &p, &empty_memory())
                .unwrap()
                .cwd
                .as_deref(),
            Some("/src")
        );

        let t = epic(None);
        worker(&a, &p, &t, None, &[], None).unwrap();
        let args = mcp_args_of(&p, &t.agent_name());
        assert_eq!(flag(&args, "--role").as_deref(), Some("worker"));
        assert_eq!(flag(&args, "--epic"), Some(t.id.to_string()));
        assert!(
            flag(&args, "--account").is_none(),
            "Epic Agent に連携の道具は渡さない"
        );
    }

    /// plugin の束は、Main session と Epic Agent の起動の引数に `--plugin-dir`（写しごと）で渡る
    #[test]
    fn plugin_bundles_reach_main_and_epic_agents_by_plugin_dir() {
        use ccc2_board::plugins::{Catalog, CatalogEntry, Origin, Selection, Target};
        let t = tempfile::tempdir().unwrap();
        let root = t.path();
        let p = Paths {
            dir: root.join("accounts").join("acct"),
        };
        let mut a = Account::new("acct", 0);
        a.level = ccc2_board::Level::A;
        // 束が空なら引数を足さない（今までと同じ）
        let req = main_session(&a, &p, &empty_memory()).unwrap();
        assert!(!req.argv.contains(&"--plugin-dir".to_string()));

        let mut cat = Catalog::default();
        for (name, level) in [
            ("acme-bridge", ccc2_board::Level::A),
            ("acme-notes", ccc2_board::Level::B),
        ] {
            let body = root.join("plugins/store/cache/acme-market").join(name);
            std::fs::create_dir_all(body.join(".claude-plugin")).unwrap();
            std::fs::write(
                body.join(".claude-plugin/plugin.json"),
                format!(r#"{{"name":"{name}"}}"#),
            )
            .unwrap();
            cat.plugins.insert(
                format!("{name}@acme-market"),
                CatalogEntry {
                    name: name.into(),
                    marketplace: "acme-market".into(),
                    version: "1.0.0".into(),
                    path: body,
                    git_sha: None,
                    level,
                    first_account: "acct".into(),
                    origin: Origin::Store,
                    added_at: 0,
                    mcp: vec![],
                },
            );
        }
        cat.save(root).unwrap();
        let mut sel = Selection::default();
        sel.upsert("acme-bridge@acme-market", Target::Main);
        sel.upsert("acme-notes@acme-market", Target::Both);
        sel.save(&p.dir).unwrap();

        let dirs = |argv: &[String]| -> Vec<String> {
            argv.windows(2)
                .filter(|w| w[0] == "--plugin-dir")
                // <世代>/<marketplace>/<plugin>/<バージョン> の plugin の名前
                .map(|w| w[1].rsplit('/').nth(1).unwrap().to_string())
                .collect()
        };
        let req = main_session(&a, &p, &empty_memory()).unwrap();
        assert_eq!(dirs(&req.argv), ["acme-bridge", "acme-notes"]);
        let w = worker(&a, &p, &epic(None), None, &[], None).unwrap();
        assert_eq!(
            dirs(&w.argv),
            ["acme-notes"],
            "出す先が Main だけのものは Epic Agent に渡さない"
        );
        // 最初の入力（最後の引数）は --plugin-dir に取り込まれない
        assert!(!w.argv[w.argv.len() - 2].starts_with("--plugin-dir"));
        // レベルの低いアカウントには上のレベルの plugin を渡さない
        a.level = ccc2_board::Level::B;
        let req = main_session(&a, &p, &empty_memory()).unwrap();
        assert_eq!(dirs(&req.argv), ["acme-notes"]);
    }

    /// gateway を使うアカウント: profile/mcp.json の http・sse・stdio は ccc2 のアカウントの plugin（gateway 向け）に移り、
    /// `--mcp-config` には残り（知らない種類）だけ。`ccc2 exec --gateway` でポート・鍵を渡す。切れば今までどおり
    #[test]
    fn gateway_accounts_move_http_mcp_to_the_gateway() {
        let t = tempfile::tempdir().unwrap();
        let p = Paths {
            dir: t.path().join("accounts").join("acct"),
        };
        std::fs::create_dir_all(p.profile()).unwrap();
        std::fs::write(
            p.profile().join("mcp.json"),
            r#"{"mcpServers": {"notes": {"type": "http", "url": "https://notes.example.invalid/mcp"},
                "local": {"command": "acme-local"},
                "socket": {"type": "ws", "url": "wss://ws.example.invalid/mcp"}}}"#,
        )
        .unwrap();
        let mut a = Account::new("acct", 0);
        let off = main_session(&a, &p, &empty_memory()).unwrap();
        assert!(
            off.argv
                .contains(&p.profile().join("mcp.json").display().to_string())
        );
        assert!(!off.argv.contains(&"--gateway".to_string()));
        assert!(!off.argv.contains(&"--plugin-dir".to_string()));

        a.mcp_gateway = true;
        let on = main_session(&a, &p, &empty_memory()).unwrap();
        let i = on.argv.iter().position(|x| x == "--gateway").unwrap();
        assert_eq!(on.argv[i + 1], p.dir.display().to_string());
        assert!(
            i < on.argv.iter().position(|x| x == "--").unwrap(),
            "ccc2 exec の指定"
        );
        let direct = p.mcp_dir().join("profile-direct.json");
        assert!(on.argv.contains(&direct.display().to_string()));
        assert!(
            !on.argv
                .contains(&p.profile().join("mcp.json").display().to_string())
        );
        let d: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&direct).unwrap()).unwrap();
        assert!(d["mcpServers"]["socket"].is_object());
        assert!(d["mcpServers"].get("notes").is_none() && d["mcpServers"].get("local").is_none());
        let dirs: Vec<&String> = on
            .argv
            .windows(2)
            .filter(|w| w[0] == "--plugin-dir")
            .map(|w| &w[1])
            .collect();
        assert_eq!(dirs.len(), 1);
        assert!(dirs[0].ends_with("ccc2/account"));
        let w = worker(&a, &p, &epic(None), None, &[], None).unwrap();
        assert!(w.argv.contains(&"--gateway".to_string()));
    }

    /// claude.ai のコネクタ（F68 の D7）: 既定は今のまま（何も渡さない）。切ったアカウントは Main session・Epic Agent に
    /// `ENABLE_CLAUDEAI_MCP_SERVERS=false` を渡す（claude は claude.ai のコネクタを読み込まない）
    #[test]
    fn claude_ai_connectors_can_be_turned_off_per_account() {
        let t = tempfile::tempdir().unwrap();
        let p = Paths {
            dir: t.path().join("accounts").join("acct"),
        };
        let mut a = Account::new("acct", 0);
        assert!(a.claude_ai_connectors, "既定は入");
        let on = main_session(&a, &p, &empty_memory()).unwrap();
        assert!(!on.env.contains_key(CLAUDE_AI_CONNECTORS_ENV));
        a.claude_ai_connectors = false;
        let off = main_session(&a, &p, &empty_memory()).unwrap();
        assert_eq!(off.env[CLAUDE_AI_CONNECTORS_ENV], "false");
        let w = worker(&a, &p, &epic(None), None, &[], None).unwrap();
        assert_eq!(w.env[CLAUDE_AI_CONNECTORS_ENV], "false");
        // 人間が env に書いた値より設定を優先する
        a.env.insert(CLAUDE_AI_CONNECTORS_ENV.into(), "true".into());
        let off = main_session(&a, &p, &empty_memory()).unwrap();
        assert_eq!(off.env[CLAUDE_AI_CONNECTORS_ENV], "false");
        // config.json: 既定（入）は書かない。切ると false を書く
        let v = serde_json::to_value(Account::new("x", 0)).unwrap();
        assert!(v.get("claude_ai_connectors").is_none());
        let mut b = Account::new("x", 0);
        b.claude_ai_connectors = false;
        assert_eq!(
            serde_json::to_value(&b).unwrap()["claude_ai_connectors"],
            false
        );
        let back: Account = serde_json::from_value(serde_json::json!({"id": "x"})).unwrap();
        assert!(back.claude_ai_connectors);
    }

    #[test]
    fn worker_may_use_the_shared_directories() {
        let (t, p) = paths();
        let a = Account::new("acct", 0);
        let pdir = t.path().join("proj");
        std::fs::create_dir_all(pdir.join("data/out")).unwrap();
        let project = Project {
            id: 1,
            name: "p".into(),
            host: None,
            dir: pdir.display().to_string(),
            color: 0,
            created_at: 0,
            updated_at: 0,
            // 無いものは渡さない
            shared: vec!["data/out".into(), "missing".into()],
            copied: vec![],
            cleanup: vec![],
            instructions: String::new(),
            auto_cleanup_off: false,
            created_by: "human".into(),
            trunk: None,
            trunk_merge: true,
            pr_merge_method: ccc2_board::PrMergeMethod::Squash,
            merge_test: String::new(),
        };
        let req = worker(&a, &p, &epic(None), Some(&project), &[], None).unwrap();
        let real = std::fs::canonicalize(pdir.join("data/out")).unwrap();
        let dirs: Vec<&String> = req
            .argv
            .windows(2)
            .filter(|w| w[0] == "--add-dir")
            .map(|w| &w[1])
            .collect();
        assert_eq!(dirs, [&real.display().to_string()]);
        // 最初の入力（最後の引数）を --add-dir が取り込まない位置に置く
        let at = req.argv.iter().position(|x| x == "--add-dir").unwrap();
        assert_eq!(req.argv[at + 2], "--allowedTools");
    }

    /// 本物の claude で確かめるための準備（手で動かす。docs/ccc2-trust-prompts.md）。
    /// `CCC2_TRUST_SELFTEST=<一時のディレクトリ>` の下の `repo`（git のリポジトリ。中に `experiments`）を
    /// Project、`work` を作業ディレクトリとして、Epic Agent の起動の前と同じ記録を
    /// `<一時のディレクトリ>/acct/claude/.claude.json` に書く。そのあと CLAUDE_CONFIG_DIR をそこに向けて
    /// `claude --add-dir <repo/experiments>` を起動し、確認が出ないことを確かめる。
    #[test]
    #[ignore]
    fn trust_selftest_prepare() {
        let root = std::path::PathBuf::from(std::env::var("CCC2_TRUST_SELFTEST").unwrap());
        let p = Paths {
            dir: root.join("acct"),
        };
        let project = Project {
            id: 1,
            name: "p".into(),
            host: None,
            dir: root.join("repo").display().to_string(),
            color: 0,
            created_at: 0,
            updated_at: 0,
            shared: vec!["experiments".into()],
            copied: vec![],
            cleanup: vec![],
            instructions: String::new(),
            auto_cleanup_off: false,
            created_by: "human".into(),
            trunk: None,
            trunk_merge: true,
            pr_merge_method: ccc2_board::PrMergeMethod::Squash,
            merge_test: String::new(),
        };
        let cwd = std::fs::canonicalize(root.join("work")).unwrap();
        let trust = trusted_dirs(Some(&project));
        std::fs::create_dir_all(p.claude_dir()).unwrap();
        crate::profile::prepare_claude_json(&p, &trust_list(&cwd.display().to_string(), &trust))
            .unwrap();
        let a = Account::new("acct", 0);
        let req = worker(&a, &p, &epic(None), Some(&project), &[], None).unwrap();
        let dirs: Vec<&String> = req
            .argv
            .windows(2)
            .filter(|w| w[0] == "--add-dir")
            .map(|w| &w[1])
            .collect();
        println!("trust={trust:?} add_dir={dirs:?}");
    }

    /// 起動の前に信頼済みにするのは、登録した Project のディレクトリと、--add-dir で渡す共有するディレクトリだけ。
    /// 信頼の記録には、--add-dir で渡すのと同じ実体のパスを使う
    #[test]
    fn trusts_only_registered_directories_before_launch() {
        let (t, p) = paths();
        let a = Account::new("acct", 0);
        let pdir = t.path().join("proj");
        std::fs::create_dir_all(pdir.join("data/out")).unwrap();
        std::fs::create_dir_all(t.path().join("other")).unwrap();
        let mut project = Project {
            id: 1,
            name: "p".into(),
            host: None,
            dir: pdir.display().to_string(),
            color: 0,
            created_at: 0,
            updated_at: 0,
            shared: vec!["data/out".into(), "missing".into()],
            copied: vec![],
            cleanup: vec![],
            instructions: String::new(),
            auto_cleanup_off: false,
            created_by: "human".into(),
            trunk: None,
            trunk_merge: true,
            pr_merge_method: ccc2_board::PrMergeMethod::Squash,
            merge_test: String::new(),
        };
        let real = |d: &std::path::Path| std::fs::canonicalize(d).unwrap().display().to_string();
        let trust = trusted_dirs(Some(&project));
        assert_eq!(trust, [real(&pdir), real(&pdir.join("data/out"))]);
        // --add-dir で渡すものはすべて信頼済みにする
        let req = worker(&a, &p, &epic(None), Some(&project), &[], None).unwrap();
        for w in req.argv.windows(2).filter(|w| w[0] == "--add-dir") {
            assert!(trust.contains(&w[1]), "{}", w[1]);
        }
        // 登録の無い場所（Project の外・無いもの）は含まない
        assert!(
            !trust
                .iter()
                .any(|d| d.ends_with("/other") || d.ends_with("/missing"))
        );
        // Project が無い・リモートの Project なら何も信頼しない
        assert!(trusted_dirs(None).is_empty());
        project.host = Some("remote-host".into());
        assert!(trusted_dirs(Some(&project)).is_empty());

        // 準備で作業ディレクトリと合わせて .claude.json に記録する（重なりは 1 つにする）
        let cwd = real(&t.path().join("other"));
        let trust = trusted_dirs(Some(&Project {
            host: None,
            ..project
        }));
        std::fs::create_dir_all(p.claude_dir()).unwrap();
        crate::profile::prepare_claude_json(&p, &trust_list(&cwd, &trust)).unwrap();
        let v: serde_json::Value =
            serde_json::from_slice(&std::fs::read(p.claude_dir().join(".claude.json")).unwrap())
                .unwrap();
        let keys: Vec<&String> = v["projects"].as_object().unwrap().keys().collect();
        assert_eq!(keys.len(), 3, "{keys:?}");
        for k in [&cwd, &real(&pdir), &real(&pdir.join("data/out"))] {
            assert_eq!(v["projects"][k]["hasTrustDialogAccepted"], true, "{k}");
        }
    }

    /// 手動の Epic の Epic Agent は、役割の説明と最初の入力が分かれ、自分で作業を始めずに人間の指示を待つ
    #[test]
    fn manual_epic_agent_waits_for_the_human() {
        let (_t, p) = paths();
        let a = Account::new("acct", 0);
        let mut e = epic(None);
        e.manual = true;
        e.title = String::new();
        let req = worker(&a, &p, &e, None, &[], None).unwrap();
        assert!(req.argv.iter().any(|x| x == MANUAL_WORKER_PROMPT));
        assert!(!req.argv.iter().any(|x| x == WORKER_PROMPT));
        let last = req.argv.last().unwrap();
        assert!(
            last.contains("手動の Epic") && last.contains("人間の指示を待って"),
            "{last}"
        );
        assert!(!last.contains("作業を始めてください"));
        assert!(
            MANUAL_WORKER_PROMPT.contains("epic_define")
                && MANUAL_WORKER_PROMPT.contains("推測で書いてはいけません")
        );
        // 再開のときも人間の指示を待つ
        assert!(resume_prompt(&e).contains("人間の指示を待って"));
        // 普通の Epic は今まで通り
        let req = worker(&a, &p, &epic(None), None, &[], None).unwrap();
        assert!(req.argv.iter().any(|x| x == WORKER_PROMPT));
    }

    /// 設定で足したディレクトリが、Main session・Epic Agent・ログインの PATH の前に入る
    #[test]
    fn agents_get_the_extra_path_first() {
        let t = tempfile::tempdir().unwrap();
        // `~/.ccc2/accounts/<ID>` と同じ並び（2 つ上に config.json）
        let p = Paths {
            dir: t.path().join("accounts").join("acct"),
        };
        let mut a = Account::new("acct", 0);
        let path = |r: &RunRequest| r.env.get("PATH").cloned().unwrap_or_default();
        // 設定が無ければ（古い設定）、取り込んだ PATH のまま
        let req = worker(&a, &p, &epic(None), None, &[], None).unwrap();
        assert_eq!(
            path(&req),
            crate::search_path::compose(&[], &crate::search_path::base())
        );
        std::fs::write(
            t.path().join("config.json"),
            r#"{"accounts":[{"id":"acct"}],"extra_path":["/opt/tools/bin","/usr/bin"]}"#,
        )
        .unwrap();
        a.env.insert("PATH".into(), "/usr/bin:/bin".into());
        for req in [
            worker(&a, &p, &epic(None), None, &[], None).unwrap(),
            main_session(&a, &p, &empty_memory()).unwrap(),
            login(&a, &p),
        ] {
            assert_eq!(path(&req), "/opt/tools/bin:/usr/bin:/bin");
        }
    }

    #[test]
    fn worker_permission_mode_prefers_the_epic() {
        let (_t, p) = paths();
        let mut a = Account::new("acct", 0);
        a.worker_permission_mode = Some("acceptEdits".into());
        let req = worker(&a, &p, &epic(None), None, &[], None).unwrap();
        assert_eq!(
            flag(&req.argv, "--permission-mode").as_deref(),
            Some("acceptEdits")
        );
        let req = worker(&a, &p, &epic(Some("plan")), None, &[], None).unwrap();
        assert_eq!(
            flag(&req.argv, "--permission-mode").as_deref(),
            Some("plan")
        );
        // 最初の指示は最後の引数で、Epic の番号とタイトルを含む。目的（goal）の全文は my_epic で読ませる
        let last = req.argv.last().unwrap();
        assert!(last.contains("Epic #1「調べる」"), "{last}");
        assert!(
            last.contains("目的・完了条件は my_epic で読んでください"),
            "{last}"
        );
        assert!(!last.contains("## 目的"), "{last}");
        assert_eq!(req.cwd.as_deref(), Some("/w"));
    }

    /// 最初の入力に goal の全文を入れない（my_epic と二重に渡さない）。作業場所の説明は残す
    #[test]
    fn worker_first_prompt_leaves_the_goal_to_my_epic() {
        let b = Board::open_in_memory().unwrap();
        let e = b
            .create_epic(&NewEpic {
                cwd: "/w".into(),
                ..NewEpic::new("直す", "長い目的の本文 GOAL-TEXT")
            })
            .unwrap();
        let mut e = b.get_epic(e.id).unwrap();
        let s = worker_first_prompt(&e, None, None);
        assert!(!s.contains("GOAL-TEXT"), "{s}");
        assert!(
            s.contains("Epic #1「直す」") && s.contains("my_epic"),
            "{s}"
        );
        e.branch = Some("ccc/epic-1".into());
        let s = worker_first_prompt(&e, None, None);
        assert!(s.contains("## 作業場所") && s.contains("ccc/epic-1"), "{s}");
        assert!(!s.contains("GOAL-TEXT"), "{s}");
    }

    /// Epic Agent も Claude Code の auto memory を使わない（引き継ぎは handoff。Main session と同じ）
    #[test]
    fn worker_does_not_use_auto_memory() {
        let (_t, p) = paths();
        let a = Account::new("acct", 0);
        let req = worker(&a, &p, &epic(None), None, &[], None).unwrap();
        assert_eq!(
            req.env
                .get("CLAUDE_CODE_DISABLE_AUTO_MEMORY")
                .map(String::as_str),
            Some("1")
        );
    }

    /// Project の追加の指示は、その Project の Epic Agent の役割の説明にだけ入る。
    /// 起こし直し（--resume）でも今の設定から入り、worktree にファイルを作らない
    #[test]
    fn project_instructions_reach_only_that_projects_epic_agents() {
        let (t, p) = paths();
        let a = Account::new("acct", 0);
        let b = Board::open_in_memory().unwrap();
        let mine = b
            .create_project(&NewProject {
                name: "mine".into(),
                dir: "/w".into(),
                instructions: "  - CLAUDE_CONDUCT.md を置いて管理する\n".into(),
                ..Default::default()
            })
            .unwrap();
        let other = b
            .create_project(&NewProject {
                name: "other".into(),
                dir: "/o".into(),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(mine.instructions, "- CLAUDE_CONDUCT.md を置いて管理する");
        let wt = t.path().join("wt");
        std::fs::create_dir_all(&wt).unwrap();
        let e = |pid: i64| {
            b.create_epic(&NewEpic {
                cwd: wt.display().to_string(),
                project_id: Some(pid),
                ..NewEpic::new("調べる", "目的")
            })
            .unwrap()
        };
        let req = worker(&a, &p, &e(mine.id), Some(&mine), &[], None).unwrap();
        let sp = flag(&req.argv, "--append-system-prompt").unwrap();
        assert!(sp.starts_with(WORKER_PROMPT), "役割の説明が先");
        assert!(sp.contains("# Project「mine」の追加の指示"));
        assert!(sp.contains("- CLAUDE_CONDUCT.md を置いて管理する"));
        // 最初の入力（最後の引数）には入れない（役割の説明に 1 度だけ）
        assert!(!req.argv.last().unwrap().contains("CLAUDE_CONDUCT"));

        let req = worker(&a, &p, &e(other.id), Some(&other), &[], None).unwrap();
        let sp = flag(&req.argv, "--append-system-prompt").unwrap();
        assert_eq!(sp, WORKER_PROMPT);
        let req = worker(&a, &p, &e(mine.id), None, &[], None).unwrap();
        assert_eq!(
            flag(&req.argv, "--append-system-prompt").unwrap(),
            WORKER_PROMPT
        );

        // 手動の Epic にも入る
        let mut manual = e(mine.id);
        manual.manual = true;
        let sp = worker_system_prompt(&manual, Some(&mine), &[], false);
        assert!(sp.starts_with(MANUAL_WORKER_PROMPT) && sp.contains("CLAUDE_CONDUCT.md"));

        // 直したら次の起動（前の会話を続ける --resume）から効く
        let mine = b
            .update_project(
                mine.id,
                &NewProject {
                    name: "mine".into(),
                    dir: "/w".into(),
                    instructions: "直した指示".into(),
                    ..Default::default()
                },
            )
            .unwrap();
        let mut resumed = e(mine.id);
        resumed.session_id = Some("sid-1".into());
        let conv = p.claude_dir().join("projects").join("x");
        std::fs::create_dir_all(&conv).unwrap();
        std::fs::write(conv.join("sid-1.jsonl"), "{}").unwrap();
        let req = worker(&a, &p, &resumed, Some(&mine), &[], None).unwrap();
        assert_eq!(flag(&req.argv, "--resume").as_deref(), Some("sid-1"));
        let sp = flag(&req.argv, "--append-system-prompt").unwrap();
        assert!(sp.contains("直した指示") && !sp.contains("CLAUDE_CONDUCT"));

        // worktree には何も作らない
        assert_eq!(std::fs::read_dir(&wt).unwrap().count(), 0);
    }

    /// アカウント共通の決まりごとのうち、渡す先が Epic Agent・両方のものだけが、普通の Epic・手動の Epic・
    /// 開き直し（--resume）の役割の説明に入る。Main にだけ渡すもの・アカウントの決まりごとは入らない
    #[test]
    fn epic_agents_get_rules_for_epic_agents() {
        let (_t, p) = paths();
        let a = Account::new("acct", 0);
        let rule = |id, text: &str, target| MemoryItem {
            id,
            text: text.into(),
            created_at: 0,
            updated_at: 0,
            target,
        };
        let rules = vec![
            rule(1, "Main だけの約束", RuleTarget::Main),
            rule(6, "/tmp を使わない", RuleTarget::Epic),
            rule(7, "両方に渡す約束", RuleTarget::Both),
        ];
        let project = Project {
            id: 1,
            name: "mine".into(),
            host: None,
            dir: "/w".into(),
            color: 0,
            created_at: 0,
            updated_at: 0,
            shared: vec![],
            copied: vec![],
            cleanup: vec![],
            instructions: "Project の指示".into(),
            auto_cleanup_off: false,
            created_by: "human".into(),
            trunk: None,
            trunk_merge: true,
            pr_merge_method: ccc2_board::PrMergeMethod::Squash,
            merge_test: String::new(),
        };
        let check = |sp: &str, head: &str| {
            assert!(sp.starts_with(head), "役割の説明が先");
            assert!(sp.contains("# 人間の決まりごと（アカウント共通）"), "{sp}");
            assert!(sp.contains("- [c6] /tmp を使わない"), "{sp}");
            assert!(sp.contains("- [c7] 両方に渡す約束"), "{sp}");
            assert!(!sp.contains("Main だけの約束"), "{sp}");
            assert!(sp.contains("Project の指示"), "Project の追加の指示も残る");
        };
        let req = worker(&a, &p, &epic(None), Some(&project), &rules, None).unwrap();
        check(
            &flag(&req.argv, "--append-system-prompt").unwrap(),
            WORKER_PROMPT,
        );
        let mut manual = epic(None);
        manual.manual = true;
        let req = worker(&a, &p, &manual, None, &rules, None).unwrap();
        let sp = flag(&req.argv, "--append-system-prompt").unwrap();
        assert!(sp.starts_with(MANUAL_WORKER_PROMPT) && sp.contains("- [c6] /tmp を使わない"));
        // 開き直し（前の会話を続ける）でも、その時点の一覧を渡す
        let mut resumed = epic(None);
        resumed.session_id = Some("sid-9".into());
        let conv = p.claude_dir().join("projects").join("x");
        std::fs::create_dir_all(&conv).unwrap();
        std::fs::write(conv.join("sid-9.jsonl"), "{}").unwrap();
        let req = worker(&a, &p, &resumed, Some(&project), &rules, None).unwrap();
        assert_eq!(flag(&req.argv, "--resume").as_deref(), Some("sid-9"));
        check(
            &flag(&req.argv, "--append-system-prompt").unwrap(),
            WORKER_PROMPT,
        );
        // Epic Agent に渡すものが無ければ節を足さない
        let req = worker(&a, &p, &epic(None), None, &rules[..1], None).unwrap();
        assert_eq!(
            flag(&req.argv, "--append-system-prompt").unwrap(),
            WORKER_PROMPT
        );
    }

    #[test]
    fn secrets_wrap_the_command_with_ccc2_exec() {
        let mut a = Account::new("acct", 0);
        let argv = vec!["claude".to_string()];
        assert_eq!(wrap(&a, None, argv.clone()), argv);
        a.secrets.insert("GH_TOKEN".into(), "github".into());
        let v = wrap(&a, None, argv);
        assert_eq!(v[1], "exec");
        assert_eq!(flag(&v, "--secret").as_deref(), Some("GH_TOKEN=github"));
        // 値そのものは引数に入らない（名前だけ）。本来のコマンドは -- の後
        assert_eq!(&v[v.len() - 2..], ["--", "claude"]);
    }

    #[test]
    fn main_and_epic_agents_go_through_the_relay_but_login_does_not() {
        let (_t, p) = paths();
        let a = Account::new("acct", 0);
        let req = worker(&a, &p, &epic(None), None, &[], None).unwrap();
        let v = &req.argv;
        assert_eq!(v[1], "exec");
        assert_eq!(
            flag(v, "--relay").as_deref(),
            Some(p.dir.display().to_string().as_str())
        );
        assert_eq!(flag(v, "--agent").as_deref(), Some("epic-1"));
        assert_eq!(flag(v, "--epic").as_deref(), Some("1"));
        // claude には中継の URL をファイルで渡す（合言葉はコマンドラインに載せない）
        let settings = flag(v, "--settings").unwrap();
        assert!(
            settings.ends_with("relay/epic-1.settings.json"),
            "{settings}"
        );
        assert!(!v.iter().any(|x| x.contains("127.0.0.1")));
        let req = main_session(&a, &p, &empty_memory()).unwrap();
        assert_eq!(flag(&req.argv, "--agent").as_deref(), Some(MAIN));
        assert!(flag(&req.argv, "--epic").is_none());
        let req = login(&a, &p);
        assert!(flag(&req.argv, "--relay").is_none() && flag(&req.argv, "--settings").is_none());
    }

    #[test]
    fn epic_agent_resumes_the_previous_conversation() {
        let (_t, p) = paths();
        let a = Account::new("acct", 0);
        let mut e = epic(None);
        let req = worker(&a, &p, &e, None, &[], None).unwrap();
        assert!(flag(&req.argv, "--resume").is_none());
        e.session_id = Some("sess-9".into());
        // 会話の記録が無ければ続けられないので、Task Board の状態から続けるよう新しく起動する
        assert!(!can_resume(&p, &e));
        let req = worker(&a, &p, &e, None, &[], None).unwrap();
        assert!(flag(&req.argv, "--resume").is_none());
        let first = req.argv.last().unwrap();
        assert!(
            first.contains("Epic #1") && first.contains("前の会話を続けられない"),
            "{first}"
        );
        // 記録があれば前の会話を続ける
        let proj = p.claude_dir().join("projects").join("-tmp-wt");
        std::fs::create_dir_all(&proj).unwrap();
        std::fs::write(proj.join("sess-9.jsonl"), "{}").unwrap();
        assert!(can_resume(&p, &e));
        let req = worker(&a, &p, &e, None, &[], None).unwrap();
        assert_eq!(flag(&req.argv, "--resume").as_deref(), Some("sess-9"));
        assert!(req.argv.last().unwrap().contains("再開"));
        assert!(!req.argv.last().unwrap().contains("止まった箇所"));
    }

    #[test]
    fn retried_epic_agent_first_looks_for_where_it_stopped() {
        let (_t, p) = paths();
        let a = Account::new("acct", 0);
        let mut e = epic(None);
        e.branch = Some("ccc/x/epic-1".into());
        e.base_rev = Some("abc123".into());
        e.retry_brief =
            Some("この Epic は失敗した後、やり直しになりました。\n失敗の理由: 落ちた".into());
        // 前の会話が無い: 最初の指示＋止まった箇所を調べる手順
        let req = worker(&a, &p, &e, None, &[], None).unwrap();
        assert!(flag(&req.argv, "--resume").is_none());
        let first = req.argv.last().unwrap();
        for want in [
            "担当してください",
            "止まった箇所",
            "失敗の理由: 落ちた",
            "git log --oneline abc123..HEAD",
            "git status",
            "epic-1.txt",
            "report_progress",
        ] {
            assert!(first.contains(want), "{want}: {first}");
        }
        // 前の会話がある: 続けたうえで同じ手順を渡す
        e.session_id = Some("sess-1".into());
        let proj = p.claude_dir().join("projects").join("-w");
        std::fs::create_dir_all(&proj).unwrap();
        std::fs::write(proj.join("sess-1.jsonl"), "{}").unwrap();
        let req = worker(&a, &p, &e, None, &[], None).unwrap();
        assert_eq!(flag(&req.argv, "--resume").as_deref(), Some("sess-1"));
        let first = req.argv.last().unwrap();
        assert!(
            first.contains("再開") && first.contains("止まった箇所"),
            "{first}"
        );
        assert!(!first.contains("新しく起動しました"), "{first}");
    }
}

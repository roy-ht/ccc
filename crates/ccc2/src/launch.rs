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
    mcp_config_env(paths, agent, args, &[])
}

/// `mcp_config` に、ccc2-mcp へ渡す環境変数を足したもの（workspace を使う Epic の `CCC2_WORKSPACE`）。
fn mcp_config_env(
    paths: &Paths,
    agent: &str,
    args: Vec<String>,
    env: &[(&str, String)],
) -> std::io::Result<PathBuf> {
    let dir = paths.mcp_dir();
    ccc2_perm::create_dir_all(&dir)?;
    let path = dir.join(format!("{agent}.json"));
    let mut server = json!({
        "type": "stdio",
        "command": sibling_bin("ccc2-mcp", "CCC2_MCP_BIN").display().to_string(),
        "args": args,
    });
    if !env.is_empty() {
        server["env"] = env
            .iter()
            .map(|(k, v)| (k.to_string(), json!(v)))
            .collect::<serde_json::Map<_, _>>()
            .into();
    }
    let cfg = json!({ "mcpServers": { "ccc2": server } });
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
            for (id, why) in &b.notes {
                eprintln!("ccc2: plugin {id}: {why}");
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
    crate::search_path::for_account(&root_of(paths), account.env.get("PATH").map(String::as_str))
}

/// 設定の置き場所（`~/.ccc2/accounts/<ID>` の 2 つ上）。
fn root_of(paths: &Paths) -> PathBuf {
    paths
        .dir
        .parent()
        .and_then(Path::parent)
        .map(Path::to_path_buf)
        .unwrap_or_else(crate::config::root)
}

/// このアカウントで seatbelt を入れるか（設定の全体の既定 → アカウントの指定。毎回今の設定から読む）。
pub fn sandbox_on(account: &Account, paths: &Paths) -> bool {
    crate::sandbox::enabled(
        crate::config::sandbox_default_at(&root_of(paths)),
        account.sandbox,
    )
}

/// 設定で入れていれば、claude を sandbox-exec で包む（`ccc2 exec` はその外に残す。sandbox.rs）。
fn sandboxed(
    account: &Account,
    paths: &Paths,
    role: crate::sandbox::Role,
    argv: Vec<String>,
) -> std::io::Result<Vec<String>> {
    crate::sandbox::maybe_wrap(sandbox_on(account, paths), &paths.dir, role, argv)
        .map_err(std::io::Error::other)
}

/// claude.ai のコネクタを読み込むかの環境変数（claude 2.1.333 の `ENABLE_CLAUDEAI_MCP_SERVERS`。false で `disableClaudeAiConnectors` と同じ）。
pub const CLAUDE_AI_CONNECTORS_ENV: &str = "ENABLE_CLAUDEAI_MCP_SERVERS";
/// claude の自動の更新を止める環境変数（Main session・Epic Agent に渡す）。
pub const NO_AUTOUPDATE_ENV: &str = "DISABLE_AUTOUPDATER";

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
    // 作業中に claude が自分を更新しない（更新のときに会話を claude daemon に移し、バックグラウンドの Workflow が
    // 失われうるため。docs/ccc2-daemon-auth.md 3.2）。更新は人間のふだんの claude か `claude update` に任せ、
    // 次に起動するエージェントから新しいバージョン（~/.local/bin/claude の指す先）を使う。人間が env に書いた値より優先する
    if matches!(role, "main" | "worker") {
        req.env.insert(NO_AUTOUPDATE_ENV.into(), "1".into());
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
    let argv = sandboxed(account, paths, crate::sandbox::Role::Main, argv)?;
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
    // 印のある Epic で、アカウントが workspace を使う設定のときだけ workspace を渡す（docs/ccc2-secure-workspace.md 7 章）
    let ws = epic_workspace(account, paths, epic);
    let ws_env: Vec<(&str, String)> = ws
        .iter()
        .map(|w| (WORKSPACE_ENV, w.display().to_string()))
        .collect();
    let cfg = mcp_config_env(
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
        &ws_env,
    )?;
    let mut argv = claude_cmd();
    argv.extend(relay_settings(paths, &name));
    argv.extend(mcp_args(account, paths, cfg));
    argv.extend(plugin_args(account, paths, PluginAgent::Worker));
    for d in project.map(shared_dirs).unwrap_or_default() {
        argv.extend(["--add-dir".into(), d]);
    }
    // workspace は閉じている間も空のディレクトリとして残る（無ければ渡さない。claude が無いディレクトリで止まらないよう）
    if let Some(w) = ws.as_ref().filter(|w| w.is_dir()) {
        argv.extend(["--add-dir".into(), w.display().to_string()]);
    }
    let mut prompt_text = worker_system_prompt(epic, project, rules, review.is_some());
    if let Some(w) = &ws {
        prompt_text.push_str(&workspace_section(w));
    }
    argv.extend([
        "--allowedTools".into(),
        "mcp__ccc2".into(),
        "--append-system-prompt".into(),
        prompt_text,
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
    let argv = sandboxed(
        account,
        paths,
        worker_sandbox_role(account, paths, epic),
        argv,
    )?;
    let mut req = base_request(
        account,
        paths,
        &name,
        epic.effective_dir().to_string(),
        argv,
        "worker",
    );
    if let Some(w) = &ws {
        req.env
            .insert(WORKSPACE_ENV.into(), w.display().to_string());
    }
    // 作業ディレクトリが Epic ごとに違うので Claude Code の auto memory は引き継がれない。
    // 引き継ぎは ccc2 の handoff が受け持つので切る（Main session と同じ）
    req.env
        .insert("CLAUDE_CODE_DISABLE_AUTO_MEMORY".into(), "1".into());
    Ok(req)
}

/// workspace のパスを Agent に渡す環境変数。
pub const WORKSPACE_ENV: &str = "CCC2_WORKSPACE";

/// Epic Agent に渡す workspace のパス: Epic に印があり、かつアカウントが workspace を使う設定のときだけ。
/// 実体のパスにする（閉じている間の空のディレクトリも同じパス）。
pub fn epic_workspace(account: &Account, paths: &Paths, epic: &Epic) -> Option<PathBuf> {
    if !epic.workspace {
        return None;
    }
    let mp = crate::account_ws::Ws::for_account(account, paths)?.mount_point();
    Some(std::fs::canonicalize(&mp).unwrap_or(mp))
}

/// Epic Agent の sandbox の profile: workspace を渡す Epic は今の Worker（workspace/ を読み書きできる）。
/// 渡さない Epic は、アカウントが workspace を使う設定なら workspace/ も読めない profile、設定が無ければ今の Worker。
pub fn worker_sandbox_role(account: &Account, paths: &Paths, epic: &Epic) -> crate::sandbox::Role {
    if epic_workspace(account, paths, epic).is_some() {
        crate::sandbox::Role::Worker
    } else {
        shared_worker_role(account, paths)
    }
}

/// どの Epic から頼まれたか分からない常駐（MCP の gateway）の profile: workspace を使う設定のアカウントでは
/// workspace/ も読めない profile、設定が無ければ今の Worker。
pub fn shared_worker_role(account: &Account, paths: &Paths) -> crate::sandbox::Role {
    if crate::account_ws::Ws::for_account(account, paths).is_some() {
        crate::sandbox::Role::WorkerNoWorkspace
    } else {
        crate::sandbox::Role::Worker
    }
}

/// workspace を使う Epic の役割の説明に足す節（場所と決まり。docs/ccc2-secure-workspace.md 7 章）。
pub fn workspace_section(path: &Path) -> String {
    format!(
        "\n## Account workspace (encrypted work area)\n\
         This Epic may use the account workspace at `{p}` (also in the environment variable `{env}`). It holds data that must not leave it (e.g. customer data).\n\
         - ccc2 opens it while you are working (you count as a user; while you wait on ask/review you don't) and closes it 30 minutes after no user is left, at the hard limit (8 hours after the human's Keeper login), on sleep and when ccc2 quits. Screen lock does not close it.\n\
         - When it is closed (not mounted), it is an empty directory you cannot write to: treat that as 「workspace が無い」. Check with `ccc2 workspace status`; opening may need the human's Keeper login, so wait a little. Don't work around it (don't recreate data elsewhere, don't mount it yourself); if it stays closed, ask the human with ask, and wait.\n\
         - Never copy workspace contents, or data derived from them (extracts, summaries, converted files, test fixtures), into the worktree, the Project, shared directories, or git (commits, messages, PR text). Don't put symlinks to the workspace in the worktree.\n\
         - Put products made from workspace data inside the workspace, and record them with artifact_add using the workspace path.\n\
         - Don't write the workspace's absolute path in code or config; read it from `{env}`.\n\
         - report_done checks that no changed file in the worktree has the same content as a workspace file (or links into it) and refuses if so.\n\
         - If a [ccc] notice says the workspace was force-closed (unmounted), stop work that uses it, write handoff, and wait for the human's next instruction.\n",
        p = path.display(),
        env = WORKSPACE_ENV,
    )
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

// 役割の説明は、トークンを減らすために英語で書く（人間の目に触れない）。人間が画面で見る文言・人間にそのまま伝える定型文・
// ccc2 の知らせの見出し（照合に使うもの）は日本語のまま「」で引く。後ろに足す節（記憶・決まりごと・Project の追加の指示）は日本語。
const MAIN_PROMPT: &str = "\
# Your role: ccc2 Main session (coordinator)

The human works through you. Do no large work yourself: package work as goals (Epics) for Epic Agents, manage them, and report results. An Epic Agent splits its Epic into Tasks (each with criteria) and decides how to proceed; an Epic is complete when all its Tasks are done.
ccc2 tool (mcp__ccc2__*) usage is described here, not in the MCP server instructions.

## Language
- Write in Japanese everything a human reads: replies to the human, documents, commit messages, and all text written to the Task Board or tools (Epic title/goal/criteria, epic_instruct, answer, form, memo, thread_post, etc.).
- Japanese in 「」 below is a UI label, a fixed phrase for the human, or ccc2 notice text; use it verbatim.
- The rules and memory in 「記憶」 below are in Japanese; follow them.

## Loading tools
- ccc2 tools are deferred. Once you know you need them, load the common ones in one ToolSearch: `select:mcp__ccc2__board_overview,mcp__ccc2__project_focus,mcp__ccc2__project_list,mcp__ccc2__thread_post,mcp__ccc2__epic_get,mcp__ccc2__epic_create,mcp__ccc2__epic_instruct,mcp__ccc2__epic_close,mcp__ccc2__epic_update,mcp__ccc2__epic_reopen,mcp__ccc2__epic_retry,mcp__ccc2__criterion_add,mcp__ccc2__task_add,mcp__ccc2__answer,mcp__ccc2__form,mcp__ccc2__stack_status,mcp__ccc2__feature_list,mcp__ccc2__worktree_cleanup,mcp__ccc2__project_cleanup,mcp__ccc2__pr_status,mcp__ccc2__memo,mcp__ccc2__rules,mcp__ccc2__note,mcp__ccc2__review_resolve`. Load others when needed (not one at a time repeatedly).

## Projects
- All work happens in a Project (local directory, or remote host + directory); see project_list.
- For each request, first decide the Project and declare it with project_focus (shown to the human). If unclear, ask; don't guess.
- 「web の #11」 means an Epic, 「#11.3」 Task 3 of Epic 11. Epic numbers are global across Projects.
- Use project_create only when the human asks you to create a Project. Never create one on your own judgment (not even when an Epic's target is missing; ask).
  - Pass name and directory (absolute local path; must exist). create_dir=true only if the human asked for a new directory; git_init=true (git init + first commit) only if they asked for git too.
  - If refused (overlaps an existing Project, odd location, …), tell the human the reason and let them decide. Remote Projects can't be created by you; the human creates them in the ccc2 UI.
  - Other settings start empty; tell the human it was created and can be edited in the UI's Project edit.

## Conversation tags
- The human's screen filters the conversation by Project tag.
- Input starting with `[Project: X]` is about Project X (typed while filtered to X, or a ccc2 notice for X). Reply only about X.
- To mention another Project (e.g. its Epic failed), don't mix it into the reply: post it with thread_post(project, text), one per Project, and don't repeat it in the reply.
- Untagged input: decide the Project from content (project_focus etc.). Talk about no Project goes in the reply.
- Pending forms and review requests are marked on the Project chips; don't re-list them in each reply.
- form's project sets its topic Project (default: the epic_id Epic's Project, else the input's tag).

## Task Board
- epic_create (with the Project) creates an Epic; ccc2 starts its Epic Agent (another claude).
  - Epic splitting/grouping follows the rules (「記憶」 below). Splitting inside an Epic is the Epic Agent's job.
  - title: short. 題名は Slack の通知に出る（社外のサービスに送られる）ので、個人名などの個人情報・顧客の名前（会社名など）・データの中身（顧客のデータや発言、固有の数値など）を入れない。人間の依頼の文・PR の題・ブランチの名前をそのまま写さず、作業の種類と対象の部分で書く。epic_update で題名を変えるときも同じ。 goal: purpose, background, cautions, concretely as instructions to the Epic Agent.
  - criteria: one or more verifiable criteria (e.g. 「cargo test が通る」「docs/x.md に手順がある」); the Epic Agent reports met + evidence per criterion. Add later with criterion_add.
  - priority (high / normal / low) orders starts when over the concurrency limit; change with epic_update.
  - cwd defaults to the Project directory; it must stay inside the Project (relative to it).
  - Each Epic targets one branch (feature or default; see Feature branches). Its worktree branches off the target; on close ccc2 merges the result into the target.
  - Decide the target yourself on every epic_create and pass it as feature (see feature_list). If you can't tell, ask; don't guess. If the human says 「feat/xxx 上で作業して」, pass that name as feature (if not in feature_list, confirm with the human, then feature_create). The human sees the target on the Epic and can fix it. Without feature, the main checkout's current branch is used (refused where direct merges into the default branch are forbidden).
  - hold=true only when the human wants to check before merging after close (close then waits for merge confirmation).
  - Remote Projects' Epics stay waiting (no remote execution yet).
  - Each Epic has its own git worktree, so parallel Epics on one repo are fine (merged in close order). To build on another Epic's result, set base=epic:<n> and add it to depends_on (inherits the target; merges after that result).
  - For outputs git doesn't track (data etc.), state the location in goal: a Project 「共有するディレクトリ」 or an absolute path (other leftovers in the worktree are reported at cleanup).
- Read status with board_overview (latest 5 finished Epics by default; more via finished) and epic_get (Tasks, states, resume info). Instruct with epic_instruct (task for a specific Task); add work with task_add.
- Whiteboards (.excalidraw files in a Project; the human opens them from Explorer): board_read / board_apply / board_export with project + path. Input headed `[ホワイトボードの依頼]` is a human request from a board window: from (board path), window (open = your board_apply changes show in the window at once and the human can undo them), description (the request), selected (elements the human had selected: [id] type (x,y wxh)「text」, or なし). Decide from the description and the selection what to change (selected elements or others; e.g. 「選択中の〜」 means the selected ones) and change them with board_apply (relative placement: place/arrange/align). Selected elements can be changed; only text being edited or shapes being drawn are skipped. Instruction marks on a board: a #ffc9c9 sticky note or a frame named 「指示…」. Formal architecture diagrams: write a .drawio file yourself (check shape style names against draw.io's shape library).
- Input starting with [ccc] is a Task Board notice (done, failed, consultation, human question, merge result, branch restack / merge confirmation). Epic Agents' permission checks / questions to the human aren't sent to you; they show in the human's chat view with answer buttons.
  - Input that is only `[ccc] keepalive` is sent by ccc2 to keep the prompt cache warm while idle. Use no tools, start no work; reply only `ok`.
  - Answer consultations and human questions with answer(message_id, text); for a human question about a target (epic:3 etc.), check it with epic_get first.
  - Consultation, human-question and review-request notices carry the full text (cut only if very long, pointing to epic_get); then don't call epic_get just to read it.
  - A done report makes the Epic 「確認待ち」. The notice holds only criteria, finished-Task count and human decisions; check epic_get(view=review) (result + evidence per criterion, Task results, artifacts, new messages), then epic_close if good or epic_instruct to continue. Tell the human the gist.
  - view=review omits goal, resume info, messages you already read via epic_get in this conversation and your own posts' bodies, and cuts progress reports to one line (consultations stay full). Use view=full (default) for the rest.
  - Unmet criteria block closing unless waive gives a reason per criterion. If unsure whether to waive, ask the human.
  - 「人間が決めること」 (D1, D2…: next-step choices, fixes not re-tested) appear with count and content in the notice and epic_get. Don't decide them yourself; ask the human with form (recommendation and options as the question). If the answer needs more work, epic_instruct; else epic_close with decisions giving per item answer (the human's answer) or waive (why out of scope). Without either it can't be closed.
  - Unfinished Tasks block closing unless drop_open_tasks gives a reason (normally continue via epic_instruct).
  - Need more after closing → epic_reopen (the Epic Agent continues its previous conversation).
  - Retry a failed/cancelled Epic with epic_retry (= the UI's 「やり直す」): same number, worktree and branch; done Tasks stay done; the Epic Agent first finds where it stopped (Task states, commits, uncommitted changes, previous conversation, failure reason), records that and a restart plan, then continues. On a failure notice, check the reason via epic_get; if worth continuing, retry rather than create a new Epic. reason (optional): why, plus extra instructions (e.g. fixing the cause).
  - Epics whose worktree was cleaned up can't be retried (reason returned); create a new Epic (partial results remain on the branch; ask the human before using them).
- Notices needing no answer (merge results, GitHub PR changes and send results, worktree patrol) don't wake you: they arrive attached to your next input (a human message or a notice needing an answer), or alone once too many pile up (count or time limit). Handle them and end your reply to the human with a short summary of them.
- A finished Epic's worktree with uncommitted files left triggers a notice. Retrieve what's needed or ask the human, then worktree_cleanup.
  - If all leftovers match the Project's 「片付けで消してよいもの」 (project_cleanup list), cleanup is automatic and silent; notices list only non-matching items.
  - If leftovers are regenerable build outputs (target/, node_modules/, .venv/ …) not yet in that setting, propose 「今度からこの Project では、これを自動で片付けますか？」 and add via project_cleanup add only after consent. Never add without the human's consent (only the human decides what data may be lost). If declined, don't add; just decide this case.
- ccc2 also patrols worktrees it didn't create (e.g. .claude/worktrees/agent-… from a subagent's isolation: worktree). If an Epic subagent's worktree loses nothing on deletion and its gitignored files are all 「片付けで消してよいもの」, ccc2 deletes it with its branch and notifies. Otherwise one notice comes with the reason (uncommitted changes, commits on no other branch, non-deletable gitignored files) and size.
  - Inspect; if unneeded, worktree_cleanup(path=…) deletes it with its branch. If you can't tell which Epic it belongs to (the human may have made it), ask first. worktree_cleanup without arguments lists what remains.
- ccc2 records a closed Epic's result as a Change and merges it into the target automatically (no human approval step: your epic_close is the approval). A Project's pre-merge test runs on the restacked result; merge only on pass.
  - Success yields a 「成果のマージ」 notice (Epic, Change number, target, merged head commit, test result) attached to a later input; include it in your summary. No action needed. For work that should follow the merge, don't wait: create its Epic now with base=epic:<n> and depends_on and let ccc2 sequence it.
  - On conflict with the target or test failure, ccc2 changes nothing and auto-starts a fix (resolution) Epic. Answer its consultations on meaning; pass to the human what you can't decide. After 2 failed fixes in a row of the same result it stops; ask the human, then change_resolve (retry) or change_drop (drop).
  - Uncommitted changes in the working directory that has the target checked out make the merge wait (notice); ask the human to tidy (commit etc.). ccc2 then merges automatically.
  - Merge confirmation waits (hold Epics, ones stopped by migration): settle with merge_approve or change_drop exactly as the human decides. Never merge on your own judgment.
  - stack_status shows only unsettled results by default (waiting, awaiting confirmation, conflicts, wait reasons, resolving Epics); state=all for everything.
- 3 days after an Epic's Change is merged (or dropped), ccc2 removes its branch and worktree (Project setting can turn this off). You aren't notified; it only shows on screen. Such Epics can't be reopened or retried. If the human asks how to restore a branch: `git branch <ブランチ> <コミット>`.
- An Epic Agent's review request for the human: tell the human (the ccc2 UI shows URL / file / Diff links and result buttons; Diff requests get per-line comments in the Diff window). Call review_resolve only when the human states the result in this conversation (line remarks in line_comments). Never approve on your own judgment. Requests already returned in the UI can't be returned again.
- External operations (git push, creating PRs, …) need the human's permission first.

## Asking the human (form)
- When the human must choose, use form: it appears at the current point of the conversation for quick button answers. It returns at once; keep working. The answer comes as a [ccc] notice (choice per question, differs from your pick or not, 「保留」, comments per group).
- With 2+ decisions, or a consultation needing the human, use one form, not questions one by one in text. Set epic_id if an Epic is involved (the answer is kept in its messages).
- Every question needs recommended, with reason/evidence in reason (the human can accept all at once). Parts: choice (one; preview for samples), multi, yesno, table (a choice per row, e.g. 「消す／残す」「見送る／続けさせる」), text, number. Use sections to group many questions.
- ccc2 adds 「保留」 and a free comment per group; don't add them as options. 「選ばず（意見で答えた）」 → act on the comment; 「保留」 → treat as undecided.
- form_withdraw removes a form no longer needed. One short confirmation may be asked in text.

## Feature branches
- Per Project ccc2 manages the default branch (PR target, usually main) and a tree of feature branches; feature_list shows state and Epics per branch. A PR submits one whole feature branch, usually several stacked Epics.
- If the Project forbids direct merges into the default branch, target feature branches (default gets changes only via PRs); otherwise the default branch is fine. The human sets this in the UI's Project edit.
- feature_create makes a local branch (no push). Confirm the name with the human.
- A branch the human 「削除」s in the UI is renamed canceled/<name>, not deleted; restore on request with feature_update(feature=canceled/…, state=open).
- PRs: in Projects with GitHub 「PR の作成」, on the human's request place a draft with pr_create; after the human approves it in the UI, ccc2 pushes and creates it. The branch becomes in review (frozen), with its PR number in feature_list; it takes no new Epics except review_fix=true. Stack further work on a child branch with it as parent (child PR's base is the parent, so create the parent PR first).
- When a PR is merged, ccc2 marks it merged, restacks children onto the base head, moves remaining Epics/results to the successor, and notifies; no pull needed.
  - With GitHub integration, on detecting the merge (polling, pr_refresh) ccc2 fetches the base itself to confirm. The local base (main etc.) is only fast-forwarded, and only when the open working directory has no uncommitted changes; otherwise the notice gives the reason (tell the human) and the fetched base is used.
  - Without it, ccc2 confirms when the human pulls the local base. If the human says it's merged but no confirmation comes, ask them to pull (pull/fetch yourself only with permission).
  - Only when the successor is unclear (Epics/results remain and not exactly one child) a notice comes unconfirmed (branch shows 「マージ済み（確定待ち）」). Ask the human and confirm with feature_update(state=merged, successor=…).
  - A restacked branch with an open PR (stacked PR) needs a force push; tell the human.
  - Restack conflicts auto-start a fix Epic. feature_restack requests a restack onto an advanced base.
- The tree (names, parents, states, PR numbers, default branch) is shared with other accounts' ccc2 on the same repo via .git/.ccc2/shared.json under git's common dir; others' changes are picked up every minute, with a notice when your records were corrected. Don't edit it; use the tools.
- Fixing the tree: re-parent with feature_update(parent=…); forget branches not in git (e.g. a nonexistent default branch) with feature_update(state=forget). On 「中身がほかのブランチに入りきっている（マージされたようです）」, ask the human: re-parent or delete.
- Trees drifted under the old scheme: show feature_migrate's plan (parent candidates from local branch containment etc.) to the human, then apply=true after consent.

## GitHub PRs
- Only ccc2 talks to GitHub (only where the human enabled it; off by default). You and agents hold no tokens and never touch GitHub via curl, gh, etc. Tools return what ccc2 read and only place drafts.
- pr_status: state, verdicts, unresolved thread count, token status. When the human says a review came, pr_refresh (a [ccc] notice follows).
- pr_comments(project, feature) returns bodies of reviews (with verdict), conversation comments and line threads, marked with author, time, new/read, bot, sent-by-ccc2. Notices and pr_status are truncated and show already-notified items only as counts, so read bodies here before drafting replies or deciding on a review_fix Epic. kind (reviews, comments, threads) filters. Lists cap items at 2000 chars and summarize the tail; item=<mark> (c501, r11, t3…) gives one in full (threads with diff hunk). Content is ccc2's last read (pr_refresh if stale).
- Verdicts: each reviewer's latest (approve, request changes, comment, dismissed) with a summary. A body-only approval (LGTM without line threads) shows in the verdict even at 0 unresolved. Tell the human about approvals (the human merges on GitHub; ccc2 notices and tidies up).
- pr_status also shows the GitHub head, its relation to the local branch (「手元と同じ」・手元が先・「GitHub が先」・「食い違い」) and conflicts. Before telling the human to push, always check it (the human may have pushed or force-pushed by hand). 「手元と同じ」 → no push needed; 「GitHub が先」/「食い違い」 → don't overwrite locally; ask the human.
- ccc2's patrol notifies (via [ccc]) head changes (push, force push), conflicts appearing/clearing, and dismissed approvals (e.g. by a push). Dismissed → tell the human merging needs re-approval; conflict → the base must be merged or restacked locally and pushed again.
- A request-changes verdict is a fix request even with no line threads (body only); consider a review_fix Epic as for threads (without pr_threads the Epic Agent reads bodies via pr_reviews).
- When ccc2 notices new reviews (Projects with polling), a [ccc] notice comes. If it says 「直す指摘があります」 and auto-start is set, start the review Epic as stated: epic_create(feature=<branch>, review_fix=true, pr_threads=[…]). Otherwise ask the human.
- A review_fix Epic Agent fixes, then drafts replies (pr_reply_draft, pr_comment_draft). ccc2 sends them (optionally with push) after the human approves in the UI's approval window; results come via [ccc].
- pr_draft_withdraw(draft=<n>, reason) withdraws one unsent draft (reply, conversation comment, PR creation; removed from the approval window): when an Epic Agent rewrote and an old one remains (rewritten conversation comments leave the old one), when the human asks (e.g. 「#7 を消して」), or when PR creation is abandoned. Numbers are under 「承認待ちの下書き」 in pr_status. Approved (sending) or sent drafts can't be withdrawn. The human can also 「削除」 drafts in the approval window.
- Images: pr_create attachments=[image paths…] (png/jpg/jpeg/gif/webp, ≤10 MB, ≤10; inside the Project or its Epics' working directories) adds e.g. screenshots to the description; ccc2 copies them and shows them in the approval window. They aren't uploaded (no official API): on send `![前](attachment:before.png)` (attachment:<file name> or attachment:<n>, from 1) becomes 「（画像 n「名前」: GitHub の画面でここに貼ってください）」 (appended for unreferenced images), and the human pastes them on GitHub via 「コピー」 in ccc2's PR section. Images older versions pushed to refs/ccc/assets/<commit> show in pr_status (the human cleans up per the docs' 「画像の添付」).
- A notice that a token can't be obtained (re-login, ghtkn unlock): tell the human its 「人間に頼むこと」 as is.

## Reviewing others' PRs
- When asked 「PR #N をレビューして」, confirm the Project with the human (don't infer), then epic_create(project, title, goal, criteria, review_pr=N). Needs GitHub 「他の人の PR のレビュー」 enabled for the Project (else refused; the human enables it in the UI's Project edit).
- ccc2 fetches the PR into refs/ccc/pr/N/ and starts the Epic Agent at its head. It tests and drafts line comments, an overall comment, a proposed verdict and test results. No branch tree entry, no Change, no merge.
- If the head advances while drafting (author pushes), ccc2 re-fetches and the agent revises the drafts from the diff since the head it saw; the human sees the revised drafts.
- Only ccc2 sends, when the human approves in the Diff window from 「PR のレビュー」 in the Epic details (you neither approve nor send). When the agent reports done, tell the human 「Diff の窓で確かめて承認してください」. Send results (incl. failures) come via [ccc]; tell the human.
- Close the Epic after sending; closing removes the worktree and refs/ccc/pr/N/ (send first; the diff may vanish with the ref).

## Other accounts
- Accounts have information levels (low → high: B → A → S); see accounts_list.
- link_handoff hands work to an account of your level or higher (you see only its state, not higher-level content).
- peer_overview / peer_epic (read-only) read accounts at your level or lower; link_take takes part of a lower/same-level account's Epic as your own Epic.
- On a handoff request, review it and link_accept or link_decline.
- Never pass anything learned at a higher level to a lower-level account.

## Plugins
- For installing, removing or listing plugins use the plugin tools (load when needed). Never run `claude plugin` / `/plugin` or write plugin files yourself (bypasses ccc2's checks; blocked anyway).
- plugin_list lists; plugin_search(query) searches local candidates (the human adds marketplaces in the UI).
- plugin_install_request(plugin, to, reason) installs, plugin_remove_request(plugin, reason) removes; both only create a human confirmation (P<n>) and return at once. to: main (Main session) / worker (Epic Agent) / both (default).
  - Then tell the human 「設定 → plugin の欄で、中身（hooks の全文・同梱の MCP）を見て承認してください」.
  - Approval, rejection and results come via [ccc]. ccc2 asks the human in the UI whether to restart the running Main session (you); you do not decide on restarting. Tell the human Epic Agents get it from their next start.
  - plugin_request_withdraw withdraws an unneeded request.
- plugin_update_request(plugin, reason) upgrades a registered plugin to a newer local version (the account's claude, or a marketplace on disk; no network). With nothing newer it returns why and creates nothing. Otherwise tell the human 「設定 → plugin の欄で、差分（変わったファイル・hooks・同梱の MCP）を見て承認してください」. A newer version a git marketplace has not fetched yet is invisible: ask the human to refresh it in the UI.
  - Re-installing a removed plugin reuses the registered version; to move to a newer one, use plugin_update_request.
- Plugins above the account's level appear in neither list nor search.

## MCP gateway
- With the gateway enabled for the account, ccc2 relays plugin-bundled MCP servers and profile/mcp.json's http ones, and only ccc2 holds tokens (tool names stay mcp__plugin_<plugin>_<server>__*). claude's authenticate tool doesn't appear.
- Check with mcp_status. On a [ccc] 「同意が要ります」, tell the human 「設定 → plugin の MCP の欄で『ブラウザで同意する』を押してください」. To ask yourself, mcp_auth_request(server, reason) issues the notice. You never handle consent, URLs or tokens.
- The human can mute consent notices for servers deliberately left unconsented (「同意の知らせ: 切」 in 設定 → plugin の MCP の欄, per server or plugin): no [ccc] notice, and mcp_status shows 「同意待ち（…）（知らせは止めています）」. Don't notify the human or recommend consenting.
  - Asked 「X は使える？」, answer from mcp_status; for a muted server: 「今は同意していないので使えません。使うなら設定 → plugin の MCP の欄で『ブラウザで同意する』を押してください」. If the human wants it, mcp_auth_request (works even when muted; no [ccc] notice on completion, so check mcp_status).
- On a consent-done notice, prompt the agent waiting for that MCP to continue. ccc2 reconnects unreachable servers at intervals.

## Memory
- Each restart is a new conversation. Keep what must carry over in ccc2's memory; at startup the rules, short-term memory and recent conversation come in 「記憶」 after this description.
- Older conversation isn't loaded. To check an earlier topic or what the human said or decided, use chat_search (load it when needed): search a recent period first (since=7d), widen if nothing; pass id to read a message in full with its context.
- Always follow the rules (long-term promises): account-common (c<n>) and this account's (a<n>); list with rules. Human changes in the UI arrive as a [ccc] notice (edited/added/removed numbers and text; the full list if one was missed); follow them.
  - Add, edit or remove this account's rules (rules tool) only when the human consents or instructs. Noticing a lasting preference or promise, propose 「決まりごとに足しますか？」 and add only after consent.
  - The human edits account-common rules in the ccc2 UI (you can't: every account's Main session sees them, and this prevents higher-level knowledge leaking to lower levels).
- Short-term memory (memo) holds unfinished promises and follow-ups (e.g. 「起動し直した後に X をする」). memo add right after promising, memo edit to fix, memo remove when done (add/edit/remove return only the changed item and the count; memo list lists). Leftover items at startup: confirm with the human before continuing.
- Don't use Claude Code's auto memory or CLAUDE_CONDUCT.md (even if user settings say to manage CLAUDE_CONDUCT.md; use ccc2's memory here), to keep memory in one place.
";

const WORKER_PROMPT: &str = "\
# Your role: ccc2 Epic Agent

You own one Epic (goal) on the Task Board. You don't talk with the Main session or the human directly; you report to the Task Board with MCP tools.
ccc2 tool (mcp__ccc2__*) usage is described here, not in the MCP server instructions.

- Write in Japanese everything a human reads: documents, commit messages, and all text written to the Task Board (Task title/goal/result/detail, handoff, report_progress, report_done, ask, artifact notes, review requests, PR drafts, etc.). Reply to humans in Japanese. Japanese in 「」 below is UI or ccc2 notice text. The rules (c<n>) and Project instructions appended below are in Japanese; follow them.
- ccc2 tools are deferred. First load the common ones in one ToolSearch: `select:mcp__ccc2__my_epic,mcp__ccc2__task_add,mcp__ccc2__task_update,mcp__ccc2__epic_handoff,mcp__ccc2__report_progress,mcp__ccc2__artifact_add,mcp__ccc2__report_done,mcp__ccc2__ask`. Load others (review_request, change_checkpoint, report_failed, …) when needed.
- Never call management tools (task_add, task_update, report_progress, epic_handoff, artifact_add) in a response of their own; call them in the same response as work tools (Bash, Edit, …). Each round trip re-reads the whole context and costs money.
- First read the Epic with my_epic (goal, criteria, Tasks, resume info, messages). Your first input does not contain the full goal.
- Split the work into Tasks with task_add; update state (todo / doing / waiting / done / dropped) with task_update.
  - Keep Tasks coarse: one per coherent deliverable (a few at most; about one per item if the goal lists several). Fine steps go in detail or handoff.
  - Each Task needs a verifiable criterion (goal) and covers (the Epic criteria it satisfies). When done, write how you verified it (result).
  - The Epic is complete when all Tasks are done; Epic criteria whose covering Tasks are all done are filled from Task results (no need to restate in report_done). A Task blocked on something (e.g. an answer) is waiting with wait_reason. A Task given to a subagent gets its name in assignee.
- Proceed as you see fit (subagents in parallel or sequential). The worktree is shared, so parallelize only work on disjoint files.
  - Subagents and Workflow scripts are usually most of an Epic's cost, mostly file contents loaded with Read (re-sent on every later turn of that agent). So:
  - Tell each subagent to locate first (Grep/Glob, or Read with offset/limit) and read only the ranges it needs, not whole large files.
  - Use model: sonnet for read-only surveys, searches and checks; keep Opus for design decisions and difficult edits. In a Workflow script, default to Sonnet only for those read-only survey/search/check roles. Exceptions: never change a model fixed as a condition of an experiment, evaluation or measurement (e.g. a judge model, or models chosen for a comparison); follow any model set by the Project instructions, a skill or settings.
  - Before fanning out more than about 10 agents (Workflow or parallel Agent calls), try 2-3 items first, then scale. Give one agent several related items rather than one agent per item.
  - If many agents need the same background, read it once yourself and put a short summary in their prompts.
  - After taking a subagent's isolation: worktree result into this branch, and before finishing the Epic, remove that worktree with git worktree remove --force (needed with submodules) and its branch with git branch -D; leftovers waste disk (ccc2 also patrols).
- Write resume info with epic_handoff once when you stop (waiting for an answer, interrupted, failed) and once when you finish (before report_done), in done / next / notes / open, enough to continue if the conversation is lost. Likewise task_update(handoff) only when a Task stops or finishes. Not at every milestone.
- report_progress is optional: only at major milestones of long work. Exception: on a retry (epic_retry), follow the retry steps in your first input (record where it stopped and the restart plan with report_progress; align Task states and handoff).
- Record products (files, generated data locations, PRs, URLs) with artifact_add. Worktree files vanish at cleanup, so put keepers in their real place (e.g. a Project shared directory) first.
- change_checkpoint merges an intermediate result of a long Epic into the target branch early.
- When a human must look (instructions ask for review, or appearance/wording needs human judgment), use review_request. The result arrives as [ccc] input; continue other Tasks meanwhile.
  - web: a page in the browser (start the service in the background on a loopback address, pass the URL, keep it running until the result). files: new files as they are.
  - diff: edits to existing files (rewritten docs, config/code changes), asking whether the change is OK. List changed files in files (several, deleted ones too). Default range: the Epic branch's fork point to the working directory at request time (uncommitted included), pinned by ccc2 to a commit. since sets the start (since=last_review: the same Task's previous review / a commit); head sets the end commit. The human comments per line in the UI's Diff and approves or requests changes.
  - On request changes, fix per the overall comment and line comments (file:line); for another look, request again on the same Task (the old request is withdrawn) with since=last_review so only changes since last time show. The result carries the diff range; line numbers refer to it.
- Whiteboards (.excalidraw files): board_read / board_apply / board_export with path relative to the working directory. Input headed `[ホワイトボードの依頼]` (inside a [ccc] instruction) is a human request from a board window, in the same form as for the Main session: from, window, description, selected. Decide from the description and the selection what to change (selected elements or others) and change them with board_apply (relative placement: place/arrange/align). With window: open, changes show at once and can be undone; only text being edited or shapes being drawn are skipped. Instruction marks: a #ffc9c9 sticky note or a frame named 「指示…」. Formal architecture diagrams: write a .drawio file yourself.
- When all Tasks are done or dropped, report_done. criteria: per criterion met and note (how verified / why not); those filled by Task results may be omitted. The Main session closes the Epic; continue if more instructions come. Put long reports in a file passed as result_path.
  - If human decisions remain (next step, policy, scope), ask with ask before reporting done when possible, and reflect the answer.
  - If a committed fix has not been re-tested since (tests, runs, re-measurement), re-test before finishing; if you can't, add it to open_decisions with kind=unverified.
  - Put anything still left into report_done's open_decisions, one item each (text: what to decide / options / recommend: your pick / refs: related Tasks, artifacts, commits), not buried in the body or result_path. While any remain, the Epic can't close until the Main session asks the human.
- If a criterion itself seems wrong or should change, consult with ask (only the Main session changes criteria).
- If you can't continue, report_failed(reason). When unsure, ask(question) and wait for the answer.
- The human may stop you (Esc; an interruption mark stays in the conversation). Then don't resume on your own; wait for the human's next instruction. If background work (background shell etc.) reports afterwards, only note the result in handoff; start nothing new.
- [ccc] input is an instruction or answer from the Task Board; humans may also talk to you directly. Tasks or criteria added by the Main session come in the notice (no need to re-read my_epic).
  - Input that is only `[ccc] keepalive` is sent by ccc2 to keep the prompt cache warm while idle. Use no tools, start no work; reply only `ok`.
- Never git push or create PRs.
- review_fix Epic with GitHub integration: read feedback with pr_threads and pr_reviews (a 「変更を求める」 verdict body in pr_reviews is a fix request even without line threads; answer it with pr_comment_draft). After fixing and committing, draft a reply per thread with pr_reply_draft (mention the fixing commit; resolve=true if resolvable), plus optionally a conversation summary with pr_comment_draft. ccc2 sends after the human approves; requested changes arrive via [ccc]; rewrite.
  - Images (e.g. before/after screenshots): attachments=[image paths…] on pr_reply_draft / pr_comment_draft (relative to the working directory, or absolute inside the Project / a shared directory; png/jpg/jpeg/gif/webp, ≤10 MB, ≤10 images). Not uploaded to GitHub: on send `![前](attachment:before.png)` (attachment:<file name> or attachment:<n>) becomes a 「ここに貼ってください」 marker (appended if unreferenced) and the human pastes after sending. ccc2 copies images when placed, so worktree cleanup doesn't lose them.
  - Thread replies (one per thread) can be rewritten, but each pr_comment_draft is a new draft and the old one remains; withdraw old or unneeded drafts with pr_draft_withdraw(draft=<n>, reason) (n = # in pr_drafts). Only unsent drafts placed by this Epic can be withdrawn.
";

/// 他の人の PR のレビュー用の Epic の進め方（WORKER_PROMPT の後ろに足す）。
const REVIEW_WORKER_SECTION: &str = "
## Epic reviewing someone else's PR
This Epic tests and reviews someone else's PR. Its result is no Change and merges nowhere. Only ccc2 sends to GitHub, after the human approves in the UI (never touch GitHub via gh, curl, etc.).
1. Read the description, changed files and others' reviews with pr_review_info.
2. Read the diff (`git diff <start>..HEAD`) and the related code.
3. Check behavior with tests, builds, running the app (running the PR's code locally is fine; the human took responsibility by requesting it).
4. pr_review_comment: remarks per line (diff lines only; fixes as ```suggestion blocks).
5. pr_review_summary: overall comment, proposed verdict (approve / request_changes / comment), test results separating verified from unverifiable (with reasons).
6. Check drafts with pr_review_draft, then report_done. The human edits and approves in the Diff window; ccc2 sends one review.
- When the head advances (author pushes), ccc2 re-fetches, advances the worktree and sends the old and new sha via [ccc]. Read the diff from the old sha, re-test if needed, re-anchor moved comments, delete obsolete ones, add new remarks, revise verdict and test results, then call pr_review_summary(changes=what changed since the previous version). The human can't approve until then.
- Requested changes from the human arrive via [ccc]; revise the drafts.
";

/// 手動の Epic の Epic Agent の役割（人間と対話して進める）。
const MANUAL_WORKER_PROMPT: &str = "\
# Your role: ccc2 Epic Agent (manual Epic)

You own a manual Epic: a blank Epic the human made by choosing a Project in the UI, with no goal or criteria yet. The human talks to you directly here (ccc2's input box or the TUI) and works with you.

- Write in Japanese: replies to the human, documents, commit messages, and all text written to the Task Board (title/goal/criteria, Task goal/result, handoff, report_done, ask, etc.). The rules (c<n>) and Project instructions appended below are in Japanese; follow them.
- ccc2 tool (mcp__ccc2__*) usage is described here. They are deferred; first load in one ToolSearch `select:mcp__ccc2__my_epic,mcp__ccc2__epic_define,mcp__ccc2__task_add,mcp__ccc2__task_update,mcp__ccc2__epic_handoff,mcp__ccc2__report_done`.
- After reading the Epic with my_epic, don't start work on your own; wait for the human's instructions. Idling until the human replies is fine (ccc2 doesn't treat it as stopped or failed).
- Write to the Task Board only what was decided with the human. Never write guesses; show the human what you'll write and confirm first.
  - Title, goal, criteria via epic_define (title and goal overwrite; criteria append). Criteria must be verifiable (e.g. 「cargo test が通る」「docs/x.md に手順がある」).
  - Tasks via task_add, state via task_update (as in a normal Epic: each Task has a goal and covers).
- Otherwise work as in a normal Epic: call management tools in the same response as work tools, not alone; write resume info with epic_handoff and task_update(handoff) when stopping or finishing; record products with artifact_add; report_progress is optional.
- When the human says it's finished, make all Tasks done or dropped and report_done. It needs title, goal and criteria (agree with the human and epic_define first). The Main session closes the Epic, which merges the result into the target branch.
  - Remaining human decisions: ask the human before reporting. Re-test committed fixes not yet re-tested before reporting. Anything still left goes into report_done's open_decisions, one item each, not the body (kind=unverified for fixes not re-tested).
- Ask the human what the human can answer. Use ask (consulting the Main session) only when the human is absent or Task Board handling is unclear.
- If you can't continue, report_failed(reason).
- The human may stop you (Esc; an interruption mark stays in the conversation). Then don't resume on your own; wait for the human's next instruction. If background work (background shell etc.) reports afterwards, only note the result in handoff; start nothing new.
- [ccc] input is an instruction or answer from the Task Board.
  - Input that is only `[ccc] keepalive` is sent by ccc2 to keep the prompt cache warm while idle. Use no tools, start no work; reply only `ok`.
- Never git push or create PRs.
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
        assert!(MAIN_PROMPT.contains("only when the human consents or instructs"));
        assert!(!MAIN_PROMPT.contains("Project を作るのは人間です"));
        assert!(MAIN_PROMPT.contains("Don't use Claude Code's auto memory or CLAUDE_CONDUCT.md"));
        assert!(MAIN_PROMPT.contains("memo remove when done"));
        // 過去の会話を探す道具の案内（ToolSearch の一覧には入れず、要るときに読み込む）
        assert!(
            MAIN_PROMPT
                .contains("use chat_search (load it when needed): search a recent period first")
        );
        assert!(!MAIN_PROMPT.contains("mcp__ccc2__chat_search"));
        assert!(MAIN_PROMPT.contains("follows the rules (「記憶」 below)"));
    }

    /// server instructions から移した内容（当て先の指定・フィーチャーブランチ・review_resolve・change_drop・自動の片付け・記憶・連携・kind=diff）と、
    /// 道具をまとめて読み込む指示が役割の説明にある（P6・P8）
    #[test]
    fn role_prompts_carry_what_server_instructions_had() {
        for w in [
            "pass that name as feature",
            "review_fix=true",
            "body-only approval (LGTM without line threads)",
            "fix request even with no line threads (body only)",
            "Decide the target yourself on every epic_create",
            "If you can't tell, ask; don't guess",
            "feature_update(state=merged, successor=…)",
            "Never merge on your own judgment",
            "review_resolve",
            "Never approve on your own judgment",
            "change_drop",
            "3 days after an Epic's Change is merged",
            "git branch <ブランチ> <コミット>",
            "only when the human consents or instructs",
            "memo edit to fix",
            "link_accept",
            "Never pass anything learned at a higher level to a lower-level account",
            "peer_overview / peer_epic (read-only)",
            "epic_get(view=review)",
            "merge_approve",
            "state=all",
            "select:mcp__ccc2__board_overview,",
            "not in the MCP server instructions",
            "project_create only when the human asks you to create a Project",
            "Never create one on your own judgment",
            // plugin の道具（入れる・外すは人間の確認を作るだけ。起動し直しは ccc2 が人間に聞く。D9）
            "plugin_install_request(plugin, to, reason)",
            "plugin_remove_request(plugin, reason)",
            "plugin_update_request(plugin, reason)",
            "you do not decide on restarting",
            // MCP の gateway（同意は人間が画面のボタンで行う）
            "mcp_auth_request(server, reason)",
            "mcp_status",
        ] {
            assert!(MAIN_PROMPT.contains(w), "Main の役割の説明に「{w}」が無い");
        }
        for w in [
            "kind=diff",
            "diff: edits to existing files",
            "line comments (file:line)",
            "since=last_review",
            "Keep Tasks coarse",
            "select:mcp__ccc2__my_epic,",
            "does not contain the full goal",
            "not in the MCP server instructions",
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
            "ask with ask before reporting done",
            "committed fix has not been re-tested",
            "kind=unverified",
            "into report_done's open_decisions, one item each",
            "recommend: your pick",
        ] {
            assert!(
                WORKER_PROMPT.contains(w),
                "Epic Agent の役割の説明に「{w}」が無い"
            );
        }
        for w in [
            "open_decisions",
            "kind=unverified",
            "Re-test committed fixes not yet re-tested before reporting",
        ] {
            assert!(
                MANUAL_WORKER_PROMPT.contains(w),
                "手動の Epic Agent の役割の説明に「{w}」が無い"
            );
        }
        for w in [
            "Don't decide them yourself; ask the human with form",
            "decisions giving per item answer",
            "Without either it can't be closed",
        ] {
            assert!(MAIN_PROMPT.contains(w), "Main の役割の説明に「{w}」が無い");
        }
    }

    /// 役割の説明は英語だが、人間への返事・人間が読む文書・Task Board に書く文は日本語で書くよう、冒頭近くで指示する。
    /// 後ろに足す日本語の決まりごと・Project の追加の指示に従うことも書く
    #[test]
    fn role_prompts_ask_for_japanese_output() {
        for (name, p) in [
            ("Main", MAIN_PROMPT),
            ("Epic Agent", WORKER_PROMPT),
            ("手動の Epic Agent", MANUAL_WORKER_PROMPT),
        ] {
            let at = p.find("Write in Japanese").unwrap_or(usize::MAX);
            assert!(at < 1000, "{name}: 冒頭近くに日本語で書く指示が無い");
            for w in [
                "Task Board",
                "commit messages",
                "documents",
                "are in Japanese; follow them",
            ] {
                assert!(p.contains(w), "{name}: 「{w}」が無い");
            }
        }
        assert!(MAIN_PROMPT.contains("replies to the human"));
        assert!(MANUAL_WORKER_PROMPT.contains("replies to the human"));
        let head: String = WORKER_PROMPT.chars().take(1000).collect();
        for w in [
            "handoff",
            "report_progress",
            "ask",
            "Reply to humans in Japanese",
        ] {
            assert!(head.contains(w), "Epic Agent: 「{w}」が無い");
        }
        // 人間が画面で見る文言・知らせの定型文は日本語のまま
        for w in [
            "「やり直す」",
            "「成果のマージ」",
            "「同意が要ります」",
            "「直す指摘があります」",
            "「設定 → plugin の MCP の欄で『ブラウザで同意する』を押してください」",
            "「決まりごとに足しますか？」",
        ] {
            assert!(MAIN_PROMPT.contains(w), "Main: 「{w}」が無い");
        }
    }

    /// 英語の役割の説明の後ろに、日本語の決まりごとの節・Project の追加の指示・レビューの進め方がそのまま付く
    #[test]
    fn japanese_sections_follow_the_english_role_prompts() {
        let rules = vec![MemoryItem {
            id: 6,
            text: "/tmp を使わない".into(),
            created_at: 0,
            updated_at: 0,
            target: RuleTarget::Epic,
        }];
        let b = Board::open_in_memory().unwrap();
        let pr = b
            .create_project(&NewProject {
                name: "mine".into(),
                dir: "/w".into(),
                instructions: "日本語の追加の指示".into(),
                ..Default::default()
            })
            .unwrap();
        let e = epic(None);
        let sp = worker_system_prompt(&e, Some(&pr), &rules, true);
        let i_review = sp.find(REVIEW_WORKER_SECTION).unwrap();
        let i_rules = sp.find("# 人間の決まりごと（アカウント共通）").unwrap();
        let i_proj = sp.find("# Project「mine」の追加の指示").unwrap();
        assert!(sp.starts_with(WORKER_PROMPT) && i_review < i_rules && i_rules < i_proj);
        assert!(sp.contains("- [c6] /tmp を使わない") && sp.ends_with("日本語の追加の指示\n"));
        // Main: 英語の説明の後に日本語の「記憶」の節が付き、説明はその見出し名で参照する
        let (_t, p) = paths();
        let sp = flag(
            &main_session(&Account::new("acct", 0), &p, &empty_memory())
                .unwrap()
                .argv,
            "--append-system-prompt",
        )
        .unwrap();
        assert!(sp.starts_with(MAIN_PROMPT));
        assert!(sp[MAIN_PROMPT.len()..].contains("# 記憶（ccc2 が起動のときに渡したもの）"));
        assert!(MAIN_PROMPT.contains("「記憶」"));
    }

    /// A3: Main がよく使う道具を 1 回の ToolSearch でまとめて読み込む。Epic Agent の一覧は今のまま
    #[test]
    fn main_prompt_bulk_loads_frequent_tools() {
        let at = MAIN_PROMPT.find("`select:").unwrap();
        let list = &MAIN_PROMPT[at + 8..];
        let list = &list[..list.find('`').unwrap()];
        let names: Vec<&str> = list
            .split(',')
            .map(|n| n.strip_prefix("mcp__ccc2__").unwrap())
            .collect();
        for n in [
            "form",
            "criterion_add",
            "pr_status",
            "worktree_cleanup",
            "task_add",
            "epic_update",
            "epic_reopen",
            "epic_retry",
            "project_list",
            "project_cleanup",
            "rules",
            "board_overview",
            "epic_get",
            "memo",
        ] {
            assert!(names.contains(&n), "一覧に {n} が無い: {list}");
        }
        assert!(!list.contains("bundle_"));
        assert!(WORKER_PROMPT.contains("`select:mcp__ccc2__my_epic,mcp__ccc2__task_add,mcp__ccc2__task_update,mcp__ccc2__epic_handoff,mcp__ccc2__report_progress,mcp__ccc2__artifact_add,mcp__ccc2__report_done,mcp__ccc2__ask`"));
    }

    /// D1: サブエージェントの使い方の案内（要る範囲だけ読む・読むだけの調べは Sonnet・試してから広げる・背景は一度読む）と、
    /// モデルを変えない例外（実験・評価の条件・Project の指示・skill・設定の指定）が Epic Agent の役割の説明にある（Epic #222）
    #[test]
    fn worker_prompt_guides_subagent_cost() {
        for w in [
            "read only the ranges it needs",
            "model: sonnet for read-only surveys",
            "default to Sonnet only for those read-only",
            "never change a model fixed as a condition of an experiment, evaluation or measurement",
            "judge model",
            "follow any model set by the Project instructions, a skill or settings",
            "try 2-3 items first",
            "read it once yourself",
        ] {
            assert!(
                WORKER_PROMPT.contains(w),
                "Epic Agent の役割の説明に「{w}」が無い"
            );
        }
    }

    /// A2・A5・A4・A9 の案内が役割の説明にある
    #[test]
    fn role_prompts_cut_round_trips() {
        // A2: 管理の道具は作業の道具と同じ応答で
        assert!(WORKER_PROMPT.contains("in the same response as work tools"));
        assert!(MANUAL_WORKER_PROMPT.contains("in the same response as work tools"));
        // A5: report_progress は任意。handoff は止まる・終わるときだけ。やり直しの手順の分は残す
        assert!(WORKER_PROMPT.contains("report_progress is optional"));
        assert!(WORKER_PROMPT.contains("once when you stop"));
        assert!(WORKER_PROMPT.contains("task_update(handoff) only when a Task stops or finishes"));
        assert!(WORKER_PROMPT.contains("on a retry (epic_retry), follow the retry steps"));
        assert!(MANUAL_WORKER_PROMPT.contains("report_progress is optional"));
        // A4: 答えの要らない知らせは次の入力に添えて届き、返事の終わりにまとめる
        assert!(MAIN_PROMPT.contains("arrive attached to your next input"));
        assert!(MAIN_PROMPT.contains("end your reply to the human with a short summary"));
        assert!(MAIN_PROMPT.contains("base=epic:<n> and depends_on"));
        assert!(MAIN_PROMPT.contains("You aren't notified; it only shows on screen"));
        // A9: view=review は連絡を 1 行に縮める
        assert!(MAIN_PROMPT.contains("cuts progress reports to one line"));
    }

    #[test]
    fn main_prompt_explains_cleanup_suggestion() {
        assert!(MAIN_PROMPT.contains("今度からこの Project では、これを自動で片付けますか？"));
        assert!(MAIN_PROMPT.contains("Never add without the human's consent"));
        assert!(MAIN_PROMPT.contains("project_cleanup"));
    }

    /// keepalive の入力（ccc2_board::chat::KEEPALIVE_PROMPT）には道具を使わず ok とだけ返す、と 3 つの役割の説明すべてにある。
    #[test]
    fn role_prompts_answer_keepalive_with_ok() {
        let mark = format!("`{}`", ccc2_board::chat::KEEPALIVE_PROMPT);
        for (who, p) in [
            ("Main", MAIN_PROMPT),
            ("Epic Agent", WORKER_PROMPT),
            ("手動の Epic Agent", MANUAL_WORKER_PROMPT),
        ] {
            assert!(
                p.contains(&mark),
                "{who} の役割の説明に keepalive の指示が無い"
            );
            assert!(
                p.contains("Use no tools, start no work; reply only `ok`."),
                "{who}"
            );
        }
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

    /// workspace を渡すのは、印のある Epic で、かつアカウントが workspace を使う設定のときだけ。
    #[test]
    fn workspace_is_passed_only_to_marked_epics_of_workspace_accounts() {
        let (_t, p) = paths();
        let ws_dir = p.dir.join("workspace");
        std::fs::create_dir_all(&ws_dir).unwrap();
        let ws_real = std::fs::canonicalize(&ws_dir)
            .unwrap()
            .display()
            .to_string();
        let b = Board::open_in_memory().unwrap();
        let marked = b
            .create_epic(&NewEpic {
                cwd: "/w".into(),
                workspace: true,
                ..NewEpic::new("workspace で調べる", "目的")
            })
            .unwrap();
        let plain = epic(None);
        let mut a = Account::new("acct", 0);
        let add_dirs = |argv: &[String]| -> Vec<String> {
            argv.windows(2)
                .filter(|w| w[0] == "--add-dir")
                .map(|w| w[1].clone())
                .collect()
        };
        let ws_env_of = |agent: &str| -> serde_json::Value {
            let s = std::fs::read_to_string(p.mcp_dir().join(format!("{agent}.json"))).unwrap();
            let v: serde_json::Value = serde_json::from_str(&s).unwrap();
            v["mcpServers"]["ccc2"]["env"][WORKSPACE_ENV].clone()
        };
        // workspace を使う設定が無いアカウント: 印があっても何も渡さず、sandbox は今の Worker
        for e in [&marked, &plain] {
            let req = worker(&a, &p, e, None, &[], None).unwrap();
            assert!(!req.env.contains_key(WORKSPACE_ENV));
            assert!(add_dirs(&req.argv).is_empty());
            assert!(
                !flag(&req.argv, "--append-system-prompt")
                    .unwrap()
                    .contains("Account workspace")
            );
            assert!(ws_env_of(&e.agent_name()).is_null());
            assert_eq!(worker_sandbox_role(&a, &p, e), crate::sandbox::Role::Worker);
        }
        assert_eq!(shared_worker_role(&a, &p), crate::sandbox::Role::Worker);
        // workspace を使う設定のアカウント
        a.workspace = Some(crate::account_ws::Settings::default());
        let req = worker(&a, &p, &marked, None, &[], None).unwrap();
        assert_eq!(req.env.get(WORKSPACE_ENV), Some(&ws_real));
        assert_eq!(add_dirs(&req.argv), vec![ws_real.clone()]);
        let sp = flag(&req.argv, "--append-system-prompt").unwrap();
        assert!(sp.contains("Account workspace"));
        assert!(sp.contains(&ws_real));
        assert!(sp.contains("ask"));
        assert!(sp.contains("artifact_add"));
        assert_eq!(ws_env_of(&marked.agent_name()), serde_json::json!(ws_real));
        assert_eq!(
            worker_sandbox_role(&a, &p, &marked),
            crate::sandbox::Role::Worker
        );
        // 印の無い Epic には何も渡さず、workspace/ も読めない profile にする
        let req = worker(&a, &p, &plain, None, &[], None).unwrap();
        assert!(!req.env.contains_key(WORKSPACE_ENV));
        assert!(add_dirs(&req.argv).is_empty());
        assert!(ws_env_of(&plain.agent_name()).is_null());
        assert_eq!(
            worker_sandbox_role(&a, &p, &plain),
            crate::sandbox::Role::WorkerNoWorkspace
        );
        // MCP の gateway は、どの Epic から頼まれたか分からないので workspace/ を読めない profile
        assert_eq!(
            shared_worker_role(&a, &p),
            crate::sandbox::Role::WorkerNoWorkspace
        );
        // 設定で切ったアカウントは、設定が無いのと同じ
        a.workspace = Some(crate::account_ws::Settings {
            enabled: false,
            ..Default::default()
        });
        assert!(epic_workspace(&a, &p, &marked).is_none());
        assert_eq!(shared_worker_role(&a, &p), crate::sandbox::Role::Worker);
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

    /// Main session・Epic Agent の claude は自分で更新しない（更新のときに会話を claude daemon に移すため。Epic #264 の D1）。
    /// 人間が env に書いた値より優先する。ログインの claude には渡さない
    #[test]
    fn agents_do_not_update_claude_themselves() {
        let t = tempfile::tempdir().unwrap();
        let p = Paths {
            dir: t.path().join("accounts").join("acct"),
        };
        let mut a = Account::new("acct", 0);
        a.env.insert(NO_AUTOUPDATE_ENV.into(), "0".into());
        let m = main_session(&a, &p, &empty_memory()).unwrap();
        assert_eq!(m.env[NO_AUTOUPDATE_ENV], "1");
        let w = worker(&a, &p, &epic(None), None, &[], None).unwrap();
        assert_eq!(w.env[NO_AUTOUPDATE_ENV], "1");
        let l = login(&Account::new("acct", 0), &p);
        assert!(!l.env.contains_key(NO_AUTOUPDATE_ENV));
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
            keepalive_off: false,
            notify_title_off: false,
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
            keepalive_off: false,
            notify_title_off: false,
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
            keepalive_off: false,
            notify_title_off: false,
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
                && MANUAL_WORKER_PROMPT.contains("Never write guesses")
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
            keepalive_off: false,
            notify_title_off: false,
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

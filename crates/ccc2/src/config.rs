//! 設定（`~/.ccc2/config.json`）とアカウントごとの保存場所。
//!
//! アカウントごとに Task Board・実行基盤・worktree を完全に分ける（specs/ccc2/overview.md 5 章）。
//! アプリは 1 つのプロセスで、アカウントごとにウィンドウとオーケストレーターを持つ（ui/workspace.rs）。

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// アカウントの情報のレベル（ccc2-board と共有する）。
pub use ccc2_board::Level;

/// 認証の扱い。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum AuthMode {
    /// claude の認証状態から決める（claude.ai などのログインなら ccc2 がログインを管理する）
    #[default]
    Auto,
    /// ccc2 が `claude auth login` でログインを管理する
    Login,
    /// token や proxy など、ログインの要らない構成（ccc2 はログインしない）
    External,
}

impl AuthMode {
    pub fn label(self) -> &'static str {
        match self {
            AuthMode::Auto => "自動",
            AuthMode::Login => "ログイン",
            AuthMode::External => "外部の認証",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Account {
    /// 変わらない ID（保存場所と claude の認証情報の鍵になる。作ったら変えない）。
    pub id: String,
    /// 表示名（空なら ID）。
    #[serde(default)]
    pub name: String,
    /// 扱ってよい情報のセキュリティレベル。
    #[serde(default = "default_level")]
    pub level: Level,
    /// ウィンドウの見分け用の色（0xRRGGBB）。
    #[serde(default = "default_color")]
    pub color: u32,
    /// Main session の作業ディレクトリ。None ならアカウント専用の空のディレクトリ（`Paths::main_dir`）。
    #[serde(default)]
    pub main_cwd: Option<String>,
    /// Main session に使うモデル（None なら claude の既定）。
    #[serde(default)]
    pub main_model: Option<String>,
    /// Main session を起動するときに渡す直近の会話の文字数の上限（specs/ccc2/memory.md）。
    #[serde(default = "default_recall_chars")]
    pub main_recall_chars: usize,
    /// 人間が入力欄から Main session に送った入力を、渡す前に送信待ちに置く秒数（その間は取り消して入力欄に戻せる。
    /// 0 なら置かずにすぐ渡す。docs/ccc2-correct-input.md）。
    #[serde(default = "default_send_grace")]
    pub main_send_grace_secs: u64,
    /// Epic Agent に使うモデル（None なら claude の既定）。
    #[serde(default)]
    pub worker_model: Option<String>,
    /// Epic Agent の権限モードの既定値（None なら claude の設定どおり）。
    #[serde(default)]
    pub worker_permission_mode: Option<String>,
    /// 終わった Epic Agent を止めるまでの秒数。
    #[serde(default = "default_linger")]
    pub finished_agent_grace_secs: u64,
    /// 同時に動かす Epic Agent の上限。
    #[serde(default = "default_max_workers")]
    pub max_workers: usize,
    /// 403（Please run /login）で止まったエージェントを促し直すまでの待ち時間（秒。n 回目に n 番目を使い、足りなければ最後の値）。
    #[serde(default = "default_auth_retry_delays")]
    pub auth_retry_delays_secs: Vec<u64>,
    /// 403 で止まったエージェントを促し直す回数。これだけ促しても直らないときだけ認証切れの扱いにする（0 なら促さない）。
    #[serde(default = "default_auth_retry_max")]
    pub auth_retry_max: u32,
    /// エージェントに渡す環境変数（secret ではないもの）。
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    /// エージェントに渡す secret: 環境変数の名前 → secret の名前（値は Keychain にあり、ここには書かない）。
    #[serde(default)]
    pub secrets: BTreeMap<String, String>,
    /// 認証の扱い。
    #[serde(default)]
    pub auth: AuthMode,
    /// `claude auth login` に足す引数（例: `["--sso"]`）。
    #[serde(default)]
    pub login_args: Vec<String>,
    /// GitHub の PR 連携（トークンの取り方の定義。値は書かない。specs/ccc2/github-pr-review.md 3.2）
    #[serde(default, skip_serializing_if = "GithubAccount::is_empty")]
    pub github: GithubAccount,
    /// MCP の gateway を使う（plugin の同梱と profile/mcp.json の http・sse・stdio の MCP を ccc2 の中継に載せる。docs/ccc2-mcp-gateway.md）。
    /// 既定は使わない（段階 ① の形: claude が先へ直接つなぐ）
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub mcp_gateway: bool,
    /// gateway の stdio のサーバーのうち、エージェントのセッションの間で 1 つのプロセスを共有するもの（`<plugin>/<サーバー>`）。
    /// 載っていないものはセッションごとに 1 つ起動する（既定。状態を持つサーバーで混ざらないように）
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mcp_shared: Vec<String>,
    /// gateway のサーバーのうち、同意の知らせ（Main session への `[ccc]`・macOS の通知・Slack）を出さないもの
    /// （`<plugin>/<サーバー>`、plugin のすべては `<plugin>/*`）。人間が意図して同意していないサーバーに使う。
    /// 状態（mcp_status・設定の画面）は今までどおり出し、mcp_auth_request で同意を頼むこともできる
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mcp_quiet: Vec<String>,
    /// claude.ai のコネクタを読み込む（既定は入。切ると `ENABLE_CLAUDEAI_MCP_SERVERS=false` で起動する。docs/ccc2-mcp-gateway.md）
    #[serde(default = "yes", skip_serializing_if = "is_true")]
    pub claude_ai_connectors: bool,
    /// 止まっている Main session・Epic Agent に 50 分ごとに短い入力を送り、プロンプトのキャッシュを切らさない
    /// （既定は入。Project ごとに Epic Agent の分を切れる。docs/ccc2-cache-keepalive.md）
    #[serde(default = "yes", skip_serializing_if = "is_true")]
    pub cache_keepalive: bool,
    /// キャッシュを保つ上限（最後の本物の入力からの時間。0 なら保たない）
    #[serde(default = "default_keepalive_hours")]
    pub cache_keepalive_hours: u64,
    /// Main session・Epic Agent・MCP の gateway を seatbelt（sandbox-exec）で囲むか。未指定なら全体の既定（`Config::sandbox`）に従う
    /// （docs/ccc2-security.md・sandbox.rs）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sandbox: Option<bool>,
    /// アカウントの workspace（A・S は暗号化 sparsebundle、B は普通のディレクトリ）。書いたアカウントだけに作る
    /// （docs/ccc2-workspace.md・account_ws）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace: Option<crate::account_ws::Settings>,
}

fn is_true(b: &bool) -> bool {
    *b
}

/// アカウントの GitHub の設定。取り方は ccc2 が実行するコマンドを含むので、エージェントが書き換えられない
/// この設定ファイルに置く（画面の Project の編集で、Project ごとに名前を選ぶ）。
#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
pub struct GithubAccount {
    /// 取り方の名前 → 定義（書いた順。設定の画面で並べ替える）。`default` が無ければ `gh`（github.com）を `default` とみなす
    #[serde(default)]
    pub token_sources: indexmap::IndexMap<String, ccc2_github::SourceDef>,
}

impl GithubAccount {
    pub fn is_empty(&self) -> bool {
        self.token_sources.is_empty()
    }

    /// 名前の取り方（`default` は書いていなければ gh）。
    pub fn source(&self, name: &str) -> Option<ccc2_github::SourceDef> {
        self.token_sources.get(name).cloned().or_else(|| {
            (name == "default").then(|| ccc2_github::SourceDef::Gh {
                host: "github.com".into(),
            })
        })
    }

    /// 選べる取り方の名前（`default` を必ず含む）。
    pub fn names(&self) -> Vec<String> {
        let mut v: Vec<String> = self.token_sources.keys().cloned().collect();
        if !v.iter().any(|n| n == "default") {
            v.insert(0, "default".into());
        }
        v
    }
}

fn default_level() -> Level {
    Level::B
}
fn default_color() -> u32 {
    0x4c8bf5
}
/// 直近の会話の文字数の既定（約 10k トークンの目安。トークンは厳密に数えられないため文字数にする）。
pub const DEFAULT_RECALL_CHARS: usize = 7000;
fn default_recall_chars() -> usize {
    DEFAULT_RECALL_CHARS
}
/// Main session への入力の猶予の既定（秒）。
pub const DEFAULT_SEND_GRACE_SECS: u64 = 10;
fn default_send_grace() -> u64 {
    DEFAULT_SEND_GRACE_SECS
}
/// キャッシュを保つ上限の既定（時間。docs/ccc2-cache-keepalive.md 3 章）。
pub const DEFAULT_KEEPALIVE_HOURS: u64 = 12;
fn default_keepalive_hours() -> u64 {
    DEFAULT_KEEPALIVE_HOURS
}
fn default_linger() -> u64 {
    120
}
fn default_max_workers() -> usize {
    4
}
fn default_auth_retry_delays() -> Vec<u64> {
    vec![60, 180, 600]
}
fn default_auth_retry_max() -> u32 {
    3
}

impl Account {
    /// 試験用: 既定値のアカウント。
    #[cfg(test)]
    pub fn new(id: &str, _idx: usize) -> Self {
        Account {
            id: id.into(),
            name: String::new(),
            level: Level::B,
            color: default_color(),
            main_cwd: None,
            main_model: None,
            main_recall_chars: default_recall_chars(),
            main_send_grace_secs: default_send_grace(),
            worker_model: None,
            worker_permission_mode: None,
            finished_agent_grace_secs: default_linger(),
            max_workers: default_max_workers(),
            auth_retry_delays_secs: default_auth_retry_delays(),
            auth_retry_max: default_auth_retry_max(),
            env: BTreeMap::new(),
            secrets: BTreeMap::new(),
            auth: AuthMode::Auto,
            login_args: vec![],
            github: GithubAccount::default(),
            mcp_gateway: false,
            mcp_shared: vec![],
            mcp_quiet: vec![],
            claude_ai_connectors: true,
            cache_keepalive: true,
            cache_keepalive_hours: default_keepalive_hours(),
            sandbox: None,
            workspace: None,
        }
    }

    /// gateway のサーバーの同意の知らせを止めているか（サーバーか、その plugin のすべてが `mcp_quiet` に載っている）。
    pub fn mcp_quiet_for(&self, plugin: &str, server: &str) -> bool {
        let one = format!("{plugin}/{server}");
        let all = format!("{plugin}/*");
        self.mcp_quiet.iter().any(|k| *k == one || *k == all)
    }

    /// 知らせを止めているか（`<plugin>/<サーバー>` か plugin のすべて `<plugin>/*`）。
    pub fn mcp_quiet_state(&self, target: &str) -> bool {
        match target.split_once('/') {
            Some((p, "*")) => self.mcp_quiet.iter().any(|k| *k == format!("{p}/*")),
            Some((p, s)) => self.mcp_quiet_for(p, s),
            None => false,
        }
    }

    /// 同意の知らせの入り切り（設定の画面の MCP の欄）。`target` は `<plugin>/<サーバー>` か `<plugin>/*`。
    /// `siblings` は同じ plugin のサーバー（plugin のすべてを止めている中で 1 つだけ入れるとき、ほかは 1 つずつ止めたままにする）。
    pub fn toggle_mcp_quiet(&mut self, target: &str, siblings: &[String]) {
        let Some((plugin, server)) = target.split_once('/') else {
            return;
        };
        let all = format!("{plugin}/*");
        let quiet_now = self.mcp_quiet_state(target);
        let mine = |k: &String| k.split_once('/').is_some_and(|(p, _)| p == plugin);
        if server == "*" {
            // plugin のすべて: 1 つずつの指定は外して * だけにする（切るときはすべて外す）
            self.mcp_quiet.retain(|k| !mine(k));
            if !quiet_now {
                self.mcp_quiet.push(all);
            }
        } else if quiet_now {
            if self.mcp_quiet.contains(&all) {
                self.mcp_quiet.retain(|k| *k != all);
                for o in siblings.iter().filter(|o| *o != target) {
                    if !self.mcp_quiet.contains(o) {
                        self.mcp_quiet.push(o.clone());
                    }
                }
            }
            self.mcp_quiet.retain(|k| k != target);
        } else {
            self.mcp_quiet.push(target.to_string());
        }
    }

    /// このアカウントの secret の割り当て（環境変数の名前の順）。
    pub fn secret_uses(&self) -> impl Iterator<Item = SecretUse> + '_ {
        self.secrets.iter().map(|(env, name)| SecretUse {
            account: self.id.clone(),
            label: self.label().to_string(),
            env: env.clone(),
            secret: name.clone(),
        })
    }

    /// 画面に出す名前。
    pub fn label(&self) -> &str {
        if self.name.trim().is_empty() {
            &self.id
        } else {
            &self.name
        }
    }

    /// claude の認証に関わる環境変数を、ccc2 の設定（env / secret）で渡しているか。
    /// 渡していれば「外部の認証」とみなす（ログインしても直らない）。
    pub fn has_external_credentials(&self) -> bool {
        const KEYS: &[&str] = &[
            "ANTHROPIC_API_KEY",
            "ANTHROPIC_AUTH_TOKEN",
            "CLAUDE_CODE_OAUTH_TOKEN",
            "CLAUDE_CODE_USE_BEDROCK",
            "CLAUDE_CODE_USE_VERTEX",
        ];
        KEYS.iter()
            .any(|k| self.env.contains_key(*k) || self.secrets.contains_key(*k))
    }
}

/// claude の認証に関わりうる環境変数か（Anthropic の API・Claude のトークン・Bedrock・Vertex）。
/// 認証の確認（`claude auth status`）では、この環境変数に割り当てた secret だけを Keychain から読む。
/// GitHub のトークンなど、認証に関係しない secret は、エージェントを起動するときにだけ読む。
pub fn auth_related_env(name: &str) -> bool {
    const PREFIXES: &[&str] = &[
        "ANTHROPIC_",
        "CLAUDE_",
        "AWS_",
        "GOOGLE_",
        "CLOUD_ML_",
        "VERTEX_",
    ];
    PREFIXES.iter().any(|p| name.starts_with(p))
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct Config {
    #[serde(default)]
    pub accounts: Vec<Account>,
    #[serde(default)]
    pub default_account: Option<String>,
    /// API の中継が上流を確かめるときに足す CA の証明書（PEM のファイルのパス。`~/` で始めてよい）。
    /// 会社の TLS 検査の CA など。ログインシェルの環境変数（`NODE_EXTRA_CA_CERTS`）に頼らずに済む
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub extra_ca_certs: Vec<String>,
    /// 起動のときに PATH の前に足すディレクトリ（上から順。`~` で始めてよい）。
    /// ccc2 が起動するエージェントとその子プロセス、ccc2 自身が走らせる git などに効く（search_path.rs）
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub extra_path: Vec<String>,
    /// 人間への状態の通知（macOS の通知・Slack の Webhook）の設定。すべてのアカウントで共通（仮。docs/ccc2-notifications.md）。
    /// Webhook の URL はここに書かない（Keychain の ccc2 の項目に置く）
    #[serde(default)]
    pub notify: NotifySettings,
    /// seatbelt（sandbox-exec）で Main session・Epic Agent・MCP の gateway を囲む、すべてのアカウントの既定（既定は切）。
    /// アカウントの `sandbox` があればそちらが勝つ（sandbox.rs）
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub sandbox: bool,
}

/// 状態の通知の設定（通知の先ごと・出来事ごとの on/off）。既定はすべて on。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NotifySettings {
    /// macOS の通知を出す
    #[serde(default = "yes")]
    pub mac: bool,
    /// Slack の Webhook へ送る（URL を保存していなければ送らない）
    #[serde(default = "yes")]
    pub slack: bool,
    /// macOS の通知を出さない出来事（`NotifyEvent` の名前。書いていないものは出す）
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mac_off: Vec<ccc2_board::NotifyEvent>,
    /// Slack へ送らない出来事
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub slack_off: Vec<ccc2_board::NotifyEvent>,
    /// Slack へは、出来事から この分数 経っても片付いていないときだけ送る（0 ならすぐ送る）
    #[serde(default)]
    pub slack_delay_min: u64,
}

fn yes() -> bool {
    true
}

impl Default for NotifySettings {
    fn default() -> Self {
        NotifySettings {
            mac: true,
            slack: true,
            mac_off: vec![],
            slack_off: vec![],
            slack_delay_min: 0,
        }
    }
}

impl NotifySettings {
    /// その先に、その出来事を出すか。
    pub fn wants(&self, d: ccc2_board::Dest, e: ccc2_board::NotifyEvent) -> bool {
        match d {
            ccc2_board::Dest::Mac => self.mac && !self.mac_off.contains(&e),
            ccc2_board::Dest::Slack => self.slack && !self.slack_off.contains(&e),
        }
    }

    /// 出来事ごとの on/off を切り替える。
    pub fn toggle(&mut self, d: ccc2_board::Dest, e: ccc2_board::NotifyEvent) {
        let v = match d {
            ccc2_board::Dest::Mac => &mut self.mac_off,
            ccc2_board::Dest::Slack => &mut self.slack_off,
        };
        if let Some(i) = v.iter().position(|x| *x == e) {
            v.remove(i);
        } else {
            v.push(e);
        }
    }
}

/// `root`（`~/.ccc2`）の設定から、通知の設定だけを読む（読めなければ既定）。
pub fn notify_settings_at(root: &Path) -> NotifySettings {
    #[derive(Deserialize)]
    struct Only {
        #[serde(default)]
        notify: NotifySettings,
    }
    read_part::<Only>(root)
        .map(|o| o.notify)
        .unwrap_or_default()
}

/// `~/` で始まるパス（と `~` だけ）を、ホームの下のパスに直す。
pub fn expand_home(p: &str) -> PathBuf {
    if p == "~" {
        return home();
    }
    match p.strip_prefix("~/") {
        Some(rest) => home().join(rest),
        None => PathBuf::from(p),
    }
}

/// `root`（`~/.ccc2`）の設定から、PATH に足すディレクトリを読む（`~` を展開する）。
/// 設定が読めなければ空。アカウントの検査はしない（設定の別の不備でエージェントの起動を変えないため）
pub fn extra_path_at(root: &Path) -> Vec<PathBuf> {
    #[derive(Deserialize)]
    struct Only {
        #[serde(default)]
        extra_path: Vec<String>,
    }
    read_part::<Only>(root)
        .map(|o| expand_list(&o.extra_path))
        .unwrap_or_default()
}

/// `root`（`~/.ccc2`）の設定から、seatbelt の全体の既定を読む。読めなければ切（エージェントの起動を変えない）。
pub fn sandbox_default_at(root: &Path) -> bool {
    #[derive(Deserialize)]
    struct Only {
        #[serde(default)]
        sandbox: bool,
    }
    read_part::<Only>(root).map(|o| o.sandbox).unwrap_or(false)
}

/// `root`（`~/.ccc2`）の設定から、追加の CA の証明書のパスを読む（`ccc2 exec` の中継が使う）。
/// 設定が読めなければ空。アカウントの検査はしない（設定の別の不備で中継を止めないため）
pub fn extra_ca_certs_at(root: &Path) -> Vec<PathBuf> {
    #[derive(Deserialize)]
    struct Only {
        #[serde(default)]
        extra_ca_certs: Vec<String>,
    }
    read_part::<Only>(root)
        .map(|o| expand_list(&o.extra_ca_certs))
        .unwrap_or_default()
}

/// `root` の設定ファイルから、`T` に当たる項目だけを読む（読めなければ None）。
/// 項目ごとに別に読むので、1 つの項目が壊れていても、ほかの項目は読める。
fn read_part<T: serde::de::DeserializeOwned>(root: &Path) -> Option<T> {
    std::fs::read_to_string(root.join("config.json"))
        .ok()
        .and_then(|s| serde_json::from_str::<T>(&s).ok())
}

/// パスの一覧の前後の空白を除き、空のものは飛ばし、`~` を展開する（順番は保つ）。
fn expand_list(v: &[String]) -> Vec<PathBuf> {
    v.iter()
        .map(|p| p.trim())
        .filter(|p| !p.is_empty())
        .map(expand_home)
        .collect()
}

/// ファイルを丸ごと置き換える（ccc2-board と共有する）。
pub use ccc2_board::files::write_atomic;

/// アカウントをまたぐ連携の台帳（`~/.ccc2/exchange.db`）。
pub fn exchange_path() -> PathBuf {
    ccc2_board::files::exchange_path(&root())
}

pub fn root() -> PathBuf {
    if let Some(p) = std::env::var_os("CCC2_HOME") {
        return PathBuf::from(p);
    }
    home().join(".ccc2")
}

pub fn home() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/"))
}

impl Config {
    pub fn path() -> PathBuf {
        root().join("config.json")
    }

    /// 読み込む。無い・壊れている・アカウントが無いときは Err（移行の手順は `ccc2 --help-migration`）。
    pub fn load() -> Result<Config, String> {
        Self::load_from(&Self::path())
    }

    /// 指定した場所から読み込む（中身の確かめ方は `load` と同じ）。
    pub fn load_from(path: &Path) -> Result<Config, String> {
        let s = std::fs::read_to_string(path).map_err(|e| {
            format!(
                "設定 {} を読めません（{e}）。初めて使うときは `ccc2 --help-migration` の手順で用意してください",
                path.display()
            )
        })?;
        let c: Config = serde_json::from_str(&s)
            .map_err(|e| format!("設定 {} を読めません: {e}", path.display()))?;
        if c.accounts.is_empty() {
            return Err(format!("設定 {} にアカウントがありません", path.display()));
        }
        let mut seen = std::collections::HashSet::new();
        for a in &c.accounts {
            if !valid_id(&a.id) {
                return Err(format!(
                    "アカウントの ID「{}」は使えません（英小文字・数字・_・- で 32 文字まで）",
                    a.id
                ));
            }
            if !seen.insert(a.id.as_str()) {
                return Err(format!("アカウントの ID「{}」が重複しています", a.id));
            }
        }
        Ok(c)
    }

    pub fn save(&self) -> std::io::Result<()> {
        self.save_to(&Self::path())
    }

    /// 指定した場所へ保存する。
    pub fn save_to(&self, path: &Path) -> std::io::Result<()> {
        if let Some(d) = path.parent() {
            ccc2_perm::create_dir_all(d)?;
        }
        write_atomic(path, &serde_json::to_string_pretty(self).unwrap())
    }

    /// 設定ファイルを読み直し、全体の設定を書き換えて保存する（ほかの画面の変更を消さないため）。
    pub fn update(f: impl FnOnce(&mut Config)) -> std::io::Result<Config> {
        Self::update_at(&Self::path(), f)
    }

    /// 指定した場所の設定ファイルで `update` をする。
    pub fn update_at(path: &Path, f: impl FnOnce(&mut Config)) -> std::io::Result<Config> {
        let mut c = Config::load_from(path).map_err(std::io::Error::other)?;
        f(&mut c);
        c.save_to(path)?;
        Ok(c)
    }

    /// secret `name` の割り当てを全アカウントから外す。外したところを返す。
    pub fn unassign_secret(&mut self, name: &str) -> Vec<SecretUse> {
        let gone = secret_uses(&self.accounts, name);
        for a in &mut self.accounts {
            a.secrets.retain(|_, v| v != name);
        }
        gone
    }

    /// 設定ファイルを読み直し、1 つのアカウントを書き換えて保存する（ほかのアカウントの変更を消さないため）。
    pub fn update_account(id: &str, f: impl FnOnce(&mut Account)) -> std::io::Result<Account> {
        let mut c = Config::load().map_err(std::io::Error::other)?;
        let Some(a) = c.accounts.iter_mut().find(|a| a.id == id) else {
            return Err(std::io::Error::other(format!(
                "アカウント {id} がありません"
            )));
        };
        f(a);
        a.id = id.to_string(); // ID は変えさせない
        let a = a.clone();
        c.save()?;
        Ok(a)
    }
}

/// secret の割り当て 1 つ（どのアカウントの、どの環境変数に、どの secret を渡すか）。名前だけで値は持たない。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SecretUse {
    pub account: String,
    /// アカウントの表示名
    pub label: String,
    pub env: String,
    pub secret: String,
}

impl std::fmt::Display for SecretUse {
    /// 「表示名 の 環境変数」
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} の {}", self.label, self.env)
    }
}

/// secret `name` を割り当てているところ（全アカウント）。
pub fn secret_uses(accounts: &[Account], name: &str) -> Vec<SecretUse> {
    accounts
        .iter()
        .flat_map(|a| a.secret_uses().filter(move |u| u.secret == name))
        .collect()
}

/// Keychain に無い secret を割り当てているところ（`have` は保存している secret の名前）。
pub fn dangling_secrets(accounts: &[Account], have: &[String]) -> Vec<SecretUse> {
    accounts
        .iter()
        .flat_map(|a| a.secret_uses().filter(|u| !have.contains(&u.secret)))
        .collect()
}

/// 割り当てを人間向けに並べる（「A の X・B の Y」）。
pub fn describe_uses(uses: &[SecretUse]) -> String {
    uses.iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join("・")
}

/// secret を消す。先に設定（`config`）から全アカウントの割り当てを外して保存し、それから保存先から消す。
/// 設定を保存できなければ secret は消さない（「無い secret を割り当てている」状態を作らないため）。
/// 設定ファイルが無い・読めないときは、割り当ても無いものとして secret だけ消す。
/// 外した割り当てを返す。値は読まない。
pub fn delete_secret_at(
    config: &Path,
    store: &ccc2_secrets::Store,
    name: &str,
) -> Result<Vec<SecretUse>, String> {
    let mut gone = vec![];
    if config.exists() && Config::load_from(config).is_ok() {
        Config::update_at(config, |c| gone = c.unassign_secret(name)).map_err(|e| {
            format!("設定を保存できないので secret「{name}」は消しませんでした: {e}")
        })?;
    }
    store.delete(name).map_err(|e| e.to_string())?;
    Ok(gone)
}

/// アカウントの ID に使えるか。
pub fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 32
        && id
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-')
}

/// アカウントごとの保存場所。
#[derive(Debug, Clone)]
pub struct Paths {
    pub dir: PathBuf,
}

impl Paths {
    pub fn for_account(id: &str) -> Paths {
        Paths {
            dir: root().join("accounts").join(sanitize(id)),
        }
    }
    /// claude の設定の正（ccc2 が管理する）。
    pub fn profile(&self) -> PathBuf {
        self.dir.join("profile")
    }
    /// エージェントの CLAUDE_CONFIG_DIR（profile を配ったもの＋claude が書く状態）。
    pub fn claude_dir(&self) -> PathBuf {
        self.dir.join("claude")
    }
    /// エージェントごとの状態（statusLine から受け取る）。
    pub fn status(&self) -> PathBuf {
        self.dir.join("status")
    }
    /// Main session とログインの既定の作業ディレクトリ（空のまま使う）。
    /// ホームにすると、claude が中を調べるときに「書類」などの保護されたフォルダに触れ、macOS が許可を求めるため。
    pub fn main_dir(&self) -> PathBuf {
        self.dir.join("main")
    }
    pub fn board_db(&self) -> PathBuf {
        self.dir.join("board.db")
    }
    /// 会話の履歴（transcript から本文だけを取り込んだもの）。
    pub fn chat_db(&self) -> PathBuf {
        self.dir.join("chat.db")
    }
    /// 画面の配置（左右のパネルの幅・左のパネルの最小化）。
    pub fn ui_state(&self) -> PathBuf {
        self.dir.join("ui.json")
    }
    /// 実行基盤の状態と socket（パスは短く保つ）。
    pub fn runtime(&self) -> PathBuf {
        self.dir.join("rt")
    }
    pub fn worktrees(&self) -> PathBuf {
        self.dir.join("worktrees")
    }
    pub fn mcp_dir(&self) -> PathBuf {
        self.dir.join("mcp")
    }
    pub fn logs(&self) -> PathBuf {
        self.dir.join("logs")
    }
    /// Epic Agent を止めるときに残す、最後の画面の文字。
    pub fn screen_log(&self, epic_id: i64) -> PathBuf {
        self.logs().join(format!("epic-{epic_id}.txt"))
    }
    /// 同じアカウントを 2 つのプロセスで開かないための印。
    pub fn lock(&self) -> PathBuf {
        self.dir.join("lock")
    }
    pub fn worktree_for(&self, repo_root: &Path, epic_id: i64) -> PathBuf {
        let name = repo_root
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("repo");
        let h = fnv(repo_root.display().to_string().as_bytes());
        self.worktrees()
            .join(format!("{}-{:06x}", sanitize(name), h & 0xffffff))
            .join(format!("epic-{epic_id}"))
    }
}

/// アカウントの印を取る（プロセスが終わるまで持ち続ける）。既に誰かが持っていれば Err。
pub fn lock_account(paths: &Paths) -> Result<std::fs::File, String> {
    let f = ccc2_perm::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(paths.lock())
        .map_err(|e| format!("{}: {e}", paths.lock().display()))?;
    match f.try_lock() {
        Ok(()) => Ok(f),
        Err(std::fs::TryLockError::WouldBlock) => Err(format!(
            "このアカウントは別の ccc2 で開いています（{}）",
            paths.dir.display()
        )),
        Err(std::fs::TryLockError::Error(e)) => Err(format!("{}: {e}", paths.lock().display())),
    }
}

/// そのアカウントを別の ccc2 が開いているか。
pub fn account_in_use(id: &str) -> bool {
    let p = Paths::for_account(id);
    if !p.lock().exists() {
        return false;
    }
    lock_account(&p).is_err()
}

pub fn sanitize(s: &str) -> String {
    s.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

pub fn fnv(b: &[u8]) -> u64 {
    b.iter().fold(0xcbf29ce484222325u64, |h, x| {
        (h ^ *x as u64).wrapping_mul(0x100000001b3)
    })
}

#[cfg(test)]
mod tests {

    use super::*;

    #[test]
    fn worktree_paths_are_stable_and_separate() {
        let p = Paths {
            dir: PathBuf::from("/x"),
        };
        let a = p.worktree_for(Path::new("/src/app"), 3);
        assert_eq!(a, p.worktree_for(Path::new("/src/app"), 3));
        assert_ne!(a, p.worktree_for(Path::new("/other/app"), 3));
        assert!(a.ends_with("epic-3"));
        assert_eq!(sanitize("a/b c"), "a_b_c");
    }

    #[test]
    fn account_config_is_backward_compatible() {
        // 省略した項目は既定値になる
        let a: Account = serde_json::from_str(r#"{"id":"x"}"#).unwrap();
        assert_eq!(a.auth, AuthMode::Auto);
        assert_eq!(a.label(), "x");
        assert!(a.secrets.is_empty() && !a.has_external_credentials());
        let a: Account = serde_json::from_str(
            r#"{"id":"y","name":"社内 proxy","auth":"external","secrets":{"ANTHROPIC_AUTH_TOKEN":"kiban"}}"#,
        )
        .unwrap();
        assert_eq!(a.auth, AuthMode::External);
        assert!(a.has_external_credentials());
        assert_eq!(a.label(), "社内 proxy");
        assert!(valid_id("max_plan") && valid_id("llm-kiban2"));
        assert!(!valid_id("Max") && !valid_id("") && !valid_id("a/b"));
    }

    #[test]
    fn extra_ca_certs_are_read_without_validating_accounts() {
        let dir = tempfile::tempdir().unwrap();
        // 無い・壊れているときは空
        assert!(extra_ca_certs_at(dir.path()).is_empty());
        std::fs::write(dir.path().join("config.json"), "{").unwrap();
        assert!(extra_ca_certs_at(dir.path()).is_empty());
        // アカウントが無くても読める。空の行は飛ばし、`~/` はホームの下にする
        std::fs::write(
            dir.path().join("config.json"),
            r#"{"extra_ca_certs":["/etc/a.pem"," ","~/b.pem"]}"#,
        )
        .unwrap();
        assert_eq!(
            extra_ca_certs_at(dir.path()),
            [PathBuf::from("/etc/a.pem"), home().join("b.pem")]
        );
        // 空なら設定ファイルに書かない（今の設定ファイルを変えない）
        let c: Config = serde_json::from_str(r#"{"accounts":[]}"#).unwrap();
        assert!(
            !serde_json::to_string(&c)
                .unwrap()
                .contains("extra_ca_certs")
        );
    }

    /// 片方の項目の形が壊れていても、もう片方は読める
    #[test]
    fn extra_path_and_ca_certs_are_read_independently() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("config.json"),
            r#"{"extra_path":3,"extra_ca_certs":["/etc/a.pem"]}"#,
        )
        .unwrap();
        assert!(extra_path_at(dir.path()).is_empty());
        assert_eq!(extra_ca_certs_at(dir.path()), [PathBuf::from("/etc/a.pem")]);
        std::fs::write(
            dir.path().join("config.json"),
            r#"{"extra_path":["/opt/bin"],"extra_ca_certs":"x"}"#,
        )
        .unwrap();
        assert_eq!(extra_path_at(dir.path()), [PathBuf::from("/opt/bin")]);
        assert!(extra_ca_certs_at(dir.path()).is_empty());
    }

    #[test]
    fn extra_path_is_read_from_old_and_new_config() {
        let dir = tempfile::tempdir().unwrap();
        // 無い・壊れている・項目が無い（古い設定）ときは空
        assert!(extra_path_at(dir.path()).is_empty());
        std::fs::write(
            dir.path().join("config.json"),
            r#"{"accounts":[{"id":"x"}]}"#,
        )
        .unwrap();
        assert!(extra_path_at(dir.path()).is_empty());
        let c: Config = serde_json::from_str(r#"{"accounts":[{"id":"x"}]}"#).unwrap();
        assert!(c.extra_path.is_empty());
        assert!(!serde_json::to_string(&c).unwrap().contains("extra_path"));
        // `~` と `~/` を展開し、空の行は飛ばす。順番は保つ
        std::fs::write(
            dir.path().join("config.json"),
            r#"{"extra_path":["~/bin"," ","/opt/x/bin","~"]}"#,
        )
        .unwrap();
        assert_eq!(
            extra_path_at(dir.path()),
            [home().join("bin"), PathBuf::from("/opt/x/bin"), home()]
        );
    }

    fn memory_store() -> (std::sync::Arc<ccc2_secrets::Memory>, ccc2_secrets::Store) {
        let m = std::sync::Arc::new(ccc2_secrets::Memory::default());
        let st = ccc2_secrets::Store::new(m.clone(), "t-new", "t-old");
        (m, st)
    }

    const TWO_ACCOUNTS: &str = r#"{"accounts":[
        {"id":"a","name":"会社","secrets":{"GITHUB_TOKEN":"sample","GH_TOKEN":"sample","X":"keep"}},
        {"id":"b","secrets":{"TOKEN":"sample"}},
        {"id":"c"}
    ]}"#;

    /// MCP の同意の知らせの入り切り（サーバーごと・plugin のすべて）。設定のファイルに残り、読み直しても保たれる
    #[test]
    fn mcp_quiet_toggles_per_server_and_plugin_and_persists() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.json");
        std::fs::write(&path, TWO_ACCOUNTS).unwrap();
        let mut c = Config::load_from(&path).unwrap();
        let sib: Vec<String> = vec!["acme-chat/chat".into(), "acme-chat/files".into()];
        let a = &mut c.accounts[0];
        assert!(a.mcp_quiet.is_empty() && !a.mcp_quiet_for("acme-chat", "chat"));
        // サーバー 1 つ
        a.toggle_mcp_quiet("acme-chat/chat", &sib);
        assert!(a.mcp_quiet_for("acme-chat", "chat") && !a.mcp_quiet_for("acme-chat", "files"));
        // plugin のすべて（1 つずつの指定は * にまとまる）
        a.toggle_mcp_quiet("acme-chat/*", &sib);
        assert_eq!(a.mcp_quiet, vec!["acme-chat/*"]);
        assert!(a.mcp_quiet_for("acme-chat", "files") && a.mcp_quiet_state("acme-chat/*"));
        assert!(!a.mcp_quiet_for("acme-bridge", "wiki"));
        c.save_to(&path).unwrap();
        let mut c = Config::load_from(&path).unwrap();
        let a = &mut c.accounts[0];
        assert_eq!(a.mcp_quiet, vec!["acme-chat/*"], "起動し直しても保たれる");
        // すべてを止めている中で 1 つだけ入れる: ほかは止めたまま
        a.toggle_mcp_quiet("acme-chat/chat", &sib);
        assert_eq!(a.mcp_quiet, vec!["acme-chat/files"]);
        a.toggle_mcp_quiet("acme-chat/files", &sib);
        assert!(a.mcp_quiet.is_empty());
        // 既定（空）は書き出さない
        assert!(!serde_json::to_string(a).unwrap().contains("mcp_quiet"));
    }

    /// secret を消すと、全アカウントの割り当ても外れて設定に保存される（一時ディレクトリと偽の保存先）
    #[test]
    fn deleting_a_secret_unassigns_it_everywhere() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.json");
        std::fs::write(&path, TWO_ACCOUNTS).unwrap();
        let (_m, st) = memory_store();
        st.set("sample", "v1").unwrap();
        st.set("keep", "v2").unwrap();

        // 確認の文に出す割り当て
        let c = Config::load_from(&path).unwrap();
        let uses = secret_uses(&c.accounts, "sample");
        assert_eq!(
            describe_uses(&uses),
            "会社 の GH_TOKEN・会社 の GITHUB_TOKEN・b の TOKEN"
        );

        let gone = delete_secret_at(&path, &st, "sample").unwrap();
        assert_eq!(gone, uses);
        assert_eq!(st.list().unwrap(), ["keep"]);
        let c = Config::load_from(&path).unwrap();
        assert!(secret_uses(&c.accounts, "sample").is_empty());
        assert_eq!(c.accounts[0].secrets.len(), 1);
        assert_eq!(c.accounts[0].secrets["X"], "keep");
        assert!(c.accounts[1].secrets.is_empty());
        assert!(dangling_secrets(&c.accounts, &st.list().unwrap()).is_empty());
    }

    /// 設定を保存できなければ secret を消さない（無い secret を割り当てた状態を作らない）
    #[test]
    fn secret_is_kept_when_config_cannot_be_saved() {
        let dir = tempfile::tempdir().unwrap();
        // 読めるが保存できない設定（置き場所のディレクトリを読み取り専用にする）
        let ro = dir.path().join("ro");
        std::fs::create_dir_all(&ro).unwrap();
        let path = ro.join("config.json");
        std::fs::write(&path, TWO_ACCOUNTS).unwrap();
        let (_m, st) = memory_store();
        st.set("sample", "v1").unwrap();
        let mut perm = std::fs::metadata(&ro).unwrap().permissions();
        perm.set_readonly(true);
        std::fs::set_permissions(&ro, perm.clone()).unwrap();
        let r = delete_secret_at(&path, &st, "sample");
        #[allow(clippy::permissions_set_readonly_false)]
        perm.set_readonly(false);
        std::fs::set_permissions(&ro, perm).unwrap();
        assert!(r.is_err(), "{r:?}");
        assert_eq!(st.list().unwrap(), ["sample"]);
        assert_eq!(
            secret_uses(&Config::load_from(&path).unwrap().accounts, "sample").len(),
            3
        );
    }

    /// 設定ファイルが無いときは secret だけ消す
    #[test]
    fn deleting_a_secret_without_config() {
        let dir = tempfile::tempdir().unwrap();
        let (_m, st) = memory_store();
        st.set("sample", "v1").unwrap();
        let gone = delete_secret_at(&dir.path().join("config.json"), &st, "sample").unwrap();
        assert!(gone.is_empty());
        assert!(st.list().unwrap().is_empty());
        assert!(!dir.path().join("config.json").exists());
    }

    /// 読み込んだ設定の食い違い（無い secret の割り当て）を見つける。設定は書き換えない
    #[test]
    fn dangling_assignments_are_found() {
        let c: Config = serde_json::from_str(TWO_ACCOUNTS).unwrap();
        let d = dangling_secrets(&c.accounts, &["keep".to_string()]);
        assert_eq!(d.len(), 3);
        assert!(d.iter().all(|u| u.secret == "sample"));
        assert_eq!(d[2].account, "b");
        assert_eq!(d[2].to_string(), "b の TOKEN");
    }
}

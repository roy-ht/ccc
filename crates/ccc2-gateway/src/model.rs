//! gateway が中継するサーバーの定義と、画面・Main session に出す状態（値は含めない）。

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt;
use std::path::PathBuf;

/// 中継するサーバーの見分け（plugin の名前とサーバーの名前）。
/// plugin に属さない MCP（profile/mcp.json）は plugin の名前を `ccc2-<アカウント ID>` にする。
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct ServerKey {
    pub plugin: String,
    pub server: String,
}

impl ServerKey {
    pub fn new(plugin: &str, server: &str) -> ServerKey {
        ServerKey {
            plugin: plugin.into(),
            server: server.into(),
        }
    }
    /// 画面・道具で使う呼び名（`<plugin>/<server>`）。
    pub fn label(&self) -> String {
        format!("{}/{}", self.plugin, self.server)
    }
    /// `<plugin>/<server>` を読む。
    pub fn parse(s: &str) -> Option<ServerKey> {
        let (p, s) = s.split_once('/')?;
        (!p.is_empty() && !s.is_empty()).then(|| ServerKey::new(p, s))
    }
}

impl fmt::Display for ServerKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}", self.plugin, self.server)
    }
}

/// 先へのつなぎ方。
#[derive(Clone, PartialEq, Eq, Default)]
pub enum Transport {
    /// MCP の Streamable HTTP
    #[default]
    Http,
    /// 古い形の HTTP + SSE（GET の流れで `endpoint` を受け、そこへ POST する）
    Sse,
    /// 子のプロセス（標準入出力に 1 行 1 つの JSON-RPC）
    Stdio(StdioSpec),
}

impl Transport {
    pub fn kind(&self) -> &'static str {
        match self {
            Transport::Http => "http",
            Transport::Sse => "sse",
            Transport::Stdio(_) => "stdio",
        }
    }
}

/// stdio のサーバーの起動のしかた（展開した後。引数・環境変数の値は secret を含みうるので Debug・状態・記録に出さない）。
#[derive(Clone, PartialEq, Eq, Default)]
pub struct StdioSpec {
    pub command: String,
    pub args: Vec<String>,
    /// 子に渡す環境変数のすべて（ccc2 の環境変数を丸ごとは渡さない。アカウントの env と secret・定義の env・基本のもの）
    pub env: BTreeMap<String, String>,
    /// 既定の作業ディレクトリ（定義の `cwd` か plugin のデータの場所）。共有の子と、エージェントの作業ディレクトリが分からないときに使う
    pub cwd: PathBuf,
    /// 定義に `cwd` がある（エージェントの作業ディレクトリより優先する）
    pub cwd_fixed: bool,
    /// エージェントのセッションの間で 1 つのプロセスを共有する（状態を持たない軽いものだけ。既定はセッションごとに 1 つ）
    pub shared: bool,
}

impl StdioSpec {
    /// 状態・記録に出す名前（コマンドのファイルの名前だけ）。
    pub fn program_name(&self) -> String {
        std::path::Path::new(&self.command)
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_default()
    }
}

/// 中継するサーバー 1 つの定義（ccc2 が台帳・選び・profile/mcp.json から作る）。
/// `headers` の値は展開した後のもの（secret を含みうる）なので、Debug・状態に出さない。
#[derive(Clone, PartialEq, Eq)]
pub struct ServerDef {
    pub key: ServerKey,
    /// つなぎ方（http・sse・stdio）
    pub transport: Transport,
    /// 先の URL（http・sse。展開した後。http は 127.0.0.1・localhost だけ）
    pub url: String,
    /// 先へ送る固定の見出し（PAT など。展開した後）
    pub headers: BTreeMap<String, String>,
    /// 先の指紋（種類・URL・見出しの名前）。変わればトークンを別にする
    pub fingerprint: String,
    /// 使えない理由（展開できない変数・未対応の種類など）。あれば先へつながない
    pub unusable: Option<String>,
    /// 同意の知らせを出さない（人間が意図して同意していない。config.json の mcp_quiet）。
    /// 先へのつなぎ方は変えない（入れ替えてもつなぎ直さない）
    pub quiet: bool,
}

impl ServerDef {
    /// 先へのつなぎ方が同じか（`quiet` は見ない）。
    pub fn same_upstream(&self, o: &ServerDef) -> bool {
        self.key == o.key
            && self.transport == o.transport
            && self.url == o.url
            && self.headers == o.headers
            && self.fingerprint == o.fingerprint
            && self.unusable == o.unusable
    }
}

impl fmt::Debug for ServerDef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let program = match &self.transport {
            Transport::Stdio(s) => s.program_name(),
            _ => String::new(),
        };
        f.debug_struct("ServerDef")
            .field("key", &self.key)
            .field("kind", &self.transport.kind())
            .field("program", &program)
            .field("headers", &self.headers.keys().collect::<Vec<_>>())
            .field("fingerprint", &self.fingerprint)
            .field("unusable", &self.unusable)
            .field("quiet", &self.quiet)
            .finish_non_exhaustive()
    }
}

/// 指紋（種類・URL・見出しの名前から作る。値は入れない）。
pub fn fingerprint(kind: &str, url: &str, header_names: &[&str]) -> String {
    let mut names: Vec<&str> = header_names.to_vec();
    names.sort_unstable();
    let s = format!("{kind}\n{url}\n{}", names.join("\n"));
    let mut h: u64 = 0xcbf29ce484222325;
    for b in s.as_bytes() {
        h ^= *b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    format!("{h:016x}")
}

/// 先との接続の状態。
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum Conn {
    /// まだ試していない
    #[default]
    Unknown,
    /// つながった（最後につながった時刻）
    Connected { at: i64 },
    /// つながらない（理由は定型文。次に試す時刻）
    Unreachable { reason: String, retry_at: i64 },
    /// 定義に問題があってつながない（展開できない変数・未対応の種類など）
    Unusable { reason: String },
    /// 台帳から外れた（呼ばれたら「外しました」のエラー）
    Removed,
}

/// 先の認証の状態（値は含めない）。
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum Auth {
    /// まだ分からない（つないでいない）
    #[default]
    Unknown,
    /// 認証の要らない先
    NotRequired,
    /// トークンで使える（期限が分かれば。ミリ秒）
    Ok { expires_at: Option<i64> },
    /// 人間のブラウザでの同意が要る
    NeedsConsent { reason: String },
    /// 同意を始めた（ブラウザでの操作を待っている）
    Pending { since: i64 },
    /// 取り直し（refresh）に失敗した。次に試す時刻
    RefreshFailed { reason: String, retry_at: i64 },
}

impl Auth {
    pub fn needs_human(&self) -> bool {
        matches!(self, Auth::NeedsConsent { .. } | Auth::Pending { .. })
    }
}

/// サーバー 1 つの状態。
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ServerStatus {
    pub plugin: String,
    pub server: String,
    /// つなぎ方（http・sse・stdio）
    #[serde(default = "http_kind")]
    pub kind: String,
    /// 先の URL の場所（スキームとホストだけ。パス・問い合わせは出さない）。stdio はコマンドのファイルの名前
    pub host: String,
    /// stdio: 動いている子のプロセスの数
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub processes: Option<usize>,
    /// stdio: セッションの間で 1 つのプロセスを共有する
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub shared: bool,
    /// 同意の知らせを出さない（人間が意図して同意していない。状態はそのまま出す）
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub quiet: bool,
    pub conn: Conn,
    pub auth: Auth,
    /// 最後に知った道具の数
    pub tools: Option<usize>,
    /// 今つながっているエージェントのセッションの数
    pub sessions: usize,
    /// 中継した呼び出しの数（成否）
    pub calls: u64,
    pub errors: u64,
}

fn http_kind() -> String {
    "http".into()
}

impl ServerStatus {
    pub fn key(&self) -> ServerKey {
        ServerKey::new(&self.plugin, &self.server)
    }
    /// 一言の状態（画面・道具）。
    pub fn summary(&self) -> String {
        let conn = match &self.conn {
            Conn::Unknown => "まだつないでいません".to_string(),
            Conn::Connected { .. } => "つながっています".to_string(),
            Conn::Unreachable { reason, .. } => format!("つながりません（{reason}）"),
            Conn::Unusable { reason } => format!("使えません（{reason}）"),
            Conn::Removed => "外しました".to_string(),
        };
        let auth = match &self.auth {
            Auth::Unknown => String::new(),
            Auth::NotRequired => "・認証なし".into(),
            Auth::Ok { .. } => "・認証済み".into(),
            Auth::NeedsConsent { .. } => "・同意待ち（人間のブラウザでの同意が要ります）".into(),
            Auth::Pending { .. } => "・同意の途中（ブラウザでの操作を待っています）".into(),
            Auth::RefreshFailed { reason, .. } => format!("・トークンの取り直しに失敗（{reason}）"),
        };
        let quiet = if self.quiet && self.auth.needs_human() {
            "（知らせは止めています）"
        } else {
            ""
        };
        format!("{conn}{auth}{quiet}")
    }
}

/// gateway 全体の状態（`gw/status.json`。値・鍵は含めない）。
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Status {
    pub account: String,
    pub pid: u32,
    pub port: u16,
    pub started_at: i64,
    pub updated_at: i64,
    pub servers: Vec<ServerStatus>,
    /// gateway を動かしている実行ファイルの印（起動のときのもの。古い gateway は書かないので None）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub build: Option<Build>,
}

/// 実行ファイルの印（パス・大きさ・更新時刻・バージョン）。アプリを作り直すと大きさか更新時刻が変わるので、
/// 動いている gateway が今のアプリと同じ実行ファイルから起動したかを見分けるのに使う（docs/ccc2-mcp-gateway.md 5.1 節）。
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Build {
    /// 実行ファイルのパス
    pub exe: String,
    /// 大きさ（バイト）
    pub size: u64,
    /// 更新時刻（ミリ秒）
    pub mtime: i64,
    /// ccc2 のバージョン（Cargo.toml の version。画面に出すだけで、見分けには使わない）
    #[serde(default)]
    pub version: String,
}

impl Build {
    /// `exe` の今の印（読めなければ None）。
    pub fn of(exe: &std::path::Path, version: &str) -> Option<Build> {
        let m = std::fs::metadata(exe).ok()?;
        let mtime = m
            .modified()
            .ok()?
            .duration_since(std::time::UNIX_EPOCH)
            .ok()?
            .as_millis() as i64;
        Some(Build {
            exe: exe.display().to_string(),
            size: m.len(),
            mtime,
            version: version.to_string(),
        })
    }

    /// 同じ実行ファイル（パス・大きさ・更新時刻が同じ）か。
    pub fn same_binary(&self, other: &Build) -> bool {
        self.exe == other.exe && self.size == other.size && self.mtime == other.mtime
    }
}

impl Status {
    pub fn server(&self, key: &ServerKey) -> Option<&ServerStatus> {
        self.servers
            .iter()
            .find(|s| s.plugin == key.plugin && s.server == key.server)
    }
}

/// 状態の時刻（ミリ秒）。
pub fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

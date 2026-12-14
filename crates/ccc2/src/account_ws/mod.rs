//! アカウントごとの workspace（暗号化 workspace の段 2。docs/ccc2-secure-workspace.md・docs/ccc2-workspace.md）。
//!
//! - 置き場所は `<root>/accounts/<ID>/workspace/`。設定（config.json のアカウントの `workspace`）で入れたアカウントだけに作る
//! - レベル A・S: AES-256 の APFS sparsebundle（`workspace.sparsebundle/`）を、鍵を標準入力で渡してマウントする
//! - レベル B: 暗号化しない普通のディレクトリ。口（作る・開く・閉じる・状態）は同じ（開く・閉じるは何もしない）
//! - 開け閉めは使い手の数で決める（段 3・4。policy.rs・orchestrator/workspace.rs）。使い手が 0 になって猶予（既定 30 分）がたてば外す。
//!   使っているプロセスがあれば外さず、その名前を示す。ハードリミット・セッション切れ・スリープ・終了では強制で外す
//! - 状態（使い手・Keeper にログインした時刻・鍵のレコードの UID・最後の操作の結果）は `workspace.json`。秘密は入れない

pub mod cli;
pub mod hdiutil;
pub mod keeper;
pub mod key;
pub mod policy;
pub mod session_watch;

use crate::config::{Account, Paths};
use ccc2_board::Level;
use key::{KeyError, KeySource, Secret};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// config.json のアカウントの `workspace`。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Settings {
    /// 作るか（`workspace` を書いて `enabled: false` にすると、作ったものを残したまま使わない）
    #[serde(default = "yes")]
    pub enabled: bool,
    /// 使い手が 0 になってから外すまでの分（F311 grace。段 2 の `auto_unmount_min` も読む）
    #[serde(default = "default_idle_min", alias = "auto_unmount_min")]
    pub grace_min: u64,
    /// ハードリミット: Keeper にログインした時刻からこの時間がたてば、使い手がいても強制で外す（F311 hard。0 なら無し）
    #[serde(default = "default_hard_hours")]
    pub hard_limit_hours: u64,
    /// 暗号化イメージの大きさの上限（GB。使った分だけ増える）
    #[serde(default = "default_size_gb")]
    pub size_gb: u64,
    /// 鍵の取り出し先（A・S のとき）
    #[serde(default)]
    pub key_source: KeySourceConfig,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            enabled: true,
            grace_min: default_idle_min(),
            hard_limit_hours: default_hard_hours(),
            size_gb: default_size_gb(),
            key_source: KeySourceConfig::default(),
        }
    }
}

fn yes() -> bool {
    true
}
fn default_idle_min() -> u64 {
    30
}
fn default_hard_hours() -> u64 {
    8
}
fn default_size_gb() -> u64 {
    100
}

/// 鍵の取り出し先の設定（秘密は書かない）。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum KeySourceConfig {
    /// Keeper Commander（ccc2 の端末で持つ keeper shell）
    Keeper {
        /// 鍵のレコードの UID（無ければ、最初に作るときに ccc2 が作り、workspace.json に覚える）
        #[serde(default, skip_serializing_if = "Option::is_none")]
        record: Option<String>,
        /// keeper の実行ファイル（無ければ PATH から探す）
        #[serde(default, skip_serializing_if = "Option::is_none")]
        command: Option<String>,
    },
    /// AWS KMS（段 5。いまは口だけ）
    Kms {
        #[serde(default)]
        key_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        region: Option<String>,
    },
}

impl Default for KeySourceConfig {
    fn default() -> Self {
        KeySourceConfig::Keeper {
            record: None,
            command: None,
        }
    }
}

/// 暗号化するか。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// A・S: 暗号化 sparsebundle
    Encrypted,
    /// B: 普通のディレクトリ
    Plain,
}

impl Kind {
    pub fn for_level(l: Level) -> Kind {
        match l {
            Level::B => Kind::Plain,
            _ => Kind::Encrypted,
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Kind::Encrypted => "暗号化（AES-256 の sparsebundle）",
            Kind::Plain => "暗号化しない（普通のディレクトリ）",
        }
    }
}

/// 最後の操作の結果（画面とコマンドに出す。秘密は入れない）。
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Outcome {
    pub at_ms: i64,
    pub op: String,
    pub ok: bool,
    pub message: String,
}

/// `workspace.json`（秘密は入れない）。
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct State {
    /// 最後に使った時刻（ccc2 の口の操作・使っている Agent・マウント）
    #[serde(default)]
    pub last_used_ms: i64,
    /// ccc2 が作った鍵のレコードの UID（Keeper）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keeper_record: Option<String>,
    /// 開くのを Keeper のログイン待ちで止めているか
    #[serde(default)]
    pub need_login: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last: Option<Outcome>,
    /// 人間が「Finder で開く」・`ccc2 workspace open`・`mount` で開いている（人間を使い手として数える）
    #[serde(default)]
    pub human: bool,
    /// 今の使い手の Epic Agent（本体が書く。コマンドの status で出す）
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub agents: Vec<String>,
    /// Keeper にログインした時刻（ハードリミットの起点。ログインしていなければ None）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub login_at_ms: Option<i64>,
    /// 使い手が 0 になった時刻（いれば None）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub zero_since_ms: Option<i64>,
    /// 開け閉めの回数と、かかった時間（実測。頻度の見込みに使う）
    #[serde(default)]
    pub stats: Stats,
}

/// 開け閉めの回数と時間（hdiutil attach・detach の実測）。
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Stats {
    #[serde(default)]
    pub attaches: u64,
    #[serde(default)]
    pub detaches: u64,
    /// 最後の attach にかかった時間（ミリ秒。鍵の取り出しは含めない）
    #[serde(default)]
    pub last_attach_ms: u64,
    #[serde(default)]
    pub last_detach_ms: u64,
    /// 数え始めた時刻
    #[serde(default)]
    pub since_ms: i64,
}

/// 開いた結果。
#[derive(Debug, Clone, PartialEq)]
pub enum Opened {
    Created,
    Mounted,
    Already,
}

/// 開けなかった理由。
#[derive(Debug, Clone, PartialEq)]
pub enum OpenError {
    Key(KeyError),
    Other(String),
}

impl std::fmt::Display for OpenError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            OpenError::Key(k) => k.fmt(f),
            OpenError::Other(s) => f.write_str(s),
        }
    }
}

/// 外した結果。
#[derive(Debug, Clone, PartialEq)]
pub enum Closed {
    Unmounted,
    NotMounted,
    /// 暗号化しない（B）ので外すものが無い
    Plain,
    /// 使っているプロセスがあるので外さなかった
    Busy(Vec<(u32, String)>),
}

/// 状態（コマンドと画面に出す）。
#[derive(Debug, Clone, PartialEq)]
pub struct Status {
    pub kind: Kind,
    pub path: PathBuf,
    pub exists: bool,
    pub mounted: bool,
    pub state: State,
    pub grace_min: u64,
    pub hard_limit_hours: u64,
}

/// 1 つのアカウントの workspace。
#[derive(Debug, Clone)]
pub struct Ws {
    /// アカウントの保存場所（`<root>/accounts/<ID>`）
    pub dir: PathBuf,
    pub account: String,
    pub kind: Kind,
    pub settings: Settings,
}

pub fn now_ms() -> i64 {
    ccc2_board::now_ms()
}

impl Ws {
    /// 設定で入れたアカウントだけ。
    pub fn for_account(account: &Account, paths: &Paths) -> Option<Ws> {
        let s = account.workspace.clone().filter(|s| s.enabled)?;
        Some(Ws {
            dir: paths.dir.clone(),
            account: account.id.clone(),
            kind: Kind::for_level(account.level),
            settings: s,
        })
    }

    pub fn mount_point(&self) -> PathBuf {
        self.dir.join("workspace")
    }
    pub fn image(&self) -> PathBuf {
        self.dir.join("workspace.sparsebundle")
    }
    pub fn state_path(&self) -> PathBuf {
        self.dir.join("workspace.json")
    }
    /// コマンドから本体（画面）へ「開いて」と頼む印。
    pub fn request_path(&self) -> PathBuf {
        self.dir.join("workspace.request")
    }
    /// Keeper のレコードの名前。
    pub fn record_title(&self) -> String {
        format!("ccc2-workspace-{}", self.account)
    }

    pub fn load_state(&self) -> State {
        std::fs::read(self.state_path())
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default()
    }

    pub fn save_state(&self, st: &State) -> Result<(), String> {
        let body = serde_json::to_vec_pretty(st).map_err(|e| e.to_string())?;
        ccc2_perm::write(self.state_path(), body)
            .map_err(|e| format!("workspace.json を書けません: {e}"))
    }

    pub fn update_state(&self, f: impl FnOnce(&mut State)) {
        let mut st = self.load_state();
        f(&mut st);
        if let Err(e) = self.save_state(&st) {
            eprintln!("ccc2: {e}");
        }
    }

    /// 使ったことを記録する。
    pub fn touch(&self) {
        self.update_state(|s| s.last_used_ms = now_ms());
    }

    /// 最後の操作の結果を記録する。
    pub fn record(&self, op: &str, ok: bool, message: impl Into<String>) {
        let message = message.into();
        self.update_state(|s| {
            s.last = Some(Outcome {
                at_ms: now_ms(),
                op: op.into(),
                ok,
                message,
            })
        });
    }

    pub fn set_need_login(&self, v: bool) {
        self.update_state(|s| s.need_login = v);
    }

    /// 鍵のレコードの UID（設定 → ccc2 が作って覚えたもの）。
    pub fn record_uid(&self) -> Option<String> {
        match &self.settings.key_source {
            KeySourceConfig::Keeper {
                record: Some(r), ..
            } => Some(r.clone()),
            _ => self.load_state().keeper_record,
        }
    }

    pub fn exists(&self) -> bool {
        match self.kind {
            Kind::Plain => self.mount_point().is_dir(),
            Kind::Encrypted => self.image().is_dir(),
        }
    }

    /// このイメージのつながり（マウントしていなくてもデバイスが残っていれば返す）。
    pub fn attached(&self) -> Result<Option<hdiutil::Attached>, String> {
        let me = real(&self.image());
        Ok(hdiutil::info()?.into_iter().find(|a| real(&a.image) == me))
    }

    pub fn is_mounted(&self) -> Result<bool, String> {
        match self.kind {
            Kind::Plain => Ok(self.exists()),
            Kind::Encrypted => {
                let mp = real(&self.mount_point());
                Ok(self
                    .attached()?
                    .is_some_and(|a| a.mount_points.iter().any(|m| real(m) == mp)))
            }
        }
    }

    pub fn status(&self) -> Result<Status, String> {
        Ok(Status {
            kind: self.kind,
            path: self.mount_point(),
            exists: self.exists(),
            mounted: self.is_mounted()?,
            state: self.load_state(),
            grace_min: self.settings.grace_min,
            hard_limit_hours: self.settings.hard_limit_hours,
        })
    }

    /// 開く（無ければ作る）。A・S は鍵の取り出し先が要る。
    pub fn open(&self, ks: Option<&mut dyn KeySource>) -> Result<Opened, OpenError> {
        match self.kind {
            Kind::Plain => {
                let created = !self.exists();
                ccc2_perm::create_dir_all(self.mount_point())
                    .map_err(|e| OpenError::Other(format!("workspace を作れません: {e}")))?;
                self.touch();
                Ok(if created {
                    Opened::Created
                } else {
                    Opened::Already
                })
            }
            Kind::Encrypted => {
                if self.is_mounted().map_err(OpenError::Other)? {
                    self.touch();
                    return Ok(Opened::Already);
                }
                let Some(ks) = ks else {
                    return Err(OpenError::Other("鍵の取り出し先がありません".into()));
                };
                let exists = self.exists();
                let (key, created) = match (self.record_uid(), exists) {
                    (Some(uid), _) => (ks.fetch(&uid).map_err(OpenError::Key)?, !exists),
                    (None, false) => {
                        let (uid, key) = ks.create(&self.record_title()).map_err(OpenError::Key)?;
                        // イメージを作る前に覚える（作るのに失敗しても、次は同じレコードを使う）
                        self.update_state(|s| s.keeper_record = Some(uid));
                        (key, true)
                    }
                    (None, true) => {
                        return Err(OpenError::Other(
                            "暗号化イメージはありますが、鍵のレコードが分かりません（config.json の workspace.key_source.record に UID を書いてください）".into(),
                        ));
                    }
                };
                self.mount_with(&key, created).map_err(OpenError::Other)?;
                Ok(if created {
                    Opened::Created
                } else {
                    Opened::Mounted
                })
            }
        }
    }

    /// 鍵でマウントする（`create` なら先にイメージを作る）。
    pub fn mount_with(&self, key: &Secret, create: bool) -> Result<(), String> {
        if key.len() < 32 {
            return Err(format!("鍵が短すぎます（{} 文字）", key.len()));
        }
        if create {
            hdiutil::create(
                &self.image(),
                &format!("ccc2-{}", self.account),
                self.settings.size_gb,
                key,
            )?;
            // 作ったものは本人だけが読める（イメージの中のバンドは hdiutil が作る）
            let _ = ccc2_perm::restrict(&self.image());
        }
        let mp = self.mount_point();
        ccc2_perm::create_dir_all(&mp).map_err(|e| format!("マウント先を作れません: {e}"))?;
        let t = std::time::Instant::now();
        hdiutil::attach(&self.image(), &mp, key)?;
        let took = t.elapsed().as_millis() as u64;
        // マウントしたボリュームの根は本人だけ
        set_mode(&mp, 0o700);
        quiet_volume(&mp);
        self.update_state(|s| {
            s.last_used_ms = now_ms();
            s.stats.attaches += 1;
            s.stats.last_attach_ms = took;
            if s.stats.since_ms == 0 {
                s.stats.since_ms = now_ms();
            }
        });
        Ok(())
    }

    /// 外す（`hdiutil detach`）。`force` が無ければ、使っているプロセスがあると外さない。
    pub fn close(&self, force: bool) -> Result<Closed, String> {
        if self.kind == Kind::Plain {
            return Ok(Closed::Plain);
        }
        let Some(a) = self.attached()? else {
            return Ok(Closed::NotMounted);
        };
        let mp = self.mount_point();
        let mounted = a.mount_points.iter().any(|m| real(m) == real(&mp));
        if mounted && !force {
            let users = hdiutil::users(&mp)?;
            if !users.is_empty() {
                return Ok(Closed::Busy(users));
            }
        }
        // マウントしていなければ（diskutil unmount の残りなど）デバイスを指して外す
        let target = if mounted {
            mp.clone()
        } else {
            a.devs.first().map(PathBuf::from).unwrap_or(mp.clone())
        };
        let t = std::time::Instant::now();
        if let Err(e) = hdiutil::detach(&target, force) {
            if !force && mounted {
                let users = hdiutil::users(&mp).unwrap_or_default();
                if !users.is_empty() {
                    return Ok(Closed::Busy(users));
                }
            }
            return Err(format!("外せません: {e}"));
        }
        let took = t.elapsed().as_millis() as u64;
        if self.attached()?.is_some() {
            return Err("hdiutil detach の後も、イメージのデバイスが残っています".into());
        }
        self.update_state(|s| {
            s.stats.detaches += 1;
            s.stats.last_detach_ms = took;
        });
        // 外した後のマウント先は空のディレクトリ。Agent が中に書かないよう、書けなくする
        set_mode(&mp, 0o500);
        Ok(Closed::Unmounted)
    }

    /// 本体（画面）へ頼む（コマンドから。sandbox の中の Agent は印を書けない）。
    pub fn request(&self, r: Request) -> Result<(), String> {
        ccc2_perm::write(self.request_path(), format!("{}\n", r.word()))
            .map_err(|e| format!("頼めません: {e}"))
    }

    /// 頼まれていれば印を消して返す（本体が読む）。
    pub fn take_request(&self) -> Option<Request> {
        let p = self.request_path();
        let body = std::fs::read_to_string(&p).ok()?;
        let _ = std::fs::remove_file(&p);
        Some(Request::parse(body.trim()))
    }
}

/// コマンド・画面から本体への頼み（`workspace.request` の 1 行）。どれも人間の操作。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Request {
    /// 人間を使い手にして開く（`ccc2 workspace mount`）
    Open,
    /// 人間を使い手にして開き、Finder で見せる（`ccc2 workspace open`・画面の「Finder で開く」）
    Finder,
    /// 人間が使い終えた。ほかに使い手がいなければすぐ外す（`ccc2 workspace close`・`umount`・画面の「閉じる」）
    Close,
    /// 使い手がいても強制で外す（`--force`）
    ForceClose,
}

impl Request {
    pub fn word(self) -> &'static str {
        match self {
            Request::Open => "open",
            Request::Finder => "finder",
            Request::Close => "close",
            Request::ForceClose => "force-close",
        }
    }
    /// 分からない語は Open（段 2 の印は "open"）。
    pub fn parse(s: &str) -> Request {
        match s {
            "finder" => Request::Finder,
            "close" => Request::Close,
            "force-close" => Request::ForceClose,
            _ => Request::Open,
        }
    }
}

/// ccc2 の終了のとき（アプリだけの終了も）。
pub fn on_app_quit() {
    close_all(policy::ForceWhy::Quit);
}

/// ccc2 の終了・スリープの直前: workspace を使うすべてのアカウントで keeper shell を終え、使い手がいても強制で外す。
/// その場で待って行う（終了はオーケストレーターのスレッドを待たずにプロセスが終わることがあり、スリープは直前の通知の中で済ませるため）。
/// 使っていた Agent への知らせは、オーケストレーターが出来事（session_watch の番号・終了の処理）を見て出す。
pub fn close_all(why: policy::ForceWhy) {
    let Ok(cfg) = crate::config::Config::load() else {
        return;
    };
    let bin = ccc2_rt::find_runtime_bin();
    for a in &cfg.accounts {
        let paths = Paths::for_account(&a.id);
        let Some(ws) = Ws::for_account(a, &paths) else {
            continue;
        };
        if let Some(bin) = &bin
            && paths.runtime().exists()
            && let Some(c) = ccc2_rt::Runtime::new(
                bin.clone(),
                paths.runtime(),
                &crate::config::sanitize(&a.id),
            )
            .probe()
        {
            let _ = c.kill(keeper::TERMINAL);
            let _ = c.rm(keeper::TERMINAL);
        }
        ws.update_state(|s| {
            s.login_at_ms = None;
            s.human = false;
        });
        match ws.close(true) {
            Ok(Closed::Unmounted) => ws.record(
                "force-umount",
                true,
                format!("{}のため強制で外しました", why.label()),
            ),
            Ok(_) => {}
            Err(e) => eprintln!("ccc2: {} の workspace を外せません: {e}", a.id),
        }
    }
}

/// 時刻（ミリ秒）を手元の時刻の「M/D HH:MM」にする（表示用）。
pub fn clock_of(ms: i64) -> String {
    let t = (ms / 1000) as libc::time_t;
    // SAFETY: localtime_r は渡した tm にだけ書く
    let tm = unsafe {
        let mut tm: libc::tm = std::mem::zeroed();
        if libc::localtime_r(&t, &mut tm).is_null() {
            return String::new();
        }
        tm
    };
    format!(
        "{}/{} {:02}:{:02}",
        tm.tm_mon + 1,
        tm.tm_mday,
        tm.tm_hour,
        tm.tm_min
    )
}

/// 残りの時間の表示（「2 時間 5 分」「12 分」）。
pub fn left_of(ms: i64) -> String {
    let m = (ms.max(0) + 59_999) / 60_000;
    if m >= 60 {
        format!("{} 時間 {} 分", m / 60, m % 60)
    } else {
        format!("{m} 分")
    }
}

/// 使っているプロセスの表示（「名前(pid)」を並べる）。
pub fn describe_users(u: &[(u32, String)]) -> String {
    u.iter()
        .map(|(p, n)| format!("{n}({p})"))
        .collect::<Vec<_>>()
        .join("・")
}

fn real(p: &Path) -> PathBuf {
    std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf())
}

/// ボリュームの根に、Spotlight に索引させない印（`.metadata_never_index`）を置く（無ければ作る）。外すときに
/// Spotlight が見に来るのを待たないため（docs/ccc2-workspace.md 2.6）。Finder での出し入れには影響しない。
/// 置けなくてもマウントは失敗させない。fseventsd の印（`.fseventsd/no_log`）は置かない: マウントした直後に fseventsd（root）が
/// `.fseventsd/` を作るので、利用者の権限では書けない（12-14 の measure.py で PermissionError）。
pub fn quiet_volume(root: &Path) {
    let p = root.join(".metadata_never_index");
    if !p.exists()
        && let Err(e) = std::fs::write(&p, b"")
    {
        eprintln!("ccc2: workspace に Spotlight の印を置けません（マウントは続けます）: {e}");
    }
}

fn set_mode(p: &Path, mode: u32) {
    use std::os::unix::fs::PermissionsExt;
    let _ = std::fs::set_permissions(p, std::fs::Permissions::from_mode(mode));
}

#[cfg(test)]
mod tests;

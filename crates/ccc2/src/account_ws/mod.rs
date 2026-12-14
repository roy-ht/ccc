//! アカウントごとの workspace（暗号化 workspace の段 2。docs/ccc2-secure-workspace.md・docs/ccc2-workspace.md）。
//!
//! - 置き場所は `<root>/accounts/<ID>/workspace/`。設定（config.json のアカウントの `workspace`）で入れたアカウントだけに作る
//! - レベル A・S: AES-256 の APFS sparsebundle（`workspace.sparsebundle/`）を、鍵を標準入力で渡してマウントする
//! - レベル B: 暗号化しない普通のディレクトリ。口（作る・開く・閉じる・状態）は同じ（開く・閉じるは何もしない）
//! - 最後に使ってから決めた時間（既定 30 分）がたてば外す。使っているプロセスがあれば外さず、その名前を示す
//! - 状態（最後に使った時刻・鍵のレコードの UID・最後の操作の結果）は `workspace.json`。秘密は入れない

pub mod cli;
pub mod hdiutil;
pub mod keeper;
pub mod key;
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
    /// 最後に使ってから自動で外すまでの分（0 なら自動では外さない）
    #[serde(default = "default_idle_min")]
    pub auto_unmount_min: u64,
    /// 暗号化イメージの大きさの上限（GB。使った分だけ増える）
    #[serde(default = "default_size_gb")]
    pub size_gb: u64,
    /// 鍵の取り出し先（A・S のとき）
    #[serde(default)]
    pub key_source: KeySourceConfig,
    /// 画面のロックの扱い（既定 keep: 終えない・外さない。end: keeper shell を終え、外せる workspace を外す）。
    /// スリープ・ccc2 の終了ではいつも終える
    #[serde(default)]
    pub on_lock: session_watch::OnLock,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            enabled: true,
            auto_unmount_min: default_idle_min(),
            size_gb: default_size_gb(),
            key_source: KeySourceConfig::default(),
            on_lock: session_watch::OnLock::Keep,
        }
    }
}

fn yes() -> bool {
    true
}
fn default_idle_min() -> u64 {
    30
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

/// 自動で外すかを確かめた結果。
#[derive(Debug, Clone, PartialEq)]
pub enum Idle {
    /// 外していて何もしない（B・自動で外さない設定も）
    Nothing,
    /// まだ時間がたっていない（残りのミリ秒）
    NotYet(i64),
    Unmounted,
    Busy(Vec<(u32, String)>),
    Failed(String),
}

/// 状態（コマンドと画面に出す）。
#[derive(Debug, Clone, PartialEq)]
pub struct Status {
    pub kind: Kind,
    pub path: PathBuf,
    pub exists: bool,
    pub mounted: bool,
    pub state: State,
    pub auto_unmount_min: u64,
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

    fn update_state(&self, f: impl FnOnce(&mut State)) {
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
            auto_unmount_min: self.settings.auto_unmount_min,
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
        hdiutil::attach(&self.image(), &mp, key)?;
        // マウントしたボリュームの根は本人だけ
        set_mode(&mp, 0o700);
        self.touch();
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
        if let Err(e) = hdiutil::detach(&target, force) {
            if !force && mounted {
                let users = hdiutil::users(&mp).unwrap_or_default();
                if !users.is_empty() {
                    return Ok(Closed::Busy(users));
                }
            }
            return Err(format!("外せません: {e}"));
        }
        if self.attached()?.is_some() {
            return Err("hdiutil detach の後も、イメージのデバイスが残っています".into());
        }
        // 外した後のマウント先は空のディレクトリ。Agent が中に書かないよう、書けなくする
        set_mode(&mp, 0o500);
        Ok(Closed::Unmounted)
    }

    /// 自動で外す時刻を過ぎていれば外す。`busy`（このアカウントの Agent が作業中）なら使ったことにして外さない。
    pub fn check_idle(&self, now: i64, busy: bool) -> Idle {
        if self.kind == Kind::Plain || self.settings.auto_unmount_min == 0 {
            return Idle::Nothing;
        }
        match self.is_mounted() {
            Ok(true) => {}
            Ok(false) => return Idle::Nothing,
            Err(e) => return Idle::Failed(e),
        }
        if busy {
            self.touch();
            return Idle::NotYet(self.idle_ms());
        }
        let last = self.load_state().last_used_ms;
        let left = last + self.idle_ms() - now;
        if left > 0 {
            return Idle::NotYet(left);
        }
        match self.close(false) {
            Ok(Closed::Busy(u)) => Idle::Busy(u),
            Ok(_) => Idle::Unmounted,
            Err(e) => Idle::Failed(e),
        }
    }

    fn idle_ms(&self) -> i64 {
        (self.settings.auto_unmount_min.min(24 * 60) * 60_000) as i64
    }

    /// 本体へ「開いて」と頼む（コマンドから）。
    pub fn request_open(&self) -> Result<(), String> {
        ccc2_perm::write(self.request_path(), "open\n").map_err(|e| format!("頼めません: {e}"))
    }

    /// 頼まれていれば印を消して true（本体が読む）。
    pub fn take_request(&self) -> bool {
        let p = self.request_path();
        if p.exists() {
            let _ = std::fs::remove_file(&p);
            true
        } else {
            false
        }
    }
}

/// ccc2 の終了のとき（アプリだけの終了も）: workspace を使うすべてのアカウントで keeper shell を終え、外せるものを外す。
/// 終了の処理の中で待って行う（オーケストレーターのスレッドを待たずにプロセスが終わることがあるため）。
pub fn on_app_quit() {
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
        match ws.close(false) {
            Ok(Closed::Unmounted) => ws.record("umount", true, "ccc2 の終了のため外しました"),
            Ok(Closed::Busy(u)) => eprintln!(
                "ccc2: {} の workspace は使っているプロセスがあるため外しません: {}",
                a.id,
                describe_users(&u)
            ),
            Ok(_) => {}
            Err(e) => eprintln!("ccc2: {} の workspace を外せません: {e}", a.id),
        }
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

fn set_mode(p: &Path, mode: u32) {
    use std::os::unix::fs::PermissionsExt;
    let _ = std::fs::set_permissions(p, std::fs::Permissions::from_mode(mode));
}

#[cfg(test)]
mod tests;

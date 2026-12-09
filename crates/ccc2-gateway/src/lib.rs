//! アカウントごとの MCP の中継（gateway。docs/ccc2-plugin-mcp-gateway-design.md 7・8 章、docs/ccc2-mcp-gateway.md）。
//!
//! - `gateway`: claude からの Streamable HTTP を受けて先の http の MCP へ中継する本体
//! - `oauth`: 先の認可（発見・動的な登録・PKCE・refresh）
//! - `tokens`: トークンの保管（Keychain のアカウントごとの 1 項目）
//! - `control`: GUI・ccc2-mcp からの操作（unix socket。状態・つなぎ直し・同意）
//! - `model`: サーバーの定義と状態（状態は値を含まないので画面・Main session に出してよい）
//!
//! プロセスは `ccc2 gateway serve --account <ID>`（ccc2 の実行ファイル。Keychain の ccc2 の項目を確認なしで読める）。

pub mod control;
pub mod gateway;
pub mod link;
pub mod model;
pub mod oauth;
pub mod rpc;
pub mod tokens;
pub mod upstream;

pub use gateway::{Config, Gateway, route};
pub use model::{
    Auth, Build, Conn, ServerDef, ServerKey, ServerStatus, Status, StdioSpec, Transport,
    fingerprint,
};

use std::path::{Path, PathBuf};

/// gateway の置き場所（`accounts/<ID>/gw`）。
pub fn dir_of(account_dir: &Path) -> PathBuf {
    account_dir.join("gw")
}

/// 起動の情報（`gw/state.json`。所有者だけが読める）。ポートと鍵は起動し直しても保つ
/// （動いているエージェントの `.mcp.json` の URL と見出しが変わらないように）。
#[derive(Debug, Clone, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub struct State {
    pub pid: u32,
    pub port: u16,
    /// claude → gateway の鍵（先の MCP のトークンではない）
    pub key: String,
    pub started_at: i64,
}

impl State {
    pub fn path(account_dir: &Path) -> PathBuf {
        dir_of(account_dir).join("state.json")
    }
    pub fn read(account_dir: &Path) -> Option<State> {
        serde_json::from_str(&std::fs::read_to_string(State::path(account_dir)).ok()?).ok()
    }
    pub fn write(&self, account_dir: &Path) -> std::io::Result<()> {
        write_private(
            &State::path(account_dir),
            &serde_json::to_string_pretty(self).unwrap_or_default(),
        )
    }
}

/// 状態（`gw/status.json`）を読む。
pub fn read_status(account_dir: &Path) -> Option<Status> {
    serde_json::from_str(&std::fs::read_to_string(dir_of(account_dir).join("status.json")).ok()?)
        .ok()
}

/// 制御の socket の場所（`gw/control.sock`）。unix socket のパスの上限（104 バイト）を超えるときは、
/// 利用者の一時ディレクトリ（macOS は `/var/folders/…`）にアカウントの場所から決めた名前で置く（試しの深い場所など）。
pub fn socket_path(account_dir: &Path) -> PathBuf {
    let p = dir_of(account_dir).join("control.sock");
    if p.as_os_str().len() < 100 {
        return p;
    }
    let mut h: u64 = 0xcbf29ce484222325;
    for b in account_dir.as_os_str().as_encoded_bytes() {
        h ^= *b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    std::env::temp_dir().join(format!("ccc2-gw-{h:016x}.sock"))
}

/// プロセスが生きているか。
pub fn alive(pid: u32) -> bool {
    // SAFETY: シグナル 0 は送らずに存在だけを確かめる
    pid != 0 && unsafe { libc::kill(pid as i32, 0) } == 0
}

/// 所有者だけが読める形でファイルを書く（ディレクトリも所有者だけ）。
pub fn write_private(path: &Path, content: &str) -> std::io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
    }
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let tmp = path.with_extension(format!("tmp{}-{n}", std::process::id()));
    let _ = std::fs::remove_file(&tmp);
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&tmp)?;
    f.write_all(content.as_bytes())?;
    std::fs::rename(&tmp, path)
}

#[cfg(test)]
mod tests;

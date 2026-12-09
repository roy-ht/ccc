//! 実行基盤（取り込んだ herdr-core）とのやり取り。
//!
//! - 実行基盤は別プロセスの常駐 core として動く。GUI を閉じてもエージェントは動き続ける
//! - ここでは core を起動し（`Runtime::ensure_started`）、Unix socket 上の JSON-RPC 2.0
//!   （1 行 1 メッセージ）で操作する
//! - core の起動環境から、claude の状態報告や作業記録を妨げる変数を取り除く
//!   （`TMUX` / `TERM_PROGRAM` / `CLAUDE*`。docs/herdr-core-investigation.md 参照）

mod build;
mod client;
mod types;

pub use build::{
    BundledBuild, Freshness, HOLDER_PROTOCOL, HolderStatus, SETTLE, ServerStatus, build_of,
    freshness, short as short_build,
};
pub use client::{Client, EventStream, GENERATION, RpcError, USED_METHODS, compat_problem};
pub use types::*;

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// core に引き継がせない環境変数（前方一致）。
/// `ANTHROPIC_*` も除く: claude の認証や接続先はアカウントの設定で決めるもので、
/// ccc2 を起動したシェルに残っている値（別のアカウントの token など）を混ぜないため。
const SCRUB_PREFIXES: &[&str] = &[
    "CLAUDE",
    "ANTHROPIC_",
    "TMUX",
    "TERM_PROGRAM",
    "HC_",
    "HERDR_",
];
const SCRUB_EXACT: &[&str] = &["CLAUDECODE", "TERM_SESSION_ID", "ITERM_SESSION_ID"];

/// ccc2 の環境変数から、エージェントに引き継がないものを除いたもの。
pub fn clean_env() -> Vec<(String, String)> {
    std::env::vars()
        .filter(|(k, _)| {
            !SCRUB_EXACT.contains(&k.as_str()) && !SCRUB_PREFIXES.iter().any(|p| k.starts_with(p))
        })
        .collect()
}

#[derive(Debug, Clone)]
pub struct Runtime {
    /// 実行基盤のバイナリ（ccc2-runtime）。
    pub bin: PathBuf,
    /// 状態・設定・socket を置く場所（アカウントごと）。
    pub home: PathBuf,
    /// core のセッション名（アカウントごと）。
    pub session: String,
}

impl Runtime {
    pub fn new(bin: PathBuf, home: PathBuf, account: &str) -> Self {
        Runtime {
            bin,
            home,
            session: format!("ccc2-{account}"),
        }
    }

    pub fn socket(&self) -> PathBuf {
        self.home.join("core.sock")
    }

    /// 実行基盤を動かすときの環境。親の環境から問題のある変数を除いたもの。
    pub fn env(&self) -> Vec<(String, String)> {
        let mut env = clean_env();
        env.push(("HC_SESSION".into(), self.session.clone()));
        env.push(("HC_SOCKET".into(), self.socket().display().to_string()));
        // core の状態と設定の場所。XDG_* は書き換えない（エージェントは core の環境を引き継ぐので、
        // 書き換えると git・gh などが利用者の設定（~/.config/git/config など）を読まなくなる）
        env.push((
            "HC_STATE_HOME".into(),
            self.home.join("state").display().to_string(),
        ));
        env.push((
            "HC_CONFIG_HOME".into(),
            self.home.join("config").display().to_string(),
        ));
        env.push(("TERM".into(), "xterm-256color".into()));
        env
    }

    fn command(&self) -> Command {
        let mut c = Command::new(&self.bin);
        c.env_clear().envs(self.env()).stdin(Stdio::null());
        c
    }

    /// core が動いていなければ起動し、接続できるまで待つ。
    pub fn ensure_started(&self) -> Result<Client, String> {
        if let Ok(c) = Client::connect(&self.socket())
            && c.call("server.status", serde_json::json!({})).is_ok()
        {
            return Ok(c);
        }
        // 実行基盤の状態（画面・会話の写しを含む）は本人だけが読める権限にする
        ccc2_perm::create_dir_all(self.home.join("state")).map_err(|e| e.to_string())?;
        ccc2_perm::create_dir_all(self.home.join("config")).map_err(|e| e.to_string())?;
        // 出力はパイプで受けない。起動された常駐プロセスがパイプを引き継ぐと、終わりが来ずに待ち続けるため
        let log_path = self.home.join("start.log");
        let log = ccc2_perm::options()
            .create(true)
            .write(true)
            .truncate(true)
            .open(&log_path)
            .map_err(|e| e.to_string())?;
        let status = self
            .command()
            .args(["server", "start"])
            .stdout(Stdio::null())
            .stderr(log)
            .status()
            .map_err(|e| format!("{}: {e}", self.bin.display()))?;
        if !status.success() {
            let err = std::fs::read_to_string(&log_path).unwrap_or_default();
            return Err(format!("実行基盤を起動できませんでした: {}", err.trim()));
        }
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            match Client::connect(&self.socket()) {
                Ok(c) => return Ok(c),
                Err(e) if Instant::now() > deadline => {
                    return Err(format!("実行基盤に接続できません: {e}"));
                }
                Err(_) => std::thread::sleep(Duration::from_millis(100)),
            }
        }
    }

    /// 同梱の ccc2-runtime のビルドの印（読めなければ理由）。
    pub fn bundled_build(&self) -> Result<BundledBuild, String> {
        build_of(&self.bin).ok_or_else(|| format!("{} を読めません", self.bin.display()))
    }

    /// 動いている core を、同梱の ccc2-runtime で起動し直す（`server restart`）。
    /// core は画面を保存して終わり、端末は holder に預けたまま動き続け、新しい core が引き継ぐ。
    /// 古いビルドの holder は、預かった端末が無くなるまで動き続けて終わる（新しい端末は新しい holder が受け持つ）。
    /// 起動し直した core につないだクライアントを返す。
    pub fn replace(&self) -> Result<Client, String> {
        let log_path = self.home.join("restart.log");
        let log = ccc2_perm::options()
            .create(true)
            .write(true)
            .truncate(true)
            .open(&log_path)
            .map_err(|e| e.to_string())?;
        let status = self
            .command()
            .args(["server", "restart"])
            .stdout(Stdio::null())
            .stderr(log)
            .status()
            .map_err(|e| format!("{}: {e}", self.bin.display()))?;
        if !status.success() {
            let err = std::fs::read_to_string(&log_path).unwrap_or_default();
            return Err(format!("実行基盤を起動し直せませんでした: {}", err.trim()));
        }
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            match self.probe() {
                Some(c) => return Ok(c),
                None if Instant::now() > deadline => {
                    return Err("起動し直した実行基盤に接続できません".into());
                }
                None => std::thread::sleep(Duration::from_millis(100)),
            }
        }
    }

    /// core が動いていれば、つないだクライアントを返す（動いていなければ起動せずに None）。
    pub fn probe(&self) -> Option<Client> {
        let c = Client::connect(&self.socket()).ok()?;
        c.call("server.status", serde_json::json!({})).ok()?;
        Some(c)
    }

    /// 動いている端末（エージェント）。core が動いていなければ空。
    pub fn live_terminals(&self) -> Vec<TerminalInfo> {
        self.probe()
            .and_then(|c| c.list().ok())
            .map(|l| l.into_iter().filter(TerminalInfo::is_live).collect())
            .unwrap_or_default()
    }

    /// core を止める（エージェントも終わる）。
    pub fn stop(&self) -> Result<(), String> {
        let st = self
            .command()
            .args(["server", "stop"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
        st.map(|_| ()).map_err(|e| e.to_string())
    }
}

/// 実行基盤のバイナリを探す。`CCC2_RUNTIME_BIN` → 自分と同じ場所の `ccc2-runtime`。
/// 同梱の ccc2-runtime だけを使う（PATH 上の `hc` など、版の違う実行基盤には後戻りしない）。
pub fn find_runtime_bin() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("CCC2_RUNTIME_BIN") {
        return Some(PathBuf::from(p));
    }
    let sib = std::env::current_exe().ok()?.with_file_name("ccc2-runtime");
    sib.is_file().then_some(sib)
}

pub fn which(name: &str) -> Option<PathBuf> {
    which_in(name, &std::env::var_os("PATH")?)
}

/// `path`（PATH と同じ形）の中から実行できるファイルを探す。
pub fn which_in(name: &str, path: &std::ffi::OsStr) -> Option<PathBuf> {
    std::env::split_paths(path)
        .map(|d| d.join(name))
        .find(|p| is_executable(p))
}

fn is_executable(p: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    p.metadata()
        .map(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
        .unwrap_or(false)
}

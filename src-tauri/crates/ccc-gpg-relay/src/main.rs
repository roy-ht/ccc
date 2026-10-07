//! `ccc-gpg-relay`: unix socket forward の relay（リモート常駐バイナリ）。
//!
//! 名前は v0.14 の gpg 専用時代のものだが、gpg に限らず任意の unix socket を
//! 複数本運ぶ（specs/remote-forwards.md）。
//!
//! | フラグ | 動作 |
//! |---|---|
//! | `--daemon` | 前景で常駐する。既に別のデーモンが居れば何もせず正常終了 |
//! | `--ensure-daemon` | 冪等起動。居なければ自分を切り離して起動する（uplink が接続のたびに打つ）。居ても構成が違えば入れ替える |
//! | `--uplink` | stdio ↔ 制御 socket のブリッジ（`ssh <host> ccc-gpg-relay --uplink`） |
//! | `--status` | 状態を JSON で出力 |
//! | `--stop` | 常駐デーモンを停止する |
//! | `--platform` | 配信されたバイナリのプラットフォーム識別子 |

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{anyhow, Context, Result};
use clap::Parser;

use ccc_gpg_relay::daemon::{
    self, spec_path, DaemonConfig, DaemonSpec, Listener, SpecListener, GPG_FORWARD,
};
use ccc_gpg_relay::logging::make_log;
use ccc_gpg_relay::protocol::PROTOCOL_VERSION;
use ccc_gpg_relay::{bridge, lock, paths, signal, VERSION};

/// `--protocol` が自分の版と違うときの終了コード。uplink はこれを見て
/// 「リモートのバイナリが古い（または新しすぎる）」と判断し、配信し直す。
const EXIT_PROTOCOL_MISMATCH: i32 = 3;

#[derive(Parser, Debug)]
#[command(
    name = "ccc-gpg-relay",
    version,
    about = "unix socket forward の relay デーモン（ccc）"
)]
struct Cli {
    /// 前景で常駐する
    #[arg(long, group = "mode")]
    daemon: bool,

    /// 常駐していなければ切り離して起動する（冪等）
    #[arg(long, group = "mode")]
    ensure_daemon: bool,

    /// stdio と制御 socket を繋ぐ
    #[arg(long, group = "mode")]
    uplink: bool,

    /// 状態を JSON で出力する
    #[arg(long, group = "mode")]
    status: bool,

    /// 常駐デーモンを停止する
    #[arg(long, group = "mode")]
    stop: bool,

    /// プラットフォーム識別子を出力する（配信バイナリの突き合わせ用）
    #[arg(long, group = "mode")]
    platform: bool,

    /// forward を 1 本 listen する（`NAME=PATH`、繰り返し可）。PATH の先頭 `~/` は
    /// relay 側で展開する
    #[arg(long = "forward", value_name = "NAME=PATH")]
    forwards: Vec<String>,

    /// gpg プリセットの forward を listen する（`$GNUPGHOME/S.gpg-agent`、繰り返し可）
    #[arg(long = "gpg-forward", value_name = "NAME")]
    gpg_forwards: Vec<String>,

    /// v0.14 互換: forward 未指定時に listen する gpg socket（既定: $GNUPGHOME/S.gpg-agent）
    #[arg(long)]
    gpg_socket: Option<PathBuf>,

    /// uplink が期待するプロトコル版。違えば終了コード 3 で失敗する
    #[arg(long)]
    protocol: Option<u32>,

    /// uplink が繋ぐ制御 socket（既定: ~/.ccc/run/gpg-relay.sock）
    #[arg(long)]
    ctl_socket: Option<PathBuf>,

    /// flock のパス（既定: ~/.ccc/run/gpg-relay.lock）
    #[arg(long)]
    lock_path: Option<PathBuf>,

    /// uplink 未接続時に接続を待たせる秒数
    #[arg(long, default_value_t = 5)]
    grace: u64,

    /// 待たせられる接続数の上限
    #[arg(long, default_value_t = 16)]
    pending_limit: usize,

    /// ログの出力先（既定: ~/.ccc/run/gpg-relay.log）
    #[arg(long)]
    log_file: Option<PathBuf>,
}

fn main() -> Result<()> {
    let cli = Cli::parse();

    if cli.platform {
        println!("{}", platform_id());
        return Ok(());
    }
    if let Some(expected) = cli.protocol {
        if expected != PROTOCOL_VERSION {
            eprintln!(
                "protocol mismatch: expected {expected}, this binary speaks {PROTOCOL_VERSION} (version {VERSION})"
            );
            std::process::exit(EXIT_PROTOCOL_MISMATCH);
        }
    }
    if cli.uplink {
        let ctl = resolve_ctl(&cli)?;
        return bridge::run(&ctl).context("uplink ブリッジが異常終了しました");
    }
    if cli.status {
        return print_status(&cli);
    }
    if cli.stop {
        return stop_daemon(&cli);
    }
    if cli.ensure_daemon {
        return ensure_daemon(&cli);
    }
    if cli.daemon {
        return run_daemon(&cli);
    }

    Err(anyhow!(
        "動作モードを指定してください（--daemon / --ensure-daemon / --uplink / --status / --stop）"
    ))
}

// ─── 各モード ────────────────────────────────────────────────────────────────

fn run_daemon(cli: &Cli) -> Result<()> {
    let cfg = build_config(cli)?;
    let log = make_log(resolve_log_path(cli)?, true);

    // シグナルハンドラは socket を bind する前に設置する
    // （起動直後に SIGTERM が来ても残骸を残さない）
    let mut shutdown = signal::install().context("シグナルハンドラを設置できません")?;

    let Some(handle) = daemon::start(cfg, Arc::clone(&log))? else {
        log("[relay] 既に別のデーモンが動作しているため終了します");
        return Ok(());
    };

    shutdown.wait().context("停止要求の待受に失敗しました")?;
    let aborted = handle.aborted();
    if aborted {
        // socket を奪われた場合（§11.2 の層 3）。次の uplink 接続時に
        // `--ensure-daemon` が新しいデーモンを起こし、所有権を取り戻す
        log("[relay] socket の所有権を失ったため終了します");
    } else {
        log("[relay] 停止要求を受け取りました");
    }
    let (accepted, dropped) = handle.stats();
    handle.stop();
    log(&format!(
        "[relay] 停止しました（受理 {accepted} 件 / 破棄 {dropped} 件）"
    ));
    Ok(())
}

/// 冪等起動。既に居て構成も同じなら何もしない。
///
/// 動いているデーモンの構成（バージョン・forward 一覧・grace）が要求と違えば
/// 停止してから起動し直す。バイナリを配信し直した直後の旧世代や、設定変更前の
/// forward 一覧で動いているデーモンをここで入れ替える。
///
/// 起動する場合は自分自身を `--daemon` で spawn し、`setsid` で親から切り離す。
/// **stdio を `/dev/null` に落とすのは必須**: 継承したままだと
/// `ssh <host> ccc-gpg-relay --ensure-daemon` が fd の閉鎖を待って返らなくなる。
fn ensure_daemon(cli: &Cli) -> Result<()> {
    let lock_path = resolve_lock(cli)?;
    if lock::is_held(&lock_path) {
        let wanted = DaemonSpec::from_config(&build_config(cli)?);
        match wait_running_spec(&lock_path) {
            Some(running) if running == wanted => {
                println!("already running (pid {})", pid_label(&lock_path));
                return Ok(());
            }
            _ => {
                // 構成が違う（または構成を書かない v1 世代）。入れ替える
                let pid = stop_running(&lock_path)?;
                eprintln!("restarting: configuration changed (old pid {pid})");
            }
        }
    }

    let exe = std::env::current_exe().context("自身の実行パスを取得できません")?;
    let mut cmd = Command::new(exe);
    cmd.arg("--daemon");
    for f in &cli.forwards {
        cmd.arg("--forward").arg(f);
    }
    for name in &cli.gpg_forwards {
        cmd.arg("--gpg-forward").arg(name);
    }
    if let Some(p) = &cli.gpg_socket {
        cmd.arg("--gpg-socket").arg(p);
    }
    if let Some(p) = &cli.ctl_socket {
        cmd.arg("--ctl-socket").arg(p);
    }
    if let Some(p) = &cli.lock_path {
        cmd.arg("--lock-path").arg(p);
    }
    if let Some(p) = &cli.log_file {
        cmd.arg("--log-file").arg(p);
    }
    cmd.arg("--grace").arg(cli.grace.to_string());
    cmd.arg("--pending-limit")
        .arg(cli.pending_limit.to_string());
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    // SAFETY: fork と exec の間で呼ぶのは setsid のみ（async-signal-safe）
    unsafe {
        use std::os::unix::process::CommandExt;
        cmd.pre_exec(|| {
            // 既にセッションリーダーなら EPERM。切り離せていれば十分なので無視する
            libc::setsid();
            Ok(())
        });
    }
    cmd.spawn().context("デーモンを起動できません")?;

    // 子がロックを取るまで待つ（取れなければ起動失敗）
    let deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < deadline {
        if lock::is_held(&lock_path) {
            println!("started (pid {})", pid_label(&lock_path));
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    Err(anyhow!(
        "デーモンが 2 秒以内に起動しませんでした（ログを確認してください: {}）",
        resolve_log_path(cli)?.display()
    ))
}

fn print_status(cli: &Cli) -> Result<()> {
    let lock_path = resolve_lock(cli)?;
    let ctl_socket = resolve_ctl(cli)?;
    let running = lock::is_held(&lock_path);
    // 動いているデーモンの構成を優先し、無ければ引数から組み立てた構成を見せる
    let spec = running
        .then(|| DaemonSpec::read(&spec_path(&lock_path)))
        .flatten();
    let forwards: Vec<_> = match &spec {
        Some(spec) => spec.listeners.clone(),
        None => build_config(cli)?
            .listeners
            .iter()
            .map(SpecListener::from)
            .collect(),
    }
    .into_iter()
    .map(|l| {
        serde_json::json!({
            "name": l.name,
            "path": l.path,
            "exists": Path::new(&l.path).exists(),
        })
    })
    .collect();
    let status = serde_json::json!({
        "version": VERSION,
        "protocol": PROTOCOL_VERSION,
        "platform": platform_id(),
        "running": running,
        // 停止済みなら pid は意味を持たない（前世代の残骸を見せない）
        "pid": running.then(|| lock::holder_pid(&lock_path)).flatten(),
        // 動いているデーモンの版（バイナリを配信し直した直後は自分と異なりうる）
        "running_version": spec.as_ref().map(|s| s.version.clone()),
        "forwards": forwards,
        "ctl_socket": ctl_socket.to_string_lossy(),
        "ctl_socket_exists": ctl_socket.exists(),
        // relay が socket を常時保持するため autostart は不要（むしろ有害）。
        // ccc は書き換えず、検出して警告するに留める
        "no_autostart": paths::has_no_autostart(),
        "log_file": resolve_log_path(cli)?.to_string_lossy(),
    });
    println!("{}", serde_json::to_string_pretty(&status)?);
    Ok(())
}

fn stop_daemon(cli: &Cli) -> Result<()> {
    let lock_path = resolve_lock(cli)?;
    if !lock::is_held(&lock_path) {
        println!("not running");
        return Ok(());
    }
    let pid = stop_running(&lock_path)?;
    println!("stopped (pid {pid})");
    Ok(())
}

/// 動いているデーモンに TERM を送り、ロックが空くまで待つ。戻り値は pid。
fn stop_running(lock_path: &Path) -> Result<u32> {
    let Some(pid) = lock::holder_pid(lock_path) else {
        return Err(anyhow!(
            "デーモンは動作していますが pid を特定できません（{}）",
            lock_path.display()
        ));
    };
    if !pid_is_relay(pid) {
        return Err(anyhow!(
            "pid {pid} は ccc-gpg-relay ではありません（pid が再利用されています）"
        ));
    }
    // SAFETY: 自分たちが記録した pid への TERM
    unsafe {
        libc::kill(pid as libc::pid_t, libc::SIGTERM);
    }
    // ロックが空く = プロセスが消えた
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        if !lock::is_held(lock_path) {
            return Ok(pid);
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    Err(anyhow!("pid {pid} が 5 秒以内に終了しませんでした"))
}

/// 動いているデーモンの構成を読む。起動直後はまだ書かれていないことがあるので
/// 少しだけ待つ（ロック取得から書き出しまでの隙間を誤って「構成違い」にしない）。
fn wait_running_spec(lock_path: &Path) -> Option<DaemonSpec> {
    let path = spec_path(lock_path);
    let deadline = Instant::now() + Duration::from_secs(1);
    loop {
        if let Some(spec) = DaemonSpec::read(&path) {
            return Some(spec);
        }
        if Instant::now() >= deadline {
            return None;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// ロックファイルに記録された pid の表示用ラベル。
fn pid_label(lock_path: &std::path::Path) -> String {
    match lock::holder_pid(lock_path) {
        Some(pid) => pid.to_string(),
        None => "unknown".into(),
    }
}

/// pid が本当に relay かを確認する（pid 再利用による誤射を防ぐ）。
/// macOS の `ps -o comm=` はフルパスを返すため `ends_with` で見る。
fn pid_is_relay(pid: u32) -> bool {
    Command::new("ps")
        .args(["-p", &pid.to_string(), "-o", "comm="])
        .output()
        .map(|o| {
            String::from_utf8_lossy(&o.stdout)
                .trim()
                .ends_with("ccc-gpg-relay")
        })
        .unwrap_or(false)
}

// ─── 設定の解決 ──────────────────────────────────────────────────────────────

fn build_config(cli: &Cli) -> Result<DaemonConfig> {
    let mut cfg = DaemonConfig::with_listeners(
        resolve_listeners(cli)?,
        resolve_ctl(cli)?,
        resolve_lock(cli)?,
    );
    cfg.grace = Duration::from_secs(cli.grace);
    cfg.pending_limit = cli.pending_limit;
    cfg.mux.grace_secs = cli.grace;
    Ok(cfg)
}

/// listen する forward の一覧。何も指定されなければ v0.14 と同じ gpg 1 本。
fn resolve_listeners(cli: &Cli) -> Result<Vec<Listener>> {
    let mut listeners = Vec::new();
    for name in &cli.gpg_forwards {
        listeners.push(Listener {
            name: name.clone(),
            path: paths::default_gpg_socket()?,
        });
    }
    for spec in &cli.forwards {
        let (name, path) = parse_forward(spec)?;
        listeners.push(Listener {
            name,
            path: paths::expand_tilde(&path)?,
        });
    }
    if listeners.is_empty() {
        listeners.push(Listener {
            name: GPG_FORWARD.into(),
            path: match &cli.gpg_socket {
                Some(p) => p.clone(),
                None => paths::default_gpg_socket()?,
            },
        });
    }
    // 同じ名前・同じパスを二重に listen しない（設定側で弾くが最後の砦）
    for (i, l) in listeners.iter().enumerate() {
        if listeners[..i].iter().any(|o| o.name == l.name) {
            return Err(anyhow!("forward 名が重複しています: {}", l.name));
        }
        if listeners[..i].iter().any(|o| o.path == l.path) {
            return Err(anyhow!("socket パスが重複しています: {}", l.path.display()));
        }
    }
    Ok(listeners)
}

/// `NAME=PATH` を分解する。
fn parse_forward(spec: &str) -> Result<(String, String)> {
    let (name, path) = spec
        .split_once('=')
        .ok_or_else(|| anyhow!("--forward は NAME=PATH の形式で指定してください: {spec}"))?;
    if name.is_empty() || path.is_empty() {
        return Err(anyhow!("--forward の NAME と PATH は空にできません: {spec}"));
    }
    Ok((name.to_string(), path.to_string()))
}

fn resolve_ctl(cli: &Cli) -> Result<PathBuf> {
    match &cli.ctl_socket {
        Some(p) => Ok(p.clone()),
        None => paths::default_ctl_socket(),
    }
}

fn resolve_lock(cli: &Cli) -> Result<PathBuf> {
    match &cli.lock_path {
        Some(p) => Ok(p.clone()),
        None => paths::default_lock(),
    }
}

fn resolve_log_path(cli: &Cli) -> Result<PathBuf> {
    match &cli.log_file {
        Some(p) => Ok(p.clone()),
        None => paths::default_log(),
    }
}

/// 配信バイナリのプラットフォーム識別子（ccc 本体の `Platform::as_str` と揃える）。
fn platform_id() -> &'static str {
    if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
        "darwin-arm64"
    } else if cfg!(all(target_os = "linux", target_arch = "aarch64")) {
        "linux-arm64"
    } else if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
        "linux-amd64"
    } else {
        "unknown"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn platform_id_is_known_on_supported_hosts() {
        assert_ne!(platform_id(), "unknown");
    }

    #[test]
    fn parse_forward_splits_at_first_equal() {
        assert_eq!(
            parse_forward("ssh=/tmp/a=b").unwrap(),
            ("ssh".to_string(), "/tmp/a=b".to_string())
        );
        assert!(parse_forward("ssh").is_err());
        assert!(parse_forward("=/tmp/a").is_err());
        assert!(parse_forward("ssh=").is_err());
    }

    #[test]
    fn listeners_default_to_single_gpg_forward() {
        let cli = Cli::parse_from(["ccc-gpg-relay", "--daemon", "--gpg-socket", "/tmp/S.gpg"]);
        let listeners = resolve_listeners(&cli).unwrap();
        assert_eq!(listeners.len(), 1);
        assert_eq!(listeners[0].name, "gpg");
        assert_eq!(listeners[0].path, PathBuf::from("/tmp/S.gpg"));
    }

    #[test]
    fn listeners_reject_duplicates() {
        let cli = Cli::parse_from([
            "ccc-gpg-relay",
            "--daemon",
            "--forward",
            "a=/tmp/x",
            "--forward",
            "b=/tmp/x",
        ]);
        assert!(resolve_listeners(&cli).is_err());
        let cli = Cli::parse_from([
            "ccc-gpg-relay",
            "--daemon",
            "--forward",
            "a=/tmp/x",
            "--forward",
            "a=/tmp/y",
        ]);
        assert!(resolve_listeners(&cli).is_err());
    }

    #[test]
    fn spec_detects_changed_forwards() {
        let a = Cli::parse_from(["ccc-gpg-relay", "--daemon", "--forward", "a=/tmp/x"]);
        let b = Cli::parse_from(["ccc-gpg-relay", "--daemon", "--forward", "a=/tmp/y"]);
        let spec_a = DaemonSpec::from_config(&build_config(&a).unwrap());
        let spec_b = DaemonSpec::from_config(&build_config(&b).unwrap());
        assert_ne!(spec_a, spec_b);
        assert_eq!(spec_a, DaemonSpec::from_config(&build_config(&a).unwrap()));
    }
}

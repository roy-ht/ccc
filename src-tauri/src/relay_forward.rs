//! unix socket forward（relay 方式）の Tauri コマンド層（specs/remote-forwards.md）。
//!
//! コアロジックは共有 crate `ccc-sshkit`（`relay_config` / `relay_uplink`）にあり、
//! `ccc-ssh relay` サブコマンドと同じものを呼ぶ。GUI と CLI で挙動が割れないよう、
//! ここは薄いラッパーに留める。

use ccc_sshkit::relay_config::{self, RelayConfig, ResolvedHost};
use ccc_sshkit::relay_uplink::{self, EnsureOutcome, ForwardState, UplinkPhase};
use serde::Serialize;

/// 設定画面に渡す設定一式。
#[derive(Debug, Clone, Serialize)]
pub struct RelayConfigView {
    pub config: RelayConfig,
    /// 設定ファイルのパス（表示用）
    pub path: String,
    /// v0.14 の `gpg.json` から変換した内容か（保存すると新しいファイルができる）
    pub from_legacy: bool,
}

/// 設定画面に出す uplink 1 本分の行。
#[derive(Debug, Clone, Serialize)]
pub struct UplinkRow {
    pub host_alias: String,
    /// 現在の設定でこのホストの relay が有効か
    pub enabled: bool,
    /// uplink デーモンが常駐しているか（flock で判定）
    pub running: bool,
    /// `healthy` / `broken` / `unreachable` / `no_forward`
    pub health: String,
    /// `connecting` / `connected` / `retrying` / `auth_failed` / `stopped`
    /// （uplink が動いていなければ `None`）
    pub phase: Option<String>,
    pub generation: u64,
    pub reconnects: u64,
    /// 最終疎通の unix 秒（未疎通は `None`）
    pub last_ok_epoch: Option<u64>,
    /// 運んでいる forward（停止中なら前回の記録）
    pub forwards: Vec<ForwardState>,
    pub last_error: Option<String>,
}

/// あるホストにどのルールが当たり、何が適用されるか（設定画面のプレビュー）。
#[derive(Debug, Clone, Serialize)]
pub struct ResolveView {
    pub matched_rules: Vec<String>,
    /// `None` = このホストでは relay を使わない
    pub resolved: Option<ResolvedHost>,
}

fn phase_slug(phase: UplinkPhase) -> &'static str {
    match phase {
        UplinkPhase::Connecting => "connecting",
        UplinkPhase::Connected => "connected",
        UplinkPhase::Retrying => "retrying",
        UplinkPhase::AuthFailed => "auth_failed",
        UplinkPhase::Stopped => "stopped",
    }
}

fn build_row(config: &RelayConfig, alias: &str) -> UplinkRow {
    let running = relay_uplink::is_running(alias);
    // 停止中なら状態ファイルは前回の残骸。forward 一覧の参考程度に留める
    let state = relay_uplink::read_state(alias);
    UplinkRow {
        host_alias: alias.to_string(),
        enabled: config.is_enabled(alias),
        running,
        health: relay_uplink::health(alias).as_slug().to_string(),
        phase: running
            .then(|| state.as_ref().map(|s| phase_slug(s.state).to_string()))
            .flatten(),
        generation: state.as_ref().map(|s| s.generation).unwrap_or(0),
        reconnects: state.as_ref().map(|s| s.reconnects).unwrap_or(0),
        last_ok_epoch: state
            .as_ref()
            .map(|s| s.last_ok_epoch)
            .filter(|epoch| *epoch > 0),
        forwards: state
            .as_ref()
            .map(|s| s.forwards.clone())
            .unwrap_or_default(),
        last_error: state.as_ref().and_then(|s| s.last_error.clone()),
    }
}

fn load_row(alias: &str) -> Result<UplinkRow, String> {
    let config = relay_config::load().map_err(|e| e.to_string())?;
    Ok(build_row(&config, alias))
}

#[tauri::command]
pub async fn relay_config_get() -> Result<RelayConfigView, String> {
    tokio::task::spawn_blocking(move || {
        let path = relay_config::config_path().map_err(|e| e.to_string())?;
        Ok(RelayConfigView {
            config: relay_config::load().map_err(|e| format!("{e:#}"))?,
            from_legacy: !path.exists()
                && relay_config::legacy_gpg_config_path()
                    .map(|p| p.exists())
                    .unwrap_or(false),
            path: path.to_string_lossy().into_owned(),
        })
    })
    .await
    .map_err(|e| format!("spawn_blocking 失敗: {e}"))?
}

/// 設定を検証して保存し、動いている uplink に反映する（無効化なら止め、
/// 構成が変われば張り直す）。
#[tauri::command]
pub async fn relay_config_save(config: RelayConfig) -> Result<(), String> {
    let launcher = crate::paths::ccc_ssh_bin().map_err(|e| e.to_string())?;
    tokio::task::spawn_blocking(move || {
        relay_config::save(&config).map_err(|e| format!("{e:#}"))?;
        relay_uplink::reconcile_running(&launcher, &log);
        Ok(())
    })
    .await
    .map_err(|e| format!("spawn_blocking 失敗: {e}"))?
}

/// あるホストに適用される内容（ルールの合算結果）。
#[tauri::command]
pub async fn relay_resolve(host_alias: String) -> Result<ResolveView, String> {
    tokio::task::spawn_blocking(move || {
        let config = relay_config::load().map_err(|e| e.to_string())?;
        Ok(ResolveView {
            matched_rules: config
                .matching_rules(&host_alias)
                .iter()
                .map(|r| r.host.clone())
                .collect(),
            resolved: config.resolve(&host_alias).map_err(|e| format!("{e:#}"))?,
        })
    })
    .await
    .map_err(|e| format!("spawn_blocking 失敗: {e}"))?
}

/// uplink の一覧。
///
/// ワイルドカードのルールからはホストを列挙できないため、「uplink を起動した
/// ことがあるホスト（状態ファイル）」と「完全一致のルールで有効なホスト」を並べる。
/// `ssh -G` は走らせず、状態ファイルと flock だけで判定するのでコストはほぼゼロ。
#[tauri::command]
pub async fn relay_uplinks() -> Result<Vec<UplinkRow>, String> {
    tokio::task::spawn_blocking(move || {
        let config = relay_config::load().map_err(|e| e.to_string())?;
        let mut aliases = relay_uplink::known_aliases();
        for rule in &config.rules {
            if !rule.is_wildcard() && config.is_enabled(&rule.host) {
                aliases.push(rule.host.clone());
            }
        }
        aliases.sort();
        aliases.dedup();
        Ok(aliases
            .iter()
            .map(|alias| build_row(&config, alias))
            .collect())
    })
    .await
    .map_err(|e| format!("spawn_blocking 失敗: {e}"))?
}

/// uplink を起動する（既に居れば何もしない）。
#[tauri::command]
pub async fn relay_up(host_alias: String) -> Result<UplinkRow, String> {
    let launcher = crate::paths::ccc_ssh_bin().map_err(|e| e.to_string())?;
    tokio::task::spawn_blocking(move || {
        match relay_uplink::ensure_uplink(&host_alias, &launcher, &log) {
            Ok(EnsureOutcome::Disabled) => {
                return Err(format!("{host_alias} では relay が無効です"))
            }
            Ok(EnsureOutcome::StartFailed) => {
                return Err(format!(
                    "{host_alias}: uplink の起動を確認できませんでした（~/.ccc/run/ のログを確認してください）"
                ))
            }
            Ok(_) => {}
            Err(e) => return Err(e.to_string()),
        }
        load_row(&host_alias)
    })
    .await
    .map_err(|e| format!("spawn_blocking 失敗: {e}"))?
}

/// uplink を停止する。
#[tauri::command]
pub async fn relay_down(host_alias: String) -> Result<UplinkRow, String> {
    tokio::task::spawn_blocking(move || {
        relay_uplink::stop_uplink(&host_alias, &log).map_err(|e| e.to_string())?;
        load_row(&host_alias)
    })
    .await
    .map_err(|e| format!("spawn_blocking 失敗: {e}"))?
}

/// 停止 → 起動で張り直す（`ccc-ssh heal` の relay 部分と同じ）。
#[tauri::command]
pub async fn relay_restart(host_alias: String) -> Result<UplinkRow, String> {
    let launcher = crate::paths::ccc_ssh_bin().map_err(|e| e.to_string())?;
    tokio::task::spawn_blocking(move || {
        if relay_uplink::is_running(&host_alias) {
            relay_uplink::stop_uplink(&host_alias, &log).map_err(|e| e.to_string())?;
        }
        relay_uplink::ensure_uplink(&host_alias, &launcher, &log).map_err(|e| e.to_string())?;
        load_row(&host_alias)
    })
    .await
    .map_err(|e| format!("spawn_blocking 失敗: {e}"))?
}

/// 停止中の uplink の記録（状態ファイル）を消し、一覧から外す。
#[tauri::command]
pub async fn relay_forget(host_alias: String) -> Result<(), String> {
    tokio::task::spawn_blocking(move || {
        relay_uplink::forget(&host_alias).map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| format!("spawn_blocking 失敗: {e}"))?
}

/// `ssh -G` に unix socket の RemoteForward が残っていないかを調べる。
///
/// 残っていると素の `ssh` で接続した瞬間に relay の socket が上書きされる
/// （specs/v0.14 §11.2 の層 1）。移行漏れの検出用で、ホストを指定したときだけ走らせる。
#[tauri::command]
pub async fn relay_stale_config(host_alias: String) -> Result<Vec<String>, String> {
    tokio::task::spawn_blocking(move || {
        relay_uplink::stale_config_forwards(&host_alias).map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| format!("spawn_blocking 失敗: {e}"))?
}

fn log(msg: &str) {
    eprintln!("[ccc] {msg}");
}

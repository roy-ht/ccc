//! ssh ControlMaster まわりの運用ロジック共有 crate。
//!
//! - `ssh_config`: `~/.ssh/config` / `ssh -G` のパース
//! - `forwards`: port forward 台帳・mux 操作・世代検知リプレイ
//! - `relay_config` / `relay_uplink` / `relay_deploy`: unix socket forward の relay 方式
//!   （v0.14 の gpg 専用から汎用化。specs/remote-forwards.md）
//! - `liveness`: master の死活プローブと half-open 復旧（v0.13）
//! - `exec`: タイムアウト付き子プロセス実行
//! - `paths`: `~/.ccc[/dev]` の解決（CCC_DEV 環境変数で切替）
//!
//! ccc 本体（tauri アプリ）と `ccc-ssh` CLI の両方から使う。
//! ログ出力先が呼び出し元で異なるため、各モジュールはログをコールバックで
//! 受け取る。GUI/CLI 間で共有すべき状態（台帳・gpg 世代ゲート）はすべて
//! ファイルベース（`~/.ccc[/dev]/forwards/`）に置く。

pub mod exec;
pub mod forwards;
pub mod liveness;
pub mod log;
pub mod paths;
pub mod relay_config;
pub mod relay_deploy;
pub mod relay_uplink;
pub mod ssh_config;
pub mod upload;

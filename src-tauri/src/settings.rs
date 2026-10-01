use serde::{Deserialize, Serialize};

use crate::paths;

// ─── データ構造 ──────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AppSettings {
    #[serde(default)]
    pub display: DisplaySettings,
    /// 接続先の階層ツリー（ホスト → 作業ディレクトリ → 起動設定）。
    #[serde(default)]
    pub connection_hosts: Vec<ConnectionHost>,
    /// 旧形式（フラットな一覧）。読み込み時に `connection_hosts` へ変換し、保存はしない。
    #[serde(default, skip_serializing)]
    pub connections: Vec<ConnectionPreset>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DisplaySettings {
    #[serde(default = "default_font_family")]
    pub font_family: String,
    #[serde(default = "default_font_size")]
    pub font_size: u16,
    #[serde(default = "default_color_theme")]
    pub color_theme: String,
    #[serde(default = "default_scrollback_lines")]
    pub scrollback_lines: u32,
    /// サイドバーの状態メッセージ表示行数（高さ固定、はみ出しは clip）
    #[serde(default = "default_status_message_lines")]
    pub status_message_lines: u8,
    /// ターミナルの WebGL レンダラを使うか。WKWebView の WebGL 合成に不具合がある
    /// 環境（例: macOS 26.5 の描画回帰 = xterm.js#5816。テキスト選択位置のずれ・
    /// 描画乱れとして現れる）向けの逃げ道として false = DOM レンダラに切替できる。
    #[serde(default = "default_use_webgl")]
    pub use_webgl: bool,
}

/// 階層 1: 接続先ホスト（ローカル or リモート）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConnectionHost {
    pub id: String,
    pub name: String,
    pub target: PresetTarget,
    #[serde(default)]
    pub directories: Vec<ConnectionDirectory>,
}

/// 階層 2: 作業ディレクトリ（claude の起動ディレクトリ）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConnectionDirectory {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub directory: String,
    #[serde(default)]
    pub launchers: Vec<ConnectionLauncher>,
}

/// 階層 3: claude 設定（プロファイル）と起動コマンド。起動できるのはこの階層のみ。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConnectionLauncher {
    pub id: String,
    pub name: String,
    #[serde(default = "default_agent_profile")]
    pub agent_profile: String,
    #[serde(default = "default_command")]
    pub command: String,
}

/// 旧形式の接続先（v0.13 まで）。読み込み互換のためだけに残す。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConnectionPreset {
    pub id: String,
    pub name: String,
    pub target: PresetTarget,
    #[serde(default = "default_command")]
    pub command: String,
    #[serde(default)]
    pub directory: String,
    /// 使用する agent_settings プロファイル名（`~/.ccc/agent_settings/claude/<name>/`）。
    /// 既存プリセット (フィールド未設定) は "default" として扱う。
    #[serde(default = "default_agent_profile")]
    pub agent_profile: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum PresetTarget {
    Local,
    Remote(RemoteConfig),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteConfig {
    /// 接続用のホストエイリアス（~/.ssh/config の Host 名）
    pub host_alias: String,
}

// ─── デフォルト値 ────────────────────────────────────────────────────────────

fn default_font_family() -> String {
    r#""Cascadia Code", "Fira Code", "JetBrains Mono", monospace"#.to_string()
}

fn default_font_size() -> u16 {
    14
}

fn default_color_theme() -> String {
    "dark".to_string()
}

fn default_scrollback_lines() -> u32 {
    3000
}

fn default_status_message_lines() -> u8 {
    2
}

fn default_use_webgl() -> bool {
    true
}

fn default_command() -> String {
    "claude".to_string()
}

fn default_agent_profile() -> String {
    "default".to_string()
}

impl Default for DisplaySettings {
    fn default() -> Self {
        Self {
            font_family: default_font_family(),
            font_size: default_font_size(),
            color_theme: default_color_theme(),
            scrollback_lines: default_scrollback_lines(),
            status_message_lines: default_status_message_lines(),
            use_webgl: default_use_webgl(),
        }
    }
}

// ─── 旧形式からの変換 ────────────────────────────────────────────────────────

/// 旧形式のフラットな接続先一覧を、ホスト → 作業ディレクトリ → 起動設定 の
/// 階層にまとめる。並びは旧一覧の初出順を保つ。
///
/// 名前は ホスト = `local` / ホストエイリアス、ディレクトリ = 末尾のディレクトリ名
/// （空なら `~`）、起動設定 = プロファイル名（同じディレクトリ内で重複する場合は
/// `プロファイル名 (コマンド)`）とする。
fn migrate_presets(presets: &[ConnectionPreset]) -> Vec<ConnectionHost> {
    let mut hosts: Vec<ConnectionHost> = Vec::new();
    for p in presets {
        let host_idx = match hosts.iter().position(|h| h.target == p.target) {
            Some(i) => i,
            None => {
                let name = match &p.target {
                    PresetTarget::Local => "local".to_string(),
                    PresetTarget::Remote(r) => r.host_alias.clone(),
                };
                hosts.push(ConnectionHost {
                    id: format!("host-{}", p.id),
                    name,
                    target: p.target.clone(),
                    directories: Vec::new(),
                });
                hosts.len() - 1
            }
        };
        let host = &mut hosts[host_idx];
        let directory = p.directory.trim().to_string();
        let dir_idx = match host.directories.iter().position(|d| d.directory == directory) {
            Some(i) => i,
            None => {
                host.directories.push(ConnectionDirectory {
                    id: format!("dir-{}", p.id),
                    name: directory_basename(&directory),
                    directory,
                    launchers: Vec::new(),
                });
                host.directories.len() - 1
            }
        };
        let dir = &mut host.directories[dir_idx];
        let mut name = p.agent_profile.clone();
        if dir.launchers.iter().any(|l| l.name == name) {
            name = format!("{} ({})", p.agent_profile, p.command);
        }
        dir.launchers.push(ConnectionLauncher {
            id: p.id.clone(),
            name,
            agent_profile: p.agent_profile.clone(),
            command: p.command.clone(),
        });
    }
    hosts
}

fn directory_basename(directory: &str) -> String {
    directory
        .split('/')
        .rfind(|s| !s.is_empty())
        .unwrap_or("~")
        .to_string()
}

// ─── ファイル I/O ────────────────────────────────────────────────────────────

/// 設定を読み込む。ファイルが存在しない場合はデフォルト値を返す。
/// 旧形式の接続先一覧が残っていれば階層形式に変換して保存し直す。
pub fn load() -> anyhow::Result<AppSettings> {
    let path = paths::settings_path()?;
    if !path.exists() {
        return Ok(AppSettings::default());
    }
    let content = std::fs::read_to_string(&path)?;
    let mut settings: AppSettings = serde_json::from_str(&content)?;
    if !settings.connections.is_empty() {
        if settings.connection_hosts.is_empty() {
            settings.connection_hosts = migrate_presets(&settings.connections);
        }
        settings.connections.clear();
        // 旧バージョンに戻した場合に備え、変換前のファイルを残す
        std::fs::copy(&path, path.with_extension("json.pre-tree.bak"))?;
        save(&settings)?;
    }
    Ok(settings)
}

/// 設定を保存する。ディレクトリが存在しない場合は作成する。
pub fn save(settings: &AppSettings) -> anyhow::Result<()> {
    let path = paths::settings_path()?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let json = serde_json::to_string_pretty(settings)?;
    std::fs::write(&path, json)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_default_settings() {
        let settings = AppSettings::default();
        assert_eq!(settings.display.font_size, 14);
        assert_eq!(settings.display.color_theme, "dark");
        assert_eq!(settings.display.scrollback_lines, 3000);
        assert!(settings.connection_hosts.is_empty());
    }

    #[test]
    fn test_serialize_deserialize() {
        let settings = AppSettings {
            display: DisplaySettings::default(),
            connection_hosts: vec![ConnectionHost {
                id: "h1".to_string(),
                name: "dev".to_string(),
                target: PresetTarget::Remote(RemoteConfig {
                    host_alias: "dev-host".to_string(),
                }),
                directories: vec![ConnectionDirectory {
                    id: "d1".to_string(),
                    name: "work".to_string(),
                    directory: "/home/user/work".to_string(),
                    launchers: vec![ConnectionLauncher {
                        id: "l1".to_string(),
                        name: "main".to_string(),
                        agent_profile: "work".to_string(),
                        command: "claude".to_string(),
                    }],
                }],
            }],
            connections: Vec::new(),
        };

        let json = serde_json::to_string_pretty(&settings).unwrap();
        // 旧形式のフィールドは書き出さない
        assert!(!json.contains("\"connections\""));
        let restored: AppSettings = serde_json::from_str(&json).unwrap();
        assert_eq!(restored.connection_hosts.len(), 1);
        let dir = &restored.connection_hosts[0].directories[0];
        assert_eq!(dir.directory, "/home/user/work");
        assert_eq!(dir.launchers[0].agent_profile, "work");
    }

    fn preset(id: &str, target: PresetTarget, dir: &str, profile: &str, cmd: &str) -> ConnectionPreset {
        ConnectionPreset {
            id: id.to_string(),
            name: String::new(),
            target,
            command: cmd.to_string(),
            directory: dir.to_string(),
            agent_profile: profile.to_string(),
        }
    }

    #[test]
    fn test_migrate_presets_groups_by_host_and_directory() {
        let remote = || {
            PresetTarget::Remote(RemoteConfig {
                host_alias: "dev-host".to_string(),
            })
        };
        let hosts = migrate_presets(&[
            preset("a", PresetTarget::Local, "~/projects/ccc", "default", "claude"),
            preset("b", remote(), "/home/user/work", "default", "claude"),
            preset("c", PresetTarget::Local, "~/projects/ccc", "work", "claude"),
            preset("d", PresetTarget::Local, "", "default", "claude"),
            preset("e", PresetTarget::Local, "~/projects/ccc", "work", "claude-dev"),
        ]);
        assert_eq!(hosts.len(), 2);
        assert_eq!(hosts[0].name, "local");
        assert_eq!(hosts[1].name, "dev-host");
        assert_eq!(hosts[1].directories[0].name, "work");

        let local_dirs = &hosts[0].directories;
        assert_eq!(local_dirs.len(), 2);
        assert_eq!(local_dirs[0].name, "ccc");
        assert_eq!(local_dirs[1].name, "~");
        let names: Vec<&str> = local_dirs[0].launchers.iter().map(|l| l.name.as_str()).collect();
        assert_eq!(names, vec!["default", "work", "work (claude-dev)"]);
        // 起動設定の ID は旧プリセットの ID を引き継ぐ
        assert_eq!(local_dirs[0].launchers[2].id, "e");
    }

    /// 古い settings.json (agent_profile フィールドなし) を読み込んでも
    /// "default" にフォールバックする (後方互換性)。
    #[test]
    fn test_legacy_preset_defaults_agent_profile() {
        let json = r#"{
            "display": {
                "font_family": "monospace",
                "font_size": 14,
                "color_theme": "dark",
                "scrollback_lines": 3000
            },
            "connections": [{
                "id": "legacy-1",
                "name": "Legacy",
                "target": { "type": "local" },
                "command": "claude",
                "directory": ""
            }]
        }"#;
        let settings: AppSettings = serde_json::from_str(json).unwrap();
        assert_eq!(settings.connections[0].agent_profile, "default");
        assert!(settings.connection_hosts.is_empty());
        // use_webgl フィールドが無い旧設定は既定 true にフォールバックする
        assert!(settings.display.use_webgl);
    }
}

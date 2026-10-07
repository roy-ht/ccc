//! relay で運ぶ unix socket forward の設定（`~/.ccc[/dev]/remote-forwards.json`）。
//!
//! **forward の定義は `~/.ssh/config` に書かない**（specs/v0.14 §11.1）。
//! config に定義が無ければ素の `ssh` はそもそも forward を要求できないため、
//! 「発動しないようにする」ではなく「発動しようがない」構造になる。
//!
//! ホストパターン（`*` / `?` のワイルドカード可）ごとのルールを並べる
//! （specs/remote-forwards.md）:
//!
//! ```json
//! {
//!   "schema": 1,
//!   "rules": [
//!     {
//!       "host": "mydev-*",
//!       "forwards": [
//!         { "name": "gpg", "kind": "gpg" },
//!         { "name": "ssh-agent", "remote": "~/.ccc/run/ssh-agent.sock", "local": "~/.ssh/agent.sock" }
//!       ]
//!     },
//!     { "host": "mydev-3", "enabled": false }
//!   ]
//! }
//! ```
//!
//! 1 つのホストに複数のルールが当たったときは**全部合算・具体的な方が優先**:
//!
//! - 優先順は「完全一致のルール → ワイルドカードのルール」。同じ種類の中では定義順
//! - `enabled` / `grace_secs` は優先順で最初に値を持つルールのものを使う
//! - forward は名前単位で合算する。同じ名前は優先順で先のものだけを採る
//!   （`"enabled": false` の forward を置くと、下位ルールの同名 forward を打ち消せる）
//! - 名前が違ってもリモートの socket パスが同じなら、優先順で先のものだけを採る
//!
//! ホスト名は **`ccc-ssh <host>` に渡すホスト指定**（`user@host` なら `@` の
//! 右側）で、uplink の状態ファイルと同じ識別子。

use std::path::{Path, PathBuf};

use anyhow::{anyhow, Context, Result};
use serde::{Deserialize, Serialize};

/// 設定ファイルの schema 版。
pub const SCHEMA: u32 = 1;

/// grace の組み込み既定（specs/v0.14 §8）。
pub const DEFAULT_GRACE_SECS: u64 = 5;

/// gpg プリセットの既定の forward 名。
pub const GPG_FORWARD_NAME: &str = "gpg";

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ForwardKind {
    /// 任意の unix socket。`remote` と `local` を必ず指定する
    #[default]
    Socket,
    /// gpg agent のプリセット。省略したパスは gpg の既定で解決し、
    /// リモートの `no-autostart` も診断対象にする
    Gpg,
}

/// forward 1 本の定義。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ForwardDef {
    /// forward の識別子（relay とのやりとりと合算の鍵）
    pub name: String,
    #[serde(default, skip_serializing_if = "is_socket")]
    pub kind: ForwardKind,
    /// `false` なら下位ルールの同名 forward を打ち消す
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    /// リモート側で listen する socket。先頭 `~/` はリモートの HOME で展開する。
    /// gpg プリセットで省略すると `$GNUPGHOME/S.gpg-agent`
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote: Option<String>,
    /// ローカル側の接続先。先頭 `~/` はローカルの HOME で展開する。
    /// gpg プリセットで省略すると `$GNUPGHOME/S.gpg-agent.extra`
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local: Option<String>,
}

fn is_socket(kind: &ForwardKind) -> bool {
    *kind == ForwardKind::Socket
}

impl ForwardDef {
    /// gpg プリセット（パスはすべて既定）。
    pub fn gpg() -> Self {
        ForwardDef {
            name: GPG_FORWARD_NAME.into(),
            kind: ForwardKind::Gpg,
            enabled: None,
            remote: None,
            local: None,
        }
    }

    pub fn socket(name: &str, remote: &str, local: &str) -> Self {
        ForwardDef {
            name: name.into(),
            kind: ForwardKind::Socket,
            enabled: None,
            remote: Some(remote.into()),
            local: Some(local.into()),
        }
    }
}

/// ホストパターン 1 つ分のルール。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rule {
    /// ホストパターン（`*` は任意の文字列、`?` は任意の 1 文字）
    pub host: String,
    /// 省略時は有効。`false` ならこのホストでは relay を使わない
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grace_secs: Option<u64>,
    #[serde(default)]
    pub forwards: Vec<ForwardDef>,
}

impl Rule {
    pub fn new(host: &str) -> Self {
        Rule {
            host: host.into(),
            enabled: None,
            grace_secs: None,
            forwards: Vec::new(),
        }
    }

    /// ワイルドカードを含むか（含まなければ完全一致のルール）。
    pub fn is_wildcard(&self) -> bool {
        is_wildcard(&self.host)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RelayConfig {
    pub schema: u32,
    #[serde(default)]
    pub rules: Vec<Rule>,
}

impl Default for RelayConfig {
    fn default() -> Self {
        RelayConfig {
            schema: SCHEMA,
            rules: Vec::new(),
        }
    }
}

/// 解決済みの forward 1 本。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ResolvedForward {
    pub name: String,
    pub kind: ForwardKind,
    /// リモート側 socket（`None` = gpg プリセットで relay の既定に任せる）。
    /// `~/` は展開せずにそのまま relay へ渡す
    pub remote: Option<String>,
    /// uplink が接続するローカル socket（必ず解決する）
    pub local: PathBuf,
    /// この forward を採ったルールのパターン（表示用）
    pub from_rule: String,
}

/// 解決済みのホスト設定。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ResolvedHost {
    pub alias: String,
    pub forwards: Vec<ResolvedForward>,
    pub grace_secs: u64,
    /// 当たったルールのパターン（優先順）
    pub matched_rules: Vec<String>,
    /// 合算で捨てた forward の説明（設定ミスの手がかり）
    pub warnings: Vec<String>,
}

impl ResolvedHost {
    pub fn has_gpg(&self) -> bool {
        self.forwards.iter().any(|f| f.kind == ForwardKind::Gpg)
    }
}

pub fn config_path() -> Result<PathBuf> {
    Ok(crate::paths::data_root()?.join("remote-forwards.json"))
}

/// v0.14 の gpg 専用設定。新しい設定が無いときだけ読み、変換して使う。
pub fn legacy_gpg_config_path() -> Result<PathBuf> {
    Ok(crate::paths::data_root()?.join("gpg.json"))
}

/// 設定を読む。無ければ v0.14 の `gpg.json` を変換し、それも無ければ空の設定。
///
/// 変換結果は保存しない（最初に保存したときに新しいファイルができる）。
pub fn load() -> Result<RelayConfig> {
    let path = config_path()?;
    if path.exists() {
        return load_from(&path);
    }
    load_legacy_gpg(&legacy_gpg_config_path()?)
}

pub fn load_from(path: &Path) -> Result<RelayConfig> {
    match std::fs::read_to_string(path) {
        Ok(text) => serde_json::from_str(&text)
            .with_context(|| format!("{} の解析に失敗しました", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(RelayConfig::default()),
        Err(e) => Err(e).with_context(|| format!("{} を読めません", path.display())),
    }
}

/// 設定を検証してから保存する（atomic write: tmp + rename）。
pub fn save(config: &RelayConfig) -> Result<()> {
    save_to(&config_path()?, config)
}

pub fn save_to(path: &Path, config: &RelayConfig) -> Result<()> {
    config.validate()?;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let text = serde_json::to_string_pretty(config)?;
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, text.as_bytes())?;
    std::fs::rename(&tmp, path)
        .with_context(|| format!("{} の更新に失敗しました", path.display()))?;
    Ok(())
}

impl RelayConfig {
    /// 当該ホストに当たるルールを優先順（完全一致 → ワイルドカード、各々定義順）で返す。
    pub fn matching_rules(&self, alias: &str) -> Vec<&Rule> {
        let matched = self.rules.iter().filter(|r| glob_match(&r.host, alias));
        let (exact, wild): (Vec<&Rule>, Vec<&Rule>) = matched.partition(|r| !r.is_wildcard());
        exact.into_iter().chain(wild).collect()
    }

    /// 当該ホストで relay を使うか（有効で、forward が 1 本以上ある）。
    pub fn is_enabled(&self, alias: &str) -> bool {
        matches!(self.resolve(alias), Ok(Some(_)))
    }

    /// ホストの設定を解決する。relay を使わないなら `None`。
    pub fn resolve(&self, alias: &str) -> Result<Option<ResolvedHost>> {
        let rules = self.matching_rules(alias);
        if rules.is_empty() {
            return Ok(None);
        }
        let enabled = rules.iter().find_map(|r| r.enabled).unwrap_or(true);
        if !enabled {
            return Ok(None);
        }
        let grace_secs = rules
            .iter()
            .find_map(|r| r.grace_secs)
            .unwrap_or(DEFAULT_GRACE_SECS);

        let mut forwards: Vec<ResolvedForward> = Vec::new();
        let mut seen_names: Vec<&str> = Vec::new();
        let mut warnings = Vec::new();
        for rule in &rules {
            for def in &rule.forwards {
                if seen_names.contains(&def.name.as_str()) {
                    continue;
                }
                seen_names.push(&def.name);
                if def.enabled == Some(false) {
                    continue;
                }
                let resolved = resolve_forward(def, &rule.host)?;
                if let Some(winner) = forwards
                    .iter()
                    .find(|f| remote_key(f) == remote_key(&resolved))
                {
                    warnings.push(format!(
                        "{}（{}）はリモート socket が {}（{}）と同じため使いません",
                        resolved.name, rule.host, winner.name, winner.from_rule
                    ));
                    continue;
                }
                forwards.push(resolved);
            }
        }
        if forwards.is_empty() {
            return Ok(None);
        }
        Ok(Some(ResolvedHost {
            alias: alias.to_string(),
            forwards,
            grace_secs,
            matched_rules: rules.iter().map(|r| r.host.clone()).collect(),
            warnings,
        }))
    }

    pub fn rule(&self, pattern: &str) -> Option<&Rule> {
        self.rules.iter().find(|r| r.host == pattern)
    }

    /// パターンのルールを返す（無ければ末尾に作る）。
    pub fn rule_mut(&mut self, pattern: &str) -> &mut Rule {
        let idx = match self.rules.iter().position(|r| r.host == pattern) {
            Some(i) => i,
            None => {
                self.rules.push(Rule::new(pattern));
                self.rules.len() - 1
            }
        };
        &mut self.rules[idx]
    }

    /// ルールを削除する。戻り値は「削除したか」。
    pub fn remove_rule(&mut self, pattern: &str) -> bool {
        let before = self.rules.len();
        self.rules.retain(|r| r.host != pattern);
        self.rules.len() != before
    }

    /// forward を追加または同名を置き換える。
    pub fn upsert_forward(&mut self, pattern: &str, def: ForwardDef) {
        let rule = self.rule_mut(pattern);
        match rule.forwards.iter_mut().find(|f| f.name == def.name) {
            Some(existing) => *existing = def,
            None => rule.forwards.push(def),
        }
    }

    /// forward を削除する。戻り値は「削除したか」。
    pub fn remove_forward(&mut self, pattern: &str, name: &str) -> bool {
        let Some(rule) = self.rules.iter_mut().find(|r| r.host == pattern) else {
            return false;
        };
        let before = rule.forwards.len();
        rule.forwards.retain(|f| f.name != name);
        rule.forwards.len() != before
    }

    /// 保存前の検証。壊れた設定で relay を起動しないよう、ここで止める。
    pub fn validate(&self) -> Result<()> {
        for (i, rule) in self.rules.iter().enumerate() {
            let pattern = rule.host.trim();
            if pattern.is_empty() {
                return Err(anyhow!("{} 番目のルールのホストが空です", i + 1));
            }
            if pattern != rule.host || pattern.contains(char::is_whitespace) {
                return Err(anyhow!(
                    "ホストパターンに空白は使えません: {:?}",
                    rule.host
                ));
            }
            if self.rules[..i].iter().any(|r| r.host == rule.host) {
                return Err(anyhow!("ホストパターンが重複しています: {}", rule.host));
            }
            for (j, def) in rule.forwards.iter().enumerate() {
                validate_forward(def).with_context(|| format!("{} のルール", rule.host))?;
                if rule.forwards[..j].iter().any(|f| f.name == def.name) {
                    return Err(anyhow!(
                        "{} のルールで forward 名が重複しています: {}",
                        rule.host,
                        def.name
                    ));
                }
            }
        }
        Ok(())
    }
}

fn validate_forward(def: &ForwardDef) -> Result<()> {
    if def.name.is_empty()
        || !def
            .name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
    {
        return Err(anyhow!(
            "forward 名は英数字と - _ . で指定してください: {:?}",
            def.name
        ));
    }
    // 打ち消し用のエントリはパスを持たなくてよい
    if def.enabled == Some(false) {
        return Ok(());
    }
    for (label, path) in [("remote", &def.remote), ("local", &def.local)] {
        match path {
            Some(p) => {
                if !(p.starts_with('/') || p.starts_with("~/")) {
                    return Err(anyhow!(
                        "{} の {label} は絶対パスか ~/ で始まるパスにしてください: {p}",
                        def.name
                    ));
                }
            }
            None if def.kind == ForwardKind::Socket => {
                return Err(anyhow!("{} の {label} を指定してください", def.name));
            }
            None => {}
        }
    }
    Ok(())
}

fn resolve_forward(def: &ForwardDef, from_rule: &str) -> Result<ResolvedForward> {
    validate_forward(def).with_context(|| format!("{from_rule} のルール"))?;
    let local = match (&def.local, def.kind) {
        (Some(p), _) => PathBuf::from(expand_tilde(p)?),
        (None, ForwardKind::Gpg) => default_local_socket()?,
        (None, ForwardKind::Socket) => unreachable!("validate_forward で弾いている"),
    };
    Ok(ResolvedForward {
        name: def.name.clone(),
        kind: def.kind,
        remote: def.remote.clone(),
        local,
        from_rule: from_rule.to_string(),
    })
}

/// リモート socket の重複判定用キー（gpg の既定パスはリモートで決まるため記号で表す）。
fn remote_key(f: &ResolvedForward) -> String {
    match &f.remote {
        Some(p) => p.clone(),
        None => "<gpg default>".into(),
    }
}

/// ワイルドカードを含むパターンか。
pub fn is_wildcard(pattern: &str) -> bool {
    pattern.contains(['*', '?'])
}

/// ssh_config の `Host` と同じ `*` / `?` のグロブ照合（大文字小文字は区別する）。
pub fn glob_match(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let t: Vec<char> = text.chars().collect();
    let (mut pi, mut ti) = (0usize, 0usize);
    // 直近の `*` の位置と、そこで消費し始めた text の位置（バックトラック用）
    let mut star: Option<(usize, usize)> = None;
    while ti < t.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star = Some((pi, ti));
            pi += 1;
        } else if let Some((sp, st)) = star {
            pi = sp + 1;
            ti = st + 1;
            star = Some((sp, st + 1));
        } else {
            return false;
        }
    }
    p[pi..].iter().all(|&c| c == '*')
}

// ─── v0.14 の gpg.json からの変換 ────────────────────────────────────────────

#[derive(Debug, Default, Deserialize)]
struct LegacyHost {
    enabled: Option<bool>,
    remote_socket: Option<String>,
    local_socket: Option<String>,
    grace_secs: Option<u64>,
}

#[derive(Debug, Deserialize)]
struct LegacyConfig {
    #[serde(default)]
    defaults: LegacyHost,
    #[serde(default)]
    hosts: std::collections::BTreeMap<String, LegacyHost>,
}

/// `gpg.json` を読み、等価なルールに変換する（無ければ空の設定）。
pub fn load_legacy_gpg(path: &Path) -> Result<RelayConfig> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Ok(RelayConfig::default())
        }
        Err(e) => return Err(e).with_context(|| format!("{} を読めません", path.display())),
    };
    let legacy: LegacyConfig = serde_json::from_str(&text)
        .with_context(|| format!("{} の解析に失敗しました", path.display()))?;
    Ok(convert_legacy(legacy))
}

fn convert_legacy(legacy: LegacyConfig) -> RelayConfig {
    let d = &legacy.defaults;
    let to_rule = |pattern: &str, h: &LegacyHost| Rule {
        host: pattern.to_string(),
        // v0.14 の既定は無効。defaults の値を引き継いだうえで明示する
        enabled: Some(h.enabled.or(d.enabled).unwrap_or(false)),
        grace_secs: h.grace_secs.or(d.grace_secs),
        forwards: vec![ForwardDef {
            remote: h.remote_socket.clone().or_else(|| d.remote_socket.clone()),
            local: h.local_socket.clone().or_else(|| d.local_socket.clone()),
            ..ForwardDef::gpg()
        }],
    };
    let mut rules: Vec<Rule> = legacy
        .hosts
        .iter()
        .map(|(alias, h)| to_rule(alias, h))
        .collect();
    // defaults で全ホスト有効にしていた場合だけ `*` のルールを足す
    if d.enabled == Some(true) {
        rules.push(to_rule("*", &LegacyHost::default()));
    }
    RelayConfig {
        schema: SCHEMA,
        rules,
    }
}

// ─── パス ────────────────────────────────────────────────────────────────────

/// ローカル側の gpg 既定 socket。restricted socket（`.extra`）を使う。
///
/// 非 restricted の `S.gpg-agent` を転送すると、リモートから鍵の削除や
/// パスフレーズ変更まで届いてしまう。従来の運用（v0.9 以来）と同じ。
pub fn default_local_socket() -> Result<PathBuf> {
    Ok(gnupg_home()?.join("S.gpg-agent.extra"))
}

pub fn gnupg_home() -> Result<PathBuf> {
    match std::env::var("GNUPGHOME") {
        Ok(v) if !v.is_empty() => Ok(PathBuf::from(v)),
        _ => {
            let home =
                std::env::var("HOME").map_err(|_| anyhow::anyhow!("HOME が設定されていません"))?;
            Ok(PathBuf::from(home).join(".gnupg"))
        }
    }
}

/// 先頭の `~/` だけを展開する（設定ファイルに書かれたパス向け）。
fn expand_tilde(path: &str) -> Result<String> {
    let Some(rest) = path.strip_prefix("~/") else {
        return Ok(path.to_string());
    };
    let home = std::env::var("HOME").map_err(|_| anyhow::anyhow!("HOME が設定されていません"))?;
    Ok(format!("{home}/{rest}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rule(host: &str, forwards: Vec<ForwardDef>) -> Rule {
        Rule {
            forwards,
            ..Rule::new(host)
        }
    }

    fn cfg(rules: Vec<Rule>) -> RelayConfig {
        RelayConfig {
            schema: SCHEMA,
            rules,
        }
    }

    fn names(host: &ResolvedHost) -> Vec<&str> {
        host.forwards.iter().map(|f| f.name.as_str()).collect()
    }

    #[test]
    fn glob_matches_like_ssh_host_patterns() {
        assert!(glob_match("mydev-*", "mydev-1"));
        assert!(glob_match("mydev-*", "mydev-"));
        assert!(!glob_match("mydev-*", "mydev"));
        assert!(!glob_match("mydev-*", "other-1"));
        assert!(glob_match("*", "anything"));
        assert!(glob_match("dev-?", "dev-a"));
        assert!(!glob_match("dev-?", "dev-ab"));
        assert!(glob_match("*-gpu-*", "lab-gpu-03"));
        assert!(glob_match("a*b*c", "axxbyyc"));
        assert!(!glob_match("a*b*c", "axxbyy"));
        assert!(glob_match("exact", "exact"));
        assert!(!glob_match("exact", "Exact"), "大文字小文字は区別する");
    }

    #[test]
    fn unknown_host_is_disabled() {
        let c = cfg(vec![rule("mydev-*", vec![ForwardDef::gpg()])]);
        assert!(!c.is_enabled("other"));
        assert_eq!(c.resolve("other").unwrap(), None);
    }

    #[test]
    fn wildcard_rule_applies_to_matching_hosts() {
        let c = cfg(vec![rule("mydev-*", vec![ForwardDef::gpg()])]);
        let r = c.resolve("mydev-1").unwrap().unwrap();
        assert_eq!(names(&r), vec!["gpg"]);
        assert_eq!(r.grace_secs, DEFAULT_GRACE_SECS);
        assert_eq!(r.forwards[0].remote, None, "gpg の既定は relay に任せる");
        assert!(r.forwards[0].local.ends_with("S.gpg-agent.extra"));
    }

    #[test]
    fn forwards_from_all_matching_rules_are_merged() {
        let c = cfg(vec![
            rule("*", vec![ForwardDef::gpg()]),
            rule(
                "mydev-*",
                vec![ForwardDef::socket("ssh", "~/.ccc/run/ssh.sock", "/tmp/ssh.sock")],
            ),
        ]);
        let r = c.resolve("mydev-1").unwrap().unwrap();
        assert_eq!(names(&r), vec!["gpg", "ssh"]);
        assert_eq!(r.matched_rules, vec!["*", "mydev-*"]);
        assert_eq!(names(&c.resolve("other").unwrap().unwrap()), vec!["gpg"]);
    }

    #[test]
    fn exact_rule_wins_over_wildcard_regardless_of_order() {
        let c = cfg(vec![
            rule(
                "mydev-*",
                vec![ForwardDef::socket("ssh", "/r/wild", "/l/wild")],
            ),
            rule("mydev-1", vec![ForwardDef::socket("ssh", "/r/exact", "/l/exact")]),
        ]);
        let r = c.resolve("mydev-1").unwrap().unwrap();
        assert_eq!(r.forwards.len(), 1);
        assert_eq!(r.forwards[0].remote.as_deref(), Some("/r/exact"));
        assert_eq!(r.forwards[0].from_rule, "mydev-1");
        // 他のホストはワイルドカードのまま
        let r = c.resolve("mydev-2").unwrap().unwrap();
        assert_eq!(r.forwards[0].remote.as_deref(), Some("/r/wild"));
    }

    #[test]
    fn earlier_wildcard_wins_between_wildcards() {
        let c = cfg(vec![
            rule("mydev-*", vec![ForwardDef::socket("ssh", "/r/a", "/l/a")]),
            rule("*", vec![ForwardDef::socket("ssh", "/r/b", "/l/b")]),
        ]);
        let r = c.resolve("mydev-1").unwrap().unwrap();
        assert_eq!(r.forwards[0].remote.as_deref(), Some("/r/a"));
    }

    #[test]
    fn exact_rule_can_disable_host() {
        let mut off = Rule::new("mydev-3");
        off.enabled = Some(false);
        let c = cfg(vec![rule("mydev-*", vec![ForwardDef::gpg()]), off]);
        assert!(c.is_enabled("mydev-1"));
        assert!(!c.is_enabled("mydev-3"));
    }

    #[test]
    fn disabled_forward_masks_inherited_one() {
        let mut mask = ForwardDef::gpg();
        mask.enabled = Some(false);
        let c = cfg(vec![
            rule(
                "mydev-*",
                vec![
                    ForwardDef::gpg(),
                    ForwardDef::socket("ssh", "/r/ssh", "/l/ssh"),
                ],
            ),
            rule("mydev-3", vec![mask]),
        ]);
        assert_eq!(names(&c.resolve("mydev-3").unwrap().unwrap()), vec!["ssh"]);
        assert_eq!(
            names(&c.resolve("mydev-1").unwrap().unwrap()),
            vec!["gpg", "ssh"]
        );
    }

    #[test]
    fn host_without_effective_forwards_is_disabled() {
        let c = cfg(vec![Rule::new("mydev-*")]);
        assert!(!c.is_enabled("mydev-1"), "forward が無ければ relay を起こさない");
    }

    #[test]
    fn same_remote_path_keeps_higher_priority_one() {
        let c = cfg(vec![
            rule("*", vec![ForwardDef::socket("b", "/r/same", "/l/b")]),
            rule("mydev-1", vec![ForwardDef::socket("a", "/r/same", "/l/a")]),
        ]);
        let r = c.resolve("mydev-1").unwrap().unwrap();
        assert_eq!(names(&r), vec!["a"]);
        assert_eq!(r.warnings.len(), 1);
    }

    #[test]
    fn enabled_and_grace_take_first_defined_value() {
        let mut wild = rule("mydev-*", vec![ForwardDef::gpg()]);
        wild.grace_secs = Some(9);
        let exact = Rule::new("mydev-1");
        let c = cfg(vec![wild, exact]);
        // 完全一致のルールは値を持たないので、ワイルドカードの値を使う
        assert_eq!(c.resolve("mydev-1").unwrap().unwrap().grace_secs, 9);
    }

    #[test]
    fn validate_rejects_broken_definitions() {
        let bad_name = cfg(vec![rule("h", vec![ForwardDef::socket("a=b", "/r", "/l")])]);
        assert!(bad_name.validate().is_err());
        let relative = cfg(vec![rule("h", vec![ForwardDef::socket("a", "rel", "/l")])]);
        assert!(relative.validate().is_err());
        let mut missing = ForwardDef::socket("a", "/r", "/l");
        missing.local = None;
        assert!(cfg(vec![rule("h", vec![missing])]).validate().is_err());
        let dup = cfg(vec![Rule::new("h"), Rule::new("h")]);
        assert!(dup.validate().is_err());
        let space = cfg(vec![Rule::new("a b")]);
        assert!(space.validate().is_err());
        // gpg プリセットはパス省略可
        assert!(cfg(vec![rule("h", vec![ForwardDef::gpg()])]).validate().is_ok());
    }

    #[test]
    fn editing_helpers_keep_rules_tidy() {
        let mut c = RelayConfig::default();
        c.upsert_forward("mydev-*", ForwardDef::gpg());
        c.upsert_forward("mydev-*", ForwardDef::socket("ssh", "/r", "/l"));
        c.upsert_forward("mydev-*", ForwardDef::socket("ssh", "/r2", "/l2"));
        assert_eq!(c.rules.len(), 1);
        assert_eq!(c.rules[0].forwards.len(), 2, "同名は置き換え");
        assert!(c.remove_forward("mydev-*", "ssh"));
        assert!(!c.remove_forward("mydev-*", "ssh"));
        assert!(c.remove_rule("mydev-*"));
        assert!(c.rules.is_empty());
    }

    #[test]
    fn legacy_gpg_json_is_converted() {
        let legacy: LegacyConfig = serde_json::from_str(
            r#"{"schema":1,"defaults":{"grace_secs":7},
                "hosts":{"mybox":{"enabled":true},
                         "box2":{"enabled":true,"remote_socket":"/run/user/1000/gnupg/S.gpg-agent"},
                         "off":{"enabled":false}}}"#,
        )
        .unwrap();
        let c = convert_legacy(legacy);
        assert!(c.is_enabled("mybox"));
        assert!(!c.is_enabled("off"));
        assert!(!c.is_enabled("unknown"), "defaults で有効化していなければ他は無効");
        let r = c.resolve("box2").unwrap().unwrap();
        assert_eq!(r.grace_secs, 7);
        assert_eq!(
            r.forwards[0].remote.as_deref(),
            Some("/run/user/1000/gnupg/S.gpg-agent")
        );
        assert_eq!(r.forwards[0].kind, ForwardKind::Gpg);
        c.validate().unwrap();
    }

    #[test]
    fn legacy_defaults_enabled_becomes_catch_all_rule() {
        let legacy: LegacyConfig =
            serde_json::from_str(r#"{"schema":1,"defaults":{"enabled":true}}"#).unwrap();
        let c = convert_legacy(legacy);
        assert!(c.is_enabled("anything"));
    }

    #[test]
    fn roundtrip_through_disk_and_legacy_fallback() {
        let dir = std::env::temp_dir().join(format!("ccc-relaycfg-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("remote-forwards.json");

        assert_eq!(load_from(&path).unwrap(), RelayConfig::default());
        assert_eq!(
            load_legacy_gpg(&dir.join("gpg.json")).unwrap(),
            RelayConfig::default()
        );

        let mut c = RelayConfig::default();
        c.upsert_forward("mydev-*", ForwardDef::gpg());
        save_to(&path, &c).unwrap();
        assert_eq!(load_from(&path).unwrap(), c);
        assert!(!path.with_extension("json.tmp").exists());

        // 壊れた設定は保存しない
        c.upsert_forward("mydev-*", ForwardDef::socket("bad name", "/r", "/l"));
        assert!(save_to(&path, &c).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn minimal_json_is_accepted() {
        let text = r#"{"schema":1,"rules":[{"host":"mydev-*","forwards":[{"name":"gpg","kind":"gpg"}]}]}"#;
        let c: RelayConfig = serde_json::from_str(text).unwrap();
        assert!(c.is_enabled("mydev-1"));
        // 既定値は書き出さない（人が読みやすい JSON を保つ）
        let out = serde_json::to_string(&c).unwrap();
        assert!(!out.contains("enabled"));
        assert!(!out.contains("\"kind\":\"socket\""));
    }

    #[test]
    fn expand_tilde_only_touches_leading_home() {
        std::env::set_var("HOME", "/home/user");
        assert_eq!(expand_tilde("~/.gnupg/S").unwrap(), "/home/user/.gnupg/S");
        assert_eq!(expand_tilde("/abs/~/x").unwrap(), "/abs/~/x");
    }
}

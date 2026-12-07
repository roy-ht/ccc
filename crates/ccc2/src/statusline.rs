//! エージェントの状態（モデル・コンテキスト量・コストなど）を claude の statusLine の仕組みで受け取る。
//!
//! - ccc2 は claude の設定の statusLine を `ccc2 statusline` にする（profile.rs）
//! - claude は状態の JSON を標準入力で渡してくる。`ccc2 statusline` はそれを `CCC2_STATUS_FILE` に書くだけで、
//!   何も表示しない
//! - オーケストレーターがそのファイルを読み、画面に出す

use serde_json::Value;
use std::io::Read;

/// 画面に出す、エージェントの状態。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AgentInfo {
    pub model: Option<String>,
    pub cwd: Option<String>,
    /// `owner/name`
    pub repo: Option<String>,
    /// 作業ディレクトリのブランチ（ccc2 が git で読む）
    pub branch: Option<String>,
    pub context_pct: Option<f64>,
    pub cost_usd: Option<f64>,
    pub duration_ms: Option<u64>,
    pub effort: Option<String>,
    /// 利用上限（5 時間・7 日）の使用率
    pub limit_5h_pct: Option<f64>,
    pub limit_7d_pct: Option<f64>,
    /// claude の会話の ID（`--resume` で続けるため）
    pub session_id: Option<String>,
    /// claude の会話の記録（transcript）の場所。会話の画面に本文を取り込む
    pub transcript_path: Option<String>,
}

impl AgentInfo {
    /// 1 行の要約（例: `Opus 5.5 · コンテキスト 34% · $1.20 · 12 分`）。
    pub fn summary(&self) -> String {
        let mut parts = vec![];
        if let Some(m) = &self.model {
            parts.push(m.clone());
        }
        if let Some(p) = self.context_pct {
            parts.push(format!("コンテキスト {p:.0}%"));
        }
        if let Some(c) = self.cost_usd {
            parts.push(format!("${c:.2}"));
        }
        if let Some(d) = self.duration_ms {
            parts.push(duration(d));
        }
        parts.join(" · ")
    }
}

pub fn duration(ms: u64) -> String {
    let m = ms / 60_000;
    if m >= 60 {
        format!("{} 時間 {} 分", m / 60, m % 60)
    } else if m >= 1 {
        format!("{m} 分")
    } else {
        format!("{} 秒", ms / 1000)
    }
}

pub fn parse(s: &str) -> Option<AgentInfo> {
    let v: Value = serde_json::from_str(s).ok()?;
    let str_at = |path: &[&str]| -> Option<String> {
        let mut x = &v;
        for k in path {
            x = x.get(*k)?;
        }
        x.as_str().map(str::to_string)
    };
    let num_at = |path: &[&str]| -> Option<f64> {
        let mut x = &v;
        for k in path {
            x = x.get(*k)?;
        }
        x.as_f64()
    };
    let repo = match (
        str_at(&["workspace", "repo", "owner"]),
        str_at(&["workspace", "repo", "name"]),
    ) {
        (Some(o), Some(n)) => Some(format!("{o}/{n}")),
        (None, Some(n)) => Some(n),
        _ => None,
    };
    Some(AgentInfo {
        session_id: str_at(&["session_id"]),
        transcript_path: str_at(&["transcript_path"]),
        model: str_at(&["model", "display_name"]).or_else(|| str_at(&["model", "id"])),
        cwd: str_at(&["workspace", "current_dir"]).or_else(|| str_at(&["cwd"])),
        repo,
        branch: None,
        context_pct: num_at(&["context_window", "used_percentage"]),
        cost_usd: num_at(&["cost", "total_cost_usd"]),
        duration_ms: num_at(&["cost", "total_duration_ms"]).map(|d| d as u64),
        effort: str_at(&["effort", "level"]),
        limit_5h_pct: num_at(&["rate_limits", "five_hour", "used_percentage"]),
        limit_7d_pct: num_at(&["rate_limits", "seven_day", "used_percentage"]),
    })
}

/// `ccc2 statusline`: 標準入力の JSON を `CCC2_STATUS_FILE` に書く。画面には何も出さない。
pub fn command() -> i32 {
    let mut s = String::new();
    if std::io::stdin().read_to_string(&mut s).is_err() {
        return 0;
    }
    let Some(path) = std::env::var_os("CCC2_STATUS_FILE").map(std::path::PathBuf::from) else {
        return 0;
    };
    if let Some(d) = path.parent() {
        let _ = ccc2_perm::create_dir_all(d);
    }
    let _ = crate::config::write_atomic(&path, &s);
    0
}

/// 作業ディレクトリのブランチ。
pub fn branch_of(cwd: &str) -> Option<String> {
    let out = ccc2_stack::local_git(std::path::Path::new(cwd))
        .args(["branch", "--show-current"])
        .stderr(std::process::Stdio::null())
        .output()
        .ok()?;
    let b = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (out.status.success() && !b.is_empty()).then_some(b)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_statusline_input() {
        let s = r#"{
          "session_id": "x", "cwd": "/w", "transcript_path": "/c/projects/-w/x.jsonl",
          "model": {"id": "claude-opus-5-5", "display_name": "Opus 5.5"},
          "workspace": {"current_dir": "/w/t", "project_dir": "/w",
                        "repo": {"host": "github.com", "owner": "o", "name": "r"}},
          "context_window": {"used_percentage": 34.4, "context_window_size": 200000},
          "cost": {"total_cost_usd": 1.2, "total_duration_ms": 750000},
          "effort": {"level": "high"},
          "rate_limits": {"five_hour": {"used_percentage": 12, "resets_at": 1}}
        }"#;
        let i = parse(s).unwrap();
        assert_eq!(i.model.as_deref(), Some("Opus 5.5"));
        assert_eq!(i.cwd.as_deref(), Some("/w/t"));
        assert_eq!(i.repo.as_deref(), Some("o/r"));
        assert_eq!(i.limit_5h_pct, Some(12.0));
        assert_eq!(i.transcript_path.as_deref(), Some("/c/projects/-w/x.jsonl"));
        assert_eq!(i.summary(), "Opus 5.5 · コンテキスト 34% · $1.20 · 12 分");
        // 項目が欠けていても読める
        let i = parse(r#"{"model": {"id": "m"}}"#).unwrap();
        assert_eq!(i.summary(), "m");
        assert!(parse("x").is_none());
    }
}

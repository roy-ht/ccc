//! 認証の確認と、認証切れからの立ち直り。
//!
//! - 起動時と定期的に `claude auth status --json` で確かめる（サーバーには問い合わせない、手元の状態だけ）
//! - エージェントの画面に claude の認証エラー（Login expired · Please run /login など）が出たら認証切れとみなす
//! - claude.ai などのログインなら `claude auth login` を端末として動かし（ブラウザが開く）、
//!   終わったら止まっていたエージェントに作業の続きを促す
//! - token や proxy の構成（外部の認証）はログインしても直らないので、人間に知らせるだけにする

use crate::config::{Account, AuthMode, Paths};
use serde_json::Value;
use std::io::Read;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, PartialEq, Default)]
pub enum AuthState {
    /// まだ確かめていない
    #[default]
    Unknown,
    /// ログイン済み（ccc2 がログインを管理する）
    Ok {
        method: String,
        expires_at_ms: Option<i64>,
    },
    /// ログインの要らない構成（token・proxy など）
    External { method: String },
    /// 認証が切れている。`can_login` なら ccc2 のログインで直る
    Expired { reason: String, can_login: bool },
    /// ログインの画面を出している
    LoggingIn,
    /// 確かめられなかった（エージェントの起動は止めない）
    Failed(String),
}

impl AuthState {
    /// 新しいエージェントの起動や、エージェントへの送信を止めるか。
    pub fn blocks(&self) -> bool {
        matches!(self, AuthState::Expired { .. } | AuthState::LoggingIn)
    }

    pub fn label(&self) -> String {
        match self {
            AuthState::Unknown => "Claude 認証: 確認中".into(),
            AuthState::Ok { method, .. } => format!("Claude 認証: {method}"),
            AuthState::External { method } => format!("Claude 認証: 外部（{method}）"),
            AuthState::Expired {
                can_login: true, ..
            } => "Claude 認証: 切れています".into(),
            AuthState::Expired { .. } => "Claude 認証: エラー".into(),
            AuthState::LoggingIn => "Claude 認証: ログイン中".into(),
            AuthState::Failed(_) => "Claude 認証: 確認できません".into(),
        }
    }
}

/// `claude auth status --json` の結果のうち、使うもの。
#[derive(Debug, Clone, PartialEq)]
pub struct Status {
    pub logged_in: bool,
    /// `claude.ai` / `oauth_token` / `api_key` / `api_key_helper` / `third_party` / `none`
    pub method: String,
    pub api_key_source: Option<String>,
    pub expires_at_ms: Option<i64>,
}

pub fn parse_status(s: &str) -> Option<Status> {
    // 前後に余計な出力があっても JSON の部分だけを読む
    let start = s.find('{')?;
    let end = s.rfind('}')?;
    let v: Value = serde_json::from_str(s.get(start..=end)?).ok()?;
    let expires_at_ms = v.get("loginExpiresAt").and_then(Value::as_i64).map(|n| {
        if n < 100_000_000_000 {
            n * 1000 // 秒で来たとき
        } else {
            n
        }
    });
    Some(Status {
        logged_in: v.get("loggedIn")?.as_bool()?,
        method: v
            .get("authMethod")
            .and_then(Value::as_str)
            .unwrap_or("none")
            .to_string(),
        api_key_source: v
            .get("apiKeySource")
            .and_then(Value::as_str)
            .map(str::to_string),
        expires_at_ms,
    })
}

/// ccc2 がログインを管理するアカウントか。
pub fn managed(account: &Account, st: &Status) -> bool {
    match account.auth {
        AuthMode::Login => true,
        AuthMode::External => false,
        AuthMode::Auto => {
            if st.logged_in {
                st.method == "claude.ai"
                    || st.api_key_source.as_deref() == Some("/login managed key")
            } else {
                !account.has_external_credentials()
            }
        }
    }
}

/// 確かめた結果を状態にする。
pub fn state_from(account: &Account, st: &Status) -> AuthState {
    let managed = managed(account, st);
    match (st.logged_in, managed) {
        (true, true) => AuthState::Ok {
            method: st.method.clone(),
            expires_at_ms: st.expires_at_ms,
        },
        (true, false) => AuthState::External {
            method: st.method.clone(),
        },
        (false, true) => AuthState::Expired {
            reason: "ログインしていません".into(),
            can_login: true,
        },
        (false, false) => AuthState::Expired {
            reason: "認証情報がありません（token の secret や設定を確かめてください）".into(),
            can_login: false,
        },
    }
}

/// 認証の確認で Keychain から読む secret（環境変数, secret の名前）。認証に関係する環境変数のものだけ。
pub fn auth_secrets(account: &Account) -> Vec<(&str, &str)> {
    account
        .secrets
        .iter()
        .filter(|(env, _)| crate::config::auth_related_env(env))
        .map(|(e, n)| (e.as_str(), n.as_str()))
        .collect()
}

/// エージェントと同じ環境（設定ディレクトリ・環境変数・認証に関係する secret）で `claude auth status --json` を動かす。
/// 設定は呼ぶ側が配っておく（書き換えの記録はオーケストレーターが行うため）。
pub fn check(account: &Account, paths: &Paths) -> Result<Status, String> {
    let argv = crate::launch::claude_cmd();
    let mut cmd = Command::new(&argv[0]);
    cmd.args(&argv[1..])
        .args(["auth", "status", "--json"])
        .env_clear()
        .envs(ccc2_rt::clean_env())
        .envs(&account.env)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    cmd.env("CLAUDE_CONFIG_DIR", paths.claude_dir());
    cmd.env("PATH", crate::launch::agent_path(account, paths));
    let store = ccc2_secrets::Store::default();
    for (env, name) in auth_secrets(account) {
        match store.get(name) {
            Ok(Some(v)) => {
                cmd.env(env, v);
            }
            Ok(None) => return Err(format!("secret「{name}」が Keychain にありません")),
            Err(e) => return Err(format!("secret「{name}」を読めません: {e}")),
        }
    }
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("claude を起動できません: {e}"))?;
    let started = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if started.elapsed() > Duration::from_secs(20) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err("claude auth status が応答しません".into());
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(50)),
            Err(e) => return Err(e.to_string()),
        }
    }
    let mut out = String::new();
    if let Some(mut so) = child.stdout.take() {
        let _ = so.read_to_string(&mut out);
    }
    parse_status(&out).ok_or_else(|| "claude auth status の結果を読めません".into())
}

/// 画面に出た認証エラー。
#[derive(Debug, Clone, PartialEq)]
pub struct AuthError {
    /// 画面の該当行
    pub line: String,
    /// ログインで直るか（false: token などの外部の認証の問題）
    pub can_login: bool,
}

/// claude が認証エラーのときに出す文言（Claude Code 2.1 系）。
const LOGIN_ERRORS: &[&str] = &[
    "Please run /login",
    "Login expired",
    "OAuth token revoked",
    "OAuth token has expired",
    "Session expired",
    "Not logged in",
    "Authentication required",
    "authentication_error",
];
const EXTERNAL_ERRORS: &[&str] = &[
    "Invalid API key",
    "Invalid auth token",
    "Fix external API key",
    "Fix external auth token",
];

/// エージェントの画面から認証エラーを探す。
///
/// 見るのは「入力欄より上で、最後の入力（`❯ …` / `> …`）より後の数行」だけ。
/// 認証エラーは入力への応答として出るので、作業の出力に同じ文言が含まれていても反応しにくく、
/// 続きを促した後（新しい入力の後）に、古いエラーを拾い直さない。
pub fn find_error(screen: &str) -> Option<AuthError> {
    let lines: Vec<&str> = screen.lines().collect();
    let is_rule = |l: &str| {
        let t = l.trim();
        t.chars().count() >= 20 && t.chars().all(|c| c == '─' || c == '━')
    };
    // 下から 2 本目の罫線（入力欄の上の線）より上がやり取り
    let rules: Vec<usize> = lines
        .iter()
        .enumerate()
        .filter(|(_, l)| is_rule(l))
        .map(|(i, _)| i)
        .collect();
    let end = if rules.len() >= 2 {
        rules[rules.len() - 2]
    } else {
        lines.len()
    };
    let body = &lines[..end];
    let is_input = |l: &str| {
        let t = l.trim_start();
        t.starts_with("❯ ") || t.starts_with("> ")
    };
    let start = body
        .iter()
        .rposition(|l| is_input(l))
        .map(|i| i + 1)
        .unwrap_or(0);
    let tail: Vec<&str> = body[start..]
        .iter()
        .rev()
        .map(|l| l.trim())
        .filter(|l| !l.is_empty())
        // 「✻ Brewed for 17s」のような経過時間の行は飛ばす
        .filter(|l| !l.starts_with('✻') && !l.starts_with('✳'))
        .take(4)
        .collect();
    for l in tail {
        if EXTERNAL_ERRORS.iter().any(|p| l.contains(p)) {
            return Some(AuthError {
                line: l.to_string(),
                can_login: false,
            });
        }
        if LOGIN_ERRORS.iter().any(|p| l.contains(p)) {
            return Some(AuthError {
                line: l.to_string(),
                can_login: true,
            });
        }
    }
    None
}

/// 認証をやり直したあと、止まっていたエージェントに送る言葉。
pub const RESUME: &str = "[ccc] 認証をやり直しました。認証エラーで止まっていた作業を、中断したところから続けてください。";

#[cfg(test)]
mod tests {
    use super::*;

    fn account(auth: AuthMode) -> Account {
        let mut a = Account::new("t", 0);
        a.auth = auth;
        a
    }

    #[test]
    fn auth_check_reads_only_auth_related_secrets() {
        let mut a = account(AuthMode::Auto);
        for (env, name) in [
            ("CLAUDE_CODE_OAUTH_TOKEN", "claude-token"),
            ("ANTHROPIC_API_KEY", "api-key"),
            ("AWS_BEARER_TOKEN_BEDROCK", "bedrock"),
            ("GITHUB_TOKEN", "gh"),
            ("NPM_TOKEN", "npm"),
        ] {
            a.secrets.insert(env.into(), name.into());
        }
        let mut got: Vec<&str> = auth_secrets(&a).into_iter().map(|(_, n)| n).collect();
        got.sort();
        assert_eq!(got, ["api-key", "bedrock", "claude-token"]);
    }

    #[test]
    fn parses_status_json() {
        let s = r#"{"loggedIn": true, "authMethod": "claude.ai", "apiProvider": "firstParty",
                    "loginExpiresAt": 1893456000000, "email": "x"}"#;
        let st = parse_status(s).unwrap();
        assert!(st.logged_in);
        assert_eq!(st.method, "claude.ai");
        assert_eq!(st.expires_at_ms, Some(1893456000000));
        let st = parse_status(r#"{"loggedIn": false, "authMethod": "none"}"#).unwrap();
        assert!(!st.logged_in);
        assert!(parse_status("not json").is_none());
    }

    #[test]
    fn decides_who_manages_login() {
        let st = |logged_in, method: &str| Status {
            logged_in,
            method: method.into(),
            api_key_source: None,
            expires_at_ms: None,
        };
        let auto = account(AuthMode::Auto);
        assert!(matches!(
            state_from(&auto, &st(true, "claude.ai")),
            AuthState::Ok { .. }
        ));
        assert!(matches!(
            state_from(&auto, &st(true, "oauth_token")),
            AuthState::External { .. }
        ));
        assert!(matches!(
            state_from(&auto, &st(false, "none")),
            AuthState::Expired {
                can_login: true,
                ..
            }
        ));
        // token を secret で渡しているのに未ログイン → ログインでは直らない
        let mut ext = account(AuthMode::Auto);
        ext.secrets
            .insert("ANTHROPIC_AUTH_TOKEN".into(), "kiban".into());
        assert!(matches!(
            state_from(&ext, &st(false, "none")),
            AuthState::Expired {
                can_login: false,
                ..
            }
        ));
        let forced = account(AuthMode::External);
        assert!(matches!(
            state_from(&forced, &st(false, "none")),
            AuthState::Expired {
                can_login: false,
                ..
            }
        ));
    }

    const RULE: &str = "────────────────────────────────────────";

    #[test]
    fn finds_auth_error_just_above_the_prompt() {
        let screen = format!(
            "⏺ 調べます\n\n❯ 続けて\n  ⎿  Login expired · Please run /login\n\n{RULE}\n❯ \n{RULE}\n  [Opus] status\n"
        );
        let e = find_error(&screen).unwrap();
        assert!(e.can_login);
        assert!(e.line.contains("Login expired"));

        let screen = format!(
            "❯ hi\n  ⎿  Invalid auth token · Fix external auth token\n{RULE}\n❯ \n{RULE}\n"
        );
        assert!(!find_error(&screen).unwrap().can_login);
    }

    #[test]
    fn ignores_old_or_quoted_errors() {
        // 再開後に新しい出力が続いていれば拾わない
        let screen = format!(
            "  ⎿  Login expired · Please run /login\n❯ [ccc] 認証をやり直しました\n⏺ 続けます\n  a\n  b\n  c\n{RULE}\n❯ \n{RULE}\n"
        );
        assert!(find_error(&screen).is_none());
        // 続きを促して、返事が 1 行だけでも拾わない
        let screen = format!(
            "❯ 進めて\n  ⎿  Login expired · Please run /login\n❯ [ccc] 認証をやり直しました\n⏺ 了解しました。\n{RULE}\n❯ \n{RULE}\n"
        );
        assert!(find_error(&screen).is_none());
        // 入力欄の中の文字は見ない
        let screen = format!("⏺ done\n{RULE}\n❯ Please run /login って何？\n{RULE}\n");
        assert!(find_error(&screen).is_none());
        assert!(find_error("").is_none());
    }
}

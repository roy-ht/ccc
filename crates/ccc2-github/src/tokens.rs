//! 取ったトークンをメモリにだけ覚える（3.3 章）。ディスク・Task Board には書かない。
//! 取り方ごとの状態（使える・再ログインが要る・失敗）は値を含めないので、画面・Task Board に出してよい。

use crate::secret::{Token, TokenKind};
use crate::source::{Ctx, GhtknIssue, SourceDef, SourceError, fetch};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::Mutex;

/// 期限が分かるとき、残りがこれを切ったら取り直す。
const REFRESH_BEFORE_MS: i64 = 10 * 60 * 1000;

/// 取り方の状態（値は含めない）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum SourceState {
    /// まだ取っていない
    #[default]
    Unknown,
    /// 取れた（種類と、分かれば期限）
    Ok {
        kind: String,
        expires_at: Option<i64>,
        at: i64,
    },
    /// 再ログインが要る（401 が続いた・ログインしていない）。人間が「トークンを取り直す」を押すまで使わない
    NeedsLogin { message: String, at: i64 },
    /// 取り直しても、トークンの取り消し・組織の SSO（SAML）の 403 が続いた。ログインし直す
    /// （ghtkn なら revoke → auth）か、人間が「トークンを取り直す」を押すまで使わない。
    /// `sso_url` は `X-GitHub-SSO` の見出しにあった組織の SSO の認可の URL
    Revoked {
        message: String,
        sso_url: Option<String>,
        at: i64,
    },
    /// ghtkn の agent の状態のせいで取れない（agent の支えで直せる）
    Ghtkn {
        issue: String,
        message: String,
        at: i64,
    },
    /// 取れなかった（コマンドが無い・失敗）
    Failed { message: String, at: i64 },
}

impl SourceState {
    pub fn is_ok(&self) -> bool {
        matches!(self, SourceState::Ok { .. })
    }

    /// 画面・道具に出す短い文。
    pub fn label(&self) -> String {
        match self {
            SourceState::Unknown => "まだ使っていません".into(),
            SourceState::Ok { kind, .. } => format!("使えます（{kind}）"),
            SourceState::NeedsLogin { message, .. } => format!("再ログインが要ります（{message}）"),
            SourceState::Revoked { message, .. } => message.clone(),
            SourceState::Ghtkn { message, .. } => message.clone(),
            SourceState::Failed { message, .. } => format!("トークンを取れません（{message}）"),
        }
    }

    /// 知らせを 1 度だけ出すための、状態の種類の印。
    pub fn class(&self) -> String {
        match self {
            SourceState::Unknown => "unknown".into(),
            SourceState::Ok { .. } => "ok".into(),
            SourceState::NeedsLogin { .. } => "login".into(),
            SourceState::Revoked { .. } => "revoked".into(),
            SourceState::Ghtkn { issue, .. } => format!("ghtkn:{issue}"),
            SourceState::Failed { .. } => "failed".into(),
        }
    }
}

pub fn issue_name(i: &GhtknIssue) -> &'static str {
    match i {
        GhtknIssue::NotRunning => "not_running",
        GhtknIssue::Locked => "locked",
        GhtknIssue::NeedsAuth => "needs_auth",
        GhtknIssue::Obsolete => "obsolete",
    }
}

struct Entry {
    token: Token,
    /// 取り直す時刻（ミリ秒）
    until: i64,
}

/// 取り方の名前ごとのトークンと状態。
#[derive(Default)]
pub struct Tokens {
    entries: Mutex<HashMap<String, Entry>>,
    states: Mutex<HashMap<String, SourceState>>,
    /// 取り方が出した警告（ghtkn の refresh の失敗など）。取り出したら消える
    warnings: Mutex<Vec<(String, String)>>,
}

impl Tokens {
    pub fn new() -> Tokens {
        Tokens::default()
    }

    /// トークンを返す（覚えていればそれ、無ければ取る）。再ログインが要る取り方は、人間が
    /// やり直すまで取りに行かない。
    pub fn get(&self, name: &str, def: &SourceDef, ctx: &Ctx) -> Result<Token, SourceError> {
        match self.states.lock().unwrap().get(name) {
            Some(
                SourceState::NeedsLogin { message, .. } | SourceState::Revoked { message, .. },
            ) => {
                return Err(SourceError::NeedsLogin(message.clone()));
            }
            _ => {}
        }
        let now = ctx.now_ms;
        if let Some(e) = self.entries.lock().unwrap().get(name)
            && now < e.until
        {
            return Ok(e.token.duplicate());
        }
        match fetch(def, ctx) {
            Ok(f) => {
                let until = match f.token.expires_at {
                    Some(exp) => (exp - REFRESH_BEFORE_MS).max(now + 60_000).min(exp),
                    None => now + def.cache_for().as_millis() as i64,
                };
                self.set_state(
                    name,
                    SourceState::Ok {
                        kind: f.token.kind.label().into(),
                        expires_at: f.token.expires_at,
                        at: now,
                    },
                );
                if let Some(w) = f.warning {
                    self.warnings.lock().unwrap().push((name.to_string(), w));
                }
                let t = f.token.duplicate();
                self.entries.lock().unwrap().insert(
                    name.to_string(),
                    Entry {
                        token: f.token,
                        until,
                    },
                );
                Ok(t)
            }
            Err(err) => {
                self.entries.lock().unwrap().remove(name);
                let st = match &err {
                    SourceError::NeedsLogin(m) => SourceState::NeedsLogin {
                        message: m.clone(),
                        at: now,
                    },
                    SourceError::Ghtkn(i, _) => SourceState::Ghtkn {
                        issue: issue_name(i).into(),
                        message: err.to_string(),
                        at: now,
                    },
                    _ => SourceState::Failed {
                        message: err.to_string(),
                        at: now,
                    },
                };
                self.set_state(name, st);
                Err(err)
            }
        }
    }

    /// 覚えたトークンを捨てる（401 を受けたとき。次は取り直す）。
    pub fn invalidate(&self, name: &str) {
        self.entries.lock().unwrap().remove(name);
    }

    /// 取り直しても 401 だった: 再ログインが要る印を付ける（人間がやり直すまで使わない）。
    pub fn mark_needs_login(&self, name: &str, message: &str, now: i64) {
        self.invalidate(name);
        self.set_state(
            name,
            SourceState::NeedsLogin {
                message: message.into(),
                at: now,
            },
        );
    }

    /// 取り直しても SAML の取り消しの 403 が続いた: 取り消された印を付ける（ログインし直すまで使わない）。
    pub fn mark_revoked(&self, name: &str, sso_url: Option<&str>, now: i64) {
        self.invalidate(name);
        self.set_state(
            name,
            SourceState::Revoked {
                message: "トークンが取り消されたか、組織の SSO（SAML）の認可が済んでいません（取り直しても 403）"
                    .into(),
                sso_url: sso_url.map(str::to_string),
                at: now,
            },
        );
    }

    /// 人間が「トークンを取り直す」を押した: 印を消して、次に要るときに取り直す。
    pub fn reset(&self, name: &str) {
        self.invalidate(name);
        self.states.lock().unwrap().remove(name);
    }

    /// 応答の見出しで分かった期限を覚える（`GitHub-Authentication-Token-Expiration`）。
    pub fn learn_expiry(&self, name: &str, exp_ms: i64) {
        if let Some(e) = self.entries.lock().unwrap().get_mut(name) {
            e.token.expires_at = Some(exp_ms);
            e.until = e.until.min(exp_ms - REFRESH_BEFORE_MS);
        }
        if let Some(SourceState::Ok { expires_at, .. }) = self.states.lock().unwrap().get_mut(name)
        {
            *expires_at = Some(exp_ms);
        }
    }

    pub fn state(&self, name: &str) -> SourceState {
        self.states
            .lock()
            .unwrap()
            .get(name)
            .cloned()
            .unwrap_or_default()
    }

    pub fn set_state(&self, name: &str, st: SourceState) {
        self.states.lock().unwrap().insert(name.to_string(), st);
    }

    /// 取り方が出した警告を取り出す（取り方の名前, 文）。
    pub fn take_warnings(&self) -> Vec<(String, String)> {
        std::mem::take(&mut *self.warnings.lock().unwrap())
    }

    /// 覚えているトークンの種類（ETag の鍵に使う）。
    pub fn kind(&self, name: &str) -> Option<TokenKind> {
        self.entries.lock().unwrap().get(name).map(|e| e.token.kind)
    }
}

//! GitHub の PR 連携（specs/ccc2/github-pr-review.md）。
//!
//! - `source`: トークンの取り方（gh・ghtkn・command・git_credential・keychain・env・app_installation）
//! - `tokens`: 取ったトークンをメモリにだけ覚える（期限・取り直し・取り方ごとの状態）
//! - `api`: REST・GraphQL の読み書き（ETag の条件付きの読み・401 の取り直し・rate limit）
//! - `ghtkn`: ghtkn の agent の確かめ・起動・unlock（pty）・device flow
//! - `push`: その場限りの資格情報で git push する
//! - `assets`: PR の本文・返信に埋める画像を上げる（既定は隠れた ref `refs/ccc/assets/<コミット>`）
//!
//! 決まり（3.5 章）: トークンは `Token` の中にだけ持ち、Debug・Display・エラーの文に出さない。
//! 外のプロセスの標準エラーを残すときは `redact` で伏せる。通信は `http::Transport` を通す
//! （ccc2 本体が HTTPS の実装を渡す。試験では録画した応答を返す）。

pub mod api;
pub mod assets;
pub mod ghtkn;
pub mod http;
pub mod push;
pub mod remote;
pub mod secret;
pub mod source;
pub mod tokens;

pub use api::{Api, ApiError, Etags, IssueComment, PrInfo, Review, Thread, ThreadComment};
pub use http::{Method, Request, Response, Transport};
pub use remote::Repo;
pub use secret::{Token, TokenKind, redact};
pub use source::{Exec, Output, SecretReader, SourceDef, SourceError};
pub use tokens::{SourceState, Tokens};

/// 今の時刻（Unix エポックからのミリ秒）。
pub fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests;

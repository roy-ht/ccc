//! claude と API の間に挟む中継（specs/ccc2/chat.md 2 章）。
//!
//! - `cert`: 起動ごとに作る使い捨ての証明書（秘密鍵はメモリだけ）
//! - `proxy`: TLS で待ち受けて上流へ流し、応答の SSE を写し取る
//! - `sse`: 応答から文章とトークン数だけを読み取る
//! - `hub`: 読み取った文章を ccc2 の画面へ配る（unix socket）
//! - `webhook`: 状態の通知を Slack の Incoming Webhook へ送る（中継とは別。GUI のプロセスが使う）
//! - `fetch`: HTTPS の要求を 1 回送る（GitHub の API 用。GUI のプロセスが使う）
//! - `tool`: 道具の呼び出しの入力から、人間に答えてもらうときに出す中身だけを取り出す
//!
//! `ccc2 exec --relay …` が claude の親プロセスとしてこれを動かす。中継は claude と同じだけ生き、
//! claude が終われば一緒に終わる。中継が壊れたら claude も止める。

pub mod cert;
pub mod fetch;
pub mod hub;
pub mod proxy;
pub mod sse;
pub mod tool;
pub mod webhook;

pub use hub::{Event, Hub, socket_path};
pub use proxy::{
    Relay, Roots, SYSTEM_CERT_FILE, Sink, UNTRUSTED_UPSTREAM, Upstream, count_certs,
    parse_custom_headers, start, system_root_files, tls_config,
};
pub use sse::Delta;
pub use tool::{Choice, Question, ToolDetail};

/// `n` バイトの乱数を 16 進の文字列にする。
pub fn random_hex(n: usize) -> Result<String, &'static str> {
    use ring::rand::SecureRandom;
    let mut b = vec![0u8; n];
    ring::rand::SystemRandom::new()
        .fill(&mut b)
        .map_err(|_| "乱数を作れません")?;
    let s = b.iter().map(|x| format!("{x:02x}")).collect();
    cert::wipe(&mut b);
    Ok(s)
}

#[cfg(test)]
mod tests;

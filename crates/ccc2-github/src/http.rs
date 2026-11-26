//! 通信の口。HTTPS の実装は ccc2 本体（ccc2-relay の hyper ＋ rustls）が渡し、ここは中身を持たない。
//! 試験では `Recorded`（録画した応答を返す）を使う。

use std::collections::VecDeque;
use std::sync::Mutex;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Method {
    Get,
    Post,
    Patch,
}

impl Method {
    pub fn as_str(self) -> &'static str {
        match self {
            Method::Get => "GET",
            Method::Post => "POST",
            Method::Patch => "PATCH",
        }
    }
}

/// 要求。`headers` に Authorization が入るので、Debug では見出しの名前だけを出す。
#[derive(Clone)]
pub struct Request {
    pub method: Method,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: Option<String>,
}

impl std::fmt::Debug for Request {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let names: Vec<&str> = self.headers.iter().map(|(k, _)| k.as_str()).collect();
        f.debug_struct("Request")
            .field("method", &self.method)
            .field("url", &self.url)
            .field("headers", &names)
            .finish_non_exhaustive()
    }
}

impl Request {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
}

#[derive(Debug, Clone, Default)]
pub struct Response {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Response {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }

    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }

    /// 試験用: JSON の本文と見出しで作る。
    pub fn json(status: u16, body: &str, headers: &[(&str, &str)]) -> Response {
        Response {
            status,
            headers: headers
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
            body: body.as_bytes().to_vec(),
        }
    }
}

/// 通信の失敗（つながらない・時間切れなど。応答があれば Response で返す）。
pub type TransportError = String;

/// 要求を送って応答を待つ（呼んだスレッドで待つ）。
pub trait Transport: Send + Sync {
    fn send(&self, req: &Request) -> Result<Response, TransportError>;
}

/// 録画した応答を返す通信（試験用）。`(method, URL)` が合う最初の応答を返す（URL は完全に一致か、
/// 末尾の `*` までの頭が一致）。
/// 送られた要求は `sent` に残る（Authorization の値は残さず、付いていたかだけを残す）。
#[derive(Default)]
pub struct Recorded {
    pub replies: Mutex<VecDeque<(Method, String, Response)>>,
    pub sent: Mutex<Vec<Sent>>,
    /// 合う応答が無いときに返すもの（None ならエラー）
    pub fallback: Option<Response>,
}

#[derive(Debug, Clone)]
pub struct Sent {
    pub method: Method,
    pub url: String,
    pub authorized: bool,
    pub if_none_match: Option<String>,
    pub body: Option<String>,
}

impl Recorded {
    pub fn new() -> Recorded {
        Recorded::default()
    }

    /// 応答を足す（同じ URL に何度も来るなら、来る回数だけ足す）。
    pub fn reply(&self, method: Method, url_prefix: &str, res: Response) -> &Recorded {
        self.replies
            .lock()
            .unwrap()
            .push_back((method, url_prefix.to_string(), res));
        self
    }

    pub fn sent(&self) -> Vec<Sent> {
        self.sent.lock().unwrap().clone()
    }

    /// 書く要求（GET 以外）の数。
    pub fn writes(&self) -> usize {
        self.sent()
            .iter()
            .filter(|s| s.method != Method::Get && !s.url.ends_with("/graphql"))
            .count()
            + self
                .sent()
                .iter()
                .filter(|s| {
                    s.url.ends_with("/graphql")
                        && s.body.as_deref().is_some_and(|b| b.contains("mutation"))
                })
                .count()
    }
}

impl Transport for Recorded {
    fn send(&self, req: &Request) -> Result<Response, TransportError> {
        self.sent.lock().unwrap().push(Sent {
            method: req.method,
            url: req.url.clone(),
            authorized: req.header("authorization").is_some(),
            if_none_match: req.header("if-none-match").map(str::to_string),
            body: req.body.clone(),
        });
        let mut q = self.replies.lock().unwrap();
        if let Some(i) = q
            .iter()
            .position(|(m, u, _)| {
                *m == req.method
                    && match u.strip_suffix('*') {
                        Some(head) => req.url.starts_with(head),
                        None => req.url == *u,
                    }
            })
        {
            return Ok(q.remove(i).unwrap().2);
        }
        self.fallback
            .clone()
            .ok_or_else(|| format!("録画に無い要求です: {} {}", req.method.as_str(), req.url))
    }
}

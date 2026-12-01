//! MCP の認可（OAuth 2.1。設計 8.3）。gateway が client になる。
//!
//! 流れ: 先の 401（`WWW-Authenticate` の `resource_metadata`）→ 保護されたリソースの情報（RFC 9728）→
//! 認可サーバーの情報（RFC 8414 / OpenID の discovery）→ 動的な client の登録（RFC 7591）→
//! PKCE（S256）つきの認可のコード → トークン → refresh。
//!
//! - 戻り先は gateway の `http://127.0.0.1:<ポート>/oauth/callback`（`state` で見分ける）
//! - `resource`（RFC 8707）に先の MCP の URL を付ける
//! - トークン・コード・verifier はエラーの文・記録に出さない

use crate::tokens::Client;
use crate::upstream::{UpError, Upstream};
use base64::Engine;
use bytes::Bytes;
use http::{HeaderMap, HeaderValue, Method, header};
use serde_json::Value;

/// 認可の情報を読む上限（バイト）。
const LIMIT: usize = 1024 * 1024;

/// 見つけた認可サーバー。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Discovered {
    pub issuer: String,
    pub authorization_endpoint: String,
    pub token_endpoint: String,
    pub registration_endpoint: Option<String>,
    /// 求める scope（`WWW-Authenticate` か保護されたリソースの情報から）
    pub scope: Option<String>,
}

/// 得たトークン（値は Debug に出さない）。
#[derive(Clone, PartialEq, Eq)]
pub struct TokenSet {
    pub access_token: String,
    pub refresh_token: Option<String>,
    /// 秒
    pub expires_in: Option<i64>,
    pub scope: Option<String>,
}

impl std::fmt::Debug for TokenSet {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TokenSet")
            .field("expires_in", &self.expires_in)
            .finish_non_exhaustive()
    }
}

/// 認可の失敗（理由は定型文。値は入れない）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OAuthError {
    /// 認可サーバーが断った（invalid_grant など）→ 人間の同意が要る
    Rejected(String),
    /// つながらない・形が違う → 間を空けて試し直す
    Unavailable(String),
}

impl std::fmt::Display for OAuthError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            OAuthError::Rejected(s) | OAuthError::Unavailable(s) => f.write_str(s),
        }
    }
}

fn unavailable(what: &str, e: UpError) -> OAuthError {
    OAuthError::Unavailable(format!("{what}: {e}"))
}

/// `WWW-Authenticate: Bearer resource_metadata="…", scope="…"` から値を取る。
pub fn www_auth_param(h: &str, name: &str) -> Option<String> {
    let lower = h.to_ascii_lowercase();
    let mut from = 0;
    while let Some(i) = lower[from..].find(name) {
        let at = from + i;
        let before_ok = at == 0 || matches!(lower.as_bytes()[at - 1], b' ' | b',' | b'\t');
        let rest = &h[at + name.len()..];
        let rest_t = rest.trim_start();
        if before_ok && let Some(v) = rest_t.strip_prefix('=') {
            let v = v.trim_start();
            if let Some(q) = v.strip_prefix('"') {
                return q.find('"').map(|e| q[..e].to_string());
            }
            let end = v.find([',', ' ']).unwrap_or(v.len());
            return Some(v[..end].to_string());
        }
        from = at + name.len();
    }
    None
}

fn accept_json() -> HeaderMap {
    let mut h = HeaderMap::new();
    h.insert(header::ACCEPT, HeaderValue::from_static("application/json"));
    h
}

async fn get_json(up: &Upstream, url: &str) -> Option<Value> {
    let r = up
        .fetch(Method::GET, url, accept_json(), Bytes::new(), LIMIT)
        .await
        .ok()?;
    if !r.status.is_success() {
        return None;
    }
    serde_json::from_slice(&r.body).ok()
}

/// `.well-known` の場所を作る（パスがあれば後ろに付ける。RFC 8414 3.1・RFC 9728 3.1）。
fn well_known(base: &url::Url, name: &str) -> Vec<String> {
    let origin = base.origin().ascii_serialization();
    let path = base.path().trim_end_matches('/');
    let mut v = vec![];
    if !path.is_empty() {
        v.push(format!("{origin}/.well-known/{name}{path}"));
    }
    v.push(format!("{origin}/.well-known/{name}"));
    v
}

/// 認可サーバーを探す。
pub async fn discover(
    up: &Upstream,
    mcp_url: &str,
    www_authenticate: Option<&str>,
) -> Result<Discovered, OAuthError> {
    let base = url::Url::parse(mcp_url)
        .map_err(|_| OAuthError::Unavailable("先の URL を読めません".into()))?;
    let mut scope = www_authenticate.and_then(|h| www_auth_param(h, "scope"));
    // 1. 保護されたリソースの情報（見出しに場所があればそれ、無ければ .well-known）
    let mut prm = None;
    let mut candidates = vec![];
    if let Some(u) = www_authenticate.and_then(|h| www_auth_param(h, "resource_metadata")) {
        candidates.push(u);
    }
    candidates.extend(well_known(&base, "oauth-protected-resource"));
    for c in candidates {
        if crate::upstream::check_url(&c).is_err() {
            continue;
        }
        if let Some(v) = get_json(up, &c).await {
            prm = Some(v);
            break;
        }
    }
    let issuer = prm
        .as_ref()
        .and_then(|v| v["authorization_servers"][0].as_str())
        .map(str::to_string)
        .unwrap_or_else(|| base.origin().ascii_serialization());
    if scope.is_none() {
        scope = prm
            .as_ref()
            .and_then(|v| v["scopes_supported"].as_array())
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join(" ")
            })
            .filter(|s| !s.is_empty());
    }
    let iss = url::Url::parse(&issuer)
        .map_err(|_| OAuthError::Unavailable("認可サーバーの URL を読めません".into()))?;
    if crate::upstream::check_url(&issuer).is_err() {
        return Err(OAuthError::Unavailable(
            "認可サーバーの URL が https ではありません".into(),
        ));
    }
    // 2. 認可サーバーの情報
    let mut meta = None;
    let mut urls = well_known(&iss, "oauth-authorization-server");
    urls.extend(well_known(&iss, "openid-configuration"));
    for u in urls {
        if let Some(v) = get_json(up, &u).await
            && v["authorization_endpoint"].is_string()
            && v["token_endpoint"].is_string()
        {
            meta = Some(v);
            break;
        }
    }
    let origin = iss.origin().ascii_serialization();
    let d = match meta {
        Some(m) => Discovered {
            issuer: m["issuer"].as_str().unwrap_or(&issuer).to_string(),
            authorization_endpoint: m["authorization_endpoint"].as_str().unwrap().to_string(),
            token_endpoint: m["token_endpoint"].as_str().unwrap().to_string(),
            registration_endpoint: m["registration_endpoint"].as_str().map(str::to_string),
            scope,
        },
        // 情報が無い認可サーバー（MCP 2025-03-26 の既定の場所）
        None => Discovered {
            issuer: issuer.clone(),
            authorization_endpoint: format!("{origin}/authorize"),
            token_endpoint: format!("{origin}/token"),
            registration_endpoint: Some(format!("{origin}/register")),
            scope,
        },
    };
    for u in [&d.authorization_endpoint, &d.token_endpoint] {
        crate::upstream::check_url(u).map_err(|_| {
            OAuthError::Unavailable("認可サーバーの口が https ではありません".into())
        })?;
    }
    Ok(d)
}

fn b64url(b: &[u8]) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(b)
}

/// 乱数の文字列（URL に使える）。
pub fn random_token(n: usize) -> String {
    use ring::rand::SecureRandom;
    let mut b = vec![0u8; n];
    let _ = ring::rand::SystemRandom::new().fill(&mut b);
    b64url(&b)
}

/// PKCE の verifier と challenge（S256）。
pub fn pkce() -> (String, String) {
    let verifier = random_token(32);
    let challenge =
        b64url(ring::digest::digest(&ring::digest::SHA256, verifier.as_bytes()).as_ref());
    (verifier, challenge)
}

/// 動的に client を登録する。
pub async fn register(
    up: &Upstream,
    d: &Discovered,
    redirect_uri: &str,
) -> Result<Client, OAuthError> {
    let Some(ep) = &d.registration_endpoint else {
        return Err(OAuthError::Rejected(
            "認可サーバーが client の登録を受け付けていません（未対応）".into(),
        ));
    };
    let body = serde_json::json!({
        "client_name": "ccc2 gateway",
        "redirect_uris": [redirect_uri],
        "grant_types": ["authorization_code", "refresh_token"],
        "response_types": ["code"],
        "token_endpoint_auth_method": "none",
    });
    let mut h = accept_json();
    h.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    let r = up
        .fetch(Method::POST, ep, h, Bytes::from(body.to_string()), LIMIT)
        .await
        .map_err(|e| unavailable("client の登録", e))?;
    if !r.status.is_success() {
        return Err(OAuthError::Rejected(format!(
            "client の登録を断られました（{}）",
            r.status.as_u16()
        )));
    }
    let v: Value = serde_json::from_slice(&r.body)
        .map_err(|_| OAuthError::Unavailable("client の登録の応答を読めません".into()))?;
    let id = v["client_id"].as_str().ok_or_else(|| {
        OAuthError::Unavailable("client の登録の応答に client_id がありません".into())
    })?;
    Ok(Client {
        client_id: id.to_string(),
        client_secret: v["client_secret"].as_str().map(str::to_string),
        redirect_uri: redirect_uri.to_string(),
    })
}

/// 人間がブラウザで開く認可の URL（値の秘密は含まない。state と challenge だけ）。
pub fn authorize_url(
    d: &Discovered,
    client: &Client,
    challenge: &str,
    state: &str,
    resource: &str,
) -> String {
    let mut u = match url::Url::parse(&d.authorization_endpoint) {
        Ok(u) => u,
        Err(_) => return d.authorization_endpoint.clone(),
    };
    {
        let mut q = u.query_pairs_mut();
        q.append_pair("response_type", "code")
            .append_pair("client_id", &client.client_id)
            .append_pair("redirect_uri", &client.redirect_uri)
            .append_pair("code_challenge", challenge)
            .append_pair("code_challenge_method", "S256")
            .append_pair("state", state)
            .append_pair("resource", resource);
        if let Some(s) = &d.scope {
            q.append_pair("scope", s);
        }
    }
    u.to_string()
}

async fn token_request(
    up: &Upstream,
    token_endpoint: &str,
    form: Vec<(&str, &str)>,
) -> Result<TokenSet, OAuthError> {
    let body = url::form_urlencoded::Serializer::new(String::new())
        .extend_pairs(form)
        .finish();
    let mut h = accept_json();
    h.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/x-www-form-urlencoded"),
    );
    let r = up
        .fetch(Method::POST, token_endpoint, h, Bytes::from(body), LIMIT)
        .await
        .map_err(|e| unavailable("トークンの口", e))?;
    let v: Value = serde_json::from_slice(&r.body).unwrap_or(Value::Null);
    if !r.status.is_success() {
        // 4xx の invalid_grant などは人間の同意が要る。5xx は間を空けて試し直す
        let code = v["error"]
            .as_str()
            .unwrap_or("")
            .chars()
            .take(40)
            .collect::<String>();
        let msg = format!(
            "認可サーバーが断りました（{}{}）",
            r.status.as_u16(),
            if code.is_empty() {
                String::new()
            } else {
                format!(" {code}")
            }
        );
        return Err(if r.status.is_client_error() {
            OAuthError::Rejected(msg)
        } else {
            OAuthError::Unavailable(msg)
        });
    }
    let access = v["access_token"]
        .as_str()
        .ok_or_else(|| OAuthError::Unavailable("トークンの応答を読めません".into()))?;
    Ok(TokenSet {
        access_token: access.to_string(),
        refresh_token: v["refresh_token"].as_str().map(str::to_string),
        expires_in: v["expires_in"].as_i64(),
        scope: v["scope"].as_str().map(str::to_string),
    })
}

/// 認可のコードをトークンに替える。
pub async fn exchange(
    up: &Upstream,
    token_endpoint: &str,
    client: &Client,
    code: &str,
    verifier: &str,
    resource: &str,
) -> Result<TokenSet, OAuthError> {
    let mut form = vec![
        ("grant_type", "authorization_code"),
        ("code", code),
        ("redirect_uri", client.redirect_uri.as_str()),
        ("client_id", client.client_id.as_str()),
        ("code_verifier", verifier),
        ("resource", resource),
    ];
    if let Some(s) = &client.client_secret {
        form.push(("client_secret", s.as_str()));
    }
    token_request(up, token_endpoint, form).await
}

/// refresh token で取り直す。
pub async fn refresh(
    up: &Upstream,
    token_endpoint: &str,
    client: &Client,
    refresh_token: &str,
    resource: &str,
) -> Result<TokenSet, OAuthError> {
    let mut form = vec![
        ("grant_type", "refresh_token"),
        ("refresh_token", refresh_token),
        ("client_id", client.client_id.as_str()),
        ("resource", resource),
    ];
    if let Some(s) = &client.client_secret {
        form.push(("client_secret", s.as_str()));
    }
    token_request(up, token_endpoint, form).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn www_authenticate_params() {
        let h = r#"Bearer error="invalid_token", resource_metadata="https://mcp.example.invalid/.well-known/oauth-protected-resource", scope="read write""#;
        assert_eq!(
            www_auth_param(h, "resource_metadata").as_deref(),
            Some("https://mcp.example.invalid/.well-known/oauth-protected-resource")
        );
        assert_eq!(www_auth_param(h, "scope").as_deref(), Some("read write"));
        assert_eq!(www_auth_param("Bearer", "scope"), None);
        assert_eq!(
            www_auth_param("Bearer realm=x, scope=a", "scope").as_deref(),
            Some("a")
        );
    }

    #[test]
    fn pkce_is_s256_of_the_verifier() {
        let (v, c) = pkce();
        assert!(v.len() >= 43);
        let want = b64url(ring::digest::digest(&ring::digest::SHA256, v.as_bytes()).as_ref());
        assert_eq!(c, want);
        assert_ne!(pkce().0, v);
    }

    #[test]
    fn well_known_inserts_the_path() {
        let u = url::Url::parse("https://as.example.invalid/tenant1").unwrap();
        assert_eq!(
            well_known(&u, "oauth-authorization-server"),
            vec![
                "https://as.example.invalid/.well-known/oauth-authorization-server/tenant1",
                "https://as.example.invalid/.well-known/oauth-authorization-server"
            ]
        );
    }

    #[test]
    fn authorize_url_has_pkce_state_and_resource() {
        let d = Discovered {
            authorization_endpoint: "https://as.example.invalid/authorize".into(),
            scope: Some("read".into()),
            ..Default::default()
        };
        let c = Client {
            client_id: "cid".into(),
            client_secret: None,
            redirect_uri: "http://127.0.0.1:9/oauth/callback".into(),
        };
        let u = authorize_url(&d, &c, "CH", "ST", "https://mcp.example.invalid/mcp");
        let p: std::collections::HashMap<_, _> = url::Url::parse(&u)
            .unwrap()
            .query_pairs()
            .into_owned()
            .collect();
        assert_eq!(p["code_challenge_method"], "S256");
        assert_eq!(p["code_challenge"], "CH");
        assert_eq!(p["state"], "ST");
        assert_eq!(p["resource"], "https://mcp.example.invalid/mcp");
        assert_eq!(p["redirect_uri"], "http://127.0.0.1:9/oauth/callback");
        assert_eq!(p["scope"], "read");
    }
}

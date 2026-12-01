//! 先の MCP のトークンの保管（設計 7.4）。
//!
//! - Keychain に**アカウントごとに 1 項目**（サービス `ccc2`・アカウント `mcp:<ID>`）。中身は JSON で、
//!   「plugin/サーバー#指紋」ごとの access token・refresh token・期限・動的に登録した OAuth の client
//! - gateway はメモリに持ち、Keychain に書くのは取り直したときだけ
//! - 値は Debug・エラー文・状態に出さない（アカウントの間で共有しない。D8）

use crate::model::ServerKey;
use ccc2_secrets::Backend;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt;
use std::sync::{Arc, Mutex};

/// Keychain の項目のサービス名（ccc2 の secret と同じ）。
pub const SERVICE: &str = ccc2_secrets::SERVICE;

/// Keychain の項目のアカウント（`mcp:<アカウント ID>`）。
pub fn item_name(account: &str) -> String {
    format!("mcp:{account}")
}

/// 動的に登録した OAuth の client（認可サーバーごと）。
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Client {
    pub client_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_secret: Option<String>,
    /// 登録した戻り先（gateway のポートが変われば登録し直す）
    pub redirect_uri: String,
}

/// サーバー 1 つの認証の控え。
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub access_token: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refresh_token: Option<String>,
    /// access token の期限（ミリ秒）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<i64>,
    /// 取ったときの寿命（ミリ秒。寿命の短いトークンを取り直す間合いに使う）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lifetime_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<String>,
    /// 認可サーバー（issuer）と token の口
    #[serde(default)]
    pub issuer: String,
    #[serde(default)]
    pub token_endpoint: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client: Option<Client>,
}

impl fmt::Debug for Entry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Entry")
            .field("access_token", &self.access_token.as_ref().map(|_| "<set>"))
            .field(
                "refresh_token",
                &self.refresh_token.as_ref().map(|_| "<set>"),
            )
            .field("expires_at", &self.expires_at)
            .finish_non_exhaustive()
    }
}

#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
struct File {
    #[serde(default)]
    servers: BTreeMap<String, Entry>,
}

/// トークンの鍵（`<plugin>/<server>#<指紋>`）。指紋が変われば別のトークン（古い先のトークンを新しい先へ送らない）。
pub fn token_key(key: &ServerKey, fingerprint: &str) -> String {
    format!("{}#{fingerprint}", key.label())
}

/// アカウント 1 つのトークンの保管庫。
#[derive(Clone)]
pub struct Tokens {
    backend: Arc<dyn Backend>,
    item: String,
    cache: Arc<Mutex<Option<File>>>,
    /// 読む・書き換える・Keychain に書くの間を 1 つにする（同時に書いて片方を消さない）
    write: Arc<Mutex<()>>,
}

impl fmt::Debug for Tokens {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Tokens")
            .field("item", &self.item)
            .finish_non_exhaustive()
    }
}

/// 保管の失敗（中身は出さない）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoreError(pub String);

impl fmt::Display for StoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "トークンの保管: {}", self.0)
    }
}

impl Tokens {
    pub fn new(backend: Arc<dyn Backend>, account: &str) -> Tokens {
        Tokens {
            backend,
            item: item_name(account),
            cache: Arc::new(Mutex::new(None)),
            write: Arc::new(Mutex::new(())),
        }
    }

    fn load(&self) -> Result<File, StoreError> {
        if let Some(f) = self.cache.lock().unwrap().clone() {
            return Ok(f);
        }
        let f = match self
            .backend
            .get(SERVICE, &self.item)
            .map_err(|e| StoreError(e.to_string()))?
        {
            // 壊れていれば空として扱う（同意し直せば上書きされる）
            Some(s) => serde_json::from_str(&s).unwrap_or_default(),
            None => File::default(),
        };
        *self.cache.lock().unwrap() = Some(f.clone());
        Ok(f)
    }

    fn store(&self, f: File) -> Result<(), StoreError> {
        let s = serde_json::to_string(&f).map_err(|_| StoreError("形にできません".into()))?;
        self.backend
            .set(SERVICE, &self.item, &s)
            .map_err(|e| StoreError(e.to_string()))?;
        *self.cache.lock().unwrap() = Some(f);
        Ok(())
    }

    pub fn get(&self, key: &str) -> Option<Entry> {
        self.load().ok()?.servers.get(key).cloned()
    }

    /// 書き換える（Keychain にも書く）。
    pub fn update(&self, key: &str, f: impl FnOnce(&mut Entry)) -> Result<(), StoreError> {
        let _w = self.write.lock().unwrap();
        let mut file = self.load()?;
        f(file.servers.entry(key.to_string()).or_default());
        self.store(file)
    }

    /// トークンだけを消す（client の登録は残す）。認証のやり直しで使う。
    pub fn forget(&self, key: &str) -> Result<(), StoreError> {
        let _w = self.write.lock().unwrap();
        let mut file = self.load()?;
        if let Some(e) = file.servers.get_mut(key) {
            e.access_token = None;
            e.refresh_token = None;
            e.expires_at = None;
            return self.store(file);
        }
        Ok(())
    }

    /// 保管している鍵の一覧（値は返さない）。
    pub fn keys(&self) -> Vec<String> {
        self.load()
            .map(|f| f.servers.keys().cloned().collect())
            .unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ccc2_secrets::Memory;

    #[test]
    fn tokens_are_per_account_and_hidden_in_debug() {
        let mem = Arc::new(Memory::default());
        let a = Tokens::new(mem.clone(), "work");
        let b = Tokens::new(mem.clone(), "home");
        let k = token_key(&ServerKey::new("acme-bridge", "wiki"), "f1");
        a.update(&k, |e| {
            e.access_token = Some("CANARY-ACCESS".into());
            e.refresh_token = Some("CANARY-REFRESH".into());
        })
        .unwrap();
        assert!(mem.raw(SERVICE, "mcp:work").unwrap().contains("CANARY"));
        assert!(mem.raw(SERVICE, "mcp:home").is_none());
        assert!(b.get(&k).is_none(), "アカウントの間で共有しない");
        let e = a.get(&k).unwrap();
        assert!(!format!("{e:?}").contains("CANARY"));
        assert!(!format!("{a:?}").contains("CANARY"));
        // 指紋が違えば別のトークン
        assert!(
            a.get(&token_key(&ServerKey::new("acme-bridge", "wiki"), "f2"))
                .is_none()
        );
        a.forget(&k).unwrap();
        assert!(a.get(&k).unwrap().access_token.is_none());
    }
}

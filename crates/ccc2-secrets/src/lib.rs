//! ccc2 の秘密の保管（macOS の Keychain の 1 項目）。
//!
//! - ccc2 が持つ秘密（人間が登録した secret の一覧と、通知に使う Slack の Webhook の URL）は、
//!   Keychain の汎用パスワード **1 項目**（サービス名 `ccc2`・アカウント `vault`）に JSON でまとめて置く。
//!   項目ごとに macOS が読む許可を求めるため（ccc2 を作り直すたびに項目の数だけ確認が出ていた）
//! - どのアカウントのどの環境変数に入れるかは、アカウントの設定で決める（値は設定ファイルに書かない）
//! - Keychain の項目は、作った実行ファイル（ccc2）だけが確認なしで読める。
//!   ほかのプログラム（エージェントが動かす `security` コマンドなど）が読もうとすると、macOS が確認を出す
//! - プロセスの中では最初に 1 回だけ読み、あとは使い回す（`Store::default()` は同じ控えを共有する）。
//!   書くときだけ読み直してから書く（別のプロセスが書いた分を消さないため）
//! - 以前の形（サービス名 `ccc2 secret`、secret 1 つにつき 1 項目）は `Store::migrate` で移す。
//!   新しい項目に書いて読み直し、一致を確かめてから古い項目を消す（途中で失敗しても秘密を失わない）
//! - 値は Debug・エラー文に出さない

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt;
use std::sync::{Arc, Mutex, OnceLock};

/// 新しい形の項目のサービス名とアカウント。
pub const SERVICE: &str = "ccc2";
pub const VAULT: &str = "vault";
/// 以前の形の項目のサービス名（secret 1 つにつき 1 項目。アカウント＝secret の名前）。
pub const OLD_SERVICE: &str = "ccc2 secret";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    /// 名前に使えない文字がある
    BadName(String),
    /// Keychain がエラーを返した
    Keychain { status: i32, message: String },
    /// この OS では使えない
    Unsupported,
    /// 保管している項目の中身を読めない（壊れている。上書きしない）
    Corrupt,
    /// 書いた後に読み直したら中身が違った
    Verify,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::BadName(n) => write!(
                f,
                "secret の名前「{n}」は使えません（英数字と . _ - だけ、64 文字まで）"
            ),
            Error::Keychain { status, message } => write!(f, "Keychain: {message}（{status}）"),
            Error::Unsupported => write!(f, "この OS では Keychain を使えません"),
            Error::Corrupt => write!(
                f,
                "Keychain の ccc2 の項目を読めません（形が壊れています。上書きしないので、「キーチェーンアクセス」で確かめてください）"
            ),
            Error::Verify => write!(f, "Keychain に書いた内容を読み直したら一致しませんでした"),
        }
    }
}

impl std::error::Error for Error {}

pub type Result<T> = std::result::Result<T, Error>;

pub fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
}

/// 環境変数の名前として使えるか（英大文字・数字・_、先頭は数字以外）。
pub fn valid_env_name(name: &str) -> bool {
    let mut cs = name.chars();
    matches!(cs.next(), Some(c) if c.is_ascii_alphabetic() || c == '_')
        && cs.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn check(name: &str) -> Result<()> {
    if valid_name(name) {
        Ok(())
    } else {
        Err(Error::BadName(name.into()))
    }
}

/// 1 項目にまとめた中身（JSON で保存する）。
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Vault {
    /// 人間が登録した secret（名前 → 値）。エージェントに渡すのはアカウントで割り当てたものだけ
    #[serde(default)]
    pub secrets: BTreeMap<String, String>,
    /// 通知に使う Slack の Incoming Webhook の URL（全アカウントで共有。エージェントには渡さない）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slack_webhook: Option<String>,
}

impl fmt::Debug for Vault {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // 値は出さない（名前と、URL があるかだけ）
        f.debug_struct("Vault")
            .field("secrets", &self.secrets.keys().collect::<Vec<_>>())
            .field(
                "slack_webhook",
                &self.slack_webhook.as_ref().map(|_| "<set>"),
            )
            .finish()
    }
}

impl Vault {
    fn parse(s: &str) -> Result<Vault> {
        serde_json::from_str(s).map_err(|_| Error::Corrupt)
    }
    fn to_json(&self) -> String {
        serde_json::to_string(self).expect("Vault は JSON にできる")
    }
}

/// 秘密を置く先（本物は Keychain、テストではメモリ）。サービス名とアカウントで 1 項目を指す。
pub trait Backend: Send + Sync {
    fn list(&self, service: &str) -> Result<Vec<String>>;
    fn get(&self, service: &str, name: &str) -> Result<Option<String>>;
    fn set(&self, service: &str, name: &str, value: &str) -> Result<()>;
    fn delete(&self, service: &str, name: &str) -> Result<()>;
}

/// macOS の Keychain。
pub struct Keychain;

impl Backend for Keychain {
    fn list(&self, service: &str) -> Result<Vec<String>> {
        refuse_in_tests();
        imp::list(service)
    }
    fn get(&self, service: &str, name: &str) -> Result<Option<String>> {
        refuse_in_tests();
        imp::get(service, name)
    }
    fn set(&self, service: &str, name: &str, value: &str) -> Result<()> {
        refuse_in_tests();
        imp::set(service, name, value)
    }
    fn delete(&self, service: &str, name: &str) -> Result<()> {
        refuse_in_tests();
        imp::delete(service, name)
    }
}

/// 試験の実行ファイル（cargo の `target/<profile>/deps/` にあるもの）から本物の Keychain に触れたら止める。
/// 試験が人間の secret の項目を読もうとして、macOS が人間に許可を求めることがあったため（Epic #164）。
/// 試験は `Memory`・`CCC2_SECRETS=memory`・secret の読み方を渡す形を使う。本物で試すときだけ `CCC2_KEYCHAIN_TEST` を付ける。
fn refuse_in_tests() {
    if in_test_binary() && std::env::var_os("CCC2_KEYCHAIN_TEST").is_none() {
        panic!(
            "試験の中で本物の Keychain に触れようとしました（Memory か CCC2_SECRETS=memory を使ってください）"
        );
    }
}

/// cargo の試験の実行ファイルか（置き場所が `deps` のディレクトリ）。
fn in_test_binary() -> bool {
    static IN_TEST: OnceLock<bool> = OnceLock::new();
    *IN_TEST.get_or_init(|| {
        std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().and_then(|d| d.file_name()).map(|n| n == "deps"))
            .unwrap_or(false)
    })
}

/// メモリに置く偽の保存先（テスト用）。`fail_*` で失敗を起こせる。
#[derive(Default)]
pub struct Memory {
    pub items: Mutex<BTreeMap<(String, String), String>>,
    /// この数だけ set を成功させた後は失敗する（None なら失敗しない）
    pub fail_set_after: Mutex<Option<usize>>,
    /// delete を失敗させる
    pub fail_delete: Mutex<bool>,
    /// get を呼んだ回数（読み出しをまとめているか確かめる）
    pub gets: Mutex<usize>,
    /// set で書いた値を壊して保存する（読み直しの確認を試す）
    pub corrupt_writes: Mutex<bool>,
}

impl Memory {
    pub fn put(&self, service: &str, name: &str, value: &str) {
        self.items
            .lock()
            .unwrap()
            .insert((service.into(), name.into()), value.into());
    }
    pub fn raw(&self, service: &str, name: &str) -> Option<String> {
        self.items
            .lock()
            .unwrap()
            .get(&(service.to_string(), name.to_string()))
            .cloned()
    }
}

impl Backend for Memory {
    fn list(&self, service: &str) -> Result<Vec<String>> {
        Ok(self
            .items
            .lock()
            .unwrap()
            .keys()
            .filter(|(s, _)| s == service)
            .map(|(_, n)| n.clone())
            .collect())
    }
    fn get(&self, service: &str, name: &str) -> Result<Option<String>> {
        *self.gets.lock().unwrap() += 1;
        Ok(self.raw(service, name))
    }
    fn set(&self, service: &str, name: &str, value: &str) -> Result<()> {
        {
            let mut f = self.fail_set_after.lock().unwrap();
            match *f {
                Some(0) => {
                    return Err(Error::Keychain {
                        status: -1,
                        message: "試験の失敗".into(),
                    });
                }
                Some(n) => *f = Some(n - 1),
                None => {}
            }
        }
        let v = if *self.corrupt_writes.lock().unwrap() {
            "{\"secrets\":{}}".to_string()
        } else {
            value.to_string()
        };
        self.put(service, name, &v);
        Ok(())
    }
    fn delete(&self, service: &str, name: &str) -> Result<()> {
        if *self.fail_delete.lock().unwrap() {
            return Err(Error::Keychain {
                status: -1,
                message: "試験の失敗".into(),
            });
        }
        self.items
            .lock()
            .unwrap()
            .remove(&(service.to_string(), name.to_string()));
        Ok(())
    }
}

/// 移し替えの結果（名前だけ。値は持たない）。
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Migrated {
    /// 新しい項目へ移し、古い項目を消したもの
    pub moved: Vec<String>,
    /// 新しい項目に同じ名前で違う値があったため、古い項目を消さずに残したもの
    pub conflicts: Vec<String>,
    /// 移したが古い項目を消せなかったもの（次の起動でもう一度消す）
    pub not_deleted: Vec<String>,
}

/// 秘密の保管庫。`Store::default()` はプロセスの中で 1 つの控えを共有する（Keychain を読むのは 1 回）。
/// 環境変数 `CCC2_SECRETS=memory` のときは、Keychain に触れずメモリだけに置く（画面の確認・試験用）。
#[derive(Clone)]
pub struct Store {
    backend: Arc<dyn Backend>,
    service: String,
    old_service: String,
    /// 読んだ中身の控え（None ならまだ読んでいない）
    cache: Arc<Mutex<Option<Vault>>>,
}

impl fmt::Debug for Store {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Store")
            .field("service", &self.service)
            .finish_non_exhaustive()
    }
}

impl Default for Store {
    fn default() -> Self {
        static SHARED: OnceLock<Store> = OnceLock::new();
        SHARED
            .get_or_init(|| {
                // 画面の確認・試験で本物の Keychain に触れないための偽の保存先（プロセスの中だけ）
                if std::env::var("CCC2_SECRETS").as_deref() == Ok("memory") {
                    return Store::new(Arc::new(Memory::default()), SERVICE, OLD_SERVICE);
                }
                Store::new(Arc::new(Keychain), SERVICE, OLD_SERVICE)
            })
            .clone()
    }
}

impl Store {
    pub fn new(backend: Arc<dyn Backend>, service: &str, old_service: &str) -> Store {
        Store {
            backend,
            service: service.into(),
            old_service: old_service.into(),
            cache: Arc::new(Mutex::new(None)),
        }
    }

    /// 本物の Keychain の、別のサービス名の保管庫（試験用）。
    pub fn with_service(service: &str) -> Store {
        Store::new(Arc::new(Keychain), service, &format!("{service} (old)"))
    }

    /// Keychain から読み直す（控えを捨てる）。
    fn read_fresh(&self) -> Result<Vault> {
        let v = match self.backend.get(&self.service, VAULT)? {
            Some(s) => Vault::parse(&s)?,
            None => Vault::default(),
        };
        *self.cache.lock().unwrap() = Some(v.clone());
        Ok(v)
    }

    /// 控え（無ければ 1 回だけ読む）。
    fn vault(&self) -> Result<Vault> {
        if let Some(v) = self.cache.lock().unwrap().clone() {
            return Ok(v);
        }
        self.read_fresh()
    }

    /// 控えを捨て、次に使うときに読み直す（別のプロセスが書いたものに追いつく）。
    pub fn reload(&self) {
        *self.cache.lock().unwrap() = None;
    }

    /// 読み直してから書き換えて保存し、読み直して一致を確かめる。
    fn modify(&self, f: impl FnOnce(&mut Vault)) -> Result<()> {
        let mut v = self.read_fresh()?;
        f(&mut v);
        let json = v.to_json();
        self.backend.set(&self.service, VAULT, &json)?;
        let back = self.read_fresh()?;
        if back != v {
            return Err(Error::Verify);
        }
        Ok(())
    }

    /// 保存されている secret の名前（並べ替え済み）。値は読まない古い項目の名前も含む（移す前でも欠けて見えないように）。
    pub fn list(&self) -> Result<Vec<String>> {
        let mut v: Vec<String> = self.vault()?.secrets.into_keys().collect();
        for n in self.backend.list(&self.old_service).unwrap_or_default() {
            if !v.contains(&n) {
                v.push(n);
            }
        }
        v.sort();
        Ok(v)
    }

    /// secret の値。新しい項目に無ければ、まだ移していない古い項目を読む。
    pub fn get(&self, name: &str) -> Result<Option<String>> {
        check(name)?;
        if let Some(v) = self.vault()?.secrets.get(name) {
            return Ok(Some(v.clone()));
        }
        self.backend.get(&self.old_service, name)
    }

    /// 無ければ作り、あれば値を置き換える。
    pub fn set(&self, name: &str, value: &str) -> Result<()> {
        check(name)?;
        self.modify(|v| {
            v.secrets.insert(name.into(), value.into());
        })?;
        // 古い項目に同じ名前が残っていれば消す（古い値が後から使われないように）
        let _ = self.backend.delete(&self.old_service, name);
        Ok(())
    }

    /// 消す。無ければ何もしない。
    pub fn delete(&self, name: &str) -> Result<()> {
        check(name)?;
        self.modify(|v| {
            v.secrets.remove(name);
        })?;
        self.backend.delete(&self.old_service, name)
    }

    /// Slack の Webhook の URL（無ければ None）。呼ぶのは通知を送る GUI のプロセスだけ。
    pub fn slack_webhook(&self) -> Result<Option<String>> {
        Ok(self.vault()?.slack_webhook)
    }

    /// Slack の Webhook の URL を保存する（None なら消す）。
    pub fn set_slack_webhook(&self, url: Option<&str>) -> Result<()> {
        self.modify(|v| v.slack_webhook = url.map(str::to_string))
    }

    /// 古い形の項目（secret 1 つにつき 1 項目）を新しい 1 項目へ移す。
    ///
    /// 順番: 古い項目をすべて読む → 新しい項目に足して書く → 読み直して一致を確かめる → 古い項目を消す。
    /// 書く・確かめるで失敗したら古い項目は消さない（秘密を失わない）。
    /// 新しい項目に同じ名前で違う値があれば、新しい方を残し、古い項目は消さない（`conflicts`）。
    pub fn migrate(&self) -> Result<Migrated> {
        let mut out = Migrated::default();
        let names = self.backend.list(&self.old_service)?;
        if names.is_empty() {
            return Ok(out);
        }
        let mut old: BTreeMap<String, String> = BTreeMap::new();
        for n in &names {
            if let Some(v) = self.backend.get(&self.old_service, n)? {
                old.insert(n.clone(), v);
            }
        }
        let current = self.read_fresh()?;
        let mut add: Vec<(String, String)> = vec![];
        let mut same: Vec<String> = vec![];
        for (n, v) in &old {
            match current.secrets.get(n) {
                None => add.push((n.clone(), v.clone())),
                Some(cur) if cur == v => same.push(n.clone()),
                Some(_) => out.conflicts.push(n.clone()),
            }
        }
        if !add.is_empty() {
            self.modify(|v| {
                for (n, x) in &add {
                    v.secrets.insert(n.clone(), x.clone());
                }
            })?;
        }
        // 書いたものが入っていることを、もう一度確かめてから消す
        let check = self.read_fresh()?;
        for n in add.iter().map(|(n, _)| n).chain(same.iter()) {
            if check.secrets.get(n) != old.get(n) {
                return Err(Error::Verify);
            }
        }
        for n in add.iter().map(|(n, _)| n.clone()).chain(same) {
            match self.backend.delete(&self.old_service, &n) {
                Ok(()) => out.moved.push(n),
                Err(_) => out.not_deleted.push(n),
            }
        }
        out.moved.sort();
        Ok(out)
    }
}

#[cfg(target_os = "macos")]
mod imp {
    use super::{Error, Result};
    use core_foundation::base::{CFType, TCFType};
    use core_foundation::boolean::CFBoolean;
    use core_foundation::data::CFData;
    use core_foundation::dictionary::CFDictionary;
    use core_foundation::string::CFString;
    use core_foundation_sys::array::{CFArrayGetCount, CFArrayGetValueAtIndex, CFArrayRef};
    use core_foundation_sys::base::{CFGetTypeID, CFRelease, CFTypeRef, OSStatus};
    use core_foundation_sys::data::{CFDataGetTypeID, CFDataRef};
    use core_foundation_sys::dictionary::{CFDictionaryGetValue, CFDictionaryRef};
    use core_foundation_sys::string::{CFStringGetTypeID, CFStringRef};
    use std::ffi::c_void;

    const ERR_SEC_ITEM_NOT_FOUND: OSStatus = -25300;
    const ERR_SEC_DUPLICATE_ITEM: OSStatus = -25299;

    #[link(name = "Security", kind = "framework")]
    unsafe extern "C" {
        static kSecClass: CFStringRef;
        static kSecClassGenericPassword: CFStringRef;
        static kSecAttrService: CFStringRef;
        static kSecAttrAccount: CFStringRef;
        static kSecAttrLabel: CFStringRef;
        static kSecValueData: CFStringRef;
        static kSecReturnData: CFStringRef;
        static kSecReturnAttributes: CFStringRef;
        static kSecMatchLimit: CFStringRef;
        static kSecMatchLimitOne: CFStringRef;
        static kSecMatchLimitAll: CFStringRef;
        fn SecItemAdd(attributes: CFDictionaryRef, result: *mut CFTypeRef) -> OSStatus;
        fn SecItemCopyMatching(query: CFDictionaryRef, result: *mut CFTypeRef) -> OSStatus;
        fn SecItemUpdate(query: CFDictionaryRef, update: CFDictionaryRef) -> OSStatus;
        fn SecItemDelete(query: CFDictionaryRef) -> OSStatus;
        fn SecCopyErrorMessageString(status: OSStatus, reserved: *mut c_void) -> CFStringRef;
    }

    fn key(k: CFStringRef) -> CFType {
        // SAFETY: Security.framework の定数（プロセスの終わりまで有効）
        unsafe { CFString::wrap_under_get_rule(k) }.as_CFType()
    }

    fn s(v: &str) -> CFType {
        CFString::new(v).as_CFType()
    }

    fn dict(pairs: Vec<(CFType, CFType)>) -> CFDictionary<CFType, CFType> {
        CFDictionary::from_CFType_pairs(&pairs)
    }

    fn base(service: &str) -> Vec<(CFType, CFType)> {
        // SAFETY: 定数を読むだけ
        unsafe {
            vec![
                (key(kSecClass), key(kSecClassGenericPassword)),
                (key(kSecAttrService), s(service)),
            ]
        }
    }

    fn fail(status: OSStatus) -> Error {
        // SAFETY: 返り値は Create 規則（解放は CFString に任せる）
        let message = unsafe {
            let r = SecCopyErrorMessageString(status, std::ptr::null_mut());
            if r.is_null() {
                "不明なエラー".to_string()
            } else {
                CFString::wrap_under_create_rule(r).to_string()
            }
        };
        Error::Keychain { status, message }
    }

    pub fn list(service: &str) -> Result<Vec<String>> {
        let mut q = base(service);
        // SAFETY: 定数を読むだけ
        unsafe {
            q.push((
                key(kSecReturnAttributes),
                CFBoolean::true_value().as_CFType(),
            ));
            q.push((key(kSecMatchLimit), key(kSecMatchLimitAll)));
        }
        let q = dict(q);
        let mut out: CFTypeRef = std::ptr::null();
        // SAFETY: q は有効な辞書。out は Copy 規則で受け取り、最後に解放する
        let status = unsafe { SecItemCopyMatching(q.as_concrete_TypeRef(), &mut out) };
        if status == ERR_SEC_ITEM_NOT_FOUND {
            return Ok(vec![]);
        }
        if status != 0 {
            return Err(fail(status));
        }
        let mut names = vec![];
        // SAFETY: kSecMatchLimitAll + kSecReturnAttributes の結果は「辞書の配列」
        unsafe {
            let arr = out as CFArrayRef;
            for i in 0..CFArrayGetCount(arr) {
                let d = CFArrayGetValueAtIndex(arr, i) as CFDictionaryRef;
                let v = CFDictionaryGetValue(d, kSecAttrAccount as *const c_void);
                if !v.is_null() && CFGetTypeID(v) == CFStringGetTypeID() {
                    names.push(CFString::wrap_under_get_rule(v as CFStringRef).to_string());
                }
            }
            CFRelease(out);
        }
        Ok(names)
    }

    pub fn get(service: &str, name: &str) -> Result<Option<String>> {
        let mut q = base(service);
        // SAFETY: 定数を読むだけ
        unsafe {
            q.push((key(kSecAttrAccount), s(name)));
            q.push((key(kSecReturnData), CFBoolean::true_value().as_CFType()));
            q.push((key(kSecMatchLimit), key(kSecMatchLimitOne)));
        }
        let q = dict(q);
        let mut out: CFTypeRef = std::ptr::null();
        // SAFETY: 同上
        let status = unsafe { SecItemCopyMatching(q.as_concrete_TypeRef(), &mut out) };
        if status == ERR_SEC_ITEM_NOT_FOUND {
            return Ok(None);
        }
        if status != 0 {
            return Err(fail(status));
        }
        // SAFETY: kSecReturnData の結果は CFData（Copy 規則）
        unsafe {
            if out.is_null() || CFGetTypeID(out) != CFDataGetTypeID() {
                if !out.is_null() {
                    CFRelease(out);
                }
                return Ok(None);
            }
            let data = CFData::wrap_under_create_rule(out as CFDataRef);
            Ok(Some(String::from_utf8_lossy(data.bytes()).into_owned()))
        }
    }

    pub fn set(service: &str, name: &str, value: &str) -> Result<()> {
        let data = CFData::from_buffer(value.as_bytes()).as_CFType();
        let mut add = base(service);
        // SAFETY: 定数を読むだけ
        unsafe {
            add.push((key(kSecAttrAccount), s(name)));
            add.push((key(kSecAttrLabel), s(&format!("ccc2: {name}"))));
            add.push((key(kSecValueData), data.clone()));
        }
        let add = dict(add);
        // SAFETY: add は有効な辞書。結果は受け取らない
        let status = unsafe { SecItemAdd(add.as_concrete_TypeRef(), std::ptr::null_mut()) };
        if status == 0 {
            return Ok(());
        }
        if status != ERR_SEC_DUPLICATE_ITEM {
            return Err(fail(status));
        }
        let mut q = base(service);
        // SAFETY: 定数を読むだけ
        let update = unsafe {
            q.push((key(kSecAttrAccount), s(name)));
            dict(vec![(key(kSecValueData), data)])
        };
        let q = dict(q);
        // SAFETY: どちらも有効な辞書
        let status =
            unsafe { SecItemUpdate(q.as_concrete_TypeRef(), update.as_concrete_TypeRef()) };
        if status == 0 {
            Ok(())
        } else {
            Err(fail(status))
        }
    }

    pub fn delete(service: &str, name: &str) -> Result<()> {
        let mut q = base(service);
        // SAFETY: 定数を読むだけ
        unsafe { q.push((key(kSecAttrAccount), s(name))) };
        let q = dict(q);
        // SAFETY: q は有効な辞書
        let status = unsafe { SecItemDelete(q.as_concrete_TypeRef()) };
        if status == 0 || status == ERR_SEC_ITEM_NOT_FOUND {
            Ok(())
        } else {
            Err(fail(status))
        }
    }
}

#[cfg(not(target_os = "macos"))]
mod imp {
    use super::{Error, Result};
    pub fn list(_: &str) -> Result<Vec<String>> {
        Err(Error::Unsupported)
    }
    pub fn get(_: &str, _: &str) -> Result<Option<String>> {
        Err(Error::Unsupported)
    }
    pub fn set(_: &str, _: &str, _: &str) -> Result<()> {
        Err(Error::Unsupported)
    }
    pub fn delete(_: &str, _: &str) -> Result<()> {
        Err(Error::Unsupported)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mem() -> (Arc<Memory>, Store) {
        let m = Arc::new(Memory::default());
        let st = Store::new(m.clone(), "t-new", "t-old");
        (m, st)
    }

    #[test]
    fn names() {
        assert!(valid_name("github-token"));
        assert!(valid_name("a.b_c"));
        assert!(!valid_name(""));
        assert!(!valid_name("a b"));
        assert!(!valid_name("a/b"));
        assert!(valid_env_name("GITHUB_TOKEN"));
        assert!(valid_env_name("_X1"));
        assert!(!valid_env_name("1X"));
        assert!(!valid_env_name("A-B"));
        assert!(!valid_env_name(""));
    }

    /// すべての秘密が 1 項目に入り、読むのは最初の 1 回だけ
    #[test]
    fn everything_goes_into_one_item_and_is_read_once() {
        let (m, st) = mem();
        st.set("a", "1").unwrap();
        st.set("b", "2").unwrap();
        st.set_slack_webhook(Some("https://hooks.example/x"))
            .unwrap();
        let items = m.items.lock().unwrap().clone();
        assert_eq!(items.len(), 1, "1 項目だけ: {:?}", items.keys());
        assert!(items.contains_key(&("t-new".into(), VAULT.into())));
        // 別のプロセスの代わりに、新しい控えで読む
        let other = Store::new(m.clone(), "t-new", "t-old");
        *m.gets.lock().unwrap() = 0;
        assert_eq!(other.get("a").unwrap().as_deref(), Some("1"));
        assert_eq!(other.get("b").unwrap().as_deref(), Some("2"));
        assert_eq!(other.list().unwrap(), ["a", "b"]);
        assert_eq!(
            other.slack_webhook().unwrap().as_deref(),
            Some("https://hooks.example/x")
        );
        assert_eq!(*m.gets.lock().unwrap(), 1, "読むのは 1 回");
        // Webhook の URL は secret の一覧に出ない（エージェントに割り当てられない）
        assert!(!other.list().unwrap().iter().any(|n| n.contains("slack")));
        // 消す
        other.set_slack_webhook(None).unwrap();
        other.delete("a").unwrap();
        assert_eq!(other.slack_webhook().unwrap(), None);
        assert_eq!(other.list().unwrap(), ["b"]);
    }

    /// 書くときは読み直すので、別のプロセスが書いた分を消さない
    #[test]
    fn writes_keep_changes_from_other_processes() {
        let (m, st) = mem();
        st.set("a", "1").unwrap();
        let other = Store::new(m, "t-new", "t-old");
        other.set("b", "2").unwrap();
        st.set("c", "3").unwrap(); // st の控えは古い（b を知らない）
        st.reload();
        assert_eq!(st.list().unwrap(), ["a", "b", "c"]);
    }

    /// 値は Debug・エラー文に出ない
    #[test]
    fn values_are_not_in_debug_output() {
        let (_m, st) = mem();
        st.set("tok", "SECRET-VALUE-123").unwrap();
        st.set_slack_webhook(Some("https://hooks.slack.com/services/T/B/XYZ"))
            .unwrap();
        let v = st.vault().unwrap();
        let d = format!("{v:?} {st:?}");
        assert!(
            !d.contains("SECRET-VALUE-123") && !d.contains("hooks.slack.com"),
            "{d}"
        );
        assert!(d.contains("tok"));
    }

    /// 壊れた項目は上書きしない
    #[test]
    fn corrupt_item_is_not_overwritten() {
        let (m, st) = mem();
        m.put("t-new", VAULT, "not json");
        assert_eq!(st.set("a", "1"), Err(Error::Corrupt));
        assert_eq!(m.raw("t-new", VAULT).as_deref(), Some("not json"));
    }

    #[test]
    fn migrate_moves_old_items_then_deletes_them() {
        let (m, st) = mem();
        m.put("t-old", "gh", "g1");
        m.put("t-old", "aws", "a1");
        // 移す前でも名前は一覧に出て、値も読める
        assert_eq!(st.list().unwrap(), ["aws", "gh"]);
        assert_eq!(st.get("gh").unwrap().as_deref(), Some("g1"));
        let r = st.migrate().unwrap();
        assert_eq!(r.moved, ["aws", "gh"]);
        assert!(r.conflicts.is_empty() && r.not_deleted.is_empty());
        assert!(m.list("t-old").unwrap().is_empty());
        let fresh = Store::new(m, "t-new", "t-old");
        assert_eq!(fresh.get("gh").unwrap().as_deref(), Some("g1"));
        assert_eq!(fresh.get("aws").unwrap().as_deref(), Some("a1"));
        // 2 回目は何もしない
        assert_eq!(st.migrate().unwrap(), Migrated::default());
    }

    /// 新しい項目に書けなければ、古い項目は残る（秘密を失わない）
    #[test]
    fn migrate_keeps_old_items_when_writing_fails() {
        let (m, st) = mem();
        m.put("t-old", "gh", "g1");
        *m.fail_set_after.lock().unwrap() = Some(0);
        assert!(st.migrate().is_err());
        assert_eq!(m.raw("t-old", "gh").as_deref(), Some("g1"));
        assert_eq!(st.get("gh").unwrap().as_deref(), Some("g1"));
        // 直ったら移せる
        *m.fail_set_after.lock().unwrap() = None;
        assert_eq!(st.migrate().unwrap().moved, ["gh"]);
    }

    /// 書いた内容を読み直して一致しなければ、古い項目を消さない
    #[test]
    fn migrate_keeps_old_items_when_verification_fails() {
        let (m, st) = mem();
        m.put("t-old", "gh", "g1");
        *m.corrupt_writes.lock().unwrap() = true;
        assert_eq!(st.migrate(), Err(Error::Verify));
        assert_eq!(m.raw("t-old", "gh").as_deref(), Some("g1"));
    }

    /// 古い項目を消せなくても移した値は残り、次の回にもう一度消す
    #[test]
    fn migrate_retries_deletion_next_time() {
        let (m, st) = mem();
        m.put("t-old", "gh", "g1");
        *m.fail_delete.lock().unwrap() = true;
        let r = st.migrate().unwrap();
        assert_eq!(r.not_deleted, ["gh"]);
        assert_eq!(st.get("gh").unwrap().as_deref(), Some("g1"));
        *m.fail_delete.lock().unwrap() = false;
        let r = st.migrate().unwrap();
        assert_eq!(r.moved, ["gh"]);
        assert!(m.list("t-old").unwrap().is_empty());
    }

    /// 同じ名前で値が違えば新しい方を使い、古い項目は消さずに残す
    #[test]
    fn migrate_leaves_conflicting_old_items() {
        let (m, st) = mem();
        st.set("gh", "new").unwrap();
        m.put("t-old", "gh", "old");
        m.put("t-old", "x", "1");
        let r = st.migrate().unwrap();
        assert_eq!(r.conflicts, ["gh"]);
        assert_eq!(r.moved, ["x"]);
        assert_eq!(m.raw("t-old", "gh").as_deref(), Some("old"));
        assert_eq!(st.get("gh").unwrap().as_deref(), Some("new"));
    }

    /// 本物の Keychain を使う試験。`CCC2_KEYCHAIN_TEST=1` のときだけ動かす（試験用の保管庫を使い、最後に消す）。
    #[test]
    fn keychain_roundtrip() {
        if std::env::var_os("CCC2_KEYCHAIN_TEST").is_none() {
            return;
        }
        let st = Store::with_service("ccc2 secret test");
        let _ = st.delete("roundtrip");
        assert_eq!(st.get("roundtrip").unwrap(), None);
        st.set("roundtrip", "v1 ✓").unwrap();
        assert_eq!(st.get("roundtrip").unwrap().as_deref(), Some("v1 ✓"));
        st.set("roundtrip", "v2").unwrap();
        assert_eq!(st.get("roundtrip").unwrap().as_deref(), Some("v2"));
        assert!(st.list().unwrap().contains(&"roundtrip".to_string()));
        st.delete("roundtrip").unwrap();
        assert_eq!(st.get("roundtrip").unwrap(), None);
        assert!(!st.list().unwrap().contains(&"roundtrip".to_string()));
        let _ = Keychain.delete("ccc2 secret test", VAULT);
    }
}

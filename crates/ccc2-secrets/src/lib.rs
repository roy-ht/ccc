//! 環境変数として渡す secret の保管（macOS の Keychain）。
//!
//! - secret は ccc2 全体で 1 つの保管庫に、名前を付けて置く（Keychain の汎用パスワード、サービス名 `ccc2 secret`）
//! - どのアカウントのどの環境変数に入れるかは、アカウントの設定で決める（値は設定ファイルに書かない）
//! - Keychain の項目は、作った実行ファイル（ccc2）だけが確認なしで読める。
//!   ほかのプログラム（エージェントが動かす `security` コマンドなど）が読もうとすると、macOS が確認を出す
//! - 一覧は名前だけを読む（値は読まないので、確認も出ない）

use std::fmt;

pub const SERVICE: &str = "ccc2 secret";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    /// 名前に使えない文字がある
    BadName(String),
    /// Keychain がエラーを返した
    Keychain { status: i32, message: String },
    /// この OS では使えない
    Unsupported,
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

/// secret の保管庫。`service` を変えると別の保管庫になる（試験用）。
#[derive(Debug, Clone)]
pub struct Store {
    service: String,
}

impl Default for Store {
    fn default() -> Self {
        Store {
            service: SERVICE.into(),
        }
    }
}

impl Store {
    pub fn with_service(service: &str) -> Store {
        Store {
            service: service.into(),
        }
    }

    /// 保存されている secret の名前（並べ替え済み）。値は読まない。
    pub fn list(&self) -> Result<Vec<String>> {
        let mut v = imp::list(&self.service)?;
        v.sort();
        Ok(v)
    }

    pub fn get(&self, name: &str) -> Result<Option<String>> {
        check(name)?;
        imp::get(&self.service, name)
    }

    /// 無ければ作り、あれば値を置き換える。
    pub fn set(&self, name: &str, value: &str) -> Result<()> {
        check(name)?;
        imp::set(&self.service, name, value)
    }

    /// 消す。無ければ何もしない。
    pub fn delete(&self, name: &str) -> Result<()> {
        check(name)?;
        imp::delete(&self.service, name)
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
    }
}

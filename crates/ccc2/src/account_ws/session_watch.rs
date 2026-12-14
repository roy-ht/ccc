//! 画面のロック・スリープを見つける（keeper shell を終え、workspace を外すきっかけ。docs/ccc2-secure-workspace.md 6.3）。
//!
//! - ロック: 2 秒ごとに `CGSessionCopyCurrentDictionary` の `CGSSessionScreenIsLocked` を見る
//! - スリープ: 壁の時計（`SystemTime`）と、スリープの間は進まない時計（`Instant`。macOS では CLOCK_UPTIME_RAW）の進みの差で知る
//! - 見つけるたびに番号（epoch）を 1 つ進める。アカウントごとのオーケストレーターが番号の変わりを見て動く

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime};

static EPOCH: AtomicU64 = AtomicU64::new(0);
static STARTED: OnceLock<()> = OnceLock::new();
static REASON: std::sync::Mutex<&'static str> = std::sync::Mutex::new("");

const EVERY: Duration = Duration::from_secs(2);
/// 壁の時計がこれ以上先に進んでいたら、スリープしていたとみなす。
const SLEEP_GAP: Duration = Duration::from_secs(30);

/// 見張りのスレッドを起こす（何度呼んでも 1 つ）。
pub fn start() {
    STARTED.get_or_init(|| {
        let _ = std::thread::Builder::new()
            .name("ccc2-session-watch".into())
            .spawn(run);
    });
}

/// ロック・スリープの番号（変わったら、前に見たとき以降にロック・スリープがあった）。
pub fn epoch() -> u64 {
    EPOCH.load(Ordering::SeqCst)
}

/// 最後に進めた理由（「画面のロック」「スリープ」）。
pub fn reason() -> &'static str {
    *REASON.lock().unwrap()
}

fn bump(why: &'static str) {
    *REASON.lock().unwrap() = why;
    EPOCH.fetch_add(1, Ordering::SeqCst);
}

fn run() {
    let mut was_locked = screen_locked();
    let (mut wall, mut mono) = (SystemTime::now(), Instant::now());
    loop {
        std::thread::sleep(EVERY);
        let (w, m) = (SystemTime::now(), Instant::now());
        if slept(wall, mono, w, m) {
            bump("スリープ");
        }
        (wall, mono) = (w, m);
        let locked = screen_locked();
        if locked && !was_locked {
            bump("画面のロック");
        }
        was_locked = locked;
    }
}

/// 壁の時計の進みが、スリープの間は進まない時計の進みより `SLEEP_GAP` 以上大きいか。
pub fn slept(wall0: SystemTime, mono0: Instant, wall1: SystemTime, mono1: Instant) -> bool {
    let Ok(w) = wall1.duration_since(wall0) else {
        return false;
    };
    w > mono1.duration_since(mono0) + SLEEP_GAP
}

#[cfg(target_os = "macos")]
pub fn screen_locked() -> bool {
    use std::ffi::{c_char, c_void};
    #[link(name = "CoreGraphics", kind = "framework")]
    unsafe extern "C" {
        fn CGSessionCopyCurrentDictionary() -> *const c_void;
    }
    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        fn CFDictionaryGetValue(d: *const c_void, key: *const c_void) -> *const c_void;
        fn CFStringCreateWithCString(
            alloc: *const c_void,
            s: *const c_char,
            encoding: u32,
        ) -> *const c_void;
        fn CFGetTypeID(p: *const c_void) -> usize;
        fn CFBooleanGetTypeID() -> usize;
        fn CFBooleanGetValue(b: *const c_void) -> u8;
        fn CFRelease(p: *const c_void);
    }
    const UTF8: u32 = 0x0800_0100;
    // SAFETY: CoreFoundation の作法どおり、Copy/Create で得たものは CFRelease する。Get で得たものは放さない
    unsafe {
        let d = CGSessionCopyCurrentDictionary();
        if d.is_null() {
            return false;
        }
        let k =
            CFStringCreateWithCString(std::ptr::null(), c"CGSSessionScreenIsLocked".as_ptr(), UTF8);
        let mut locked = false;
        if !k.is_null() {
            let v = CFDictionaryGetValue(d, k);
            if !v.is_null() && CFGetTypeID(v) == CFBooleanGetTypeID() {
                locked = CFBooleanGetValue(v) != 0;
            }
            CFRelease(k);
        }
        CFRelease(d);
        locked
    }
}

#[cfg(not(target_os = "macos"))]
pub fn screen_locked() -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sleep_is_a_gap_between_the_clocks() {
        let (w, m) = (SystemTime::now(), Instant::now());
        assert!(!slept(
            w,
            m,
            w + Duration::from_secs(2),
            m + Duration::from_secs(2)
        ));
        assert!(slept(
            w,
            m,
            w + Duration::from_secs(600),
            m + Duration::from_secs(2)
        ));
        // 壁の時計が戻ったときは見ない
        assert!(!slept(
            w + Duration::from_secs(60),
            m,
            w,
            m + Duration::from_secs(2)
        ));
    }

    #[test]
    fn lock_query_does_not_crash() {
        let _ = screen_locked();
    }
}

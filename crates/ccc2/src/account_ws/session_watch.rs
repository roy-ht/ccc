//! 画面のロック・スリープを見つける（keeper shell を終え、workspace を外すきっかけ。docs/ccc2-workspace.md 3.3）。
//!
//! - ロック: 2 秒ごとに `CGSessionCopyCurrentDictionary` の `CGSSessionScreenIsLocked` を見る
//! - スリープ: 壁の時計（`SystemTime`）と、スリープの間は進まない時計（`Instant`。macOS では CLOCK_UPTIME_RAW）の進みの差で知る
//! - 見つけるたびに、ロック・スリープそれぞれの番号を 1 つ進める。アカウントごとのオーケストレーターが番号の変わりを見て、
//!   `ends_keeper`（設定の `on_lock` による）で keeper shell を終えるかを決める

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime};

static LOCKS: AtomicU64 = AtomicU64::new(0);
static SLEEPS: AtomicU64 = AtomicU64::new(0);
static STARTED: OnceLock<()> = OnceLock::new();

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

/// 起きたこと。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Event {
    Lock,
    Sleep,
}

impl Event {
    pub fn label(self) -> &'static str {
        match self {
            Event::Lock => "画面のロック",
            Event::Sleep => "スリープ",
        }
    }
}

/// 画面のロックの扱い（config.json の workspace.on_lock）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OnLock {
    /// 終えない（既定）。ロックの間も Agent は workspace を使える
    #[default]
    Keep,
    /// keeper shell を終え、外せる workspace を外す（盗難への守りを強める）
    End,
}

/// その出来事で keeper shell を終え、workspace を外すか。スリープはいつも終える。
pub fn ends_keeper(e: Event, on_lock: OnLock) -> bool {
    match e {
        Event::Sleep => true,
        Event::Lock => on_lock == OnLock::End,
    }
}

/// ロック・スリープの番号（変わったら、前に見たとき以降にそれがあった）。
pub fn counts() -> (u64, u64) {
    (LOCKS.load(Ordering::SeqCst), SLEEPS.load(Ordering::SeqCst))
}

/// 前に見た番号と今の番号から、その間に起きたこと（スリープを先に）。
pub fn events_between(before: (u64, u64), now: (u64, u64)) -> Vec<Event> {
    let mut v = vec![];
    if now.1 != before.1 {
        v.push(Event::Sleep);
    }
    if now.0 != before.0 {
        v.push(Event::Lock);
    }
    v
}

fn run() {
    let mut was_locked = screen_locked();
    let (mut wall, mut mono) = (SystemTime::now(), Instant::now());
    loop {
        std::thread::sleep(EVERY);
        let (w, m) = (SystemTime::now(), Instant::now());
        if slept(wall, mono, w, m) {
            SLEEPS.fetch_add(1, Ordering::SeqCst);
        }
        (wall, mono) = (w, m);
        let locked = screen_locked();
        if locked && !was_locked {
            LOCKS.fetch_add(1, Ordering::SeqCst);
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
    fn lock_keeps_keeper_by_default_and_sleep_always_ends_it() {
        assert_eq!(OnLock::default(), OnLock::Keep);
        assert!(!ends_keeper(Event::Lock, OnLock::Keep));
        assert!(ends_keeper(Event::Lock, OnLock::End));
        assert!(ends_keeper(Event::Sleep, OnLock::Keep));
        assert!(ends_keeper(Event::Sleep, OnLock::End));
        let k: OnLock = serde_json::from_str("\"end\"").unwrap();
        assert_eq!(k, OnLock::End);
    }

    #[test]
    fn events_are_told_apart() {
        assert!(events_between((1, 1), (1, 1)).is_empty());
        assert_eq!(events_between((1, 1), (2, 1)), vec![Event::Lock]);
        assert_eq!(
            events_between((1, 1), (2, 2)),
            vec![Event::Sleep, Event::Lock]
        );
    }

    #[test]
    fn lock_query_does_not_crash() {
        let _ = screen_locked();
    }
}

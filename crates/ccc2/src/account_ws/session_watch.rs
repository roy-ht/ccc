//! スリープを見つける（workspace を強制で外し、keeper shell を終えるきっかけ。docs/ccc2-workspace.md 3.3）と、画面のロックを読む。
//!
//! - スリープの直前: IOKit の `IORegisterForSystemPower` で `kIOMessageSystemWillSleep` を受け、その場で
//!   すべての workspace を強制で外し keeper shell を終えてから、スリープを許す（`IOAllowPowerChange`。OS は最大 30 秒待つ）
//! - 取りこぼしの備え: 壁の時計（`SystemTime`）と、スリープの間は進まない時計（`Instant`。macOS では CLOCK_UPTIME_RAW）の
//!   進みの差でも、起きた後に知る
//! - 見つけるたびにスリープの番号を 1 つ進める。アカウントごとのオーケストレーターが番号の変わりを見て、使っていた Agent に知らせる
//! - 画面のロックは開け閉めのきっかけにしない（段 3・4。人間の要求 12-14）。ロック中はログインの欄を出さないためだけに読む

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime};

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
        #[cfg(all(target_os = "macos", not(test)))]
        power::start();
    });
}

/// スリープの番号（変わったら、前に見たとき以降にスリープがあった）。
pub fn sleeps() -> u64 {
    SLEEPS.load(Ordering::SeqCst)
}

fn run() {
    let (mut wall, mut mono) = (SystemTime::now(), Instant::now());
    loop {
        std::thread::sleep(EVERY);
        let (w, m) = (SystemTime::now(), Instant::now());
        if slept(wall, mono, w, m) {
            SLEEPS.fetch_add(1, Ordering::SeqCst);
        }
        (wall, mono) = (w, m);
    }
}

/// スリープの直前の処理（IOKit の通知の中で呼ぶ）: すべての workspace を強制で外し、番号を進める。
#[cfg_attr(any(test, not(target_os = "macos")), allow(dead_code))]
fn before_sleep() {
    crate::account_ws::close_all(crate::account_ws::policy::ForceWhy::Sleep);
    SLEEPS.fetch_add(1, Ordering::SeqCst);
}

/// 壁の時計の進みが、スリープの間は進まない時計の進みより `SLEEP_GAP` 以上大きいか。
pub fn slept(wall0: SystemTime, mono0: Instant, wall1: SystemTime, mono1: Instant) -> bool {
    let Ok(w) = wall1.duration_since(wall0) else {
        return false;
    };
    w > mono1.duration_since(mono0) + SLEEP_GAP
}

/// IOKit のスリープの通知（`IORegisterForSystemPower`）。専用のスレッドで CFRunLoop を回す。
#[cfg(all(target_os = "macos", not(test)))]
mod power {
    use std::ffi::c_void;
    use std::sync::atomic::{AtomicU32, Ordering};

    type IoConnect = u32;
    const CAN_SYSTEM_SLEEP: u32 = 0xe000_0270;
    const SYSTEM_WILL_SLEEP: u32 = 0xe000_0280;

    static ROOT_PORT: AtomicU32 = AtomicU32::new(0);

    #[link(name = "IOKit", kind = "framework")]
    unsafe extern "C" {
        fn IORegisterForSystemPower(
            refcon: *mut c_void,
            port: *mut *mut c_void,
            callback: extern "C" fn(*mut c_void, u32, u32, *mut c_void),
            notifier: *mut u32,
        ) -> IoConnect;
        fn IONotificationPortGetRunLoopSource(port: *mut c_void) -> *mut c_void;
        fn IOAllowPowerChange(kernel_port: IoConnect, id: isize) -> i32;
    }
    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        static kCFRunLoopDefaultMode: *const c_void;
        fn CFRunLoopGetCurrent() -> *mut c_void;
        fn CFRunLoopAddSource(rl: *mut c_void, source: *mut c_void, mode: *const c_void);
        fn CFRunLoopRun();
    }

    extern "C" fn on_power(_: *mut c_void, _: u32, msg: u32, arg: *mut c_void) {
        let port = ROOT_PORT.load(Ordering::SeqCst);
        match msg {
            // 何もしない時間の後のスリープの問い合わせ: 断らない（止めたいときは keep_awake の assertion で止める）
            CAN_SYSTEM_SLEEP => unsafe {
                IOAllowPowerChange(port, arg as isize);
            },
            SYSTEM_WILL_SLEEP => {
                super::before_sleep();
                unsafe {
                    IOAllowPowerChange(port, arg as isize);
                }
            }
            _ => {}
        }
    }

    pub fn start() {
        let _ = std::thread::Builder::new()
            .name("ccc2-power-watch".into())
            .spawn(|| {
                // SAFETY: IOKit・CoreFoundation の作法どおり。登録したものはプロセスが終わるまで持つ
                unsafe {
                    let mut port: *mut c_void = std::ptr::null_mut();
                    let mut notifier: u32 = 0;
                    let root = IORegisterForSystemPower(
                        std::ptr::null_mut(),
                        &mut port,
                        on_power,
                        &mut notifier,
                    );
                    if root == 0 || port.is_null() {
                        eprintln!(
                            "ccc2: スリープの通知を受けられません（起きた後に時計の差で知ります）"
                        );
                        return;
                    }
                    ROOT_PORT.store(root, Ordering::SeqCst);
                    let src = IONotificationPortGetRunLoopSource(port);
                    CFRunLoopAddSource(CFRunLoopGetCurrent(), src, kCFRunLoopDefaultMode);
                    CFRunLoopRun();
                }
            });
    }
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

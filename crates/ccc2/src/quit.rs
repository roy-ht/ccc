//! ccc2 の終了の 2 つの形（docs/ccc2-app-restart.md）。
//!
//! - すべて終了（⌘Q・アプリのメニュー・Dock の「終了」・メニューバーの「ccc2 と動いているエージェントをすべて終了」）:
//!   動いているエージェントの数を出して確かめてから、すべてのアカウントのエージェントも止める
//! - アプリだけ終了（メニューバー・アプリのメニューの「アプリだけ終了」）: エージェントは実行基盤の中で動き続ける。
//!   アプリを入れ替えるとき（`just install` の後）に使う。開き直すと、動いているアカウントを引き継ぐ
//!
//! Dock の「終了」は ccc2 の action を通らず、macOS が直接アプリに終了を求める。そこで確かめるため、
//! gpui の NSApplication の delegate に `applicationShouldTerminate:` を足し、すべての終了をそこで確かめる
//! （ログアウト・再起動・システム終了のときは確かめずに終える）。

use gpui::App;
use std::sync::atomic::{AtomicU8, Ordering};

/// まだ決めていない（終了を求められたら確かめる）
const UNDECIDED: u8 = 0;
/// すべて終了（確かめた）
const ALL: u8 = 1;
/// アプリだけ終了
const APP_ONLY: u8 = 2;

static MODE: AtomicU8 = AtomicU8::new(UNDECIDED);

/// すべて終了を求める（動いているエージェントがあれば、確かめの窓を出す。やめれば何もしない）。
pub fn quit_all(cx: &App) {
    cx.quit();
}

/// 確かめずにすべて終了する（開発用の命令 `quit`）。
pub fn quit_all_now(cx: &App) {
    MODE.store(ALL, Ordering::SeqCst);
    cx.quit();
}

/// アプリだけを終える（エージェントは動き続ける）。
pub fn quit_app_only(cx: &App) {
    MODE.store(APP_ONLY, Ordering::SeqCst);
    cx.quit();
}

/// 終えるときに、エージェントも止めるか（アプリだけ終了を選んだときだけ false）。
pub fn stop_agents() -> bool {
    MODE.load(Ordering::SeqCst) != APP_ONLY
}

/// 終了を求められたとき、終えてよいか。`system` はログアウト・再起動・システム終了による終了。
fn should_terminate(system: bool) -> bool {
    match MODE.load(Ordering::SeqCst) {
        UNDECIDED => {}
        _ => return true,
    }
    if system {
        MODE.store(ALL, Ordering::SeqCst);
        return true;
    }
    let running = crate::ui::workspace::running_agents();
    let ok = match crate::ui::workspace::quit_all_message(&running) {
        None => true,
        Some((title, detail)) => crate::tray::confirm(&title, &detail, "すべて終了", "キャンセル"),
    };
    if ok {
        MODE.store(ALL, Ordering::SeqCst);
    }
    ok
}

#[cfg(target_os = "macos")]
// objc 0.2 のマクロが古い cfg を使うため
#[allow(unexpected_cfgs)]
mod imp {
    use objc::runtime::{Object, Sel, class_addMethod, object_getClass};
    use objc::{class, msg_send, sel, sel_impl};

    type Id = *mut Object;
    /// NSApplicationTerminateReply
    const TERMINATE_CANCEL: usize = 0;
    const TERMINATE_NOW: usize = 1;

    /// 4 文字の Apple Event のキーワード（`'why?'` など）。
    const fn four(s: &[u8; 4]) -> u32 {
        u32::from_be_bytes(*s)
    }

    /// 今の終了が、ログアウト・再起動・システム終了によるものか（quit の Apple Event に理由が付く）。
    unsafe fn system_quit() -> bool {
        unsafe {
            let mgr: Id = msg_send![class!(NSAppleEventManager), sharedAppleEventManager];
            let ev: Id = msg_send![mgr, currentAppleEvent];
            if ev.is_null() {
                return false;
            }
            let why: Id = msg_send![ev, attributeDescriptorForKeyword: four(b"why?")];
            !why.is_null()
        }
    }

    extern "C" fn should_terminate(_: &Object, _: Sel, _: Id) -> usize {
        let system = unsafe { system_quit() };
        if super::should_terminate(system) {
            TERMINATE_NOW
        } else {
            TERMINATE_CANCEL
        }
    }

    /// gpui の delegate に `applicationShouldTerminate:` を足す（gpui は持っていない）。
    pub fn install() {
        unsafe {
            let app: Id = msg_send![class!(NSApplication), sharedApplication];
            let delegate: Id = msg_send![app, delegate];
            if delegate.is_null() {
                eprintln!(
                    "ccc2: 終了の確かめを入れられません（NSApplication の delegate がありません）"
                );
                return;
            }
            let cls = object_getClass(delegate) as *mut objc::runtime::Class;
            let imp: extern "C" fn(&Object, Sel, Id) -> usize = should_terminate;
            // 戻り値 NSUInteger・self・_cmd・sender
            let types = c"Q@:@";
            let added = class_addMethod(
                cls,
                sel!(applicationShouldTerminate:),
                std::mem::transmute::<extern "C" fn(&Object, Sel, Id) -> usize, objc::runtime::Imp>(
                    imp,
                ),
                types.as_ptr(),
            );
            if added == objc::runtime::NO {
                eprintln!(
                    "ccc2: 終了の確かめを入れられません（applicationShouldTerminate: が既にあります）"
                );
            }
        }
    }
}

#[cfg(not(target_os = "macos"))]
mod imp {
    pub fn install() {}
}

/// 終了を確かめる仕組みを入れる（app.run の中で 1 回）。
pub use imp::install;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn app_only_skips_confirmation_and_keeps_agents() {
        MODE.store(APP_ONLY, Ordering::SeqCst);
        assert!(should_terminate(false));
        assert!(!stop_agents());
        // ログアウトなどの終了は、確かめずにエージェントも止める
        MODE.store(UNDECIDED, Ordering::SeqCst);
        assert!(should_terminate(true));
        assert!(stop_agents());
        MODE.store(UNDECIDED, Ordering::SeqCst);
    }
}

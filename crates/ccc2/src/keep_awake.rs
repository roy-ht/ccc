//! Epic Agent が動いている間、Mac が何もしない時間の後にスリープしないようにする（docs/ccc2-keep-awake.md）。
//!
//! - 動いている Epic Agent が 1 つでもあれば、macOS に「何もしなくても本体をスリープさせない」と伝える
//!   （IOPMAssertion の `PreventUserIdleSystemSleep`）。あわせて App Nap で ccc2 が遅くならないよう、
//!   NSProcessInfo の activity（`NSActivityUserInitiatedAllowingIdleSystemSleep`）を持つ
//! - ディスプレイの消灯・画面のロックは止めない（`PreventUserIdleDisplaySleep` は使わない）
//! - どちらもプロセスに結び付いていて、ccc2 が落ちても OS が外す
//! - アカウントごとのオーケストレーターが、動いている Epic Agent を `report` で知らせる。
//!   全アカウントで 1 つも無くなったら外す
//!
//! 「動いている」の決め方は `busy_agents`（作業中か、裏の作業を待っている間。止めた・確認待ち・入力待ちは除く）。
//!
//! workspace（docs/ccc2-workspace.md 4 章）: 電源につないでいる間は、workspace の使い手（印のある Epic の Agent・
//! 「Finder で開く」の人間）がいる間も止める（F311 nosleep。スリープで workspace が強制で閉じないように）。
//! 電池のときは workspace の使い手では止めない（Epic Agent の分は今までどおり電源に関わらず止める）。

use crate::orchestrator::AgentView;
use std::collections::{BTreeMap, HashMap};
use std::sync::Mutex;

/// macOS の `pmset -g assertions` に出る名前（ASCII でないと pmset は空で出す）。
pub const ASSERTION_NAME: &str = "ccc2: Epic Agent is running (keep awake)";

/// 動いている Epic Agent の名前（`epic-<ID>`）を、名前の順で返す。
///
/// 数えるのは、次のすべてに当てはまるもの:
/// - Epic Agent（Main session・ログインは数えない）で、その Epic が「実行中」（`running`）
/// - 端末が動いている（`live`）・人間が止めていない（`held` に無い）
/// - 状態が作業中（`working`）か、ターンを終えていても裏の作業（shell・サブエージェント・起き直しの予定など）を待っている
///
/// 確認待ち（`blocked`）・入力待ち（相談の答えやレビューの結果を待っている間を含む）・エラー・起動中は数えない。
pub fn busy_agents(
    agents: &HashMap<String, AgentView>,
    held: &HashMap<String, i64>,
    is_running: impl Fn(i64) -> bool,
) -> Vec<String> {
    let mut out: Vec<String> = agents
        .iter()
        .filter(|(name, a)| {
            crate::launch::epic_id_of_agent(name).is_some()
                && a.live
                && !held.contains_key(name.as_str())
                && match a.status.as_ref().map(|s| s.state.as_str()) {
                    Some("working") => true,
                    Some("idle") | Some("done") => !a.background.is_empty(),
                    _ => false,
                }
        })
        // Epic の状態は Task Board を読むので、ほかで絞った後に確かめる
        .filter(|(name, _)| crate::launch::epic_id_of_agent(name).is_some_and(&is_running))
        .map(|(name, _)| name.clone())
        .collect();
    out.sort();
    out
}

/// 今スリープを止めている理由（アカウント → 動いている Epic Agent）。止めていなければ空。
pub fn snapshot() -> BTreeMap<String, Vec<String>> {
    STATE.lock().map(|s| s.busy.clone()).unwrap_or_default()
}

/// アカウントの動いている Epic Agent を知らせる（空なら、そのアカウントの分を外す）。
/// 全アカウントで 1 つでもあれば止め、無くなったら外す。
pub fn report(account: &str, busy: Vec<String>) {
    let Ok(mut s) = STATE.lock() else { return };
    if busy.is_empty() {
        s.busy.remove(account);
    } else {
        s.busy.insert(account.to_string(), busy);
    }
    apply(&mut s);
}

/// アカウントの workspace の使い手を知らせる（空なら、そのアカウントの分を外す）。電源につないでいる間だけ止める理由になる。
pub fn report_workspace(account: &str, users: Vec<String>) {
    let Ok(mut s) = STATE.lock() else { return };
    if users.is_empty() {
        s.ws_users.remove(account);
    } else {
        s.ws_users.insert(account.to_string(), users);
    }
    apply(&mut s);
}

/// workspace の使い手を理由に、今スリープを止めているか（画面の表示用）。
pub fn workspace_snapshot() -> BTreeMap<String, Vec<String>> {
    STATE
        .lock()
        .map(|s| {
            if s.hold.is_some() && os::on_ac() {
                s.ws_users.clone()
            } else {
                BTreeMap::new()
            }
        })
        .unwrap_or_default()
}

/// 止めるか: 動いている Epic Agent がいる、または電源につないでいて workspace の使い手がいる。
pub fn wants_hold(busy: bool, ws_users: bool, on_ac: bool) -> bool {
    busy || (ws_users && on_ac)
}

fn apply(s: &mut State) {
    let want = wants_hold(
        !s.busy.is_empty(),
        !s.ws_users.is_empty(),
        !s.ws_users.is_empty() && os::on_ac(),
    );
    match (want, s.hold.is_some()) {
        (true, false) => {
            s.hold = os::Hold::acquire();
            if s.hold.is_some() {
                eprintln!("ccc2: Epic Agent・workspace の使い手がいるので、スリープを止めます");
            }
        }
        (false, true) => {
            s.hold = None;
            eprintln!(
                "ccc2: 動いている Epic Agent・workspace の使い手（電源につないでいる間）が無くなったので、スリープの止めを外します"
            );
        }
        _ => {}
    }
}

#[derive(Default)]
struct State {
    busy: BTreeMap<String, Vec<String>>,
    /// アカウント → workspace の使い手
    ws_users: BTreeMap<String, Vec<String>>,
    hold: Option<os::Hold>,
}

static STATE: Mutex<State> = Mutex::new(State {
    busy: BTreeMap::new(),
    ws_users: BTreeMap::new(),
    hold: None,
});

/// テストのときは OS に伝えない（試験を流すたびにスリープを止めないため）。
#[cfg(any(test, not(target_os = "macos")))]
mod os {
    pub struct Hold;
    impl Hold {
        pub fn acquire() -> Option<Hold> {
            Some(Hold)
        }
    }
    pub fn on_ac() -> bool {
        true
    }
}

#[cfg(all(target_os = "macos", not(test)))]
// objc 0.2 のマクロが古い cfg を使うため
#[allow(unexpected_cfgs)]
mod os {
    use objc::runtime::Object;
    use objc::{class, msg_send, sel, sel_impl};
    use std::ffi::c_void;

    type CFStringRef = *const c_void;

    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        fn CFStringCreateWithBytes(
            alloc: *const c_void,
            bytes: *const u8,
            len: isize,
            encoding: u32,
            external: u8,
        ) -> CFStringRef;
        fn CFRelease(cf: *const c_void);
    }

    #[link(name = "IOKit", kind = "framework")]
    unsafe extern "C" {
        fn IOPMAssertionCreateWithName(
            kind: CFStringRef,
            level: u32,
            name: CFStringRef,
            id: *mut u32,
        ) -> i32;
        fn IOPMAssertionRelease(id: u32) -> i32;
        fn IOPSCopyPowerSourcesInfo() -> *const c_void;
        fn IOPSGetProvidingPowerSourceType(blob: *const c_void) -> CFStringRef;
    }

    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        fn CFStringCompare(a: CFStringRef, b: CFStringRef, options: u64) -> isize;
    }

    /// 電源アダプタにつないでいるか（`IOPSGetProvidingPowerSourceType` が "AC Power"）。読めなければ、つないでいるとみなす。
    pub fn on_ac() -> bool {
        // SAFETY: Copy で得たものは CFRelease する。Get で得た文字列は放さない
        unsafe {
            let blob = IOPSCopyPowerSourcesInfo();
            if blob.is_null() {
                return true;
            }
            let t = IOPSGetProvidingPowerSourceType(blob);
            let ac = if t.is_null() {
                true
            } else {
                let want = cfstr("AC Power");
                let eq = CFStringCompare(t, want, 0) == 0;
                CFRelease(want);
                eq
            };
            CFRelease(blob);
            ac
        }
    }

    const UTF8: u32 = 0x0800_0100;
    /// kIOPMAssertionLevelOn
    const LEVEL_ON: u32 = 255;
    /// NSActivityUserInitiatedAllowingIdleSystemSleep（App Nap を止める。スリープは IOPMAssertion で止める）
    const ACTIVITY: u64 = 0x00FF_FFFF & !(1 << 20);

    fn cfstr(s: &str) -> CFStringRef {
        unsafe { CFStringCreateWithBytes(std::ptr::null(), s.as_ptr(), s.len() as isize, UTF8, 0) }
    }

    /// 持っている間だけスリープ（と App Nap）を止める。捨てると外す。
    pub struct Hold {
        assertion: Option<u32>,
        /// NSProcessInfo の activity（retain したもの）
        activity: usize,
    }

    // 持ち手は番号とポインタだけで、どのスレッドから外してもよい（NSProcessInfo はスレッドをまたいで使える）
    unsafe impl Send for Hold {}

    impl Hold {
        pub fn acquire() -> Option<Hold> {
            let assertion = unsafe {
                let kind = cfstr("PreventUserIdleSystemSleep");
                let name = cfstr(super::ASSERTION_NAME);
                let mut id = 0u32;
                let r = IOPMAssertionCreateWithName(kind, LEVEL_ON, name, &mut id);
                CFRelease(kind);
                CFRelease(name);
                if r == 0 {
                    Some(id)
                } else {
                    eprintln!(
                        "ccc2: スリープを止められませんでした（IOPMAssertionCreateWithName: {r}）"
                    );
                    None
                }
            };
            let activity = objc::rc::autoreleasepool(|| unsafe {
                let reason = super::ASSERTION_NAME;
                let s: *mut Object = msg_send![class!(NSString), alloc];
                let s: *mut Object = msg_send![s, initWithBytes: reason.as_ptr() as *const c_void
                    length: reason.len()
                    encoding: 4usize];
                let info: *mut Object = msg_send![class!(NSProcessInfo), processInfo];
                let token: *mut Object =
                    msg_send![info, beginActivityWithOptions: ACTIVITY reason: s];
                let _: () = msg_send![s, release];
                if token.is_null() {
                    0
                } else {
                    let _: *mut Object = msg_send![token, retain];
                    token as usize
                }
            });
            (assertion.is_some() || activity != 0).then_some(Hold {
                assertion,
                activity,
            })
        }
    }

    impl Drop for Hold {
        fn drop(&mut self) {
            if let Some(id) = self.assertion {
                unsafe {
                    IOPMAssertionRelease(id);
                }
            }
            if self.activity != 0 {
                objc::rc::autoreleasepool(|| unsafe {
                    let token = self.activity as *mut Object;
                    let info: *mut Object = msg_send![class!(NSProcessInfo), processInfo];
                    let _: () = msg_send![info, endActivity: token];
                    let _: () = msg_send![token, release];
                });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ccc2_board::{BgKind, BgTask};

    fn agent(state: &str, live: bool, bg: usize) -> AgentView {
        AgentView {
            live,
            status: Some(ccc2_rt::Status {
                state: state.into(),
                ..Default::default()
            }),
            background: (0..bg)
                .map(|i| BgTask {
                    kind: BgKind::Shell,
                    task_id: i.to_string(),
                    label: "cargo test".into(),
                    started_at: 0,
                    wake_at: None,
                    recurring: false,
                    last_event_at: None,
                    note: None,
                })
                .collect(),
            ..Default::default()
        }
    }

    /// 作業中・裏の作業を待っている Epic Agent だけを数える。止めた・確認待ち・入力待ち・実行中でない Epic・Main は数えない
    #[test]
    fn only_working_epic_agents_keep_the_mac_awake() {
        let agents: HashMap<String, AgentView> = [
            ("epic-1", agent("working", true, 0)),
            ("epic-2", agent("idle", true, 1)),
            ("epic-3", agent("idle", true, 0)),
            ("epic-4", agent("blocked", true, 0)),
            ("epic-5", agent("working", true, 0)),
            ("epic-6", agent("working", false, 0)),
            ("epic-7", agent("working", true, 0)),
            ("epic-8", agent("done", true, 2)),
            ("main", agent("working", true, 0)),
        ]
        .into_iter()
        .map(|(n, a)| (n.to_string(), a))
        .collect();
        // epic-7 は実行中でない（確認待ちなど）
        let held: HashMap<String, i64> = [("epic-5".to_string(), 1)].into_iter().collect();
        assert_eq!(
            busy_agents(&agents, &held, |id| id != 7),
            vec!["epic-1", "epic-2", "epic-8"]
        );
        assert!(busy_agents(&agents, &HashMap::new(), |_| false).is_empty());
    }

    /// workspace の使い手は、電源につないでいる間だけスリープを止める理由になる
    #[test]
    fn workspace_users_keep_awake_only_on_ac_power() {
        assert!(wants_hold(true, false, false));
        assert!(wants_hold(false, true, true));
        assert!(!wants_hold(false, true, false), "電池のときは止めない");
        assert!(!wants_hold(false, false, true));
    }

    /// pmset は ASCII でない名前を空で出すので、名前は ASCII にする（docs/ccc2-keep-awake.md の確かめ方で grep する）
    #[test]
    fn the_assertion_name_is_ascii() {
        assert!(ASSERTION_NAME.is_ascii() && ASSERTION_NAME.starts_with("ccc2"));
    }

    /// どのアカウントかで 1 つでもあれば止め、全部無くなったら外す
    #[test]
    fn the_hold_is_released_when_no_account_has_busy_agents() {
        report("t-a", vec!["epic-1".into()]);
        report("t-b", vec!["epic-2".into()]);
        assert!(STATE.lock().unwrap().hold.is_some());
        report("t-a", vec![]);
        assert!(STATE.lock().unwrap().hold.is_some(), "t-b がまだ動いている");
        assert_eq!(snapshot().get("t-b"), Some(&vec!["epic-2".to_string()]));
        report("t-b", vec![]);
        assert!(STATE.lock().unwrap().hold.is_none());
        assert!(snapshot().is_empty());
    }
}

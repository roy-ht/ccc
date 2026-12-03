//! メニューバー（時計や Wi-Fi が並ぶところ）の ccc2 のアイコン。
//!
//! ccc2 は常駐するアプリで、ウィンドウを閉じても動き続ける。メニューバーのアイコンから
//! アカウントのウィンドウを開き直したり、ccc2 を終了したりする（アプリだけ終了／エージェントもすべて終了。
//! docs/ccc2-app-restart.md）。
//!
//! gpui にはこの機能が無いので、macOS の NSStatusItem を直接使う。メニューを選んだことは
//! ここに溜め、アプリの側が定期的に取り出して処理する（`take_events`）。
//! 呼び出しはすべてメインスレッドから行う。

/// メニューで選ばれたこと。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TrayEvent {
    Open(String),
    Chooser,
    Settings,
    /// 動いているエージェントの数を出して確かめ、すべて止めて終える（⌘Q・Dock の「終了」と同じ）
    Quit,
    /// アプリだけを終える（エージェントは動き続ける。アプリを入れ替えるとき）
    QuitAppOnly,
}

/// メニューに並べるアカウント（ID・表示・ccc2 で動いているか）。
pub struct TrayAccount {
    pub id: String,
    pub label: String,
    pub running: bool,
}

#[cfg(target_os = "macos")]
// objc 0.2 のマクロが古い cfg を使うため
#[allow(unexpected_cfgs)]
mod imp {
    use super::{TrayAccount, TrayEvent};
    use objc::declare::ClassDecl;
    use objc::runtime::{BOOL, Class, NO, Object, Sel, YES};
    use objc::{class, msg_send, sel, sel_impl};
    use std::ffi::CString;
    use std::sync::Mutex;

    type Id = *mut Object;

    #[repr(C)]
    struct NSSize {
        width: f64,
        height: f64,
    }

    // msg_send! で構造体を渡すための型の情報
    unsafe impl objc::Encode for NSSize {
        fn encode() -> objc::Encoding {
            unsafe { objc::Encoding::from_str("{CGSize=dd}") }
        }
    }

    /// メニューの項目ごとの動き（項目の tag が添字）。
    static ACTIONS: Mutex<Vec<TrayEvent>> = Mutex::new(Vec::new());
    static EVENTS: Mutex<Vec<TrayEvent>> = Mutex::new(Vec::new());
    /// NSStatusItem と、メニューの選択を受け取るオブジェクト（アプリが終わるまで持つ）
    static ITEM: Mutex<usize> = Mutex::new(0);
    static TARGET: Mutex<usize> = Mutex::new(0);

    fn ns_string(s: &str) -> Id {
        let c = CString::new(s.replace('\0', "")).unwrap();
        unsafe { msg_send![class!(NSString), stringWithUTF8String: c.as_ptr()] }
    }

    extern "C" fn pick(_this: &Object, _: Sel, sender: Id) {
        let tag: isize = unsafe { msg_send![sender, tag] };
        let ev = ACTIONS.lock().unwrap().get(tag as usize).cloned();
        if let Some(ev) = ev {
            EVENTS.lock().unwrap().push(ev);
        }
    }

    fn target_class() -> &'static Class {
        if let Some(c) = Class::get("Ccc2TrayTarget") {
            return c;
        }
        let mut decl = ClassDecl::new("Ccc2TrayTarget", class!(NSObject)).unwrap();
        unsafe {
            decl.add_method(sel!(pick:), pick as extern "C" fn(&Object, Sel, Id));
        }
        decl.register()
    }

    pub fn install() {
        let mut item = ITEM.lock().unwrap();
        if *item != 0 {
            return;
        }
        unsafe {
            let bar: Id = msg_send![class!(NSStatusBar), systemStatusBar];
            // NSVariableStatusItemLength = -1
            let it: Id = msg_send![bar, statusItemWithLength: -1.0f64];
            let _: Id = msg_send![it, retain];
            let button: Id = msg_send![it, button];
            // ccc2 のアイコン（distribution/icon/menubar.svg から `just icon` で作る）。
            // テンプレート画像にして、メニューバーの明るさに合わせて色を変えてもらう
            static PNG: &[u8] = include_bytes!("../assets/menubar.png");
            let data: Id = msg_send![class!(NSData),
                dataWithBytes: PNG.as_ptr() as *const std::ffi::c_void
                length: PNG.len()];
            let image: Id = msg_send![class!(NSImage), alloc];
            let image: Id = msg_send![image, initWithData: data];
            if image.is_null() {
                let _: () = msg_send![button, setTitle: ns_string("ccc2")];
            } else {
                // 36px の画像を 18pt として扱う（Retina で鮮明に）
                let _: () = msg_send![image, setSize: NSSize { width: 18.0, height: 18.0 }];
                let _: () = msg_send![image, setTemplate: YES];
                let _: () = msg_send![button, setImage: image];
                let _: () = msg_send![image, release];
            }
            let _: () = msg_send![button, setToolTip: ns_string("ccc2")];
            let target: Id = msg_send![target_class(), new];
            *TARGET.lock().unwrap() = target as usize;
            *item = it as usize;
        }
    }

    unsafe fn add(menu: Id, title: &str, ev: Option<TrayEvent>) {
        let target = *TARGET.lock().unwrap() as Id;
        unsafe {
            let mi: Id = msg_send![class!(NSMenuItem), alloc];
            let mi: Id = msg_send![mi, initWithTitle: ns_string(title) action: sel!(pick:) keyEquivalent: ns_string("")];
            match ev {
                Some(ev) => {
                    let mut acts = ACTIONS.lock().unwrap();
                    let _: () = msg_send![mi, setTag: acts.len() as isize];
                    let _: () = msg_send![mi, setTarget: target];
                    acts.push(ev);
                }
                None => {
                    let enabled: BOOL = NO;
                    let _: () = msg_send![mi, setEnabled: enabled];
                }
            }
            let _: () = msg_send![menu, addItem: mi];
            let _: () = msg_send![mi, release];
        }
    }

    unsafe fn separator(menu: Id) {
        unsafe {
            let sep: Id = msg_send![class!(NSMenuItem), separatorItem];
            let _: () = msg_send![menu, addItem: sep];
        }
    }

    pub fn set_accounts(accounts: &[TrayAccount]) {
        let item = *ITEM.lock().unwrap() as Id;
        if item.is_null() {
            return;
        }
        ACTIONS.lock().unwrap().clear();
        unsafe {
            let menu: Id = msg_send![class!(NSMenu), new];
            let _: () = msg_send![menu, setAutoenablesItems: NO];
            add(menu, "ccc2", None);
            separator(menu);
            for a in accounts {
                let mark = if a.running { "● " } else { "　 " };
                add(
                    menu,
                    &format!("{mark}{}", a.label),
                    Some(TrayEvent::Open(a.id.clone())),
                );
            }
            separator(menu);
            add(menu, "アカウントを選ぶ…", Some(TrayEvent::Chooser));
            add(menu, "設定…", Some(TrayEvent::Settings));
            separator(menu);
            add(
                menu,
                super::QUIT_APP_ONLY_LABEL,
                Some(TrayEvent::QuitAppOnly),
            );
            add(menu, super::QUIT_LABEL, Some(TrayEvent::Quit));
            let _: () = msg_send![item, setMenu: menu];
            let _: () = msg_send![menu, release];
        }
    }

    pub fn take_events() -> Vec<TrayEvent> {
        std::mem::take(&mut *EVENTS.lock().unwrap())
    }

    /// 確認の窓（NSAlert）を出し、`ok` を押したら true。窓を閉じるまで待つ。
    pub fn confirm(title: &str, detail: &str, ok: &str, cancel: &str) -> bool {
        unsafe {
            // ウィンドウを閉じていても前に出す
            let app: Id = msg_send![class!(NSApplication), sharedApplication];
            let _: () = msg_send![app, activateIgnoringOtherApps: YES];
            let alert: Id = msg_send![class!(NSAlert), new];
            let _: () = msg_send![alert, setMessageText: ns_string(title)];
            let _: () = msg_send![alert, setInformativeText: ns_string(detail)];
            // NSAlertStyleCritical = 2
            let _: () = msg_send![alert, setAlertStyle: 2usize];
            // 最初のボタンが既定（Enter）。危ない方を既定にしないよう、やめるを先に置く
            let _: Id = msg_send![alert, addButtonWithTitle: ns_string(cancel)];
            let _: Id = msg_send![alert, addButtonWithTitle: ns_string(ok)];
            // NSAlertFirstButtonReturn = 1000、2 つ目は 1001
            let r: isize = msg_send![alert, runModal];
            let _: () = msg_send![alert, release];
            r == 1001
        }
    }
}

#[cfg(not(target_os = "macos"))]
mod imp {
    use super::{TrayAccount, TrayEvent};
    pub fn install() {}
    pub fn set_accounts(_: &[TrayAccount]) {}
    pub fn take_events() -> Vec<TrayEvent> {
        vec![]
    }
    pub fn confirm(_: &str, _: &str, _: &str, _: &str) -> bool {
        true
    }
}

pub use imp::{confirm, install, set_accounts, take_events};

/// エージェントもすべて止めて終える項目の名前（数を出して確かめる。⌘Q・Dock の「終了」もこれ）。
pub const QUIT_LABEL: &str = "ccc2 と動いているエージェントをすべて終了…";
/// アプリだけを終える項目の名前（アプリを入れ替えるとき）。
pub const QUIT_APP_ONLY_LABEL: &str = "アプリだけ終了（エージェントは動き続ける）";

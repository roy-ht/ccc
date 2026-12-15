//! WKWebView の窓（macOS）。GPUI の窓ではなく、AppKit の NSWindow を別に開いて、その中で画面（Excalidraw）を動かす。
//!
//! - 画面のファイルは ccc2 専用の URL scheme（`ccc2wb://app/...`）で渡す（WKURLSchemeHandler）。外のファイル・URL は読ませない
//! - 外への通信を止める: 応答の見出しの Content-Security-Policy・WKContentRuleList（ccc2wb: 以外をすべて止める）・
//!   ページの移動は ccc2wb: だけを許す（WKNavigationDelegate）・保存しないデータの置き場（nonPersistentDataStore）
//! - JS → ccc2: WKScriptMessageHandler（名前 `ccc2`）。届いたものは `take_events` で GPUI の側が受け取る
//! - ccc2 → JS: evaluateJavaScript
//!
//! AppKit の呼び出しはすべて main thread で行う（GPUI の UI の thread と同じ）。

#![allow(unexpected_cfgs)]

use block::{Block, ConcreteBlock};
use objc::declare::ClassDecl;
use objc::runtime::{BOOL, Class, NO, Object, Sel, YES};
use objc::{class, msg_send, sel, sel_impl};
use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::{CStr, CString, c_void};
use std::rc::Rc;

#[link(name = "WebKit", kind = "framework")]
unsafe extern "C" {}

type Id = *mut Object;

/// ccc2 専用の URL scheme。
pub const SCHEME: &str = "ccc2wb";

/// 応答の見出しに付ける Content-Security-Policy（画面の index.html の meta と同じもの）。
pub const CSP: &str = "default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data: blob:; font-src 'self' data: blob:; connect-src 'self' data: blob:; worker-src 'self' blob:; frame-src 'none'; object-src 'none'; base-uri 'none'; form-action 'none'";

/// WKContentRuleList: すべてを止め、ccc2wb:・data:・blob: だけを通す。
const RULES: &str = r#"[
 {"trigger":{"url-filter":".*"},"action":{"type":"block"}},
 {"trigger":{"url-filter":"^ccc2wb:"},"action":{"type":"ignore-previous-rules"}},
 {"trigger":{"url-filter":"^data:"},"action":{"type":"ignore-previous-rules"}},
 {"trigger":{"url-filter":"^blob:"},"action":{"type":"ignore-previous-rules"}}
]"#;

#[repr(C)]
#[derive(Clone, Copy)]
struct CGPoint {
    x: f64,
    y: f64,
}
#[repr(C)]
#[derive(Clone, Copy)]
struct CGSize {
    w: f64,
    h: f64,
}
#[repr(C)]
#[derive(Clone, Copy)]
struct CGRect {
    origin: CGPoint,
    size: CGSize,
}

unsafe impl objc::Encode for CGRect {
    fn encode() -> objc::Encoding {
        unsafe { objc::Encoding::from_str("{CGRect={CGPoint=dd}{CGSize=dd}}") }
    }
}

/// 画面のファイルを返す関数（パス → 中身と MIME）。
pub type Serve = Rc<dyn Fn(&str) -> Option<(Vec<u8>, String)>>;

/// 窓から届いたもの。
#[derive(Debug, Clone)]
pub enum Event {
    /// JS が送った JSON
    Message(u64, String),
    /// 窓を閉じた
    Closed(u64),
}

struct Entry {
    window: Id,
    webview: Id,
    /// URL scheme・JS の受け口・窓とページの移動の delegate（delegate は弱い参照なので、ここで持つ）
    scheme: Id,
    handler: Id,
    serve: Serve,
}

thread_local! {
    static WINDOWS: RefCell<HashMap<u64, Entry>> = RefCell::new(HashMap::new());
    static EVENTS: RefCell<Vec<Event>> = const { RefCell::new(Vec::new()) };
}

pub fn take_events() -> Vec<Event> {
    EVENTS.with(|e| std::mem::take(&mut *e.borrow_mut()))
}

fn push(ev: Event) {
    EVENTS.with(|e| e.borrow_mut().push(ev));
}

fn ns_string(s: &str) -> Id {
    let c = CString::new(s.replace('\0', "")).unwrap_or_default();
    unsafe { msg_send![class!(NSString), stringWithUTF8String: c.as_ptr()] }
}

fn to_string(ns: Id) -> String {
    if ns.is_null() {
        return String::new();
    }
    unsafe {
        let p: *const std::os::raw::c_char = msg_send![ns, UTF8String];
        if p.is_null() {
            String::new()
        } else {
            CStr::from_ptr(p).to_string_lossy().into_owned()
        }
    }
}

fn token_of(this: &Object) -> u64 {
    unsafe { *this.get_ivar::<u64>("token") }
}

// ---- WKURLSchemeHandler ----

extern "C" fn start_task(this: &Object, _: Sel, _wv: Id, task: Id) {
    let token = token_of(this);
    let serve = WINDOWS.with(|w| w.borrow().get(&token).map(|e| e.serve.clone()));
    unsafe {
        let req: Id = msg_send![task, request];
        let url: Id = msg_send![req, URL];
        let path = to_string(msg_send![url, path]);
        let found = serve.and_then(|f| f(&path));
        let (status, body, mime) = match found {
            Some((b, m)) => (200isize, b, m),
            None => (404, Vec::new(), "text/plain".to_string()),
        };
        let keys = [
            ns_string("Content-Type"),
            ns_string("Content-Security-Policy"),
            ns_string("Cache-Control"),
        ];
        let vals = [ns_string(&mime), ns_string(CSP), ns_string("no-store")];
        let dict: Id = msg_send![class!(NSDictionary),
            dictionaryWithObjects: vals.as_ptr()
            forKeys: keys.as_ptr()
            count: keys.len()];
        let resp: Id = msg_send![class!(NSHTTPURLResponse), alloc];
        let resp: Id = msg_send![resp,
            initWithURL: url
            statusCode: status
            HTTPVersion: ns_string("HTTP/1.1")
            headerFields: dict];
        let _: () = msg_send![task, didReceiveResponse: resp];
        let _: () = msg_send![resp, release];
        let data: Id = msg_send![class!(NSData),
            dataWithBytes: body.as_ptr() as *const c_void
            length: body.len()];
        let _: () = msg_send![task, didReceiveData: data];
        let _: () = msg_send![task, didFinish];
    }
}

extern "C" fn stop_task(_this: &Object, _: Sel, _wv: Id, _task: Id) {}

// ---- WKScriptMessageHandler ----

extern "C" fn did_receive(this: &Object, _: Sel, _ucc: Id, message: Id) {
    let token = token_of(this);
    unsafe {
        let body: Id = msg_send![message, body];
        let ok: BOOL = msg_send![class!(NSJSONSerialization), isValidJSONObject: body];
        if ok == NO {
            return;
        }
        let data: Id = msg_send![class!(NSJSONSerialization),
            dataWithJSONObject: body options: 0usize error: std::ptr::null_mut::<Id>()];
        if data.is_null() {
            return;
        }
        let len: usize = msg_send![data, length];
        let ptr: *const u8 = msg_send![data, bytes];
        let bytes = std::slice::from_raw_parts(ptr, len);
        push(Event::Message(
            token,
            String::from_utf8_lossy(bytes).into_owned(),
        ));
    }
}

// ---- WKNavigationDelegate: ccc2wb: 以外へは移らない ----

extern "C" fn decide_policy(_this: &Object, _: Sel, _wv: Id, action: Id, handler: *mut c_void) {
    let handler = handler as *mut Block<(isize,), ()>;
    unsafe {
        let req: Id = msg_send![action, request];
        let url: Id = msg_send![req, URL];
        let scheme = to_string(msg_send![url, scheme]);
        // WKNavigationActionPolicyCancel = 0, Allow = 1
        let policy = if scheme == SCHEME { 1 } else { 0 };
        (&*handler).call((policy,));
    }
}

// ---- NSWindowDelegate ----

extern "C" fn will_close(this: &Object, _: Sel, _note: Id) {
    push(Event::Closed(token_of(this)));
}

// ---- NSWindow: ⌘C・⌘X・⌘V・⌘W（ccc2 のメニューに「編集」が無いので、窓で受けて responder chain に流す） ----

extern "C" fn key_equivalent(this: &Object, _: Sel, ev: Id) -> BOOL {
    unsafe {
        let flags: usize = msg_send![ev, modifierFlags];
        // NSEventModifierFlagCommand = 1 << 20, Shift = 1 << 17, Option = 1 << 19, Control = 1 << 18
        let cmd_only = flags & (1 << 20) != 0 && flags & ((1 << 17) | (1 << 18) | (1 << 19)) == 0;
        if cmd_only {
            let chars = to_string(msg_send![ev, charactersIgnoringModifiers]).to_lowercase();
            let action = match chars.as_str() {
                "c" => Some(sel!(copy:)),
                "x" => Some(sel!(cut:)),
                "v" => Some(sel!(paste:)),
                "w" => Some(sel!(performClose:)),
                _ => None,
            };
            if let Some(a) = action {
                let app: Id = msg_send![class!(NSApplication), sharedApplication];
                let this_id = this as *const Object as Id;
                let target: Id = if a == sel!(performClose:) {
                    this_id
                } else {
                    std::ptr::null_mut()
                };
                let _: BOOL = msg_send![app, sendAction: a to: target from: this_id];
                return YES;
            }
        }
        msg_send![super(this, class!(NSWindow)), performKeyEquivalent: ev]
    }
}

fn class_with_token(name: &str, sup: &Class, add: impl FnOnce(&mut ClassDecl)) -> &'static Class {
    if let Some(c) = Class::get(name) {
        return c;
    }
    let mut decl = ClassDecl::new(name, sup).expect("クラスを作れる");
    decl.add_ivar::<u64>("token");
    add(&mut decl);
    decl.register()
}

fn scheme_class() -> &'static Class {
    class_with_token("Ccc2BoardScheme", class!(NSObject), |d| unsafe {
        d.add_method(
            sel!(webView:startURLSchemeTask:),
            start_task as extern "C" fn(&Object, Sel, Id, Id),
        );
        d.add_method(
            sel!(webView:stopURLSchemeTask:),
            stop_task as extern "C" fn(&Object, Sel, Id, Id),
        );
    })
}

fn handler_class() -> &'static Class {
    class_with_token("Ccc2BoardHandler", class!(NSObject), |d| unsafe {
        d.add_method(
            sel!(userContentController:didReceiveScriptMessage:),
            did_receive as extern "C" fn(&Object, Sel, Id, Id),
        );
        d.add_method(
            sel!(webView:decidePolicyForNavigationAction:decisionHandler:),
            decide_policy as extern "C" fn(&Object, Sel, Id, Id, *mut c_void),
        );
        d.add_method(
            sel!(windowWillClose:),
            will_close as extern "C" fn(&Object, Sel, Id),
        );
    })
}

fn window_class() -> &'static Class {
    class_with_token("Ccc2BoardWindow", class!(NSWindow), |d| unsafe {
        d.add_method(
            sel!(performKeyEquivalent:),
            key_equivalent as extern "C" fn(&Object, Sel, Id) -> BOOL,
        );
    })
}

fn new_with_token(cls: &Class, token: u64) -> Id {
    unsafe {
        let o: Id = msg_send![cls, new];
        (*o).set_ivar::<u64>("token", token);
        o
    }
}

/// 窓を開く（`token` で以後の呼び出しと届いたものを見分ける）。`dev` なら Web Inspector を使える。
pub fn open(token: u64, title: &str, serve: Serve, dev: bool) {
    unsafe {
        let config: Id = msg_send![class!(WKWebViewConfiguration), new];
        let store: Id = msg_send![class!(WKWebsiteDataStore), nonPersistentDataStore];
        let _: () = msg_send![config, setWebsiteDataStore: store];
        let scheme = new_with_token(scheme_class(), token);
        let _: () = msg_send![config, setURLSchemeHandler: scheme forURLScheme: ns_string(SCHEME)];
        let handler = new_with_token(handler_class(), token);
        let ucc: Id = msg_send![config, userContentController];
        let _: () = msg_send![ucc, addScriptMessageHandler: handler name: ns_string("ccc2")];
        if dev {
            let prefs: Id = msg_send![config, preferences];
            let yes: Id = msg_send![class!(NSNumber), numberWithBool: YES];
            let _: () = msg_send![prefs, setValue: yes forKey: ns_string("developerExtrasEnabled")];
        }

        let rect = CGRect {
            origin: CGPoint { x: 0.0, y: 0.0 },
            size: CGSize {
                w: 1280.0,
                h: 820.0,
            },
        };
        let webview: Id = msg_send![class!(WKWebView), alloc];
        let webview: Id = msg_send![webview, initWithFrame: rect configuration: config];
        let _: () = msg_send![webview, setNavigationDelegate: handler];
        if dev {
            let ok: BOOL = msg_send![webview, respondsToSelector: sel!(setInspectable:)];
            if ok == YES {
                let _: () = msg_send![webview, setInspectable: YES];
            }
        }

        let window: Id = msg_send![window_class(), alloc];
        // titled | closable | miniaturizable | resizable、NSBackingStoreBuffered = 2
        let window: Id = msg_send![window,
            initWithContentRect: rect
            styleMask: 15usize
            backing: 2usize
            defer: NO];
        (*window).set_ivar::<u64>("token", token);
        let _: () = msg_send![window, setReleasedWhenClosed: NO];
        let _: () = msg_send![window, setTitle: ns_string(title)];
        let _: () = msg_send![window, setContentView: webview];
        let _: () = msg_send![window, setDelegate: handler];
        let _: () = msg_send![window, center];
        let _: () = msg_send![window, makeKeyAndOrderFront: std::ptr::null_mut::<Object>()];

        WINDOWS.with(|w| {
            w.borrow_mut().insert(
                token,
                Entry {
                    window,
                    webview,
                    scheme,
                    handler,
                    serve,
                },
            )
        });

        // 通信を止める決まり（WKContentRuleList）を付けてから読み込む。付けられなければ読み込まない
        let wv = webview as usize;
        let ucc_ptr = ucc as usize;
        let done = ConcreteBlock::new(move |list: Id, _err: Id| {
            let webview = wv as Id;
            if list.is_null() {
                let html = "<meta charset=utf-8><p style='font:14px sans-serif;padding:24px'>通信を止める決まり（WKContentRuleList）を用意できなかったため、ホワイトボードを開けませんでした。</p>";
                let _: Id = msg_send![webview, loadHTMLString: ns_string(html) baseURL: std::ptr::null_mut::<Object>()];
                return;
            }
            let _: () = msg_send![ucc_ptr as Id, addContentRuleList: list];
            let url: Id = msg_send![class!(NSURL), URLWithString: ns_string(&format!("{SCHEME}://app/index.html"))];
            let req: Id = msg_send![class!(NSURLRequest), requestWithURL: url];
            let _: Id = msg_send![webview, loadRequest: req];
        });
        let done = done.copy();
        let rules_store: Id = msg_send![class!(WKContentRuleListStore), defaultStore];
        let _: () = msg_send![rules_store,
            compileContentRuleListForIdentifier: ns_string("ccc2-whiteboard-offline")
            encodedContentRuleList: ns_string(RULES)
            completionHandler: &*done];
        let _: () = msg_send![config, release];
    }
}

/// JS を走らせる（答えは待たない。答えは JS が postMessage で返す）。
pub fn eval(token: u64, js: &str) {
    let wv = WINDOWS.with(|w| w.borrow().get(&token).map(|e| e.webview));
    if let Some(wv) = wv {
        unsafe {
            let _: () = msg_send![wv,
                evaluateJavaScript: ns_string(js)
                completionHandler: std::ptr::null_mut::<c_void>()];
        }
    }
}

/// 前に出す。
pub fn focus(token: u64) -> bool {
    let win = WINDOWS.with(|w| w.borrow().get(&token).map(|e| e.window));
    match win {
        Some(win) => {
            unsafe {
                let _: () = msg_send![win, makeKeyAndOrderFront: std::ptr::null_mut::<Object>()];
            }
            true
        }
        None => false,
    }
}

/// 閉じた窓の後片付け（Closed を受けた後に呼ぶ）。
pub fn release(token: u64) {
    let e = WINDOWS.with(|w| w.borrow_mut().remove(&token));
    if let Some(e) = e {
        unsafe {
            let _: () = msg_send![e.window, setDelegate: std::ptr::null_mut::<Object>()];
            let _: () = msg_send![e.webview, setNavigationDelegate: std::ptr::null_mut::<Object>()];
            let config: Id = msg_send![e.webview, configuration];
            let ucc: Id = msg_send![config, userContentController];
            let _: () = msg_send![ucc, removeScriptMessageHandlerForName: ns_string("ccc2")];
            let _: () = msg_send![e.window, setContentView: std::ptr::null_mut::<Object>()];
            let _: () = msg_send![e.webview, release];
            let _: () = msg_send![e.window, release];
            let _: () = msg_send![e.handler, release];
            let _: () = msg_send![e.scheme, release];
        }
    }
}

/// 窓の題を変える。
pub fn set_title(token: u64, title: &str) {
    let win = WINDOWS.with(|w| w.borrow().get(&token).map(|e| e.window));
    if let Some(win) = win {
        unsafe {
            let _: () = msg_send![win, setTitle: ns_string(title)];
        }
    }
}

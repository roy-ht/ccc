//! ghtkn の agent の支え（specs/ccc2/github-pr-review.md 4 章）。agent はユーザーに 1 つなので、
//! アカウントをまたいで 1 つの見張り（このモジュールの状態）が持つ。
//!
//! - 1 分ごとと頼まれたときに、socket に STATUS だけを送って状態を読む（知らない版なら支えを止める）
//! - `manage_agent` の取り方があり、agent が動いていなければ、切り離した子として起動する（案 C。launchd は使わない）。
//!   ccc2 が起動した agent が 0 以外で終われば、10 分に 3 回まで起動し直す（GUI が開いている間だけ）
//! - locked なら画面に unlock の窓を出す。パスフレーズは窓から受け取り、pty に書いたらすぐ捨てる
//! - ログインが要るなら、人間がボタンを押したときだけ device flow（`ghtkn auth`）を始める
//! - ccc2 の終了では既定で止めない（`stop_on_exit` の取り方があれば、ccc2 が起動した agent だけ止める）

use ccc2_github::ghtkn::{
    self as gk, AgentStatus, AuthEvent, DeviceCode, StatusError, UnlockResult,
};
use ccc2_github::source::SourceDef;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};

/// 起動し直す回数の上限（`RESTART_WINDOW_MS` の間に）。
const RESTART_LIMIT: usize = 3;
const RESTART_WINDOW_MS: i64 = 10 * 60 * 1000;
/// パスフレーズを続けて間違えてよい回数（ghtkn には制限が無いので ccc2 が止める）。
pub const UNLOCK_TRIES: u32 = 5;

/// agent の状態（画面に出す）。
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum AgentState {
    #[default]
    Unknown,
    NotRunning,
    Locked {
        initialized: bool,
    },
    Unlocked {
        refresh: bool,
    },
    /// 知らないやり取りの版（支えを止める）
    Unsupported {
        message: String,
    },
    Error {
        message: String,
    },
}

impl AgentState {
    pub fn label(&self) -> String {
        match self {
            AgentState::Unknown => "まだ確かめていません".into(),
            AgentState::NotRunning => "動いていません".into(),
            AgentState::Locked { initialized: false } => {
                "locked（初めての unlock。パスフレーズを決めます）".into()
            }
            AgentState::Locked { .. } => "locked（unlock が要ります）".into(),
            AgentState::Unlocked { refresh: true } => "unlock 済み（refresh あり）".into(),
            AgentState::Unlocked { refresh: false } => "unlock 済み（refresh なし）".into(),
            AgentState::Unsupported { message } | AgentState::Error { message } => message.clone(),
        }
    }
}

/// device flow の窓の中身。
#[derive(Debug, Clone, Default)]
pub struct AuthView {
    pub app: Option<String>,
    /// ログインし直す（revoke → auth）か
    pub relogin: bool,
    /// ログインし直すきっかけの取り方の名前（自動で始めたとき）
    pub source: Option<String>,
    /// 組織の SSO の認可の URL（`X-GitHub-SSO` の見出しから。分かれば）
    pub sso_url: Option<String>,
    /// `ghtkn revoke` が済んだ（Some(成功したか)）
    pub revoked: Option<bool>,
    pub code: Option<DeviceCode>,
    /// 終わった（成功したか, 最後の文）
    pub done: Option<(bool, String)>,
    pub pid: Option<u32>,
    /// 窓を隠した（帯の「ログインの窓を開く」で出し直す）
    pub hidden: bool,
    /// 何回目のログインか（やめた後に前のログインの知らせが来ても混ぜない）
    pub serial: u64,
}

/// 画面と共有する状態。
#[derive(Debug, Clone, Default)]
pub struct GhtknView {
    /// ghtkn の取り方を使う Project があるか（無ければ見張らない）
    pub wanted: bool,
    /// agent の管理を任されているか（`manage_agent: true` の取り方がある）
    pub manage: bool,
    /// ccc2 の終了で、ccc2 が起動した agent を止めるか
    pub stop_on_exit: bool,
    /// 見張りの対象の App（device flow の既定）
    pub app: Option<String>,
    pub exe: Option<PathBuf>,
    pub cli_version: Option<String>,
    pub agent: AgentState,
    pub agent_version: Option<String>,
    /// ccc2 が起動した agent の pid
    pub started_pid: Option<u32>,
    /// 起動し直した時刻（ミリ秒）
    pub restarts: Vec<i64>,
    /// 起動し直しをやめた理由（10 分に 3 回を超えた・人間が止めた）
    pub gave_up: Option<String>,
    /// unlock の窓を出す
    pub unlock_wanted: bool,
    /// 窓で「後で」を押した（locked のままでも出し直さない。unlock 済み・止まった・起動し直したと分かったら戻す）
    pub unlock_dismissed: bool,
    pub unlock_busy: bool,
    pub unlock_error: Option<String>,
    pub unlock_fails: u32,
    pub auth: Option<AuthView>,
    /// 最後に確かめた時刻
    pub checked_at: i64,
    pub rev: u64,
}

impl GhtknView {
    /// CLI と agent の版が違う（ghtkn を更新した）。
    pub fn version_mismatch(&self) -> bool {
        matches!((&self.cli_version, &self.agent_version), (Some(c), Some(a)) if !a.is_empty() && c != a)
    }
}

pub type ViewRef = Arc<Mutex<GhtknView>>;

static VIEW: OnceLock<ViewRef> = OnceLock::new();

pub fn view() -> ViewRef {
    VIEW.get_or_init(Default::default).clone()
}

fn bump(v: &mut GhtknView) {
    v.rev += 1;
}

fn root() -> PathBuf {
    crate::config::root()
}

fn state_file() -> PathBuf {
    root().join("ghtkn-agent.json")
}

pub fn log_file() -> PathBuf {
    root().join("logs").join("ghtkn-agent.log")
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Started {
    pid: u32,
    at: i64,
}

fn path_env() -> std::ffi::OsString {
    crate::search_path::current().into()
}

fn home() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_default()
}

fn socket() -> PathBuf {
    gk::socket_path(&|k: &str| std::env::var(k).ok(), &home())
}

fn which_ghtkn() -> Option<PathBuf> {
    ccc2_github::source::SystemExec {
        path: Some(path_env()),
    }
    .which("ghtkn")
}

/// Hub が見つけた ghtkn の取り方を知らせる（何度呼んでもよい）。最初の呼び出しで見張りを起こす。
pub fn register(defs: &[SourceDef]) {
    let v = view();
    let mut g = v.lock().unwrap();
    let mut wanted = false;
    let mut manage = false;
    let mut stop = false;
    let mut app = None;
    for d in defs {
        if let SourceDef::Ghtkn {
            app: a,
            manage_agent,
            stop_on_exit,
            ..
        } = d
        {
            wanted = true;
            manage |= *manage_agent;
            stop |= *stop_on_exit;
            if app.is_none() {
                app = a.clone();
            }
        }
    }
    let first = wanted && !g.wanted;
    g.wanted |= wanted;
    g.manage |= manage;
    g.stop_on_exit |= stop;
    if g.app.is_none() {
        g.app = app;
    }
    drop(g);
    if first {
        static STARTED: std::sync::Once = std::sync::Once::new();
        STARTED.call_once(|| {
            let _ = std::thread::Builder::new()
                .name("ccc2-ghtkn".into())
                .spawn(watch_loop);
        });
    }
}

fn watch_loop() {
    // 前に ccc2 が起動した agent（ccc2 を起動し直した後も、止めるときに使う）
    if let Some(s) = std::fs::read_to_string(state_file())
        .ok()
        .and_then(|s| serde_json::from_str::<Started>(&s).ok())
        && unsafe { libc::kill(s.pid as i32, 0) } == 0
    {
        view().lock().unwrap().started_pid = Some(s.pid);
    }
    let mut last_version_check = 0i64;
    loop {
        let now = ccc2_board::now_ms();
        if now - last_version_check > 10 * 60 * 1000 {
            last_version_check = now;
            refresh_cli_version();
        }
        check(now);
        // 1 分ごと。頼まれたら（check_now）早める
        for _ in 0..60 {
            std::thread::sleep(std::time::Duration::from_secs(1));
            if std::mem::take(&mut *WAKE.lock().unwrap()) {
                break;
            }
        }
    }
}

static WAKE: Mutex<bool> = Mutex::new(false);

/// すぐ確かめ直す（トークンを取る前・unlock の後など）。
pub fn check_now() {
    *WAKE.lock().unwrap() = true;
}

fn refresh_cli_version() {
    let exe = which_ghtkn();
    let ver = exe.as_ref().and_then(|e| {
        std::process::Command::new(e)
            .arg("--version")
            .env("NO_COLOR", "1")
            .stdin(std::process::Stdio::null())
            .output()
            .ok()
            .and_then(|o| {
                gk::parse_cli_version(&format!(
                    "{}{}",
                    String::from_utf8_lossy(&o.stdout),
                    String::from_utf8_lossy(&o.stderr)
                ))
            })
    });
    let v = view();
    let mut g = v.lock().unwrap();
    g.exe = exe;
    g.cli_version = ver;
    bump(&mut g);
}

/// STATUS を読んで状態を合わせ、要るなら起動する。
fn check(now: i64) {
    let st = gk::status(&socket());
    let v = view();
    let mut g = v.lock().unwrap();
    g.checked_at = now;
    apply_status(&mut g, st);
    let start =
        g.manage && g.agent == AgentState::NotRunning && g.gave_up.is_none() && g.exe.is_some();
    bump(&mut g);
    drop(g);
    if start {
        start_agent(now);
    }
}

/// STATUS の結果を状態にする（試験できるよう分ける）。
pub fn apply_status(g: &mut GhtknView, st: Result<AgentStatus, StatusError>) {
    match st {
        Ok(s) => {
            g.agent_version = Some(s.version.clone());
            g.agent = if s.locked {
                AgentState::Locked {
                    initialized: s.initialized,
                }
            } else {
                AgentState::Unlocked {
                    refresh: s.refresh_token_enabled,
                }
            };
            if s.locked && g.wanted && !g.unlock_dismissed {
                g.unlock_wanted = true;
            }
            if !s.locked {
                g.unlock_wanted = false;
                g.unlock_dismissed = false;
                g.unlock_fails = 0;
                g.unlock_error = None;
            }
        }
        Err(StatusError::NotRunning) => {
            g.agent = AgentState::NotRunning;
            g.agent_version = None;
            g.unlock_dismissed = false;
        }
        Err(e @ StatusError::Unsupported(_)) => {
            g.agent = AgentState::Unsupported {
                message: e.to_string(),
            };
        }
        Err(e) => {
            g.agent = AgentState::Error {
                message: e.to_string(),
            }
        }
    }
}

/// 起動し直してよいか（10 分に 3 回まで）。`restarts` を古いものから捨てる。
pub fn may_restart(restarts: &mut Vec<i64>, now: i64) -> bool {
    restarts.retain(|t| now - t < RESTART_WINDOW_MS);
    restarts.len() < RESTART_LIMIT
}

/// agent を切り離した子として起動する（ccc2 の中で 1 つに限る。起動の前に STATUS で確かめる）。
fn start_agent(now: i64) {
    static STARTING: Mutex<bool> = Mutex::new(false);
    let mut busy = STARTING.lock().unwrap();
    if *busy {
        return;
    }
    if gk::status(&socket()).is_ok() {
        return;
    }
    let Some(exe) = view().lock().unwrap().exe.clone() else {
        return;
    };
    *busy = true;
    drop(busy);
    let on_exit = Box::new(move |code: Option<i32>| on_agent_exit(code));
    let r = gk::start_agent(&exe, &log_file(), Some(&path_env()), on_exit);
    let v = view();
    let mut g = v.lock().unwrap();
    match r {
        Ok(pid) => {
            g.started_pid = Some(pid);
            g.agent = AgentState::Locked { initialized: true };
            g.unlock_wanted = true;
            g.unlock_dismissed = false;
            let _ = ccc2_perm::write(
                state_file(),
                serde_json::to_string(&Started { pid, at: now }).unwrap_or_default(),
            );
        }
        Err(e) => {
            g.agent = AgentState::Error {
                message: format!(
                    "ghtkn の agent を起動できません: {e}（ログ: {}）",
                    log_file().display()
                ),
            };
        }
    }
    bump(&mut g);
    drop(g);
    *STARTING.lock().unwrap() = false;
    // 起動の直後の状態を読む（少し待つ）
    std::thread::spawn(|| {
        std::thread::sleep(std::time::Duration::from_secs(2));
        check_now();
    });
}

/// ccc2 が起動した agent が終わった。0 なら人間が止めたとみなし、0 以外なら上限まで起動し直す。
fn on_agent_exit(code: Option<i32>) {
    let now = ccc2_board::now_ms();
    let v = view();
    let mut g = v.lock().unwrap();
    g.started_pid = None;
    let _ = std::fs::remove_file(state_file());
    g.agent = AgentState::NotRunning;
    if code == Some(0) {
        g.gave_up = Some("ghtkn の agent が止められました（ccc2 は起動し直しません。画面の「起動する」で起動できます）".into());
    } else if may_restart(&mut g.restarts, now) {
        g.restarts.push(now);
    } else {
        g.gave_up = Some(format!(
            "ghtkn の agent が起動できません（10 分に {RESTART_LIMIT} 回を超えて落ちました。ログ: {}）",
            log_file().display()
        ));
    }
    bump(&mut g);
    drop(g);
    check_now();
}

/// 画面の「起動する」（止めた・あきらめた後に人間が押したとき）。
pub fn start_by_human() {
    let v = view();
    let mut g = v.lock().unwrap();
    g.gave_up = None;
    g.restarts.clear();
    g.manage = true;
    drop(g);
    std::thread::spawn(|| start_agent(ccc2_board::now_ms()));
}

/// 画面の「起動し直す」（版が違うとき。人間が押したときだけ。人間が起動した agent でも）。stop → start → unlock。
pub fn restart_by_human() {
    std::thread::spawn(|| {
        let exe = view().lock().unwrap().exe.clone();
        if let Some(exe) = exe {
            let _ = std::process::Command::new(&exe)
                .args(["agent", "stop"])
                .env("PATH", path_env())
                .stdin(std::process::Stdio::null())
                .output();
        }
        for _ in 0..20 {
            if gk::status(&socket()).is_err() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(250));
        }
        {
            let v = view();
            let mut g = v.lock().unwrap();
            g.gave_up = None;
            g.restarts.clear();
        }
        start_agent(ccc2_board::now_ms());
    });
}

/// 窓で入れたパスフレーズで unlock する（裏のスレッドで。`pass` は書いたら塗りつぶす）。
pub fn unlock(mut pass: String, on_done: impl FnOnce() + Send + 'static) {
    let v = view();
    let exe = {
        let mut g = v.lock().unwrap();
        if g.unlock_busy || g.unlock_fails >= UNLOCK_TRIES {
            ccc2_github::secret::wipe(&mut pass);
            return;
        }
        g.unlock_busy = true;
        g.unlock_error = None;
        bump(&mut g);
        g.exe.clone()
    };
    std::thread::spawn(move || {
        let r = match exe {
            Some(exe) => gk::unlock(&exe, &mut pass, Some(&path_env())),
            None => {
                ccc2_github::secret::wipe(&mut pass);
                UnlockResult::Failed("ghtkn が見つかりません（PATH を確かめてください）".into())
            }
        };
        let v = view();
        let mut g = v.lock().unwrap();
        g.unlock_busy = false;
        apply_unlock(&mut g, r);
        bump(&mut g);
        drop(g);
        check_now();
        on_done();
    });
}

/// unlock の結果を状態にする（試験できるよう分ける）。
pub fn apply_unlock(g: &mut GhtknView, r: UnlockResult) {
    match r {
        UnlockResult::Unlocked => {
            g.unlock_wanted = false;
            g.unlock_fails = 0;
            g.unlock_error = None;
            g.agent = AgentState::Unlocked { refresh: true };
        }
        UnlockResult::Incorrect => {
            g.unlock_fails += 1;
            g.unlock_error = Some(if g.unlock_fails >= UNLOCK_TRIES {
                format!(
                    "パスフレーズが {UNLOCK_TRIES} 回違いました。しばらくしてから、もう一度押してください"
                )
            } else {
                "パスフレーズが違います".into()
            });
        }
        UnlockResult::RefreshPrompt => {
            g.unlock_error = Some("ghtkn が保存した refresh token を捨てるか聞いてきたので、N と答えて止めました（--enable-refresh を付けても出ました）。端末で ghtkn agent unlock --enable-refresh を確かめてください".into());
        }
        UnlockResult::Failed(m) => g.unlock_error = Some(m),
    }
}

/// 窓の「後で」: パスフレーズの間違いの数を戻して窓を閉じる。locked のままの確かめ直しでは出し直さない
/// （画面の「unlock…」で開ける。agent が unlock された・止まった・起動し直した後に locked と分かったら、また出す）。
pub fn dismiss_unlock() {
    let v = view();
    let mut g = v.lock().unwrap();
    dismiss(&mut g);
    bump(&mut g);
}

/// 「後で」を状態にする（試験できるよう分ける）。
pub fn dismiss(g: &mut GhtknView) {
    g.unlock_dismissed = true;
    g.unlock_wanted = false;
    g.unlock_fails = 0;
    g.unlock_error = None;
}

/// 「GitHub にログイン（ghtkn）」: 人間が押したときだけ device flow を始める。
/// `on_event` は進むたびに呼ぶ（終わったら Some(成功したか)）。
pub fn start_login(on_event: impl Fn(Option<bool>) + Send + 'static) {
    let app = view().lock().unwrap().app.clone();
    begin(app, None, None, false, on_event);
}

/// 「ログインし直す（revoke → auth）」: `ghtkn revoke <app>` で古いトークンを GitHub の側でも取り消して
/// 消し、`ghtkn auth <app>` で取り直す（revoke で refresh token も消えるので、device flow になる）。
/// SAML の取り消しの 403 が取り直しの後も続いたとき（自動）と、人間がボタンを押したときに呼ぶ。
/// `source` は取り方の名前、`sso_url` は組織の SSO の認可の URL（分かれば）。すでに動いていれば何もせず false。
pub fn start_relogin(
    app: Option<String>,
    source: Option<String>,
    sso_url: Option<String>,
    on_event: impl Fn(Option<bool>) + Send + 'static,
) -> bool {
    begin(app, source, sso_url, true, on_event)
}

fn begin(
    app: Option<String>,
    source: Option<String>,
    sso_url: Option<String>,
    relogin: bool,
    on_event: impl Fn(Option<bool>) + Send + 'static,
) -> bool {
    let v = view();
    let serial;
    let exe = {
        let mut g = v.lock().unwrap();
        if g.auth.as_ref().is_some_and(|a| a.done.is_none()) {
            return false;
        }
        static GEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        serial = GEN.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        g.auth = Some(AuthView {
            app: app.clone(),
            source,
            sso_url,
            relogin,
            serial,
            ..Default::default()
        });
        bump(&mut g);
        g.exe.clone().or_else(which_ghtkn)
    };
    let Some(exe) = exe else {
        let mut g = v.lock().unwrap();
        if let Some(a) = g.auth.as_mut() {
            a.done = Some((false, "ghtkn が見つかりません".into()));
        }
        bump(&mut g);
        drop(g);
        on_event(Some(false));
        return true;
    };
    let (tx, rx) = std::sync::mpsc::channel();
    if relogin {
        gk::start_relogin(&exe, app.as_deref(), Some(&path_env()), tx);
    } else {
        match gk::start_auth(&exe, app.as_deref(), Some(&path_env()), tx.clone()) {
            Ok(pid) => {
                let _ = tx.send(AuthEvent::Started(pid));
            }
            Err(e) => {
                let _ = tx.send(AuthEvent::Done {
                    ok: false,
                    message: format!("ghtkn auth を起動できません: {e}"),
                });
            }
        }
        drop(tx);
    }
    std::thread::spawn(move || {
        for ev in rx {
            let v = view();
            let mut g = v.lock().unwrap();
            // 窓を閉じた（やめた）後の知らせは捨てる。後から起動した auth は止める
            let Some(a) = g.auth.as_mut().filter(|a| a.serial == serial) else {
                if let AuthEvent::Started(pid) = ev {
                    unsafe { libc::kill(pid as i32, libc::SIGTERM) };
                }
                continue;
            };
            let fin = apply_auth_event(a, ev);
            bump(&mut g);
            drop(g);
            on_event(fin);
        }
    });
    true
}

/// device flow の進み具合を窓の中身にする（試験できるよう分ける）。終わったら Some(成功したか)。
pub fn apply_auth_event(a: &mut AuthView, ev: AuthEvent) -> Option<bool> {
    match ev {
        AuthEvent::Revoked(r) => {
            a.revoked = Some(r.is_ok());
            None
        }
        AuthEvent::Started(pid) => {
            if a.done.is_none() {
                a.pid = Some(pid);
            }
            None
        }
        AuthEvent::Code(c) => {
            a.code = Some(c);
            None
        }
        AuthEvent::Done { ok, message } => {
            a.done = Some((ok, message));
            a.pid = None;
            Some(ok)
        }
    }
}

/// device flow をやめる（窓を閉じたとき）。
pub fn cancel_login() {
    let v = view();
    let mut g = v.lock().unwrap();
    if let Some(a) = g.auth.take()
        && a.done.is_none()
        && let Some(pid) = a.pid
    {
        unsafe { libc::kill(pid as i32, libc::SIGTERM) };
    }
    bump(&mut g);
}

/// 画面確認用（`CCC2_DEV_CMD` の `gh-auth demo`）: ghtkn を流さずに、ログインし直しの窓の中身を置く（架空の値）。
pub fn demo_relogin(stage: &str, sso_url: Option<String>) {
    let mut a = AuthView {
        app: Some("example-app".into()),
        relogin: true,
        source: Some("work".into()),
        sso_url,
        ..Default::default()
    };
    let code = DeviceCode {
        code: "WXYZ-5678".into(),
        url: "https://github.com/login/device?skip_account_picker=true".into(),
        expires_at: Some(ccc2_board::now_ms() + 14 * 60 * 1000),
    };
    match stage {
        "revoking" => {}
        "code" => {
            a.revoked = Some(true);
            a.code = Some(code);
        }
        "done" => {
            a.revoked = Some(true);
            a.code = Some(code);
            a.done = Some((true, "authenticated".into()));
        }
        _ => {
            a.revoked = Some(false);
            a.done = Some((false, "ghtkn revoke が失敗しました: agent is locked".into()));
        }
    }
    let v = view();
    let mut g = v.lock().unwrap();
    g.auth = Some(a);
    bump(&mut g);
}

/// 窓を閉じずに隠す（自動で始めたログインし直しを、人間が後で開けるように）。動いていなければ閉じる。
pub fn hide_login() {
    let v = view();
    let mut g = v.lock().unwrap();
    match g.auth.as_mut() {
        Some(a) if a.done.is_none() => a.hidden = true,
        _ => g.auth = None,
    }
    bump(&mut g);
}

/// 隠した窓を出し直す。
pub fn show_login() {
    let v = view();
    let mut g = v.lock().unwrap();
    if let Some(a) = g.auth.as_mut() {
        a.hidden = false;
    }
    bump(&mut g);
}

/// ccc2 を終えるとき: `stop_on_exit` なら、ccc2 が起動した agent だけ止める（既定は止めない）。
pub fn on_quit() {
    let Some(v) = VIEW.get() else {
        return;
    };
    let g = v.lock().unwrap();
    if g.stop_on_exit
        && let Some(pid) = g.started_pid
    {
        unsafe { libc::kill(pid as i32, libc::SIGTERM) };
        let _ = std::fs::remove_file(state_file());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restarts_are_limited_to_three_in_ten_minutes() {
        let mut r = vec![];
        for i in 0..3 {
            assert!(may_restart(&mut r, i * 1000));
            r.push(i * 1000);
        }
        assert!(!may_restart(&mut r, 5_000));
        // 10 分たてば古いものは数えない
        assert!(may_restart(&mut r, 11 * 60 * 1000));
    }

    #[test]
    fn status_and_unlock_results_drive_the_window() {
        let mut g = GhtknView {
            wanted: true,
            ..Default::default()
        };
        apply_status(
            &mut g,
            Ok(AgentStatus {
                locked: true,
                initialized: false,
                version: "0.4.2".into(),
                protocol_version: 1,
                refresh_token_enabled: false,
            }),
        );
        assert!(g.unlock_wanted);
        assert_eq!(g.agent, AgentState::Locked { initialized: false });
        for _ in 0..UNLOCK_TRIES {
            apply_unlock(&mut g, UnlockResult::Incorrect);
        }
        assert!(g.unlock_error.as_deref().unwrap().contains("回違いました"));
        apply_unlock(&mut g, UnlockResult::Unlocked);
        assert!(!g.unlock_wanted && g.unlock_fails == 0);
        apply_status(&mut g, Err(StatusError::Unsupported(2)));
        assert!(matches!(g.agent, AgentState::Unsupported { .. }));
        apply_status(&mut g, Err(StatusError::NotRunning));
        assert_eq!(g.agent, AgentState::NotRunning);
        g.cli_version = Some("0.5.0".into());
        g.agent_version = Some("0.4.2".into());
        assert!(g.version_mismatch());
    }
    // 見本の答え（架空の値）。unlock 済みの agent は omitempty で locked を返さない
    const UNLOCKED: &str = r#"{"protocol_version":1,"version":"0.0.1","ok":true,"count":2,"initialized":true,"refresh_token_enabled":true,"refresh_token_ttl":3600}"#;
    const LOCKED: &str =
        r#"{"protocol_version":1,"version":"0.0.1","ok":true,"locked":true,"initialized":true}"#;

    #[test]
    fn unlocked_status_without_locked_field_closes_the_window() {
        let mut g = GhtknView {
            wanted: true,
            ..Default::default()
        };
        apply_status(&mut g, gk::parse_status(UNLOCKED));
        assert_eq!(g.agent, AgentState::Unlocked { refresh: true });
        assert!(!g.unlock_wanted);
        // 何度確かめ直しても出ない
        apply_status(&mut g, gk::parse_status(UNLOCKED));
        assert!(!g.unlock_wanted);
        // 窓が出ていても、unlock 済みと分かれば閉じる
        g.unlock_wanted = true;
        apply_status(&mut g, gk::parse_status(UNLOCKED));
        assert!(!g.unlock_wanted);
    }

    #[test]
    fn locked_status_opens_the_window_and_later_respects_dismiss() {
        let mut g = GhtknView {
            wanted: true,
            ..Default::default()
        };
        apply_status(&mut g, gk::parse_status(LOCKED));
        assert_eq!(g.agent, AgentState::Locked { initialized: true });
        assert!(g.unlock_wanted);
        // 「後で」: locked のままの確かめ直しでは出し直さない
        dismiss(&mut g);
        apply_status(&mut g, gk::parse_status(LOCKED));
        assert!(!g.unlock_wanted);
        // unlock された後に、また locked になったら出す
        apply_status(&mut g, gk::parse_status(UNLOCKED));
        apply_status(&mut g, gk::parse_status(LOCKED));
        assert!(g.unlock_wanted);
        // agent が止まって起動し直し、locked と分かったときも出す
        dismiss(&mut g);
        apply_status(&mut g, Err(StatusError::NotRunning));
        apply_status(&mut g, gk::parse_status(LOCKED));
        assert!(g.unlock_wanted);
        // 支えを使わない設定なら出さない
        let mut off = GhtknView::default();
        apply_status(&mut off, gk::parse_status(LOCKED));
        assert!(!off.unlock_wanted);
    }

    #[test]
    fn relogin_events_fill_the_window_and_finish_once() {
        let mut a = AuthView {
            relogin: true,
            app: Some("example-app".into()),
            sso_url: Some("https://github.com/orgs/example-org/sso".into()),
            ..Default::default()
        };
        assert_eq!(apply_auth_event(&mut a, AuthEvent::Revoked(Ok(()))), None);
        assert_eq!(a.revoked, Some(true));
        assert_eq!(apply_auth_event(&mut a, AuthEvent::Started(42)), None);
        assert_eq!(a.pid, Some(42));
        let c = DeviceCode {
            code: "WXYZ-5678".into(),
            url: "https://github.com/login/device".into(),
            expires_at: None,
        };
        assert_eq!(apply_auth_event(&mut a, AuthEvent::Code(c.clone())), None);
        assert_eq!(a.code, Some(c));
        assert_eq!(
            apply_auth_event(
                &mut a,
                AuthEvent::Done {
                    ok: true,
                    message: "done".into()
                }
            ),
            Some(true)
        );
        assert_eq!(a.pid, None);
        // 終わった後に起動の知らせが遅れて来ても、pid を戻さない
        apply_auth_event(&mut a, AuthEvent::Started(43));
        assert_eq!(a.pid, None);
    }
}

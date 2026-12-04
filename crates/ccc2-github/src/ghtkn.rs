//! ghtkn の手厚い支え（4 章）: agent の状態の確かめ（socket に STATUS だけを送る）、
//! 切り離した子としての起動、pty の中での unlock、device flow（`ghtkn auth`）の表示の読み取り。
//!
//! - socket のやり取りは ghtkn の内部の仕様（protocol_version=1）。知らない版なら支えを止める
//! - パスフレーズは pty に書いたらすぐ塗りつぶす。pty の出力は既知の文を見分けるのに使うだけで残さない

use crate::secret::wipe;
use crate::source::strip_ansi;
use serde::{Deserialize, Serialize};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// 対応している socket のやり取りの版。
pub const PROTOCOL_VERSION: i64 = 1;

/// agent の socket の場所（`$GHTKN_AGENT_SOCKET` → `$XDG_RUNTIME_DIR/ghtkn/agent.sock` →
/// `$XDG_CACHE_HOME/ghtkn/agent.sock` → `~/.cache/ghtkn/agent.sock`）。
pub fn socket_path(env: &dyn Fn(&str) -> Option<String>, home: &Path) -> PathBuf {
    let some = |k: &str| env(k).filter(|v| !v.is_empty());
    if let Some(p) = some("GHTKN_AGENT_SOCKET") {
        return PathBuf::from(p);
    }
    if let Some(d) = some("XDG_RUNTIME_DIR") {
        return Path::new(&d).join("ghtkn/agent.sock");
    }
    if let Some(d) = some("XDG_CACHE_HOME") {
        return Path::new(&d).join("ghtkn/agent.sock");
    }
    home.join(".cache/ghtkn/agent.sock")
}

/// ghtkn の設定ファイルの場所（`$GHTKN_CONFIG` → `$XDG_CONFIG_HOME/ghtkn/ghtkn.yaml` →
/// `~/.config/ghtkn/ghtkn.yaml`）。画面で app を選ぶときに読むだけで、書かない。
pub fn config_path(env: &dyn Fn(&str) -> Option<String>, home: &Path) -> PathBuf {
    let some = |k: &str| env(k).filter(|v| !v.is_empty());
    if let Some(p) = some("GHTKN_CONFIG") {
        return PathBuf::from(p);
    }
    if let Some(d) = some("XDG_CONFIG_HOME") {
        return Path::new(&d).join("ghtkn/ghtkn.yaml");
    }
    home.join(".config/ghtkn/ghtkn.yaml")
}

/// ghtkn の設定（YAML）から app の名前を並んだ順に取り出す（`apps:` の下の各項目の `name:`）。
/// YAML の全部は読まない（ccc2 は YAML の部品を持たない）。名前のほか（client_id など）は返さない。
pub fn config_apps(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut in_apps = false;
    let mut item_indent: Option<usize> = None;
    for line in text.lines() {
        let body = line.split(" #").next().unwrap_or("").trim_end();
        if body.trim().is_empty() || body.trim_start().starts_with('#') {
            continue;
        }
        // 字下げの無い行は最上位の鍵。`apps:` の間だけ見る
        if !body.starts_with(' ') && !body.starts_with('\t') && !body.starts_with('-') {
            in_apps = body.trim() == "apps:";
            item_indent = None;
            continue;
        }
        if !in_apps {
            continue;
        }
        // 項目の 1 段目の `name:` だけを見る（`- name:` か、`- ` の中身と同じ字下げの行）
        let indent = body.len() - body.trim_start().len();
        let t = body.trim_start();
        let key = if let Some(rest) = t.strip_prefix("- ") {
            item_indent = Some(indent + 2 + (rest.len() - rest.trim_start().len()));
            rest.trim_start()
        } else if item_indent == Some(indent) {
            t
        } else {
            continue;
        };
        if let Some(v) = key.strip_prefix("name:") {
            let v = v.trim().trim_matches(|c| c == '"' || c == '\'').to_string();
            if !v.is_empty() && !out.contains(&v) {
                out.push(v);
            }
        }
    }
    out
}

/// agent の状態（STATUS の答え）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct AgentStatus {
    pub locked: bool,
    pub initialized: bool,
    pub version: String,
    pub protocol_version: i64,
    pub refresh_token_enabled: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StatusError {
    /// つながらない（動いていない）
    NotRunning,
    /// 知らない版のやり取り（支えを止める）
    Unsupported(i64),
    /// 答えを読めない
    Bad(String),
}

impl std::fmt::Display for StatusError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            StatusError::NotRunning => write!(f, "ghtkn の agent が動いていません"),
            StatusError::Unsupported(v) => write!(
                f,
                "ghtkn のバージョンに未対応です（agent のやり取りのバージョン {v}。ccc2 は {PROTOCOL_VERSION} だけ読めます）。ghtkn の支えを止めます"
            ),
            StatusError::Bad(m) => write!(f, "ghtkn の agent の答えを読めません（{m}）"),
        }
    }
}

/// socket に STATUS だけを送って状態を読む（1 秒でつながらなければ動いていないとみなす）。
pub fn status(socket: &Path) -> Result<AgentStatus, StatusError> {
    use std::os::unix::net::UnixStream;
    let mut s = UnixStream::connect(socket).map_err(|_| StatusError::NotRunning)?;
    let _ = s.set_read_timeout(Some(Duration::from_secs(5)));
    let _ = s.set_write_timeout(Some(Duration::from_secs(5)));
    let req = serde_json::json!({"protocol_version": PROTOCOL_VERSION, "command": "STATUS"});
    s.write_all(format!("{req}\n").as_bytes())
        .map_err(|e| StatusError::Bad(e.to_string()))?;
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        match s.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                buf.extend_from_slice(&chunk[..n]);
                if buf.contains(&b'\n') || buf.len() > 65536 {
                    break;
                }
            }
            Err(e) => return Err(StatusError::Bad(e.to_string())),
        }
    }
    parse_status(&String::from_utf8_lossy(&buf))
}

/// STATUS の答え（1 行の JSON）を読む。
pub fn parse_status(line: &str) -> Result<AgentStatus, StatusError> {
    let v: serde_json::Value = serde_json::from_str(line.lines().next().unwrap_or("").trim())
        .map_err(|e| StatusError::Bad(e.to_string()))?;
    let pv = v["protocol_version"].as_i64().unwrap_or(0);
    if pv != PROTOCOL_VERSION {
        return Err(StatusError::Unsupported(pv));
    }
    if v["ok"].as_bool() == Some(false) {
        return Err(StatusError::Bad(
            v["error"].as_str().unwrap_or("ok=false").to_string(),
        ));
    }
    // agent（Go）は bool を omitempty で返すので、項目が無いのは false（unlock 済みなら locked が来ない）
    Ok(AgentStatus {
        locked: v["locked"].as_bool().unwrap_or(false),
        initialized: v["initialized"].as_bool().unwrap_or(false),
        version: v["version"].as_str().unwrap_or("").to_string(),
        protocol_version: pv,
        refresh_token_enabled: v["refresh_token_enabled"].as_bool().unwrap_or(false),
    })
}

/// `ghtkn --version` の出力から版を読む（`ghtkn version 0.4.2` / `0.4.2` など）。
pub fn parse_cli_version(out: &str) -> Option<String> {
    strip_ansi(out)
        .split_whitespace()
        .map(|w| w.trim_start_matches('v').trim_end_matches(','))
        .find(|w| {
            w.split('.').count() >= 2
                && w.split('.')
                    .all(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_digit()))
        })
        .map(str::to_string)
}

/// agent を ccc2 から切り離した子として起動する（新しいプロセスグループ。標準出力・標準エラーはログのファイル）。
/// GUI を閉じても止まらない。終わり方（0 以外なら落ちた）は、待つスレッドが `on_exit` で知らせる
/// （GUI が開いている間だけ）。返すのは子の pid。
pub fn start_agent(
    exe: &Path,
    log: &Path,
    path_env: Option<&std::ffi::OsStr>,
    on_exit: Box<dyn FnOnce(Option<i32>) + Send>,
) -> std::io::Result<u32> {
    use std::os::unix::process::CommandExt;
    use std::process::{Command, Stdio};
    if let Some(d) = log.parent() {
        std::fs::create_dir_all(d)?;
    }
    let f = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(log)?;
    let mut c = Command::new(exe);
    c.args(["agent", "start"])
        .stdin(Stdio::null())
        .stdout(f.try_clone()?)
        .stderr(f)
        .env("NO_COLOR", "1")
        .process_group(0);
    if let Some(p) = path_env {
        c.env("PATH", p);
    }
    let mut child = c.spawn()?;
    let pid = child.id();
    std::thread::spawn(move || {
        let code = child.wait().ok().and_then(|s| s.code());
        on_exit(code);
    });
    Ok(pid)
}

/// unlock の結果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UnlockResult {
    Unlocked,
    /// パスフレーズが違う
    Incorrect,
    /// refresh token を捨てるかの確認が出た（N と答えて止めた）
    RefreshPrompt,
    Failed(String),
}

/// pty の中で `ghtkn agent unlock --enable-refresh` を動かし、プロンプトにパスフレーズを書く。
/// 初回（`initialized=false`）は確認の 2 回目にも同じものを書く。書いたらすぐ塗りつぶす。
pub fn unlock(
    exe: &Path,
    passphrase: &mut String,
    path_env: Option<&std::ffi::OsStr>,
) -> UnlockResult {
    let r = unlock_inner(
        exe,
        passphrase,
        path_env,
        &["agent", "unlock", "--enable-refresh"],
    );
    wipe(passphrase);
    r
}

fn unlock_inner(
    exe: &Path,
    pass: &str,
    path_env: Option<&std::ffi::OsStr>,
    args: &[&str],
) -> UnlockResult {
    let mut pty = match Pty::spawn(exe, args, path_env) {
        Ok(p) => p,
        Err(e) => return UnlockResult::Failed(format!("ghtkn を起動できません: {e}")),
    };
    let start = Instant::now();
    let mut seen = String::new();
    let mut answered = 0usize;
    let mut refresh_prompt = false;
    let mut code = None;
    while start.elapsed() < Duration::from_secs(30) {
        if let Some(chunk) = pty.read_some(Duration::from_millis(100)) {
            seen.push_str(&strip_ansi(&String::from_utf8_lossy(&chunk)));
        }
        // 見た文のうち、まだ答えていないプロンプトの数
        let low = seen.to_ascii_lowercase();
        let asked = count_prompts(&low);
        if asked > answered {
            let mut line = format!("{pass}\n");
            let _ = pty.write(line.as_bytes());
            wipe(&mut line);
            answered = asked;
        }
        if !refresh_prompt
            && (low.contains("(y/n)") || low.contains("[y/n]"))
            && low.contains("refresh")
        {
            let _ = pty.write(b"N\n");
            refresh_prompt = true;
        }
        if let Some(c) = pty.try_wait() {
            // 残りの出力を読む
            while let Some(chunk) = pty.read_some(Duration::from_millis(50)) {
                seen.push_str(&strip_ansi(&String::from_utf8_lossy(&chunk)));
            }
            code = Some(c);
            break;
        }
    }
    if code.is_none() {
        pty.kill();
        return UnlockResult::Failed("ghtkn agent unlock が終わりません（時間切れ）".into());
    }
    let low = seen.to_ascii_lowercase();
    let r = classify_unlock(code, &low, refresh_prompt);
    // 出力は捨てる（パスフレーズの echo は端末が止めているが、念のため塗る）
    wipe(&mut seen);
    r
}

/// プロンプトの数（「passphrase」の後、改行の前に `:` が来るもの。echo を止めた端末では
/// 2 つのプロンプトが同じ行に並ぶので、行ではなく出てきた回数で数える）。
fn count_prompts(low: &str) -> usize {
    low.match_indices("passphrase")
        .filter(|(i, w)| {
            let rest = &low[i + w.len()..];
            let end = rest.find(['\n', '\r']).unwrap_or(rest.len());
            let seg = &rest[..end];
            let next = seg.find("passphrase").unwrap_or(seg.len());
            seg[..next].contains(':')
        })
        .count()
}

fn classify_unlock(code: Option<i32>, low: &str, refresh_prompt: bool) -> UnlockResult {
    if refresh_prompt {
        return UnlockResult::RefreshPrompt;
    }
    if low.contains("incorrect")
        || low.contains("wrong passphrase")
        || low.contains("invalid passphrase")
        || low.contains("do not match")
    {
        return UnlockResult::Incorrect;
    }
    if code == Some(0) {
        return UnlockResult::Unlocked;
    }
    let last = low
        .lines()
        .map(str::trim)
        .rfind(|l| !l.is_empty() && !l.contains("passphrase:"))
        .unwrap_or("")
        .to_string();
    UnlockResult::Failed(crate::secret::redact(&format!(
        "ghtkn agent unlock が失敗しました（終了 {}）: {last}",
        code.map(|c| c.to_string()).unwrap_or("?".into())
    )))
}

/// 擬似端末で子を動かす（unlock 用。標準入力・出力・エラーを pty にし、制御端末にする）。
struct Pty {
    master: std::fs::File,
    child: std::process::Child,
}

impl Pty {
    fn spawn(
        exe: &Path,
        args: &[&str],
        path_env: Option<&std::ffi::OsStr>,
    ) -> std::io::Result<Pty> {
        use std::os::fd::FromRawFd;
        use std::os::unix::process::CommandExt;
        use std::process::{Command, Stdio};
        let mut master: libc::c_int = -1;
        let mut slave: libc::c_int = -1;
        // SAFETY: 出力の fd を受け取るだけ。名前・端末の設定・大きさは渡さない
        let r = unsafe {
            libc::openpty(
                &mut master,
                &mut slave,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        };
        if r != 0 {
            return Err(std::io::Error::last_os_error());
        }
        // SAFETY: openpty が返した fd を 1 度だけ包む
        let master_f = unsafe { std::fs::File::from_raw_fd(master) };
        let slave_f = unsafe { std::fs::File::from_raw_fd(slave) };
        let flags = unsafe { libc::fcntl(master, libc::F_GETFL) };
        unsafe { libc::fcntl(master, libc::F_SETFL, flags | libc::O_NONBLOCK) };
        unsafe { libc::fcntl(master, libc::F_SETFD, libc::FD_CLOEXEC) };
        let mut c = Command::new(exe);
        c.args(args)
            .stdin(Stdio::from(slave_f.try_clone()?))
            .stdout(Stdio::from(slave_f.try_clone()?))
            .stderr(Stdio::from(slave_f))
            .env("NO_COLOR", "1")
            .env("TERM", "dumb");
        if let Some(p) = path_env {
            c.env("PATH", p);
        }
        // SAFETY: fork の後・exec の前に、async-signal-safe な setsid と ioctl だけを呼ぶ
        unsafe {
            c.pre_exec(|| {
                if libc::setsid() < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                if libc::ioctl(0, libc::TIOCSCTTY as _, 0) < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let child = c.spawn()?;
        Ok(Pty {
            master: master_f,
            child,
        })
    }

    fn read_some(&mut self, wait: Duration) -> Option<Vec<u8>> {
        let start = Instant::now();
        let mut buf = [0u8; 4096];
        loop {
            match self.master.read(&mut buf) {
                Ok(0) => return None,
                Ok(n) => return Some(buf[..n].to_vec()),
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    if start.elapsed() >= wait {
                        return None;
                    }
                    std::thread::sleep(Duration::from_millis(10));
                }
                Err(_) => return None,
            }
        }
    }

    fn write(&mut self, b: &[u8]) -> std::io::Result<()> {
        self.master.write_all(b)
    }

    fn try_wait(&mut self) -> Option<i32> {
        self.child
            .try_wait()
            .ok()
            .flatten()
            .map(|s| s.code().unwrap_or(-1))
    }

    fn kill(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// device flow の表示（コード・URL・期限）。
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct DeviceCode {
    pub code: String,
    pub url: String,
    /// 期限（ミリ秒。分からなければ None）
    pub expires_at: Option<i64>,
}

/// `ghtkn auth` の標準エラーから、コード・URL・期限を読む（そろったら Some）。
pub fn parse_device_flow(text: &str) -> Option<DeviceCode> {
    let t = strip_ansi(text);
    let mut d = DeviceCode::default();
    for line in t.lines() {
        let l = line.trim();
        let low = l.to_ascii_lowercase();
        if low.contains("code")
            && d.code.is_empty()
            && let Some(c) = l
                .split_whitespace()
                .map(|w| w.trim_matches(|c: char| !c.is_ascii_alphanumeric() && c != '-'))
                .find(|w| is_user_code(w))
        {
            d.code = c.to_string();
        }
        if low.contains("valid until")
            && let Some(ts) = l
                .split_whitespace()
                .find_map(|w| crate::source::parse_rfc3339(w.trim_end_matches(['.', ')'])))
        {
            d.expires_at = Some(ts);
        }
        if d.url.is_empty()
            && let Some(i) = l.find("https://")
        {
            let u = l[i..].split_whitespace().next().unwrap_or("");
            if u.contains("/login/device") {
                d.url = u.trim_end_matches(['.', ')']).to_string();
            }
        }
    }
    (!d.code.is_empty() && !d.url.is_empty()).then_some(d)
}

/// `XXXX-XXXX` の形か。
fn is_user_code(w: &str) -> bool {
    let b = w.as_bytes();
    b.len() == 9
        && b[4] == b'-'
        && b.iter()
            .enumerate()
            .all(|(i, c)| i == 4 || c.is_ascii_alphanumeric())
}

/// `ghtkn auth` の進み具合（画面に出す）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AuthEvent {
    /// `ghtkn revoke` が終わった（ログインし直すときだけ。Err は伏せ字済みの文）
    Revoked(Result<(), String>),
    /// `ghtkn auth` を起動した（子の pid。やめるときに止める）
    Started(u32),
    Code(DeviceCode),
    Done {
        ok: bool,
        message: String,
    },
}

/// `ghtkn revoke [app]` を流す（GitHub の credential revocation API で取り消し、backend から消す。
/// refresh token も消えるので、次の `ghtkn auth` は device flow になる）。人の操作は要らない。
/// 出力にトークンは出ないはずだが、念のため伏せ字にした最後の行だけを返す。
pub fn revoke(
    exe: &Path,
    app: Option<&str>,
    path_env: Option<&std::ffi::OsStr>,
) -> Result<(), String> {
    use std::process::{Command, Stdio};
    let mut c = Command::new(exe);
    c.arg("revoke");
    if let Some(a) = app.filter(|a| !a.is_empty()) {
        c.arg(a);
    }
    c.stdin(Stdio::null()).env("NO_COLOR", "1");
    if let Some(p) = path_env {
        c.env("PATH", p);
    }
    let o = c
        .output()
        .map_err(|e| format!("ghtkn revoke を起動できません: {e}"))?;
    if o.status.success() {
        return Ok(());
    }
    let all = format!(
        "{}\n{}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    );
    let last = strip_ansi(&all)
        .lines()
        .map(str::trim)
        .rfind(|l| !l.is_empty())
        .unwrap_or("")
        .to_string();
    Err(format!(
        "ghtkn revoke が失敗しました: {}",
        crate::secret::redact(&last)
    ))
}

/// ログインし直す: `ghtkn revoke [app]` → `ghtkn auth [app]`（裏のスレッドで順に）。
/// revoke が失敗したら auth は流さない（古いトークンが残ったまま refresh で取り直しても直らないため）。
pub fn start_relogin(
    exe: &Path,
    app: Option<&str>,
    path_env: Option<&std::ffi::OsStr>,
    events: std::sync::mpsc::Sender<AuthEvent>,
) {
    let exe = exe.to_path_buf();
    let app = app.map(str::to_string);
    let path_env = path_env.map(|p| p.to_os_string());
    std::thread::spawn(move || {
        let r = revoke(&exe, app.as_deref(), path_env.as_deref());
        let failed = r.as_ref().err().cloned();
        let _ = events.send(AuthEvent::Revoked(r));
        if let Some(m) = failed {
            let _ = events.send(AuthEvent::Done {
                ok: false,
                message: m,
            });
            return;
        }
        match start_auth(&exe, app.as_deref(), path_env.as_deref(), events.clone()) {
            Ok(pid) => {
                let _ = events.send(AuthEvent::Started(pid));
            }
            Err(e) => {
                let _ = events.send(AuthEvent::Done {
                    ok: false,
                    message: format!("ghtkn auth を起動できません: {e}"),
                });
            }
        }
    });
}

/// `ghtkn auth [app]` を `GHTKN_OPEN_BROWSER=false` で動かし、表示を読む。人間がボタンを押したときだけ呼ぶ。
/// `events` に進み具合を送る。返すのは子の pid（やめるときに止める）。
pub fn start_auth(
    exe: &Path,
    app: Option<&str>,
    path_env: Option<&std::ffi::OsStr>,
    events: std::sync::mpsc::Sender<AuthEvent>,
) -> std::io::Result<u32> {
    use std::process::{Command, Stdio};
    let mut c = Command::new(exe);
    c.arg("auth");
    if let Some(a) = app.filter(|a| !a.is_empty()) {
        c.arg(a);
    }
    c.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .env("GHTKN_OPEN_BROWSER", "false")
        .env("NO_COLOR", "1");
    if let Some(p) = path_env {
        c.env("PATH", p);
    }
    let mut child = c.spawn()?;
    let pid = child.id();
    let mut err = child.stderr.take();
    std::thread::spawn(move || {
        let mut all = String::new();
        let mut sent = false;
        let mut buf = [0u8; 1024];
        if let Some(e) = err.as_mut() {
            loop {
                match e.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        all.push_str(&String::from_utf8_lossy(&buf[..n]));
                        if !sent && let Some(d) = parse_device_flow(&all) {
                            sent = true;
                            let _ = events.send(AuthEvent::Code(d));
                        }
                    }
                }
            }
        }
        let ok = child.wait().map(|s| s.success()).unwrap_or(false);
        let last = strip_ansi(&all)
            .lines()
            .map(str::trim)
            .rfind(|l| !l.is_empty())
            .unwrap_or("")
            .to_string();
        let _ = events.send(AuthEvent::Done {
            ok,
            message: crate::secret::redact(&last),
        });
    });
    Ok(pid)
}

#[cfg(test)]
pub(crate) fn classify_for_test(code: Option<i32>, out: &str, refresh: bool) -> UnlockResult {
    classify_unlock(code, &out.to_ascii_lowercase(), refresh)
}

#[cfg(test)]
pub(crate) fn unlock_with_args(exe: &Path, pass: &mut String, args: &[&str]) -> UnlockResult {
    let r = unlock_inner(exe, pass, None, args);
    wipe(pass);
    r
}

#[cfg(test)]
mod config_tests {
    use super::*;

    #[test]
    fn config_apps_reads_names_in_order() {
        // 架空の設定
        let y = "persist_access_token: true\napps:\n  - name: example-org/write # 書く\n    client_id: Iv1.0000\n    git_owner: example-org\n    sub:\n      name: not-an-app\n  - client_id: Iv1.1111\n    name: \"example-user/read\"\n  # - name: commented\nother:\n  - name: not-apps\n";
        assert_eq!(
            config_apps(y),
            vec![
                "example-org/write".to_string(),
                "example-user/read".to_string()
            ]
        );
        assert!(config_apps("").is_empty());
        assert!(config_apps("apps: []\n").is_empty());
    }

    #[test]
    fn config_path_follows_env() {
        let home = Path::new("/home/u");
        let none = |_: &str| None;
        assert_eq!(
            config_path(&none, home),
            home.join(".config/ghtkn/ghtkn.yaml")
        );
        let xdg = |k: &str| (k == "XDG_CONFIG_HOME").then(|| "/x".to_string());
        assert_eq!(config_path(&xdg, home), Path::new("/x/ghtkn/ghtkn.yaml"));
        let own = |k: &str| (k == "GHTKN_CONFIG").then(|| "/c.yaml".to_string());
        assert_eq!(config_path(&own, home), Path::new("/c.yaml"));
    }
}

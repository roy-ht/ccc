//! トークンの取り方（3.1 章）。ccc2 は取り方から「トークン」と「分かれば期限」を受け取るだけで、
//! ログイン・更新は外の仕組みに任せる。コマンドはシェルを通さず引数の配列で起動し、標準入力は閉じる。

use crate::http::{Method, Request, Transport};
use crate::secret::{Token, redact};
use serde::{Deserialize, Serialize};
use std::time::Duration;

fn github_com() -> String {
    "github.com".into()
}
fn thirty_minutes() -> String {
    "30m".into()
}

/// 取り方の定義（アカウントの設定 `github.token_sources.<名前>`）。値（トークン）は書かない。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum SourceDef {
    /// `gh auth token --hostname <host>`（既定）
    Gh {
        #[serde(default = "github_com")]
        host: String,
    },
    /// `ghtkn get -f json -m <min_expiration> [app]`。agent の管理もする（4 章）
    Ghtkn {
        #[serde(default)]
        app: Option<String>,
        /// agent が動いていなければ ccc2 が起動する
        #[serde(default)]
        manage_agent: bool,
        #[serde(default = "thirty_minutes")]
        min_expiration: String,
        /// ccc2 の終了で、ccc2 が起動した agent を止める（既定は止めない）
        #[serde(default)]
        stop_on_exit: bool,
        #[serde(default = "github_com")]
        host: String,
    },
    /// 指定したコマンドの標準出力の 1 行目（1Password の `op read` など）
    Command {
        argv: Vec<String>,
        /// 覚えておく秒数（既定 300。人が承認する道具なら長めにする）
        #[serde(default)]
        cache_secs: Option<u64>,
        #[serde(default = "github_com")]
        host: String,
    },
    /// `git credential fill` の password
    GitCredential {
        #[serde(default = "github_com")]
        host: String,
    },
    /// ccc2 の秘密の保管庫（Keychain の ccc2 の項目）の secret
    Keychain {
        secret: String,
        #[serde(default = "github_com")]
        host: String,
    },
    /// ccc2 の起動のときの環境変数（既定 GH_TOKEN、次に GITHUB_TOKEN）
    Env {
        #[serde(default)]
        var: Option<String>,
        #[serde(default = "github_com")]
        host: String,
    },
    /// GitHub App の秘密鍵（vault の secret。PEM）で JWT を作り、インストールのトークンを作る（勧めない）
    AppInstallation {
        app_id: String,
        installation_id: i64,
        key_secret: String,
        #[serde(default = "github_com")]
        host: String,
    },
}

impl SourceDef {
    pub fn host(&self) -> &str {
        match self {
            SourceDef::Gh { host }
            | SourceDef::Ghtkn { host, .. }
            | SourceDef::Command { host, .. }
            | SourceDef::GitCredential { host }
            | SourceDef::Keychain { host, .. }
            | SourceDef::Env { host, .. }
            | SourceDef::AppInstallation { host, .. } => host,
        }
    }

    pub fn type_name(&self) -> &'static str {
        match self {
            SourceDef::Gh { .. } => "gh",
            SourceDef::Ghtkn { .. } => "ghtkn",
            SourceDef::Command { .. } => "command",
            SourceDef::GitCredential { .. } => "git_credential",
            SourceDef::Keychain { .. } => "keychain",
            SourceDef::Env { .. } => "env",
            SourceDef::AppInstallation { .. } => "app_installation",
        }
    }

    /// 期限が分からないトークンを覚えておく時間（3.3 章）。
    pub fn cache_for(&self) -> Duration {
        match self {
            SourceDef::Command {
                cache_secs: Some(s),
                ..
            } => Duration::from_secs(*s),
            _ => Duration::from_secs(300),
        }
    }

    /// 再ログインを人間に頼むときの文。
    pub fn login_hint(&self) -> String {
        match self {
            SourceDef::Gh { host } => {
                format!("端末で `gh auth login --hostname {host}` を行ってください")
            }
            SourceDef::Ghtkn { .. } => {
                "ccc2 の画面の「GitHub にログイン（ghtkn）」を押してください".into()
            }
            SourceDef::Keychain { secret, .. } => {
                format!("設定の秘密の保管庫で {secret} に PAT を入れ直してください")
            }
            SourceDef::GitCredential { host } => {
                format!("git の credential helper で {host} にログインし直してください")
            }
            SourceDef::Env { .. } => {
                "環境変数のトークンを入れ直して ccc2 を起動し直してください".into()
            }
            SourceDef::Command { .. } => "取り方のコマンドのログインをやり直してください".into(),
            SourceDef::AppInstallation { .. } => {
                "App の秘密鍵とインストールを確かめてください".into()
            }
        }
    }
}

/// 外のコマンドを動かした結果。
#[derive(Debug, Clone, Default)]
pub struct Output {
    /// 終わった状態（シグナルで終わった・時間切れなら None）
    pub code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
}

/// コマンドの起動（試験では差し替える）。
pub trait Exec: Send + Sync {
    /// `argv` を起動する。`stdin` が None なら標準入力は閉じる。`env` は足す環境変数。
    fn run(
        &self,
        argv: &[String],
        env: &[(String, String)],
        stdin: Option<&str>,
        timeout: Duration,
    ) -> std::io::Result<Output>;
}

/// 本物のコマンドの起動。`path` は PATH（ccc2 の search_path で前に足したものを含む）。
pub struct SystemExec {
    pub path: Option<std::ffi::OsString>,
}

impl SystemExec {
    /// PATH から絶対パスを探す（見つからなければ None）。
    pub fn which(&self, cmd: &str) -> Option<std::path::PathBuf> {
        if cmd.contains('/') {
            return Some(std::path::PathBuf::from(cmd));
        }
        let path = self
            .path
            .clone()
            .or_else(|| std::env::var_os("PATH"))
            .unwrap_or_default();
        std::env::split_paths(&path)
            .map(|d| d.join(cmd))
            .find(|p| p.is_file())
    }
}

impl Exec for SystemExec {
    fn run(
        &self,
        argv: &[String],
        env: &[(String, String)],
        stdin: Option<&str>,
        timeout: Duration,
    ) -> std::io::Result<Output> {
        use std::io::{Read, Write};
        use std::process::{Command, Stdio};
        let Some((cmd, args)) = argv.split_first() else {
            return Err(std::io::Error::other("コマンドが空です"));
        };
        let exe = self.which(cmd).ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::NotFound,
                format!("{cmd} が見つかりません"),
            )
        })?;
        let mut c = Command::new(exe);
        c.args(args)
            .stdin(if stdin.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if let Some(p) = &self.path {
            c.env("PATH", p);
        }
        for (k, v) in env {
            c.env(k, v);
        }
        let mut child = c.spawn()?;
        if let (Some(input), Some(mut w)) = (stdin, child.stdin.take()) {
            let _ = w.write_all(input.as_bytes());
        }
        let mut out = child.stdout.take();
        let mut err = child.stderr.take();
        let t_out = std::thread::spawn(move || {
            let mut s = String::new();
            if let Some(o) = out.as_mut() {
                let _ = o.read_to_string(&mut s);
            }
            s
        });
        let t_err = std::thread::spawn(move || {
            let mut s = String::new();
            if let Some(o) = err.as_mut() {
                let _ = o.read_to_string(&mut s);
            }
            s
        });
        let start = std::time::Instant::now();
        let code = loop {
            if let Some(st) = child.try_wait()? {
                break st.code();
            }
            if start.elapsed() > timeout {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
            std::thread::sleep(Duration::from_millis(20));
        };
        Ok(Output {
            code,
            stdout: t_out.join().unwrap_or_default(),
            stderr: t_err.join().unwrap_or_default(),
        })
    }
}

/// 秘密の保管庫（Keychain の ccc2 の項目）を読む（試験では差し替える）。
pub trait SecretReader: Send + Sync {
    fn get(&self, name: &str) -> Result<Option<String>, String>;
}

/// ghtkn の取り方の失敗の種類（4.6 章の知らせを選ぶのに使う）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GhtknIssue {
    NotRunning,
    Locked,
    /// トークンが無い・refresh できない（device flow が要る）
    NeedsAuth,
    /// CLI と agent の版が合わない
    Obsolete,
}

/// 取れなかった理由（トークンを含めない。外のコマンドの文は伏せ字にしてある）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SourceError {
    /// コマンドが無い
    NotFound(String),
    /// 再ログインが要る
    NeedsLogin(String),
    /// ghtkn の agent の状態のせいで取れない
    Ghtkn(GhtknIssue, String),
    /// その他の失敗（標準エラーの要約）
    Failed(String),
    /// 設定がおかしい（名前の無い取り方など）
    Config(String),
}

impl std::fmt::Display for SourceError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SourceError::NotFound(c) => write!(f, "{c} が見つかりません"),
            SourceError::NeedsLogin(m) => write!(f, "再ログインが要ります（{m}）"),
            SourceError::Ghtkn(i, m) => {
                let s = match i {
                    GhtknIssue::NotRunning => "ghtkn の agent が動いていません",
                    GhtknIssue::Locked => "ghtkn の agent の unlock が要ります",
                    GhtknIssue::NeedsAuth => "GitHub へのログインが要ります（ghtkn）",
                    GhtknIssue::Obsolete => {
                        "ghtkn の agent の起動し直しが要ります（バージョンが違います）"
                    }
                };
                if m.is_empty() {
                    write!(f, "{s}")
                } else {
                    write!(f, "{s}（{m}）")
                }
            }
            SourceError::Failed(m) => write!(f, "{m}"),
            SourceError::Config(m) => write!(f, "設定がおかしいです: {m}"),
        }
    }
}

/// 取ったトークンと、取り方が出した警告（ghtkn の refresh の失敗など。人間に目立つように見せる）。
#[derive(Debug)]
pub struct Fetched {
    pub token: Token,
    pub warning: Option<String>,
}

/// 取り方を動かすのに要るもの。
pub struct Ctx<'a> {
    pub exec: &'a dyn Exec,
    pub secrets: &'a dyn SecretReader,
    pub env: &'a dyn Fn(&str) -> Option<String>,
    /// app_installation だけが使う
    pub transport: Option<&'a dyn Transport>,
    pub now_ms: i64,
}

const TIMEOUT: Duration = Duration::from_secs(30);

/// 標準エラーの要約（伏せ字にして、最後の数行だけ）。
fn summary(stderr: &str) -> String {
    let lines: Vec<&str> = stderr
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    let tail = lines[lines.len().saturating_sub(3)..].join(" / ");
    let t = redact(&strip_ansi(&tail));
    if t.chars().count() > 300 {
        t.chars().take(300).collect::<String>() + "…"
    } else {
        t
    }
}

/// 端末の色の印（ESC [ … m）を除く。
pub fn strip_ansi(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut it = s.chars().peekable();
    while let Some(c) = it.next() {
        if c == '\u{1b}' {
            if it.peek() == Some(&'[') {
                it.next();
                for d in it.by_ref() {
                    if d.is_ascii_alphabetic() {
                        break;
                    }
                }
            }
            continue;
        }
        out.push(c);
    }
    out
}

fn run(
    ctx: &Ctx,
    argv: &[String],
    env: &[(String, String)],
    stdin: Option<&str>,
) -> Result<Output, SourceError> {
    ctx.exec.run(argv, env, stdin, TIMEOUT).map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            SourceError::NotFound(argv.first().cloned().unwrap_or_default())
        } else {
            SourceError::Failed(redact(&e.to_string()))
        }
    })
}

/// 標準出力の 1 行目をトークンにする（残りは捨てる）。
fn first_line(stdout: &str) -> Option<&str> {
    stdout
        .lines()
        .next()
        .map(str::trim)
        .filter(|l| !l.is_empty())
}

/// 取り方を動かしてトークンを取る。
pub fn fetch(def: &SourceDef, ctx: &Ctx) -> Result<Fetched, SourceError> {
    let plain = |t: Option<Token>, what: &str| {
        t.map(|token| Fetched {
            token,
            warning: None,
        })
        .ok_or_else(|| SourceError::Failed(format!("{what} がトークンを返しませんでした")))
    };
    match def {
        SourceDef::Gh { host } => {
            let argv = sv(&["gh", "auth", "token", "--hostname", host]);
            let o = run(ctx, &argv, &[], None)?;
            if o.code != Some(0) {
                let s = summary(&o.stderr);
                let low = s.to_ascii_lowercase();
                if low.contains("not logged")
                    || low.contains("no oauth token")
                    || low.contains("auth login")
                {
                    return Err(SourceError::NeedsLogin(def.login_hint()));
                }
                return Err(SourceError::Failed(format!(
                    "gh auth token が失敗しました: {s}"
                )));
            }
            plain(
                first_line(&o.stdout).and_then(|l| Token::new(l, None)),
                "gh",
            )
        }
        SourceDef::Ghtkn {
            app,
            min_expiration,
            ..
        } => {
            let mut argv = sv(&["ghtkn", "get", "-f", "json", "-m", min_expiration]);
            if let Some(a) = app.as_deref().filter(|a| !a.is_empty()) {
                argv.push(a.to_string());
            }
            let o = run(ctx, &argv, &[("NO_COLOR".into(), "1".into())], None)?;
            let warning = ghtkn_warning(&o.stderr);
            if o.code != Some(0) {
                return Err(ghtkn_error(&o.stderr));
            }
            let v: serde_json::Value = serde_json::from_str(o.stdout.trim())
                .map_err(|_| SourceError::Failed("ghtkn get の出力（JSON）を読めません".into()))?;
            let exp = v["expiration_date"].as_str().and_then(parse_rfc3339);
            let token = v["access_token"]
                .as_str()
                .and_then(|t| Token::new(t, exp))
                .ok_or_else(|| {
                    SourceError::Failed("ghtkn get がトークンを返しませんでした".into())
                })?;
            Ok(Fetched { token, warning })
        }
        SourceDef::Command { argv, .. } => {
            if argv.is_empty() {
                return Err(SourceError::Config("command の argv が空です".into()));
            }
            let o = run(ctx, argv, &[], None)?;
            if o.code != Some(0) {
                return Err(SourceError::Failed(format!(
                    "{} が失敗しました: {}",
                    argv[0],
                    summary(&o.stderr)
                )));
            }
            plain(
                first_line(&o.stdout).and_then(|l| Token::new(l, None)),
                &argv[0],
            )
        }
        SourceDef::GitCredential { host } => {
            let argv = sv(&["git", "credential", "fill"]);
            let input = format!("protocol=https\nhost={host}\n\n");
            let env = [
                ("GIT_TERMINAL_PROMPT".to_string(), "0".to_string()),
                ("GIT_ASKPASS".to_string(), "/usr/bin/false".to_string()),
                ("SSH_ASKPASS".to_string(), "/usr/bin/false".to_string()),
            ];
            let o = run(ctx, &argv, &env, Some(&input))?;
            if o.code != Some(0) {
                return Err(SourceError::NeedsLogin(def.login_hint()));
            }
            let mut pw = None;
            let mut exp = None;
            for l in o.stdout.lines() {
                if let Some(v) = l.strip_prefix("password=") {
                    pw = Some(v.to_string());
                } else if let Some(v) = l.strip_prefix("password_expiry_utc=") {
                    exp = v.trim().parse::<i64>().ok().map(|s| s * 1000);
                }
            }
            plain(pw.and_then(|p| Token::new(&p, exp)), "git credential")
        }
        SourceDef::Keychain { secret, .. } => {
            let v = ctx
                .secrets
                .get(secret)
                .map_err(|e| {
                    SourceError::Failed(format!("秘密の保管庫を読めません: {}", redact(&e)))
                })?
                .ok_or_else(|| SourceError::NeedsLogin(def.login_hint()))?;
            plain(Token::new(&v, None), "秘密の保管庫")
        }
        SourceDef::Env { var, .. } => {
            let names: Vec<String> = match var {
                Some(v) => vec![v.clone()],
                None => vec!["GH_TOKEN".into(), "GITHUB_TOKEN".into()],
            };
            let v = names
                .iter()
                .find_map(|n| (ctx.env)(n).filter(|v| !v.trim().is_empty()))
                .ok_or_else(|| SourceError::NeedsLogin(def.login_hint()))?;
            plain(Token::new(&v, None), "環境変数")
        }
        SourceDef::AppInstallation {
            app_id,
            installation_id,
            key_secret,
            host,
        } => {
            let pem = ctx
                .secrets
                .get(key_secret)
                .map_err(|e| {
                    SourceError::Failed(format!("秘密の保管庫を読めません: {}", redact(&e)))
                })?
                .ok_or_else(|| SourceError::NeedsLogin(def.login_hint()))?;
            let jwt = app_jwt(app_id, &pem, ctx.now_ms / 1000)?;
            let t = ctx
                .transport
                .ok_or_else(|| SourceError::Config("通信の口がありません".into()))?;
            let url = format!(
                "{}/app/installations/{installation_id}/access_tokens",
                crate::remote::api_base(host)
            );
            let res = t
                .send(&Request {
                    method: Method::Post,
                    url,
                    headers: vec![
                        ("Authorization".into(), format!("Bearer {jwt}")),
                        ("Accept".into(), "application/vnd.github+json".into()),
                        ("User-Agent".into(), "ccc2".into()),
                        ("X-GitHub-Api-Version".into(), "2022-11-28".into()),
                    ],
                    body: Some("{}".into()),
                })
                .map_err(|e| SourceError::Failed(redact(&e)))?;
            if res.status != 201 {
                return Err(SourceError::Failed(format!(
                    "インストールのトークンを作れません（HTTP {}）",
                    res.status
                )));
            }
            let v: serde_json::Value = serde_json::from_slice(&res.body).map_err(|_| {
                SourceError::Failed("インストールのトークンの応答を読めません".into())
            })?;
            let exp = v["expires_at"].as_str().and_then(parse_rfc3339);
            plain(
                v["token"].as_str().and_then(|t| Token::new(t, exp)),
                "GitHub App",
            )
        }
    }
}

fn sv(a: &[&str]) -> Vec<String> {
    a.iter().map(|s| s.to_string()).collect()
}

/// ghtkn の標準エラーから、refresh の失敗の警告（漏れたかもしれない）を拾う。
fn ghtkn_warning(stderr: &str) -> Option<String> {
    let s = strip_ansi(stderr);
    s.lines()
        .find(|l| {
            let low = l.to_ascii_lowercase();
            low.contains("leak") || low.contains("security incident") || low.contains("compromised")
        })
        .map(|l| redact(l.trim()))
}

/// ghtkn の失敗の文から種類を決める（sdk: ghtkn/backend/agent/client.go の文）。
pub fn ghtkn_error(stderr: &str) -> SourceError {
    let s = summary(stderr);
    let low = s.to_ascii_lowercase();
    let issue = if low.contains("not running") {
        Some(GhtknIssue::NotRunning)
    } else if low.contains("locked") {
        Some(GhtknIssue::Locked)
    } else if low.contains("obsolete") || low.contains("protocol version") {
        Some(GhtknIssue::Obsolete)
    } else if low.contains("not found") || low.contains("ghtkn auth") || low.contains("device flow")
    {
        Some(GhtknIssue::NeedsAuth)
    } else {
        None
    };
    match issue {
        Some(i) => SourceError::Ghtkn(i, String::new()),
        None => SourceError::Failed(format!("ghtkn get が失敗しました: {s}")),
    }
}

/// RFC 3339 の時刻（`2026-11-26T12:00:00Z`・`+09:00`・小数の秒）をミリ秒にする。
pub fn parse_rfc3339(s: &str) -> Option<i64> {
    let s = s.trim();
    if s.len() < 20 {
        return None;
    }
    let num = |a: usize, b: usize| s.get(a..b)?.parse::<i64>().ok();
    let (y, mo, d) = (num(0, 4)?, num(5, 7)?, num(8, 10)?);
    let (h, mi, sec) = (num(11, 13)?, num(14, 16)?, num(17, 19)?);
    if s.as_bytes()
        .get(10)
        .is_none_or(|c| !matches!(c, b'T' | b't' | b' '))
    {
        return None;
    }
    let mut rest = &s[19..];
    let mut ms = 0;
    if let Some(r) = rest.strip_prefix('.') {
        let n = r.find(|c: char| !c.is_ascii_digit()).unwrap_or(r.len());
        let frac = &r[..n];
        ms = format!("{frac:0<3}")[..3].parse::<i64>().ok()?;
        rest = &r[n..];
    }
    let offset = match rest {
        "Z" | "z" => 0,
        o if o.len() == 6 && (o.starts_with('+') || o.starts_with('-')) => {
            let oh: i64 = o[1..3].parse().ok()?;
            let om: i64 = o[4..6].parse().ok()?;
            let v = (oh * 60 + om) * 60;
            if o.starts_with('-') { -v } else { v }
        }
        _ => return None,
    };
    // 暦の日付から日数（Howard Hinnant の days_from_civil）
    let y2 = if mo <= 2 { y - 1 } else { y };
    let era = if y2 >= 0 { y2 } else { y2 - 399 } / 400;
    let yoe = y2 - era * 400;
    let mp = (mo + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146097 + doe - 719468;
    Some(((days * 86400 + h * 3600 + mi * 60 + sec) - offset) * 1000 + ms)
}

/// GitHub App の JWT（RS256。iat は 60 秒前、exp は 9 分後）。鍵は PKCS#1 か PKCS#8 の PEM。
pub fn app_jwt(app_id: &str, pem: &str, now_s: i64) -> Result<String, SourceError> {
    use base64::Engine;
    use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
    let bad = || SourceError::Config("App の秘密鍵（PEM）を読めません".into());
    let pkcs1 = pem.contains("BEGIN RSA PRIVATE KEY");
    let b64: String = pem
        .lines()
        .filter(|l| !l.starts_with("-----"))
        .collect::<Vec<_>>()
        .join("");
    let der = STANDARD.decode(b64.trim()).map_err(|_| bad())?;
    let key = if pkcs1 {
        ring::signature::RsaKeyPair::from_der(&der)
    } else {
        ring::signature::RsaKeyPair::from_pkcs8(&der)
    }
    .map_err(|_| bad())?;
    let header = URL_SAFE_NO_PAD.encode(br#"{"alg":"RS256","typ":"JWT"}"#);
    let claims = URL_SAFE_NO_PAD.encode(
        serde_json::json!({"iat": now_s - 60, "exp": now_s + 540, "iss": app_id}).to_string(),
    );
    let msg = format!("{header}.{claims}");
    let mut sig = vec![0; key.public().modulus_len()];
    key.sign(
        &ring::signature::RSA_PKCS1_SHA256,
        &ring::rand::SystemRandom::new(),
        msg.as_bytes(),
        &mut sig,
    )
    .map_err(|_| bad())?;
    Ok(format!("{msg}.{}", URL_SAFE_NO_PAD.encode(sig)))
}

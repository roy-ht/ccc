//! その場限りの資格情報で git push・fetch する（5.4 章。fetch は他の人の PR の取り込み）。
//!
//! トークンは引数・環境変数・ファイルに載せない。ccc2 が作った pipe に書き、git が起こす
//! credential helper（ccc2 自身の `github-credential` の口）がその fd から読んで git に返す。
//! - pipe は CLOEXEC で作り（ほかのスレッドが起こすプロセスに渡らない）、git の子にだけ決まった番号で渡す
//! - 手元の credential helper（osxkeychain・gh など）を外す（トークンを保存させない）

use crate::secret::{Token, redact};
use std::path::Path;
use std::time::{Duration, Instant};

/// helper に pipe を渡す fd の番号。
pub const CRED_FD: i32 = 197;
/// helper に fd の番号を知らせる環境変数（値は番号だけ）。
pub const CRED_FD_ENV: &str = "CCC2_GH_CRED_FD";

#[derive(Debug, Clone)]
pub struct PushSpec {
    /// 手元のリポジトリ（作業ディレクトリか .git）
    pub dir: std::path::PathBuf,
    /// push する先の https の URL（資格情報は入れない）
    pub url: String,
    /// 手元のブランチ
    pub local: String,
    /// 先のブランチ
    pub remote: String,
    /// 先のブランチがこのコミットのときだけ書き換える（force-with-lease）。None なら fast-forward だけ
    pub lease: Option<String>,
}

/// その場限りの資格情報で動かす git の前置き（手元の credential helper を外し、ccc2 自身を helper にする）。
fn credential_args(url: &str, helper: &Path) -> Vec<String> {
    let host = url
        .strip_prefix("https://")
        .and_then(|r| r.split('/').next())
        .unwrap_or("github.com");
    let helper_cmd = format!(
        "!'{}' github-credential",
        helper.display().to_string().replace('\'', "'\\''")
    );
    vec![
        "-c".to_string(),
        format!("credential.https://{host}.helper="),
        "-c".into(),
        "credential.helper=".into(),
        "-c".into(),
        format!("credential.helper={helper_cmd}"),
        "-c".into(),
        "credential.interactive=never".into(),
    ]
}

impl PushSpec {
    /// git に渡す引数（`git` の後ろ）。`helper` は credential helper として動かす ccc2 の実行ファイル。
    pub fn args(&self, helper: &Path) -> Vec<String> {
        let mut a = credential_args(&self.url, helper);
        a.push("push".into());
        a.push("--porcelain".into());
        if let Some(l) = &self.lease {
            a.push(format!("--force-with-lease=refs/heads/{}:{l}", self.remote));
        }
        a.push(self.url.clone());
        a.push(format!(
            "refs/heads/{}:refs/heads/{}",
            self.local, self.remote
        ));
        a
    }
}

/// 他の人の PR を手元の ref に取り込む（`git fetch <url> <refspec>…`）。
#[derive(Debug, Clone)]
pub struct FetchSpec {
    /// 手元のリポジトリ
    pub dir: std::path::PathBuf,
    /// 取る元の https の URL（資格情報は入れない）
    pub url: String,
    /// `+refs/pull/12/head:refs/ccc/pr/12/head` など
    pub refspecs: Vec<String>,
}

impl FetchSpec {
    pub fn args(&self, helper: &Path) -> Vec<String> {
        let mut a = credential_args(&self.url, helper);
        // タグ・submodule は取らない（PR の先頭と base だけ）
        a.extend([
            "fetch".into(),
            "--no-tags".into(),
            "--no-recurse-submodules".into(),
            "--no-write-fetch-head".into(),
            self.url.clone(),
        ]);
        a.extend(self.refspecs.iter().cloned());
        a
    }
}

/// push する。成功なら git の出力の要約（伏せ字済み）。
pub fn push(
    git: &Path,
    helper: &Path,
    token: &Token,
    spec: &PushSpec,
    timeout: Duration,
) -> Result<String, String> {
    run(git, &spec.dir, &spec.args(helper), token, timeout, "push")
}

/// fetch する。成功なら git の出力の要約（伏せ字済み）。
pub fn fetch(
    git: &Path,
    helper: &Path,
    token: &Token,
    spec: &FetchSpec,
    timeout: Duration,
) -> Result<String, String> {
    run(git, &spec.dir, &spec.args(helper), token, timeout, "fetch")
}

/// トークンを pipe で渡して git を動かす。
fn run(
    git: &Path,
    dir: &Path,
    args: &[String],
    token: &Token,
    timeout: Duration,
    what: &str,
) -> Result<String, String> {
    use std::os::fd::FromRawFd;
    use std::os::unix::process::CommandExt;
    use std::process::{Command, Stdio};
    let mut fds = [0 as libc::c_int; 2];
    // SAFETY: 2 つの fd を受け取るだけ
    if unsafe { libc::pipe(fds.as_mut_ptr()) } != 0 {
        return Err("pipe を作れません".into());
    }
    let (rd, wr) = (fds[0], fds[1]);
    // SAFETY: 作ったばかりの fd に CLOEXEC を付ける（書く前に付けるので、ほかのプロセスへトークンが渡らない）
    unsafe {
        libc::fcntl(rd, libc::F_SETFD, libc::FD_CLOEXEC);
        libc::fcntl(wr, libc::F_SETFD, libc::FD_CLOEXEC);
    }
    let read_end = unsafe { std::fs::File::from_raw_fd(rd) };
    {
        use std::io::Write;
        let mut w = unsafe { std::fs::File::from_raw_fd(wr) };
        let mut body = format!("username=x-access-token\npassword={}\n", token.secret());
        let r = w.write_all(body.as_bytes());
        crate::secret::wipe(&mut body);
        if r.is_err() {
            return Err("資格情報を渡せません".into());
        }
        // ここで書く側を閉じる（helper は EOF まで読む）
    }
    let mut c = Command::new(git);
    c.args(args)
        .current_dir(dir)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .env(CRED_FD_ENV, CRED_FD.to_string())
        .env("GIT_TERMINAL_PROMPT", "0")
        .env_remove("GIT_ASKPASS")
        .env_remove("SSH_ASKPASS");
    // SAFETY: fork の後・exec の前に dup2 だけを呼ぶ（dup2 した fd は CLOEXEC を持たないので git に渡る）
    unsafe {
        c.pre_exec(move || {
            if rd == CRED_FD {
                libc::fcntl(rd, libc::F_SETFD, 0);
            } else if libc::dup2(rd, CRED_FD) < 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let mut child = c
        .spawn()
        .map_err(|e| format!("git を起動できません: {e}"))?;
    drop(read_end);
    let start = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break Some(s),
            Ok(None) if start.elapsed() > timeout => {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(50)),
            Err(_) => break None,
        }
    };
    let out = child.wait_with_output().ok();
    let text = out
        .map(|o| {
            format!(
                "{}{}",
                String::from_utf8_lossy(&o.stdout),
                String::from_utf8_lossy(&o.stderr)
            )
        })
        .unwrap_or_default();
    let text = redact(&crate::source::strip_ansi(&text));
    let summary: String = text
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join(" / ");
    match status {
        Some(s) if s.success() => Ok(summary),
        Some(_) => Err(format!("git {what} が失敗しました: {summary}")),
        None => Err(format!("git {what} が終わりません（時間切れ）")),
    }
}

/// credential helper の口（`ccc2 github-credential <get|store|erase>`）。git が起こす。
/// `get` のときだけ、環境変数の番号の fd から資格情報を読んで標準出力に書く。ほかは何もしない。
pub fn credential_helper_main(op: &str, out: &mut dyn std::io::Write) -> i32 {
    use std::io::Read;
    // git が送る要求（protocol・host など）は読み捨てる
    let mut req = String::new();
    let _ = std::io::stdin().read_to_string(&mut req);
    if op != "get" {
        return 0;
    }
    let Some(fd) = std::env::var(CRED_FD_ENV)
        .ok()
        .and_then(|v| v.parse::<i32>().ok())
    else {
        return 1;
    };
    use std::os::fd::FromRawFd;
    // SAFETY: 親（ccc2）が渡した pipe の読む側。1 度だけ包んで読む
    let mut f = unsafe { std::fs::File::from_raw_fd(fd) };
    let mut body = String::new();
    if f.read_to_string(&mut body).is_err() || body.is_empty() {
        return 1;
    }
    let r = out.write_all(body.as_bytes());
    crate::secret::wipe(&mut body);
    if r.is_ok() { 0 } else { 1 }
}

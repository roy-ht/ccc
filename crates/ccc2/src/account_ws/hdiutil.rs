//! hdiutil（暗号化 sparsebundle）と lsof を動かす（docs/ccc2-secure-workspace.md 4.2・6.3）。
//!
//! - 鍵は標準入力（`-stdinpass`。NUL で終える）で渡す。コマンドライン・環境変数・ログ・エラー文に出さない
//! - 子プロセスは必ず時間で止める（止まったままにしない）
//! - 外すのは必ず `hdiutil detach`（`diskutil unmount` はボリュームだけが外れ、復号されたデバイスが残る）

use super::key::Secret;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

pub const HDIUTIL: &str = "/usr/bin/hdiutil";
pub const LSOF: &str = "/usr/sbin/lsof";

/// 子プロセスの結果（標準出力・標準エラーは文字にしたもの）。
pub struct Out {
    pub code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
}

impl Out {
    pub fn ok(&self) -> bool {
        self.code == Some(0)
    }
    /// エラー文に使う、標準エラーの短い要約（鍵は標準入力にしか渡さないので、ここには入らない）。
    pub fn why(&self) -> String {
        let s = self.stderr.trim();
        let s = if s.is_empty() { self.stdout.trim() } else { s };
        let mut t: String = s.chars().take(300).collect();
        if t.is_empty() {
            t = format!("終了コード {:?}", self.code);
        }
        t
    }
}

/// コマンドを動かし、`timeout` を過ぎたら止める。`stdin` があれば渡して閉じる。
pub fn run(cmd: &mut Command, stdin: Option<&[u8]>, timeout: Duration) -> Result<Out, String> {
    cmd.stdin(if stdin.is_some() {
        Stdio::piped()
    } else {
        Stdio::null()
    })
    .stdout(Stdio::piped())
    .stderr(Stdio::piped());
    let mut child = cmd.spawn().map_err(|e| format!("起動できません: {e}"))?;
    if let Some(data) = stdin
        && let Some(mut w) = child.stdin.take()
    {
        // 書けなくても（子がすぐ終わったなど）待つ。書いたものは子の側で読まれる
        let _ = w.write_all(data);
        drop(w);
    }
    let reader = |r: Option<Box<dyn Read + Send>>| {
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            if let Some(mut r) = r {
                let _ = r.read_to_end(&mut buf);
            }
            String::from_utf8_lossy(&buf).into_owned()
        })
    };
    let out_t = reader(
        child
            .stdout
            .take()
            .map(|r| Box::new(r) as Box<dyn Read + Send>),
    );
    let err_t = reader(
        child
            .stderr
            .take()
            .map(|r| Box::new(r) as Box<dyn Read + Send>),
    );
    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break Some(s),
            Ok(None) if Instant::now() >= deadline => {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(50)),
            Err(e) => return Err(format!("待てません: {e}")),
        }
    };
    let stdout = out_t.join().unwrap_or_default();
    let stderr = err_t.join().unwrap_or_default();
    match status {
        Some(s) => Ok(Out {
            code: s.code(),
            stdout,
            stderr,
        }),
        None => Err(format!(
            "{} 秒たっても終わらないため止めました",
            timeout.as_secs()
        )),
    }
}

/// 鍵を NUL で終えた形（`-stdinpass` に渡す）。返す値も鍵なので、使い終わったら捨てる（Drop で 0 にする）。
fn stdin_pass(key: &Secret) -> Secret {
    let mut v = Vec::with_capacity(key.len() + 1);
    v.extend_from_slice(key.expose());
    v.push(0);
    Secret::new(v)
}

/// 暗号化 sparsebundle を作る（AES-256・APFS。大きさは上限で、使った分だけ増える）。
pub fn create(image: &Path, volname: &str, size_gb: u64, key: &Secret) -> Result<(), String> {
    let pass = stdin_pass(key);
    let out = run(
        Command::new(HDIUTIL)
            .args(["create", "-quiet", "-size"])
            .arg(format!("{size_gb}g"))
            .args(["-type", "SPARSEBUNDLE", "-fs", "APFS", "-volname", volname])
            .args(["-encryption", "AES-256", "-stdinpass"])
            .arg(image),
        Some(pass.expose()),
        Duration::from_secs(120),
    )?;
    if out.ok() {
        Ok(())
    } else {
        Err(format!("暗号化イメージを作れません: {}", out.why()))
    }
}

/// マウントする（`-nobrowse`: Finder のサイドバー・Spotlight の索引に出さない。`-owners on`: 持ち主の権限を効かせる）。
pub fn attach(image: &Path, mount_point: &Path, key: &Secret) -> Result<(), String> {
    let pass = stdin_pass(key);
    let out = run(
        Command::new(HDIUTIL)
            .args(["attach", "-quiet", "-stdinpass", "-nobrowse", "-noautoopen"])
            .args(["-owners", "on", "-mountpoint"])
            .arg(mount_point)
            .arg(image),
        Some(pass.expose()),
        Duration::from_secs(120),
    )?;
    if out.ok() {
        Ok(())
    } else {
        Err(format!("マウントできません: {}", out.why()))
    }
}

/// 外す。`force` が無ければ、使っているプロセスがあると失敗する（強制しない）。
pub fn detach(target: &Path, force: bool) -> Result<(), String> {
    let mut cmd = Command::new(HDIUTIL);
    cmd.args(["detach", "-quiet"]).arg(target);
    if force {
        cmd.arg("-force");
    }
    let out = run(&mut cmd, None, Duration::from_secs(60))?;
    if out.ok() { Ok(()) } else { Err(out.why()) }
}

/// つないでいるイメージ（`hdiutil info -plist` の 1 件）。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Attached {
    pub image: PathBuf,
    /// デバイス（`/dev/diskN`）
    pub devs: Vec<String>,
    pub mount_points: Vec<PathBuf>,
}

/// 今つないでいるイメージの一覧。
pub fn info() -> Result<Vec<Attached>, String> {
    let out = run(
        Command::new(HDIUTIL).args(["info", "-plist"]),
        None,
        Duration::from_secs(30),
    )?;
    if !out.ok() {
        return Err(format!("hdiutil info が失敗しました: {}", out.why()));
    }
    parse_info(&out.stdout)
}

/// `hdiutil info -plist` の XML を読む。
pub fn parse_info(xml: &str) -> Result<Vec<Attached>, String> {
    // plist には DTD の宣言が付く（外の DTD は読まない）
    let opt = roxmltree::ParsingOptions {
        allow_dtd: true,
        ..Default::default()
    };
    let doc = roxmltree::Document::parse_with_options(xml, opt)
        .map_err(|e| format!("hdiutil info を読めません: {e}"))?;
    let Some(top) = doc
        .root_element()
        .children()
        .find(|n| n.has_tag_name("dict"))
    else {
        return Ok(vec![]);
    };
    let Some(images) = dict_get(top, "images") else {
        return Ok(vec![]);
    };
    let mut v = vec![];
    for img in images.children().filter(|n| n.has_tag_name("dict")) {
        let mut a = Attached {
            image: PathBuf::from(
                dict_get(img, "image-path")
                    .and_then(|n| n.text())
                    .unwrap_or(""),
            ),
            ..Default::default()
        };
        if let Some(ents) = dict_get(img, "system-entities") {
            for e in ents.children().filter(|n| n.has_tag_name("dict")) {
                if let Some(d) = dict_get(e, "dev-entry").and_then(|n| n.text()) {
                    a.devs.push(d.to_string());
                }
                if let Some(m) = dict_get(e, "mount-point").and_then(|n| n.text()) {
                    a.mount_points.push(PathBuf::from(m));
                }
            }
        }
        v.push(a);
    }
    Ok(v)
}

/// plist の dict から、鍵の次の値の要素。
fn dict_get<'a, 'i>(dict: roxmltree::Node<'a, 'i>, key: &str) -> Option<roxmltree::Node<'a, 'i>> {
    let mut it = dict.children().filter(|n| n.is_element());
    while let Some(k) = it.next() {
        let v = it.next()?;
        if k.has_tag_name("key") && k.text() == Some(key) {
            return Some(v);
        }
    }
    None
}

/// 使っているプロセス（pid・名前）。`lsof` にマウント先を渡すと、そのファイルシステムで開いているもの（作業ディレクトリも）が出る。
pub fn users(mount_point: &Path) -> Result<Vec<(u32, String)>, String> {
    let out = run(
        Command::new(LSOF).args(["-w", "-Fpc"]).arg(mount_point),
        None,
        Duration::from_secs(20),
    )?;
    // 何も無ければ終了コード 1
    Ok(parse_lsof(&out.stdout))
}

/// `lsof -Fpc` の出力（`p<pid>` と `c<名前>` の行）を読む。自分のプロセスは除く。
pub fn parse_lsof(s: &str) -> Vec<(u32, String)> {
    let me = std::process::id();
    let mut v: Vec<(u32, String)> = vec![];
    let mut pid = None;
    for l in s.lines() {
        if let Some(p) = l.strip_prefix('p') {
            pid = p.trim().parse::<u32>().ok();
        } else if let (Some(c), Some(p)) = (l.strip_prefix('c'), pid)
            && p != me
            && !v.iter().any(|(q, _)| *q == p)
        {
            v.push((p, c.to_string()));
        }
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_info_reads_images_and_mount_points() {
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>framework</key><string>1</string>
  <key>images</key>
  <array>
    <dict>
      <key>image-encrypted</key><true/>
      <key>image-path</key><string>/x/accounts/a/workspace.sparsebundle</string>
      <key>system-entities</key>
      <array>
        <dict><key>content-hint</key><string>GUID_partition_scheme</string><key>dev-entry</key><string>/dev/disk5</string></dict>
        <dict><key>dev-entry</key><string>/dev/disk6s1</string><key>mount-point</key><string>/x/accounts/a/workspace</string></dict>
      </array>
    </dict>
  </array>
</dict>
</plist>"#;
        let v = parse_info(xml).unwrap();
        assert_eq!(v.len(), 1);
        assert_eq!(
            v[0].image,
            PathBuf::from("/x/accounts/a/workspace.sparsebundle")
        );
        assert_eq!(v[0].devs, vec!["/dev/disk5", "/dev/disk6s1"]);
        assert_eq!(
            v[0].mount_points,
            vec![PathBuf::from("/x/accounts/a/workspace")]
        );
        assert!(
            parse_info("<plist><dict></dict></plist>")
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn parse_lsof_lists_each_process_once() {
        let v = parse_lsof("p100\ncsleep\nfcwd\np100\ncsleep\np200\ncbash\n");
        assert_eq!(v, vec![(100, "sleep".into()), (200, "bash".into())]);
    }

    #[test]
    fn run_times_out_and_passes_stdin() {
        let out = run(
            Command::new("/bin/cat").arg("-"),
            Some(b"abc"),
            Duration::from_secs(10),
        )
        .unwrap();
        assert!(out.ok());
        assert_eq!(out.stdout, "abc");
        let e = run(
            Command::new("/bin/sleep").arg("5"),
            None,
            Duration::from_millis(200),
        );
        assert!(e.is_err());
    }
}

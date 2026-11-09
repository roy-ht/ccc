//! `ccc2 exec --relay` を本物の実行ファイルで動かして確かめる（specs/ccc2/chat.md 2.2）。
//!
//! claude の代わりに Python（Node.js と同じく OpenSSL で証明書を確かめる）を子として動かし、
//! 渡された設定の URL へ、目印の token を付けて HTTPS で送る。

use std::path::Path;
use std::process::Command;

const CANARY: &str = "sk-ccc2-canary-e2e-51c0";

/// 子（claude の代わり）: --settings のファイルから URL を読み、NODE_EXTRA_CA_CERTS の CA だけを信頼して送る。
const CHILD: &str = r#"
import json, os, ssl, sys, http.client, urllib.parse
args = sys.argv[1:]
settings = args[args.index("--settings") + 1]
url = json.load(open(settings))["env"]["ANTHROPIC_BASE_URL"]
u = urllib.parse.urlparse(url)
ctx = ssl.create_default_context(cafile=os.environ["NODE_EXTRA_CA_CERTS"])
c = http.client.HTTPSConnection(u.hostname, u.port, context=ctx, timeout=20)
c.request("POST", u.path + "/v1/messages", body=b"{}", headers={"Authorization": "Bearer " + os.environ["CANARY"]})
r = c.getresponse()
print("STATUS", r.status, r.read().decode())
# 合言葉の無い接続は上流へ流れない
c2 = http.client.HTTPSConnection(u.hostname, u.port, context=ctx, timeout=20)
c2.request("GET", "/v1/messages")
print("NOSECRET", c2.getresponse().status)
# 別の CA しか信頼しない（＝偽の中継につないだ）場合は、送る前に失敗する
try:
    bad = ssl.create_default_context()
    c3 = http.client.HTTPSConnection(u.hostname, u.port, context=bad, timeout=20)
    c3.request("GET", "/")
    print("FAKE-ACCEPTED")
except ssl.SSLError:
    print("FAKE-REJECTED")
sys.exit(7)
"#;

fn contains(dir: &Path, needle: &[u8]) -> Vec<String> {
    let mut hits = vec![];
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(&d).unwrap().flatten() {
            let p = e.path();
            let ft = e.file_type().unwrap();
            if ft.is_dir() {
                stack.push(p);
            } else if ft.is_file()
                && let Ok(b) = std::fs::read(&p)
                && b.windows(needle.len()).any(|w| w == needle)
            {
                hits.push(p.display().to_string());
            }
        }
    }
    hits
}

#[test]
fn relay_wraps_the_agent_and_leaves_no_secret_behind() {
    if Command::new("python3").arg("-V").output().is_err() {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let account = tmp.path().join("acct");
    let config = account.join("claude");
    std::fs::create_dir_all(&config).unwrap();
    // 上流はつながらない場所（中継は定型文の 502 を返す）
    std::fs::write(
        config.join("settings.json"),
        r#"{"env":{"ANTHROPIC_BASE_URL":"https://127.0.0.1:1/upstream-path"}}"#,
    )
    .unwrap();
    let child = tmp.path().join("child.py");
    std::fs::write(&child, CHILD).unwrap();
    let settings = account.join("relay/epic-3.settings.json");
    let out = Command::new(env!("CARGO_BIN_EXE_ccc2"))
        .args(["exec", "--relay"])
        .arg(&account)
        .args(["--agent", "epic-3", "--epic", "3", "--", "python3", "-I"])
        .arg(&child)
        .arg("--settings")
        .arg(&settings)
        .env("CLAUDE_CONFIG_DIR", &config)
        .env("CANARY", CANARY)
        .env_remove("NODE_EXTRA_CA_CERTS")
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(
        out.status.code(),
        Some(7),
        "子の終了コードを返す: {stdout}{stderr}"
    );
    assert!(
        stdout.contains("STATUS 502 ccc2 relay: upstream error"),
        "{stdout}{stderr}"
    );
    assert!(stdout.contains("NOSECRET 404"), "{stdout}");
    assert!(stdout.contains("FAKE-REJECTED"), "{stdout}");
    // 上流の URL もエラーに出ない
    assert!(!stdout.contains("upstream-path") && !stderr.contains("upstream-path"));
    // 終わったら中継のファイルは片付く。目印の token はどのファイルにも残らない
    assert!(!settings.exists());
    assert!(!account.join("relay/epic-3.ca.pem").exists());
    assert!(!account.join("streams/epic-3.sock").exists());
    assert_eq!(
        contains(tmp.path(), CANARY.as_bytes()),
        Vec::<String>::new()
    );
    assert!(!stderr.contains(CANARY) && !stdout.contains(CANARY));
}

#[test]
fn relay_needs_agent_and_reports_bad_upstream_without_the_url() {
    let tmp = tempfile::tempdir().unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_ccc2"))
        .args(["exec", "--relay"])
        .arg(tmp.path())
        .args(["--", "true"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));

    // 上流の URL が読めないときは中継なしで動かし、理由を出す（URL は出さない）
    let config = tmp.path().join("claude");
    std::fs::create_dir_all(&config).unwrap();
    std::fs::write(
        config.join("settings.json"),
        r#"{"env":{"ANTHROPIC_BASE_URL":"ftp://secret-host.example/x"}}"#,
    )
    .unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_ccc2"))
        .args(["exec", "--relay"])
        .arg(tmp.path())
        .args(["--agent", "main", "--", "sh", "-c"])
        .arg("cat \"$0\"; echo; echo CA=${NODE_EXTRA_CA_CERTS:-none}")
        .arg(tmp.path().join("relay/main.settings.json"))
        .env("CLAUDE_CONFIG_DIR", &config)
        .env_remove("NODE_EXTRA_CA_CERTS")
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(0), "{stderr}");
    assert!(
        stdout.starts_with("{}"),
        "空の設定（元の URL のまま）: {stdout}"
    );
    assert!(stdout.contains("CA=none"), "{stdout}");
    assert!(stderr.contains("一文字ずつの表示は無効"), "{stderr}");
    assert!(!stderr.contains("secret-host"), "{stderr}");
}

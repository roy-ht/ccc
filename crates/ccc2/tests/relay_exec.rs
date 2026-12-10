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

/// 偽の上流（社内の中継の代わり）: `Authorization: Bearer <want>` が無ければ 401 を返す。
/// 届いたヘッダーの値は比べるだけで、残さない。
fn auth_upstream(want: &'static str) -> u16 {
    use std::io::{BufRead, BufReader, Read, Write};
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for s in l.incoming().flatten() {
            let mut r = BufReader::new(s.try_clone().unwrap());
            let (mut ok, mut len) = (false, 0usize);
            let mut line = String::new();
            r.read_line(&mut line).unwrap_or(0); // 要求の行
            loop {
                line.clear();
                if r.read_line(&mut line).unwrap_or(0) == 0 || line.trim().is_empty() {
                    break;
                }
                if let Some((k, v)) = line.split_once(':') {
                    let k = k.trim().to_ascii_lowercase();
                    if k == "authorization" {
                        ok = v.trim() == format!("Bearer {want}");
                    } else if k == "content-length" {
                        len = v.trim().parse().unwrap_or(0);
                    }
                }
            }
            let mut body = vec![0; len];
            let _ = r.read_exact(&mut body);
            let (status, text) = if ok {
                ("200 OK", "UPSTREAM-OK".to_string())
            } else {
                (
                    "401 Unauthorized",
                    "認証トークンが指定されていません。Authorization ヘッダーに Bearer <token> を設定してください".to_string(),
                )
            };
            let mut s = s;
            let _ = write!(
                s,
                "HTTP/1.1 {status}\r\ncontent-type: text/plain; charset=utf-8\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{text}",
                text.len()
            );
        }
    });
    port
}

/// 子（claude の代わり）: 自分で 1 回送り、次に「claude daemon に移った」孫を、
/// 環境変数をほとんど落として（ANTHROPIC_CUSTOM_HEADERS は引き継がない）起こし、同じ設定で送らせる。
/// どちらも、環境変数に ANTHROPIC_CUSTOM_HEADERS があれば claude と同じくヘッダーに載せる。
const DAEMON_CHILD: &str = r#"
import json, os, ssl, subprocess, sys, http.client, urllib.parse
args = sys.argv[1:]
settings = args[args.index("--settings") + 1]
who = "GRANDCHILD" if "--grandchild" in args else "CHILD"
url = json.load(open(settings))["env"]["ANTHROPIC_BASE_URL"]
u = urllib.parse.urlparse(url)
ctx = ssl.create_default_context(cafile=os.environ["NODE_EXTRA_CA_CERTS"])
h = {}
for line in os.environ.get("ANTHROPIC_CUSTOM_HEADERS", "").splitlines():
    if ":" in line:
        k, v = line.split(":", 1)
        h[k.strip()] = v.strip()
print(who, "HAS_ENV", "ANTHROPIC_CUSTOM_HEADERS" in os.environ)
c = http.client.HTTPSConnection(u.hostname, u.port, context=ctx, timeout=20)
c.request("POST", u.path + "/v1/messages", body=b"{}", headers=h)
r = c.getresponse()
print(who, "STATUS", r.status, r.read().decode())
if who == "CHILD":
    keep = {k: os.environ[k] for k in ("NODE_EXTRA_CA_CERTS", "PATH") if k in os.environ}
    sys.stdout.flush()
    subprocess.run([sys.executable, "-I", sys.argv[0], "--grandchild", "--settings", settings], env=keep, check=True)
"#;

/// 会話が claude daemon に移っても（環境変数が引き継がれなくても）、中継が認証のヘッダーを付けるので
/// 401 にならない。claude には ANTHROPIC_CUSTOM_HEADERS を渡さず、値はファイルにも出力にも残らない（Epic #264）
#[test]
fn relay_adds_the_auth_header_even_after_the_agent_moves_to_a_daemon() {
    if Command::new("python3").arg("-V").output().is_err() {
        return;
    }
    const TOKEN: &str = "ccc2-canary-daemon-7f3a";
    let port = auth_upstream(TOKEN);
    let tmp = tempfile::tempdir().unwrap();
    let account = tmp.path().join("acct");
    let config = account.join("claude");
    std::fs::create_dir_all(&config).unwrap();
    std::fs::write(
        config.join("settings.json"),
        format!(r#"{{"env":{{"ANTHROPIC_BASE_URL":"http://127.0.0.1:{port}"}}}}"#),
    )
    .unwrap();
    // 偽の上流は、ヘッダーが無ければ 401 を返す（本物の社内の中継の返事と同じ形）
    let direct = std::net::TcpStream::connect(("127.0.0.1", port)).and_then(|mut s| {
        use std::io::{Read, Write};
        s.write_all(b"POST /v1/messages HTTP/1.1\r\nhost: x\r\ncontent-length: 0\r\n\r\n")?;
        let mut out = String::new();
        s.read_to_string(&mut out)?;
        Ok(out)
    });
    assert!(direct.unwrap().starts_with("HTTP/1.1 401"));

    let child = tmp.path().join("child.py");
    std::fs::write(&child, DAEMON_CHILD).unwrap();
    let settings = account.join("relay/epic-9.settings.json");
    let out = Command::new(env!("CARGO_BIN_EXE_ccc2"))
        .args(["exec", "--relay"])
        .arg(&account)
        .args(["--agent", "epic-9", "--epic", "9", "--", "python3", "-I"])
        .arg(&child)
        .arg("--settings")
        .arg(&settings)
        .env("CLAUDE_CONFIG_DIR", &config)
        .env(
            "ANTHROPIC_CUSTOM_HEADERS",
            format!("Authorization: Bearer {TOKEN}\nX-Extra: 1"),
        )
        .env_remove("NODE_EXTRA_CA_CERTS")
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(0), "{stdout}{stderr}");
    // claude には渡さない（中継が付ける）
    assert!(stdout.contains("CHILD HAS_ENV False"), "{stdout}");
    assert!(
        stdout.contains("CHILD STATUS 200 UPSTREAM-OK"),
        "{stdout}{stderr}"
    );
    // daemon に移った代わりの孫も 401 にならない
    assert!(stdout.contains("GRANDCHILD HAS_ENV False"), "{stdout}");
    assert!(
        stdout.contains("GRANDCHILD STATUS 200 UPSTREAM-OK"),
        "{stdout}{stderr}"
    );
    // 値はどのファイルにも、出力にも残らない
    assert_eq!(contains(tmp.path(), TOKEN.as_bytes()), Vec::<String>::new());
    assert!(!stdout.contains(TOKEN) && !stderr.contains(TOKEN));
}

/// 中継を使えないときは、今までどおり claude の環境変数で認証のヘッダーを渡す
#[test]
fn without_the_relay_the_auth_header_goes_to_claude_as_before() {
    let tmp = tempfile::tempdir().unwrap();
    let config = tmp.path().join("claude");
    std::fs::create_dir_all(&config).unwrap();
    std::fs::write(
        config.join("settings.json"),
        r#"{"env":{"ANTHROPIC_BASE_URL":"ftp://x.example/x"}}"#,
    )
    .unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_ccc2"))
        .args(["exec", "--relay"])
        .arg(tmp.path())
        .args(["--agent", "main", "--", "sh", "-c"])
        .arg("echo HDR=${ANTHROPIC_CUSTOM_HEADERS:+set}")
        .env("CLAUDE_CONFIG_DIR", &config)
        .env("ANTHROPIC_CUSTOM_HEADERS", "Authorization: Bearer x")
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("HDR=set"), "{stdout}");
}

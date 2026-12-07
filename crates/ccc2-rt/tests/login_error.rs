//! 403（`Please run /login · API Error: 403 Forbidden`）で回を終えた claude は、次の回が始まるまで
//! 状態の報告（OSC 7501）を `state=blocked:kind=auth` のままにする（入力欄はふだんどおり使える）。
//! この状態でも、送信待ちの配達（`send_unless_typing`）が実行基盤（herdr-core）に断られずに届き、
//! エージェントが作業に戻ることを、実行基盤の本物の経路で確かめる（Epic #215・docs/ccc2-auth-retry.md）。
//! 権限の確認（`kind=permission`）で止まっているときは、今までどおり `blocked` で断られることも確かめる。
//!
//! 偽の claude（Python）は、権限の確認 → 合図のファイルを待つ → 403 の画面と kind=auth の報告 → 1 行読んだら
//! working を報告し、読んだ文をファイルに書く。
//! ccc2-runtime か python3 が無い・一時ディレクトリのパスが unix socket に長すぎるときは飛ばす。

use ccc2_rt::{RunRequest, Runtime};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

fn runtime_bin() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("CCC2_RUNTIME_BIN") {
        return Some(PathBuf::from(p));
    }
    let exe = std::env::current_exe().ok()?;
    let p = exe.parent()?.parent()?.join("ccc2-runtime");
    p.is_file().then_some(p)
}

const FAKE: &str = r#"
import os, sys, time
def state(s):
    os.write(1, ("\x1b]7501;state=%s\x1b\\" % s).encode())
go, got = sys.argv[1], sys.argv[2]
state("blocked:kind=permission")
while not os.path.exists(go):
    time.sleep(0.05)
os.write(1, b"\r\n  Please run /login \xc2\xb7 API Error: 403 Forbidden\r\n> ")
state("blocked:kind=auth")
line = sys.stdin.readline()
state("working")
open(got, "w").write(line)
time.sleep(60)
"#;

fn wait_until(what: &str, secs: u64, mut ok: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(secs);
    while !ok() {
        assert!(Instant::now() < deadline, "{what}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn a_send_reaches_an_agent_stopped_by_a_login_error() {
    let Some(bin) = runtime_bin() else {
        eprintln!("ccc2-runtime が無いので飛ばします");
        return;
    };
    if !Path::new("/usr/bin/python3").exists() {
        eprintln!("python3 が無いので飛ばします");
        return;
    }
    let home = std::env::temp_dir().join(format!("ccc2-rt-login-{}", std::process::id()));
    // unix socket のパスは 104 文字まで（macOS）
    if home.join("core.sock").as_os_str().len() > 100 {
        eprintln!(
            "一時ディレクトリのパスが長いので飛ばします: {}",
            home.display()
        );
        return;
    }
    std::fs::create_dir_all(&home).unwrap();
    let (go, got) = (home.join("go"), home.join("got"));
    let rt = Runtime::new(bin, home.clone(), "logintest");
    let result = std::panic::catch_unwind(|| {
        let c = rt.ensure_started().expect("実行基盤を起動できる");
        let req = RunRequest {
            argv: vec![
                "/usr/bin/python3".into(),
                "-c".into(),
                FAKE.into(),
                go.display().to_string(),
                got.display().to_string(),
            ],
            name: Some("epic-1".into()),
            no_parent: true,
            ..Default::default()
        };
        c.run(&req).expect("偽の claude を起動できる");
        let kind = || {
            c.get("epic-1")
                .ok()
                .and_then(|t| t.status)
                .map(|s| (s.state, s.kind.unwrap_or_default()))
        };
        // 権限の確認で止まっている間は、今までどおり断られる（確認に答えてしまわないように）
        wait_until("権限の確認の報告が届かない", 10, || {
            kind() == Some(("blocked".into(), "permission".into()))
        });
        let e = c
            .send_unless_typing("epic-1", "続けて")
            .expect_err("確認の画面には送らない");
        assert_eq!(e.kind, "blocked", "{e:?}");
        // 403 で回を終えた（kind=auth）: 送信待ちの配達が届き、作業に戻る
        std::fs::write(&go, "").unwrap();
        wait_until("kind=auth の報告が届かない", 10, || {
            kind() == Some(("blocked".into(), "auth".into()))
        });
        c.send_unless_typing("epic-1", "[ccc] 続きを促します")
            .expect("ログインのエラーの後は届く");
        wait_until("送った文を偽の claude が読まない", 10, || {
            got.exists()
        });
        assert_eq!(
            std::fs::read_to_string(&got).unwrap().trim(),
            "[ccc] 続きを促します"
        );
        wait_until("作業中に戻らない", 10, || {
            kind().is_some_and(|(s, _)| s == "working")
        });
    });
    let _ = rt.stop();
    let _ = std::fs::remove_dir_all(&home);
    if let Err(e) = result {
        std::panic::resume_unwind(e);
    }
}

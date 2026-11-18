//! 作業中のエージェントを途中で止める（ccc2 の画面の「止める」= `terminal.interrupt`）を、
//! 実行基盤の本物の経路（core → holder → プログラム）で確かめる。
//!
//! エージェントには、Claude Code と同じように状態を報告し（OSC 7501）、Esc で今の作業をやめて入力待ちに戻る
//! 小さな偽物（Python）を使う。止めた後もプログラム（会話）は動き続け、次の指示を受け取れることを見る。
//! ccc2-runtime か python3 が無ければ飛ばす。

use ccc2_rt::{Client, RunRequest, Runtime};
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

/// 偽のエージェント。1 行受け取ると作業中になり、作業中に Esc（単独の 0x1b）を受けると
/// 「Interrupted」と書いて入力待ちに戻る。受け取ったものは記録のファイルに 1 行ずつ書く。
const FAKE_AGENT: &str = r#"
import os, sys, tty
log = open(sys.argv[1], "a", buffering=1)
tty.setraw(0)
def state(s):
    os.write(1, ("\x1b]7501;state=%s\x1b\\" % s).encode())
state("idle")
log.write("READY\n")
buf = b""
working = False
while True:
    data = os.read(0, 4096)
    if not data:
        break
    if data == b"\x1b":
        if working:
            working = False
            log.write("ESC\n")
            os.write(1, b"\r\nInterrupted by user\r\n")
            state("idle")
        continue
    for ch in data:
        if ch in (10, 13):
            if buf:
                log.write("LINE:" + buf.decode("utf-8", "replace") + "\n")
                buf = b""
                working = True
                state("working")
        elif ch != 0x1b:
            buf += bytes([ch])
"#;

fn wait_for(log: &Path, want: &str) -> bool {
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        if std::fs::read_to_string(log).is_ok_and(|s| s.lines().any(|l| l == want)) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    false
}

fn state_of(c: &Client, name: &str) -> String {
    c.get(name)
        .ok()
        .and_then(|t| t.status)
        .map(|s| s.state)
        .unwrap_or_default()
}

fn wait_state(c: &Client, name: &str, want: &str) -> bool {
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        if state_of(c, name) == want {
            return true;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    false
}

#[test]
fn a_working_agent_is_stopped_and_takes_the_next_instruction() {
    let Some(bin) = runtime_bin() else {
        eprintln!("ccc2-runtime が無いので飛ばします");
        return;
    };
    if !Path::new("/usr/bin/python3").exists() {
        eprintln!("python3 が無いので飛ばします");
        return;
    }
    let home = PathBuf::from(format!("/tmp/ccc2-rt-stop-{}", std::process::id()));
    std::fs::create_dir_all(&home).unwrap();
    let log = home.join("agent.log");
    let rt = Runtime::new(bin, home.clone(), "stoptest");
    let result = std::panic::catch_unwind(|| {
        let c = rt.ensure_started().expect("実行基盤を起動できる");
        let req = RunRequest {
            argv: vec![
                "/usr/bin/python3".into(),
                "-c".into(),
                FAKE_AGENT.into(),
                log.display().to_string(),
            ],
            name: Some("epic-1".into()),
            no_parent: true,
            ..Default::default()
        };
        c.run(&req).expect("偽のエージェントを起動できる");
        assert!(wait_for(&log, "READY"), "起動した");
        assert!(wait_state(&c, "epic-1", "idle"), "入力待ちを報告した");

        // 指示を送ると作業中になる
        c.send("epic-1", "長い作業をして").expect("指示を送れる");
        assert!(wait_for(&log, "LINE:長い作業をして"));
        assert!(wait_state(&c, "epic-1", "working"));

        // 止める: Esc が届き、入力待ちに戻ったことが返る
        let v = c.interrupt("epic-1").expect("止められる");
        assert_eq!(v["outcome"], "stopped", "{v}");
        assert_eq!(v["key"], "esc", "{v}");
        assert!(wait_for(&log, "ESC"));
        assert_eq!(state_of(&c, "epic-1"), "idle");
        // 会話（プログラム）は終わらない
        assert_eq!(c.get("epic-1").unwrap().state, "live");
        assert!(
            c.read("epic-1", 20)
                .unwrap()
                .contains("Interrupted by user")
        );

        // 止めた後に、人間が続きの指示を送れる
        c.send("epic-1", "やっぱり別の方法で")
            .expect("続きの指示を送れる");
        assert!(wait_for(&log, "LINE:やっぱり別の方法で"));
        assert!(wait_state(&c, "epic-1", "working"));
    });
    let _ = rt.stop();
    let _ = std::fs::remove_dir_all(&home);
    if let Err(e) = result {
        std::panic::resume_unwind(e);
    }
}

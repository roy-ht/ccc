//! 出来事の購読が遅れたとき、実行基盤（herdr-core）が溜まった分を捨てて送る「取りこぼし」（method `missed`）を、
//! ccc2-rt が `Event::Missed` として受け取れることを、実行基盤の本物の経路で確かめる
//! （docs/ccc2-runtime-missed.md）。
//!
//! 状態の報告（OSC 7501）を何千回も切り替える小さな偽物（Python）を動かし、その間は出来事を読まない。
//! 実行基盤の待ち行列（1024 件）が溢れると、読み始めたときに `missed` が届く。
//! ccc2-runtime か python3 が無い・一時ディレクトリのパスが unix socket に長すぎるときは飛ばす。

use ccc2_rt::{Event, EventStream, RunRequest, Runtime};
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

/// 状態の報告を working と idle で 5000 回切り替え、最後に blocked を報告して待ち続ける。
const FLOOD: &str = r#"
import os, sys, time
def state(s):
    os.write(1, ("\x1b]7501;state=%s\x1b\\" % s).encode())
for i in range(5000):
    state("working" if i % 2 == 0 else "idle")
state("blocked")
open(sys.argv[1], "w").write("DONE\n")
time.sleep(60)
"#;

#[test]
fn a_subscriber_that_falls_behind_receives_missed() {
    let Some(bin) = runtime_bin() else {
        eprintln!("ccc2-runtime が無いので飛ばします");
        return;
    };
    if !Path::new("/usr/bin/python3").exists() {
        eprintln!("python3 が無いので飛ばします");
        return;
    }
    let home = std::env::temp_dir().join(format!("ccc2-rt-missed-{}", std::process::id()));
    // unix socket のパスは 104 文字まで（macOS）
    if home.join("core.sock").as_os_str().len() > 100 {
        eprintln!(
            "一時ディレクトリのパスが長いので飛ばします: {}",
            home.display()
        );
        return;
    }
    std::fs::create_dir_all(&home).unwrap();
    let done = home.join("done");
    let rt = Runtime::new(bin, home.clone(), "missedtest");
    let result = std::panic::catch_unwind(|| {
        let c = rt.ensure_started().expect("実行基盤を起動できる");
        let (mut ev, _snap) = EventStream::subscribe(&rt.socket()).expect("購読できる");
        let req = RunRequest {
            argv: vec![
                "/usr/bin/python3".into(),
                "-c".into(),
                FLOOD.into(),
                done.display().to_string(),
            ],
            name: Some("epic-1".into()),
            no_parent: true,
            ..Default::default()
        };
        c.run(&req).expect("偽のエージェントを起動できる");
        // 報告し終えるまで出来事を読まない（待ち行列を溢れさせる）
        let deadline = Instant::now() + Duration::from_secs(20);
        while !done.exists() {
            assert!(
                Instant::now() < deadline,
                "偽のエージェントが報告し終えない"
            );
            std::thread::sleep(Duration::from_millis(50));
        }
        std::thread::sleep(Duration::from_millis(500));
        // 読み始めると、溜まった出来事のどこかで取りこぼしの知らせが届く
        let mut missed = false;
        for _ in 0..3000 {
            match ev.next_event().expect("出来事を読める") {
                Event::Missed => {
                    missed = true;
                    break;
                }
                _ => continue,
            }
        }
        assert!(missed, "取りこぼしの知らせ（missed）が届く");
        // 取り直すと、最後の状態（blocked）が読める（実行基盤が出力を読み終えるまで待つ）
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let t = c.get("epic-1").expect("端末を読める");
            if t.status.map(|s| s.state).as_deref() == Some("blocked") {
                break;
            }
            assert!(Instant::now() < deadline, "最後の状態が blocked にならない");
            std::thread::sleep(Duration::from_millis(50));
        }
    });
    let _ = rt.stop();
    let _ = std::fs::remove_dir_all(&home);
    if let Err(e) = result {
        std::panic::resume_unwind(e);
    }
}

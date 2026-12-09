//! アプリを作り直した（同梱の ccc2-runtime が置き換わった）後に、古いビルドの core を入れ替えても、
//! holder に預けた端末（動いているエージェント）が落ちないことを、実行基盤の本物の経路で確かめる
//! （docs/ccc2-long-lived-processes.md 2 章）。
//!
//! 偽の置き場所に ccc2-runtime を写して core を起動し、偽のエージェント（sh で状態を報告して眠る）を動かす。
//! 写しを別のファイルで置き換え（アプリを作り直したのと同じ）、印が違うと分かること・入れ替えた後も
//! 同じ端末が動いていて終わりの理由が付いていないこと・出来事に「終わった」が来ないことを確かめる。
//! ccc2-runtime が無い・一時ディレクトリのパスが unix socket に長すぎるときは飛ばす。

use ccc2_rt::{Event, EventStream, Freshness, RunRequest, Runtime};
use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime};

fn runtime_bin() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("CCC2_RUNTIME_BIN") {
        return Some(PathBuf::from(p));
    }
    let exe = std::env::current_exe().ok()?;
    let p = exe.parent()?.parent()?.join("ccc2-runtime");
    p.is_file().then_some(p)
}

/// 状態を working と報告して眠り続ける、偽のエージェント。
const AGENT: &str = r"printf '\033]7501;state=working\033\\'; exec sleep 300";

fn agent(name: &str) -> RunRequest {
    RunRequest {
        argv: vec!["/bin/sh".into(), "-c".into(), AGENT.into()],
        name: Some(name.into()),
        no_parent: true,
        ..Default::default()
    }
}

/// `src` を写して `dst` を置き換える（別のファイルを書いてから名前を変える。アプリを作り直すときと同じ）。
fn install(src: &std::path::Path, dst: &std::path::Path) {
    let tmp = dst.with_extension("new");
    std::fs::copy(src, &tmp).unwrap();
    std::fs::rename(&tmp, dst).unwrap();
}

#[test]
fn replacing_a_stale_core_keeps_the_held_terminals() {
    let Some(bin) = runtime_bin() else {
        eprintln!("ccc2-runtime が無いので飛ばします");
        return;
    };
    let home = std::env::temp_dir().join(format!("rp{}", std::process::id()));
    // unix socket のパスは 104 文字まで（macOS）。holder の socket は core の隣に長い名前で置かれる
    if home.join("core.holder.12345678.sock").as_os_str().len() > 100 {
        eprintln!(
            "一時ディレクトリのパスが長いので飛ばします: {}",
            home.display()
        );
        return;
    }
    std::fs::create_dir_all(home.join("bin")).unwrap();
    let copy = home.join("bin").join("ccc2-runtime");
    install(&bin, &copy);
    let rt = Runtime::new(copy.clone(), home.clone(), "rp");
    let result = std::panic::catch_unwind(|| {
        let c = rt.ensure_started().expect("実行基盤を起動できる");
        let before = c.server_status().expect("状態を読める");
        let first = rt.bundled_build().unwrap();
        assert_eq!(
            before.build.as_deref(),
            Some(first.id.as_str()),
            "core は同梱のファイルと同じ印を返す"
        );
        assert_eq!(
            ccc2_rt::freshness(
                &before,
                Ok(&first),
                SystemTime::now() + Duration::from_secs(60)
            ),
            Freshness::Current
        );
        c.run(&agent("epic-1"))
            .expect("偽のエージェントを起動できる");
        let running = wait_live(&c, "epic-1");

        // アプリを作り直す（同梱の ccc2-runtime が別のファイルに置き換わる）
        std::thread::sleep(Duration::from_millis(1100)); // 更新時刻（秒）を変える
        install(&bin, &copy);
        let second = rt.bundled_build().unwrap();
        assert_ne!(second.id, first.id);
        assert_eq!(
            ccc2_rt::freshness(&before, Ok(&second), SystemTime::now()),
            Freshness::Settling,
            "書き換わったばかりなら待つ"
        );
        let later = SystemTime::now() + ccc2_rt::SETTLE + Duration::from_secs(1);
        assert!(
            matches!(
                ccc2_rt::freshness(&before, Ok(&second), later),
                Freshness::Stale(_)
            ),
            "印が違えば入れ替える"
        );

        // 入れ替えの間の出来事を見る
        let (mut ev, _snap) = EventStream::subscribe(&rt.socket()).expect("購読できる");
        let seen = std::thread::spawn(move || {
            let mut finished = Vec::new();
            while let Ok(e) = ev.next_event() {
                if let Event::Finished {
                    terminal, reason, ..
                } = e
                {
                    finished.push((terminal, reason));
                }
            }
            finished // 古い core が終わると購読が切れる
        });

        let c2 = rt.replace().expect("入れ替えられる");
        let after = c2.server_status().expect("状態を読める");
        assert_ne!(after.pid, before.pid, "core が起動し直した");
        assert_eq!(after.build.as_deref(), Some(second.id.as_str()));
        assert_eq!(
            ccc2_rt::freshness(&after, Ok(&second), later),
            Freshness::Current
        );
        let finished = seen.join().unwrap();
        assert!(
            finished.is_empty(),
            "入れ替えで端末が終わったと知らされない: {finished:?}"
        );

        // 同じ端末が動き続けている（終わりの理由が付いていない。自動の起こし直しの対象にならない）
        let t = c2.get("epic-1").expect("端末を読める");
        assert!(t.is_live(), "端末が落ちていない: {t:?}");
        assert_eq!(t.address, running.address);
        assert_eq!(t.reason, None);
        assert_eq!(
            t.status.map(|s| s.state).as_deref(),
            Some("working"),
            "状態の報告も引き継ぐ"
        );
        // 古いビルドの holder は預かった端末を動かし続け、新しい端末は新しい holder が受け持つ
        assert_eq!(after.live, 1);
        assert!(
            after.holders.iter().any(|h| !h.current && h.terminals == 1),
            "古い holder が端末を預かったまま: {:?}",
            after.holders
        );
        c2.run(&agent("epic-2"))
            .expect("入れ替えた後も新しいエージェントを起動できる");
        wait_live(&c2, "epic-2");
        let st = c2.server_status().unwrap();
        assert!(
            st.holders.iter().any(|h| h.current && h.terminals == 1),
            "新しい端末は新しい holder: {:?}",
            st.holders
        );
    });
    let _ = rt.stop();
    let _ = std::fs::remove_dir_all(&home);
    if let Err(e) = result {
        std::panic::resume_unwind(e);
    }
}

fn wait_live(c: &ccc2_rt::Client, name: &str) -> ccc2_rt::TerminalInfo {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if let Ok(t) = c.get(name)
            && t.is_live()
            && t.status.is_some()
        {
            return t;
        }
        assert!(Instant::now() < deadline, "{name} が動き出さない");
        std::thread::sleep(Duration::from_millis(50));
    }
}

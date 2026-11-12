//! エージェントの起動経路（実行基盤の core → holder → プログラム）で、プログラムに渡る環境変数を確かめる。
//! ccc2-runtime が無ければ飛ばす（`CCC2_RUNTIME_BIN` か、同じ target の `ccc2-runtime` を使う）。

use ccc2_rt::{RunRequest, Runtime};
use std::path::PathBuf;
use std::time::{Duration, Instant};

fn runtime_bin() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("CCC2_RUNTIME_BIN") {
        return Some(PathBuf::from(p));
    }
    // target/<profile>/deps/<テスト> → target/<profile>/ccc2-runtime
    let exe = std::env::current_exe().ok()?;
    let p = exe.parent()?.parent()?.join("ccc2-runtime");
    p.is_file().then_some(p)
}

/// core の状態・設定の場所の指定は、XDG_* を書き換えず、プログラムにも渡らない。
/// （XDG_CONFIG_HOME を書き換えると、エージェントの git が ~/.config/git/config を読まなくなる）
#[test]
fn programs_keep_the_users_xdg_dirs() {
    let Some(bin) = runtime_bin() else {
        eprintln!("ccc2-runtime が無いので飛ばします");
        return;
    };
    // socket の場所の長さに上限があるので、短い場所を使う
    let home = PathBuf::from(format!("/tmp/ccc2-rt-env-{}", std::process::id()));
    std::fs::create_dir_all(&home).unwrap();
    let rt = Runtime::new(bin, home.clone(), "envtest");
    for (k, v) in rt.env() {
        if k.starts_with("XDG_") {
            assert_eq!(Some(v), std::env::var(&k).ok(), "{k} を書き換えている");
        }
    }
    let c = rt.ensure_started().expect("実行基盤を起動できる");
    let out = home.join("out.txt");
    let script = format!(
        "printf '%s|%s|%s' \"${{XDG_CONFIG_HOME-unset}}\" \"${{HC_STATE_HOME-unset}}\" \"${{HC_CONFIG_HOME-unset}}\" > '{}'",
        out.display()
    );
    let req = RunRequest {
        argv: vec!["/bin/sh".into(), "-c".into(), script],
        name: Some("envtest".into()),
        no_parent: true,
        ..Default::default()
    };
    let ran = c.run(&req);
    let deadline = Instant::now() + Duration::from_secs(10);
    while !out.exists() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(50));
    }
    let got = std::fs::read_to_string(&out).unwrap_or_default();
    let _ = rt.stop();
    let _ = std::fs::remove_dir_all(&home);
    ran.expect("プログラムを起動できる");
    let xdg = std::env::var("XDG_CONFIG_HOME").unwrap_or_else(|_| "unset".into());
    assert_eq!(got, format!("{xdg}|unset|unset"));
}

/// 起動の要求の PATH（ccc2 が設定で足したディレクトリを前に置いたもの）が、core の PATH より優先して
/// プログラムとその子プロセスに渡り、足したディレクトリのコマンドが見つかる。core を起動し直す必要は無い。
#[test]
fn programs_and_their_children_use_the_requested_path() {
    use std::os::unix::fs::PermissionsExt;
    let Some(bin) = runtime_bin() else {
        eprintln!("ccc2-runtime が無いので飛ばします");
        return;
    };
    let home = PathBuf::from(format!("/tmp/ccc2-rt-path-{}", std::process::id()));
    let tools = home.join("tools");
    std::fs::create_dir_all(&tools).unwrap();
    let hello = tools.join("ccc2-path-hello");
    std::fs::write(&hello, "#!/bin/sh\nprintf hello\n").unwrap();
    std::fs::set_permissions(&hello, std::fs::Permissions::from_mode(0o755)).unwrap();
    let rt = Runtime::new(bin, home.clone(), "pathtest");
    let c = rt.ensure_started().expect("実行基盤を起動できる");
    let out = home.join("out.txt");
    let path = format!("{}:/usr/bin:/bin", tools.display());
    // 孫のプロセス（sh の中の sh）で PATH を出し、足したディレクトリのコマンドを名前だけで呼ぶ
    let script = format!(
        "/bin/sh -c 'printf \"%s|\" \"$PATH\"; ccc2-path-hello' > '{}.tmp' && mv '{0}.tmp' '{0}'",
        out.display()
    );
    let mut req = RunRequest {
        argv: vec!["/bin/sh".into(), "-c".into(), script],
        name: Some("pathtest".into()),
        no_parent: true,
        ..Default::default()
    };
    req.env.insert("PATH".into(), path.clone());
    let ran = c.run(&req);
    let deadline = Instant::now() + Duration::from_secs(10);
    while !out.exists() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(50));
    }
    let got = std::fs::read_to_string(&out).unwrap_or_default();
    let _ = rt.stop();
    let _ = std::fs::remove_dir_all(&home);
    ran.expect("プログラムを起動できる");
    assert_eq!(got, format!("{path}|hello"));
}

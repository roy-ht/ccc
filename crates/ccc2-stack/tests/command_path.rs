//! ccc2 が走らせる git の PATH（`set_command_path`）が、git を探す場所と git の子プロセスに効くことを確かめる。
//! プロセス全体の設定を変えるので、ほかのテストと別のプロセス（このファイル）で動かす。

use std::os::unix::fs::PermissionsExt;

#[test]
fn local_git_uses_the_command_path() {
    let t = tempfile::tempdir().unwrap();
    let bin = t.path().join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    // 同じ名前の git を置き、こちらが先に見つかることを確かめる（PATH も出す）
    let git = bin.join("git");
    std::fs::write(&git, "#!/bin/sh\necho \"fake-git|$PATH\"\n").unwrap();
    std::fs::set_permissions(&git, std::fs::Permissions::from_mode(0o755)).unwrap();
    let path = format!("{}:/usr/bin:/bin", bin.display());

    // 決めていなければ、プロセスの PATH の git（本物）
    let real = ccc2_stack::local_git(t.path())
        .arg("--version")
        .output()
        .unwrap();
    assert!(String::from_utf8_lossy(&real.stdout).starts_with("git version"));

    ccc2_stack::set_command_path(Some(path.clone()));
    let out = ccc2_stack::local_git(t.path())
        .arg("--version")
        .output()
        .unwrap();
    assert_eq!(
        String::from_utf8_lossy(&out.stdout).trim(),
        format!("fake-git|{path}")
    );

    // 外せば元に戻る
    ccc2_stack::set_command_path(None);
    let real = ccc2_stack::local_git(t.path())
        .arg("--version")
        .output()
        .unwrap();
    assert!(String::from_utf8_lossy(&real.stdout).starts_with("git version"));
}

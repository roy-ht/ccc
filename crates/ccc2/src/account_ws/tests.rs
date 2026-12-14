//! workspace の試験。hdiutil を本当に動かすものは `#[ignore]`（`cargo test -p ccc2 account_ws -- --ignored`）。

use super::key::{KeyError, KeySource, Secret};
use super::*;

fn ws(dir: &Path, kind: Kind) -> Ws {
    Ws {
        dir: dir.to_path_buf(),
        account: "test-a".into(),
        kind,
        settings: Settings::default(),
    }
}

#[test]
fn settings_default_and_serde() {
    let s: Settings = serde_json::from_str("{}").unwrap();
    assert_eq!(s, Settings::default());
    assert!(s.enabled);
    assert_eq!(s.grace_min, 30);
    assert_eq!(s.hard_limit_hours, 8);
    // 段 2 の名前（auto_unmount_min）も読む。on_lock（段 2）は読み飛ばす（ロックでは何も変えない）
    let e: Settings =
        serde_json::from_str(r#"{"auto_unmount_min":10,"on_lock":"end","hard_limit_hours":4}"#)
            .unwrap();
    assert_eq!((e.grace_min, e.hard_limit_hours), (10, 4));
    let k: Settings = serde_json::from_str(
        r#"{"key_source":{"kind":"keeper","record":"AbCdEfGhIjKlMnOpQrStUv"}}"#,
    )
    .unwrap();
    assert_eq!(
        k.key_source,
        KeySourceConfig::Keeper {
            record: Some("AbCdEfGhIjKlMnOpQrStUv".into()),
            command: None
        }
    );
    let m: Settings =
        serde_json::from_str(r#"{"key_source":{"kind":"kms","key_id":"x"}}"#).unwrap();
    assert!(matches!(m.key_source, KeySourceConfig::Kms { .. }));
}

#[test]
fn kind_follows_level() {
    assert_eq!(Kind::for_level(Level::B), Kind::Plain);
    assert_eq!(Kind::for_level(Level::A), Kind::Encrypted);
    assert_eq!(Kind::for_level(Level::S), Kind::Encrypted);
}

#[test]
fn only_enabled_accounts_get_a_workspace() {
    let mut a = Account::new("x", 0);
    let p = Paths {
        dir: PathBuf::from("/nowhere/accounts/x"),
    };
    assert!(Ws::for_account(&a, &p).is_none());
    a.workspace = Some(Settings {
        enabled: false,
        ..Default::default()
    });
    assert!(Ws::for_account(&a, &p).is_none());
    a.workspace = Some(Settings::default());
    let w = Ws::for_account(&a, &p).unwrap();
    assert_eq!(
        w.mount_point(),
        PathBuf::from("/nowhere/accounts/x/workspace")
    );
    assert_eq!(w.kind, Kind::Plain);
}

#[test]
fn plain_workspace_has_the_same_operations() {
    let t = tempfile::tempdir().unwrap();
    let w = ws(t.path(), Kind::Plain);
    assert!(!w.exists());
    assert_eq!(w.open(None).unwrap(), Opened::Created);
    assert!(w.mount_point().is_dir());
    assert_eq!(w.open(None).unwrap(), Opened::Already);
    assert!(w.is_mounted().unwrap());
    assert_eq!(w.close(false).unwrap(), Closed::Plain);
    assert!(w.load_state().last_used_ms > 0);
    use std::os::unix::fs::PermissionsExt;
    let mode = std::fs::metadata(w.mount_point())
        .unwrap()
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(mode, 0o700);
}

/// 外すのを速くする印（Spotlight）を置く。何度呼んでもよい。fseventsd の印は置かない（root のディレクトリになるため）
#[test]
fn quiet_marks_are_put_on_the_volume_root() {
    let t = tempfile::tempdir().unwrap();
    quiet_volume(t.path());
    quiet_volume(t.path());
    assert!(!t.path().join(".fseventsd").exists());
    assert!(t.path().join(".metadata_never_index").is_file());
}

#[test]
fn request_is_taken_once() {
    let t = tempfile::tempdir().unwrap();
    let w = ws(t.path(), Kind::Encrypted);
    assert_eq!(w.take_request(), None);
    w.request(Request::Open).unwrap();
    assert_eq!(w.take_request(), Some(Request::Open));
    assert_eq!(w.take_request(), None);
    for r in [Request::Finder, Request::Close, Request::ForceClose] {
        w.request(r).unwrap();
        assert_eq!(w.take_request(), Some(r));
    }
    // 段 2 の印（中身が分からない）は開く
    std::fs::write(w.request_path(), "?").unwrap();
    assert_eq!(w.take_request(), Some(Request::Open));
}

#[test]
fn state_has_no_secret_fields_and_round_trips() {
    let t = tempfile::tempdir().unwrap();
    let w = ws(t.path(), Kind::Encrypted);
    w.record("mount", false, "Keeper にログインしてください");
    w.set_need_login(true);
    let st = w.load_state();
    assert!(st.need_login);
    assert_eq!(st.last.as_ref().unwrap().op, "mount");
    let body = std::fs::read_to_string(w.state_path()).unwrap();
    assert!(!body.contains("key\""));
}

/// 試験用の取り出し先（鍵はメモリの乱数。作った回数・取り出した回数を数える）。
struct FakeKeys {
    key: Vec<u8>,
    created: u32,
    fetched: u32,
    login: bool,
}

impl KeySource for FakeKeys {
    fn create(&mut self, title: &str) -> Result<(String, Secret), KeyError> {
        assert_eq!(title, "ccc2-workspace-test-a");
        if !self.login {
            return Err(KeyError::NeedLogin);
        }
        self.created += 1;
        Ok((
            "AbCdEfGhIjKlMnOpQrStUv".into(),
            Secret::new(self.key.clone()),
        ))
    }
    fn fetch(&mut self, _record: &str) -> Result<Secret, KeyError> {
        if !self.login {
            return Err(KeyError::NeedLogin);
        }
        self.fetched += 1;
        Ok(Secret::new(self.key.clone()))
    }
}

fn random_key() -> Vec<u8> {
    use std::io::Read;
    let mut b = [0u8; 32];
    std::fs::File::open("/dev/urandom")
        .unwrap()
        .read_exact(&mut b)
        .unwrap();
    b.iter()
        .map(|x| format!("{x:02x}"))
        .collect::<String>()
        .into_bytes()
}

#[test]
fn encrypted_without_login_does_not_create_anything() {
    let t = tempfile::tempdir().unwrap();
    let w = ws(t.path(), Kind::Encrypted);
    let mut k = FakeKeys {
        key: random_key(),
        created: 0,
        fetched: 0,
        login: false,
    };
    assert_eq!(
        w.open(Some(&mut k)).unwrap_err(),
        OpenError::Key(KeyError::NeedLogin)
    );
    assert!(!w.image().exists());
    assert!(!w.mount_point().exists());
}

/// 暗号化イメージを本当に作り、マウント・使用中・外す・自動で外す・鍵の違いを確かめる。
/// 作業の場所は TMPDIR の下（worktree の tmp/ を指す）。鍵は出力しない
#[test]
#[ignore]
fn encrypted_workspace_end_to_end() {
    let t = tempfile::tempdir().unwrap();
    let w = ws(t.path(), Kind::Encrypted);
    let key = random_key();
    let mut k = FakeKeys {
        key: key.clone(),
        created: 0,
        fetched: 0,
        login: true,
    };
    // 作る（レコードを作らせ、その鍵でイメージを作ってマウント）
    assert_eq!(w.open(Some(&mut k)).unwrap(), Opened::Created);
    assert_eq!((k.created, k.fetched), (1, 0));
    assert_eq!(
        w.load_state().keeper_record.as_deref(),
        Some("AbCdEfGhIjKlMnOpQrStUv")
    );
    assert!(w.is_mounted().unwrap());
    std::fs::write(w.mount_point().join("note.txt"), "架空のデータ").unwrap();
    // 使っているプロセスがあると外さない
    let mut child = std::process::Command::new("/bin/sleep")
        .arg("30")
        .current_dir(w.mount_point())
        .spawn()
        .unwrap();
    std::thread::sleep(std::time::Duration::from_millis(300));
    match w.close(false).unwrap() {
        Closed::Busy(u) => assert!(u.iter().any(|(_, n)| n == "sleep"), "{u:?}"),
        other => panic!("使用中なのに {other:?}"),
    }
    child.kill().unwrap();
    child.wait().unwrap();
    assert!(w.is_mounted().unwrap());
    // 使い終えれば外れる（開け閉めの回数と時間を記録する）
    assert_eq!(w.close(false).unwrap(), Closed::Unmounted);
    let st = w.load_state().stats;
    assert_eq!((st.attaches, st.detaches), (1, 1));
    eprintln!(
        "実測: attach {} ms・detach {} ms",
        st.last_attach_ms, st.last_detach_ms
    );
    assert!(!w.is_mounted().unwrap());
    assert!(w.attached().unwrap().is_none(), "デバイスが残っている");
    assert!(!w.mount_point().join("note.txt").exists());
    // 外した後のマウント先は書けない
    assert!(std::fs::write(w.mount_point().join("x"), "x").is_err());
    // 違う鍵ではマウントできない
    assert!(w.mount_with(&Secret::new(random_key()), false).is_err());
    // 取り出し直してマウントすると中身が戻る
    assert_eq!(w.open(Some(&mut k)).unwrap(), Opened::Mounted);
    assert_eq!((k.created, k.fetched), (1, 1));
    assert_eq!(
        std::fs::read_to_string(w.mount_point().join("note.txt")).unwrap(),
        "架空のデータ"
    );
    // 鍵の文字はイメージにも状態のファイルにも無い
    let state = std::fs::read(w.state_path()).unwrap();
    assert!(!state.windows(key.len()).any(|x| x == key.as_slice()));
    assert_eq!(w.close(false).unwrap(), Closed::Unmounted);
    assert_eq!(w.close(false).unwrap(), Closed::NotMounted);
}

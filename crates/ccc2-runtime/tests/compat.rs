//! ccc2（ccc2-rt）が話すやり取りの形と、同梱の実行基盤（herdr-core）が合うかを確かめる。
//! 実行基盤の世代や操作の名前を変えたら、ccc2-rt の GENERATION・USED_METHODS も合わせる。

#[test]
fn bundled_runtime_speaks_what_ccc2_uses() {
    assert_eq!(ccc2_rt::GENERATION, herdr_core::api::GENERATION);
    for m in ccc2_rt::USED_METHODS {
        assert!(
            herdr_core::api::METHOD_NAMES.contains(m),
            "実行基盤に {m} がありません"
        );
    }
}

/// 動いている core を入れ替えるとき、新しい core が動いている holder を引き継げるか（holder とのやり取りのバージョン）と、
/// ccc2 が同梱のファイルから作る印が、core が返す印（`build_id`）と同じ作り方か（docs/ccc2-long-lived-processes.md 2 章）。
#[test]
fn bundled_runtime_build_marks_match_what_ccc2_compares() {
    assert_eq!(ccc2_rt::HOLDER_PROTOCOL, herdr_core::holder_proto::VERSION);
    let exe = std::env::current_exe().unwrap();
    let m = std::fs::metadata(&exe).unwrap();
    assert_eq!(
        ccc2_rt::build_of(&exe).unwrap().id,
        herdr_core::platform::file_identity(&m)
    );
}

//! 動いている core が、同梱の ccc2-runtime と同じビルドかを確かめる（docs/ccc2-long-lived-processes.md 2 章）。
//!
//! - core は `server.status` で自分のビルドの印（`build`）と、holder とのやり取りのバージョン（`holder_protocol`）を返す
//! - 印は herdr-core の `client::build_id` と同じ作り方（macOS などでは実行ファイルの dev:ino:mtime:size）。
//!   アプリを作り直すと同梱の ccc2-runtime のファイルが置き換わるので、印が変わる
//! - 印が違えば（印の無い古い core も）入れ替える（`Runtime::replace`）。ただし holder とのやり取りのバージョンが
//!   違えば、新しい core が動いている端末を引き継げないので入れ替えない

use serde::Deserialize;
use std::path::Path;
use std::time::{Duration, SystemTime};

/// この ccc2 に同梱の実行基盤の、core と holder のやり取りのバージョン（herdr-core の `holder_proto::VERSION`）。
/// 取り込んだときから 1（`server.status` に `holder_protocol` が無い古い core も 1 とみなす）。
pub const HOLDER_PROTOCOL: u32 = 1;

/// 同梱の ccc2-runtime が書き換わってから、入れ替えを待つ時間（アプリを書き出している途中で入れ替えないため）。
pub const SETTLE: Duration = Duration::from_secs(15);

/// `server.status` の結果のうち、入れ替えの判断と画面に使うもの。
#[derive(Debug, Clone, Default, Deserialize)]
pub struct ServerStatus {
    #[serde(default)]
    pub pid: u32,
    /// core のビルドの印（無ければ、印を返さない古い core）
    #[serde(default)]
    pub build: Option<String>,
    /// core と holder のやり取りのバージョン（無ければ古い core。1 とみなす）
    #[serde(default)]
    pub holder_protocol: Option<u32>,
    /// 動いている端末の数
    #[serde(default)]
    pub live: usize,
    #[serde(default)]
    pub holders: Vec<HolderStatus>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct HolderStatus {
    #[serde(default)]
    pub pid: u32,
    /// 今の core と同じビルド（新しい端末を受け持つ）か
    #[serde(default)]
    pub current: bool,
    #[serde(default)]
    pub terminals: usize,
}

/// 同梱の ccc2-runtime のビルドの印と、置き換わった時刻。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BundledBuild {
    pub id: String,
    /// 中身か置き場所が変わった時刻（更新時刻と状態の変更時刻の遅いほう。写すときに更新時刻を保つ
    /// コピー（macOS の `cp -p`・`ditto`・`std::fs::copy`）でも、置いた時刻が分かるように）
    pub modified: SystemTime,
}

/// 実行ファイルのビルドの印（herdr-core の `platform::file_identity` と同じ形。ファイルの実体を見る）。
pub fn build_of(path: &Path) -> Option<BundledBuild> {
    use std::os::unix::fs::MetadataExt;
    let m = std::fs::metadata(path).ok()?;
    let ctime = SystemTime::UNIX_EPOCH
        + Duration::new(
            m.ctime().max(0) as u64,
            m.ctime_nsec().clamp(0, 999_999_999) as u32,
        );
    Some(BundledBuild {
        id: format!("{}:{}:{}:{}", m.dev(), m.ino(), m.mtime(), m.size()),
        modified: m.modified().ok()?.max(ctime),
    })
}

/// 動いている core を入れ替えるか。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Freshness {
    /// 同梱のものと同じビルド
    Current,
    /// 同梱のものが書き換わったばかり（`SETTLE` の後に確かめ直す）
    Settling,
    /// 違うビルド。入れ替える（理由）
    Stale(String),
    /// 違うビルドだが、落とさずに入れ替えられない（理由）
    Blocked(String),
    /// 同梱のものの印を読めない（入れ替えない。理由）
    Unknown(String),
}

/// 動いている core（`running`）を、同梱の ccc2-runtime（`bundled`。読めなければ `Err(理由)`）と比べる。
pub fn freshness(
    running: &ServerStatus,
    bundled: Result<&BundledBuild, &str>,
    now: SystemTime,
) -> Freshness {
    let bundled = match bundled {
        Ok(b) => b,
        Err(why) => return Freshness::Unknown(why.to_string()),
    };
    if running.build.as_deref() == Some(bundled.id.as_str()) {
        return Freshness::Current;
    }
    if now
        .duration_since(bundled.modified)
        .is_ok_and(|age| age < SETTLE)
        || bundled.modified > now
    {
        return Freshness::Settling;
    }
    let protocol = running.holder_protocol.unwrap_or(1);
    if protocol != HOLDER_PROTOCOL {
        return Freshness::Blocked(format!(
            "動いている実行基盤と同梱の ccc2-runtime で、端末を預かるプロセス（holder）とのやり取りのバージョンが違います（動いているもの: {protocol}、同梱: {HOLDER_PROTOCOL}）。入れ替えると動いている端末を引き継げません"
        ));
    }
    Freshness::Stale(match &running.build {
        None => "動いている実行基盤はビルドの印を返さない古いものです".to_string(),
        Some(b) => format!(
            "動いている実行基盤のビルド（{}）が同梱の ccc2-runtime（{}）と違います",
            short(b),
            short(&bundled.id)
        ),
    })
}

/// 印を画面・ログ向けに短くする（ino:mtime だけ。それで十分に見分けられる）。
pub fn short(build: &str) -> String {
    let parts: Vec<&str> = build.split(':').collect();
    match parts.as_slice() {
        [_, ino, mtime, _] => format!("{ino}:{mtime}"),
        _ => build.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bundled(id: &str, age_secs: u64, now: SystemTime) -> BundledBuild {
        BundledBuild {
            id: id.into(),
            modified: now - Duration::from_secs(age_secs),
        }
    }

    fn running(build: Option<&str>, protocol: Option<u32>) -> ServerStatus {
        ServerStatus {
            build: build.map(str::to_string),
            holder_protocol: protocol,
            ..Default::default()
        }
    }

    #[test]
    fn same_build_is_current() {
        let now = SystemTime::now();
        let b = bundled("1:2:3:4", 3600, now);
        assert_eq!(
            freshness(&running(Some("1:2:3:4"), Some(1)), Ok(&b), now),
            Freshness::Current
        );
        // 書き換わったばかりでも、同じなら同じ
        let b = bundled("1:2:3:4", 0, now);
        assert_eq!(
            freshness(&running(Some("1:2:3:4"), Some(1)), Ok(&b), now),
            Freshness::Current
        );
    }

    #[test]
    fn other_or_missing_build_is_stale() {
        let now = SystemTime::now();
        let b = bundled("1:9:9:4", 3600, now);
        let Freshness::Stale(why) = freshness(&running(Some("1:2:3:4"), Some(1)), Ok(&b), now)
        else {
            panic!("違うビルドは入れ替える");
        };
        assert!(why.contains("2:3") && why.contains("9:9"), "{why}");
        // 印を返さない古い core も古いとみなす（holder_protocol も無いので 1 とみなす）
        let Freshness::Stale(why) = freshness(&running(None, None), Ok(&b), now) else {
            panic!("印の無い古い core は入れ替える");
        };
        assert!(why.contains("古い"), "{why}");
    }

    #[test]
    fn a_bundled_file_being_written_waits() {
        let now = SystemTime::now();
        let b = bundled("1:9:9:4", 5, now);
        assert_eq!(
            freshness(&running(Some("1:2:3:4"), Some(1)), Ok(&b), now),
            Freshness::Settling
        );
        // 時計がずれて未来の時刻でも待つ
        let b = BundledBuild {
            id: "1:9:9:4".into(),
            modified: now + Duration::from_secs(60),
        };
        assert_eq!(
            freshness(&running(Some("1:2:3:4"), Some(1)), Ok(&b), now),
            Freshness::Settling
        );
    }

    #[test]
    fn another_holder_protocol_is_not_replaced() {
        let now = SystemTime::now();
        let b = bundled("1:9:9:4", 3600, now);
        let Freshness::Blocked(why) = freshness(&running(Some("1:2:3:4"), Some(2)), Ok(&b), now)
        else {
            panic!("holder とのやり取りが違えば入れ替えない");
        };
        assert!(why.contains("holder"), "{why}");
    }

    #[test]
    fn unreadable_bundled_build_is_unknown() {
        let now = SystemTime::now();
        assert!(matches!(
            freshness(&running(None, None), Err("無い"), now),
            Freshness::Unknown(_)
        ));
    }

    #[test]
    fn build_of_changes_when_the_file_is_replaced() {
        let dir = tempfile_dir("build_of");
        let p = dir.join("bin");
        std::fs::write(&p, b"one").unwrap();
        let a = build_of(&p).unwrap();
        assert_eq!(build_of(&p).unwrap(), a);
        // アプリを作り直すとき（別のファイルを書いて置き換える）
        let q = dir.join("bin.new");
        std::fs::write(&q, b"two!").unwrap();
        std::fs::rename(&q, &p).unwrap();
        assert_ne!(build_of(&p).unwrap().id, a.id);
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn tempfile_dir(name: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("ccc2-rt-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        d
    }
}

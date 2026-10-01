use std::io::Write;
use std::path::Path;

/// インスタンスディレクトリの .debug.txt にタイムスタンプ付きで追記する。
/// path が None の場合は何もしない（本番モードでは None を渡す）。
pub(crate) fn append(path: Option<&Path>, msg: &str) {
    let Some(p) = path else { return };
    let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(p)
    else {
        return;
    };
    let _ = writeln!(f, "{} {msg}", utc_time_str());
}

/// 日付付きの UTC 時刻文字列（`2026-10-01T06:20:24Z`）。インスタンスに紐づかず
/// 長期に追記されるログ向け。
pub(crate) fn utc_datetime_str() -> String {
    use std::time::{SystemTime, UNIX_EPOCH};
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    format_utc_datetime(secs)
}

/// UNIX 秒を `YYYY-MM-DDThh:mm:ssZ` にする（chrono 非依存。グレゴリオ暦の日付計算）。
fn format_utc_datetime(secs: u64) -> String {
    let days = (secs / 86400) as i64;
    let rem = secs % 86400;
    // 1970-01-01 起点の日数 → 年月日（Howard Hinnant の civil_from_days）
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + if m <= 2 { 1 } else { 0 };
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z",
        rem / 3600,
        (rem % 3600) / 60,
        rem % 60
    )
}

/// UTC の時刻文字列。ローカル時刻と取り違えないよう `Z` を明示する
/// （chrono 非依存のため固定で UTC。JST との突き合わせは +9h）。
fn utc_time_str() -> String {
    use std::time::{SystemTime, UNIX_EPOCH};
    let d = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    let total_secs = d.as_secs();
    let h = (total_secs % 86400) / 3600;
    let m = (total_secs % 3600) / 60;
    let s = total_secs % 60;
    let ms = d.subsec_millis();
    format!("{h:02}:{m:02}:{s:02}.{ms:03}Z")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_utc_datetime_known_values() {
        assert_eq!(format_utc_datetime(0), "1970-01-01T00:00:00Z");
        // 2000-02-29（閏日）
        assert_eq!(format_utc_datetime(951_782_400), "2000-02-29T00:00:00Z");
        assert_eq!(format_utc_datetime(1_790_835_624), "2026-10-01T06:20:24Z");
    }
}

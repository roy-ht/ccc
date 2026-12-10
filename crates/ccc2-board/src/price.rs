//! モデルごとの API の単価と、応答 1 回分の料金（docs/ccc2-usage-cost.md）。
//!
//! 出典: Claude Code 2.1.341 に同梱の claude-api の skill（SKILL.md の「Current Models」の表・
//! shared/models.md・shared/prompt-caching.md の Economics。表は 2026-11-03 時点のもの）。
//! この表を確かめた日: 2026-12-10。単価が変わったら、この表と docs を一緒に直す。
//!
//! - キャッシュの書き: 5 分は入力の 1.25 倍、1 時間は入力の 2 倍（prompt-caching.md の Economics）
//! - キャッシュの読み: モデルごとに違う（下の表。出典に書かれていないものは入力の 0.1 倍とした）
//! - Haiku 5.5 は、入力側（入力 + キャッシュの読み・書き）が 100K トークンを超える応答は高い単価になる
//! - fast mode（2 倍）や Batch（半額）は区別しない（claude の応答から確かめられないため）

use crate::Tokens;

/// 1M トークンあたりの USD。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rate {
    pub input: f64,
    pub output: f64,
    pub cache_read: f64,
}

impl Rate {
    const fn new(input: f64, output: f64, cache_read: f64) -> Rate {
        Rate {
            input,
            output,
            cache_read,
        }
    }
}

/// モデルの名前（`claude-` を除き、`.` と空白を `-` にした形）の頭と単価。長い名前を先に並べる。
const RATES: &[(&str, Rate)] = &[
    ("fable-5-2", Rate::new(8.0, 40.0, 0.20)),
    ("mythos-5-2", Rate::new(8.0, 40.0, 0.20)),
    ("fable-5-1", Rate::new(10.0, 50.0, 0.25)),
    ("mythos-5-1", Rate::new(10.0, 50.0, 0.25)),
    ("fable-5", Rate::new(10.0, 50.0, 1.00)),
    ("mythos-5", Rate::new(10.0, 50.0, 1.00)),
    ("opus-5-5", Rate::new(4.0, 20.0, 0.20)),
    ("opus-5", Rate::new(5.0, 25.0, 0.50)),
    ("opus-4-8", Rate::new(5.0, 25.0, 0.50)),
    ("opus-4-7", Rate::new(5.0, 25.0, 0.50)),
    ("opus-4-6", Rate::new(5.0, 25.0, 0.50)),
    ("sonnet-5-5", Rate::new(2.0, 10.0, 0.10)),
    ("sonnet-5", Rate::new(2.0, 10.0, 0.20)),
    ("sonnet-4-6", Rate::new(3.0, 15.0, 0.30)),
    ("haiku-5-5", Rate::new(0.10, 0.50, 0.01)),
    ("haiku-4-5", Rate::new(1.0, 5.0, 0.10)),
];

/// Haiku 5.5 の、入力側が 100K トークンを超える応答の単価。
const HAIKU_5_5_LONG: Rate = Rate::new(0.50, 2.50, 0.05);
const HAIKU_5_5_LONG_FROM: i64 = 100_000;

/// 表に無いモデルは、ccc2 の既定のモデル（Opus 5.5）の単価で数える。
const FALLBACK: &str = "opus-5-5";

/// 名前を表の形にする。API のモデル ID（`claude-opus-5-5`・`us.anthropic.claude-…`・日付つき）と、
/// statusLine の表示名（`Opus 5.5`）のどちらでもよい。
fn normalize(model: &str) -> String {
    let m = model.trim().to_lowercase();
    let m = match m.find("claude-") {
        Some(i) => &m[i + "claude-".len()..],
        None => m.as_str(),
    };
    m.replace(['.', ' '], "-")
}

/// モデルの単価（表に無ければ None）。
pub fn rate(model: &str) -> Option<Rate> {
    let m = normalize(model);
    RATES.iter().find_map(|(key, r)| {
        let rest = m.strip_prefix(key)?;
        // 「opus-5」が「opus-5-5」に当たらないよう、続きが「-数字」なら日付（8 桁）のときだけ当てる
        let ok = match rest.strip_prefix('-') {
            None => !rest.starts_with(|c: char| c.is_ascii_digit()),
            Some(r) => {
                let digits = r.chars().take_while(char::is_ascii_digit).count();
                digits == 0 || digits >= 8
            }
        };
        ok.then_some(*r)
    })
}

/// 応答 1 回分の料金（USD）。表に無いモデルは Opus 5.5 の単価で数える。
pub fn cost_usd(model: &str, t: &Tokens) -> f64 {
    let base = rate(model).or_else(|| rate(FALLBACK)).expect("既定の単価");
    let prompt = t.input + t.cache_read + t.cache_write;
    let r = if normalize(model).starts_with("haiku-5-5") && prompt > HAIKU_5_5_LONG_FROM {
        HAIKU_5_5_LONG
    } else {
        base
    };
    let w1h = t.cache_write_1h.clamp(0, t.cache_write);
    let w5m = t.cache_write - w1h;
    (t.input as f64 * r.input
        + w5m as f64 * r.input * 1.25
        + w1h as f64 * r.input * 2.0
        + t.cache_read as f64 * r.cache_read
        + t.output as f64 * r.output)
        / 1e6
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(input: i64, output: i64, read: i64, write: i64, write_1h: i64) -> Tokens {
        Tokens {
            input,
            output,
            cache_read: read,
            cache_write: write,
            cache_write_1h: write_1h,
        }
    }

    #[test]
    fn names_map_to_the_official_rates() {
        let opus55 = Rate::new(4.0, 20.0, 0.20);
        for m in [
            "claude-opus-5-5",
            "Opus 5.5",
            "us.anthropic.claude-opus-5-5",
            "claude-opus-5-5[1m]",
            "claude-opus-5-5-20260401",
        ] {
            assert_eq!(rate(m), Some(opus55), "{m}");
        }
        assert_eq!(rate("claude-opus-5"), Some(Rate::new(5.0, 25.0, 0.50)));
        assert_eq!(
            rate("claude-opus-5-20260101"),
            Some(Rate::new(5.0, 25.0, 0.50))
        );
        assert_eq!(rate("Sonnet 5.5"), Some(Rate::new(2.0, 10.0, 0.10)));
        assert_eq!(rate("claude-fable-5-2"), Some(Rate::new(8.0, 40.0, 0.20)));
        assert_eq!(
            rate("claude-haiku-4-5-20251001"),
            Some(Rate::new(1.0, 5.0, 0.10))
        );
        assert_eq!(rate("claude-x"), None);
        assert_eq!(rate("opus-5-6"), None);
    }

    /// Opus 5.5 の 1M トークンずつ: 入力 $4・5 分の書き $5・1 時間の書き $8・読み $0.20・出力 $20。
    #[test]
    fn cost_uses_cache_write_ttl() {
        let m = 1_000_000;
        assert!((cost_usd("claude-opus-5-5", &t(m, 0, 0, 0, 0)) - 4.0).abs() < 1e-9);
        assert!((cost_usd("claude-opus-5-5", &t(0, m, 0, 0, 0)) - 20.0).abs() < 1e-9);
        assert!((cost_usd("claude-opus-5-5", &t(0, 0, m, 0, 0)) - 0.2).abs() < 1e-9);
        assert!((cost_usd("claude-opus-5-5", &t(0, 0, 0, m, 0)) - 5.0).abs() < 1e-9);
        assert!((cost_usd("claude-opus-5-5", &t(0, 0, 0, m, m)) - 8.0).abs() < 1e-9);
        assert!((cost_usd("claude-opus-5-5", &t(0, 0, 0, 2 * m, m)) - 13.0).abs() < 1e-9);
        // 表に無いモデルは Opus 5.5 の単価
        assert!((cost_usd("", &t(m, 0, 0, 0, 0)) - 4.0).abs() < 1e-9);
    }

    #[test]
    fn haiku_5_5_long_prompts_use_the_higher_rate() {
        let short = cost_usd("claude-haiku-5-5", &t(100_000, 1000, 0, 0, 0));
        assert!((short - (100_000.0 * 0.10 + 1000.0 * 0.50) / 1e6).abs() < 1e-12);
        let long = cost_usd("claude-haiku-5-5", &t(100_001, 1000, 0, 0, 0));
        assert!((long - (100_001.0 * 0.50 + 1000.0 * 2.50) / 1e6).abs() < 1e-12);
    }
}

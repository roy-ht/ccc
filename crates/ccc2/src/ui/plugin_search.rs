//! 「名前で探して追加」の絞り込み（打つたびに絞る。fzf のような使いごこち。Epic #241）。
//!
//! - 打った文字を空白で区切った語が、すべて名前・説明・marketplace のどこかに含まれるものを残す（大文字小文字は問わない）
//! - 並び: 名前の先頭に一致 → 名前に一致 → marketplace に一致 → 説明だけに一致。同じ中は名前の順
//! - 候補の元は `source::visible_candidates`（台帳・アカウントの claude・store の marketplace の一覧）。ネットワークは使わない

use ccc2_board::plugins::source::Candidate;

/// 打った文字を語に分ける（小文字にする）。
pub fn terms(query: &str) -> Vec<String> {
    query.split_whitespace().map(|t| t.to_lowercase()).collect()
}

/// 候補を絞って並べる（`cands` の添え字の並び）。空なら全部を名前の順に。
pub fn filter(cands: &[Candidate], query: &str) -> Vec<usize> {
    let ts = terms(query);
    let mut hits: Vec<(u8, String, usize)> = cands
        .iter()
        .enumerate()
        .filter_map(|(i, c)| {
            let name = c.name.to_lowercase();
            let mkt = c.marketplace.to_lowercase();
            let desc = c.description.to_lowercase();
            if !ts
                .iter()
                .all(|t| name.contains(t) || mkt.contains(t) || desc.contains(t))
            {
                return None;
            }
            let rank = match ts.first() {
                None => 0,
                Some(t) if name.starts_with(t.as_str()) => 0,
                Some(_) if ts.iter().any(|t| name.contains(t)) => 1,
                Some(_) if ts.iter().any(|t| mkt.contains(t)) => 2,
                Some(_) => 3,
            };
            Some((rank, c.key(), i))
        })
        .collect();
    hits.sort();
    hits.into_iter().map(|(_, _, i)| i).collect()
}

/// 選んでいる位置を上下に動かす（端で止める。候補が無ければ 0）。
pub fn step(pick: usize, len: usize, down: bool) -> usize {
    if len == 0 {
        return 0;
    }
    let pick = pick.min(len - 1);
    if down {
        (pick + 1).min(len - 1)
    } else {
        pick.saturating_sub(1)
    }
}

/// 文字列を「一致した所」と「それ以外」に分ける（強調して出すため）。大文字小文字は問わない。
pub fn spans(text: &str, terms: &[String]) -> Vec<(String, bool)> {
    let lower: Vec<char> = text.chars().flat_map(char::to_lowercase).collect();
    let chars: Vec<char> = text.chars().collect();
    // 小文字にして文字の数が変わるもの（まれ）は強調しない
    if lower.len() != chars.len() {
        return vec![(text.to_string(), false)];
    }
    let mut hit = vec![false; chars.len()];
    for t in terms {
        let t: Vec<char> = t.chars().collect();
        if t.is_empty() || t.len() > lower.len() {
            continue;
        }
        for s in 0..=lower.len() - t.len() {
            if lower[s..s + t.len()] == t[..] {
                hit[s..s + t.len()].iter_mut().for_each(|h| *h = true);
            }
        }
    }
    let mut out: Vec<(String, bool)> = vec![];
    for (c, h) in chars.into_iter().zip(hit) {
        match out.last_mut() {
            Some((s, last)) if *last == h => s.push(c),
            _ => out.push((c.to_string(), h)),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use ccc2_board::plugins::source::From;

    fn c(name: &str, m: &str, desc: &str) -> Candidate {
        Candidate {
            name: name.into(),
            marketplace: m.into(),
            version: String::new(),
            description: desc.into(),
            from: From::Marketplace,
            dir: None,
        }
    }

    fn names(cands: &[Candidate], q: &str) -> Vec<String> {
        filter(cands, q)
            .into_iter()
            .map(|i| cands[i].key())
            .collect()
    }

    #[test]
    fn narrows_on_every_keystroke_by_name_description_and_marketplace() {
        let cs = vec![
            c("company-slides", "local", "社内のスライドを作る"),
            c("llm-core", "local", "別のモデルを呼ぶ"),
            c("slack-notes", "acme", ""),
            c("wiki", "slides-market", ""),
        ];
        // 空なら全部（名前の順）
        assert_eq!(names(&cs, "").len(), 4);
        // 1 文字ずつ打つと絞られる
        assert_eq!(names(&cs, "s").len(), 3);
        assert_eq!(
            names(&cs, "sl"),
            vec![
                "slack-notes@acme",
                "company-slides@local",
                "wiki@slides-market"
            ]
        );
        assert_eq!(
            names(&cs, "sli"),
            vec!["company-slides@local", "wiki@slides-market"]
        );
        // 説明にだけ一致（日本語の部分一致）
        assert_eq!(names(&cs, "モデル"), vec!["llm-core@local"]);
        // 大文字小文字は問わない・語は AND
        assert_eq!(names(&cs, "LOCAL スライド"), vec!["company-slides@local"]);
        assert!(names(&cs, "nothing").is_empty());
    }

    #[test]
    fn up_down_stop_at_the_ends() {
        assert_eq!(step(0, 3, true), 1);
        assert_eq!(step(2, 3, true), 2);
        assert_eq!(step(0, 3, false), 0);
        assert_eq!(step(2, 3, false), 1);
        // 絞られて候補が減ったら末尾に寄せる
        assert_eq!(step(5, 2, false), 0);
        assert_eq!(step(5, 0, true), 0);
    }

    #[test]
    fn spans_mark_matched_parts() {
        assert_eq!(
            spans("Company-Slides", &terms("sli com")),
            vec![
                ("Com".to_string(), true),
                ("pany-".to_string(), false),
                ("Sli".to_string(), true),
                ("des".to_string(), false),
            ]
        );
        assert_eq!(spans("abc", &[]), vec![("abc".to_string(), false)]);
    }
}

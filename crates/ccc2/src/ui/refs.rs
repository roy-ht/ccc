//! 文の中の Epic・Task・レビュー・Bundle・Change の番号（`#42`・`#42.2`・`レビュー #2` など）を見つけて、
//! 画面の中を移るリンクにする（docs/ccc2-ref-links.md）。
//!
//! - 見つけるのは `#` と数字の並び。直前の語で何を指すかを決める
//!   （`Epic`・`Task`・語なし → Epic / Task、`レビュー`・`review` → レビュー、`Bundle` → Bundle、
//!   `Change` → Change）。それ以外の英字の語（`PR`・`issue`・`msg`・`link` など）や、
//!   `メッセージ` などの後ろはリンクにしない
//! - `Change #33, #34` のように、区切り（`,`・`、`・`・`・空白）だけを挟んで続く番号は前と同じものを指す
//! - 実在するもの（このアカウントの Task Board にあるもの）だけをリンクにする。判定は呼ぶ側が渡す
//! - コード・既にリンクになっている所（URL など）はリンクにしない。見出しは呼ぶ側で渡さない
//!
//! 文字そのものは変えない（コピーした文字は元のまま）。リンクの行き先は `ccc2:epic:42` のような文字で持つ。

use super::markdown::{Rich, Style};
use std::ops::Range;

/// 画面の中の行き先。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Ref {
    Epic(i64),
    /// Epic の番号と、その中の Task の連番
    Task(i64, i64),
    Review(i64),
    Bundle(i64),
    Change(i64),
}

const SCHEME: &str = "ccc2:";

impl Ref {
    /// リンクの行き先の文字（`Rich.links` に入れる）。
    pub fn url(self) -> String {
        match self {
            Ref::Epic(n) => format!("{SCHEME}epic:{n}"),
            Ref::Task(e, n) => format!("{SCHEME}task:{e}.{n}"),
            Ref::Review(n) => format!("{SCHEME}review:{n}"),
            Ref::Bundle(n) => format!("{SCHEME}bundle:{n}"),
            Ref::Change(n) => format!("{SCHEME}change:{n}"),
        }
    }

    /// `url` で作った文字から戻す。画面の中の行き先でなければ None（ふつうの URL）。
    pub fn parse_url(s: &str) -> Option<Ref> {
        let (kind, n) = s.strip_prefix(SCHEME)?.split_once(':')?;
        Some(match kind {
            "epic" => Ref::Epic(n.parse().ok()?),
            "task" => {
                let (e, t) = n.split_once('.')?;
                Ref::Task(e.parse().ok()?, t.parse().ok()?)
            }
            "review" => Ref::Review(n.parse().ok()?),
            "bundle" => Ref::Bundle(n.parse().ok()?),
            "change" => Ref::Change(n.parse().ok()?),
            _ => return None,
        })
    }
}

/// 番号の前の語から決まる、番号が指すもの。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Ctx {
    /// Epic（`#n`）か Task（`#n.m`）
    Board,
    Review,
    Bundle,
    Change,
    /// 別のもの（PR・issue・msg など）。リンクにしない
    Other,
}

/// リンクにしない日本語の語（番号の直前）。
const OTHER_JA: &[&str] = &[
    "メッセージ",
    "プルリクエスト",
    "プルリク",
    "イシュー",
    "連携",
    "コミット",
];

/// 番号の直前の語から、番号が指すものを決める。
fn context(before: &str) -> Ctx {
    // 番号との間の空白（改行は除く）は 1 つまで許す
    let b = before
        .strip_suffix(' ')
        .or_else(|| before.strip_suffix('\u{3000}'))
        .unwrap_or(before);
    let word: String = {
        let rev: String = b
            .chars()
            .rev()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
            .collect();
        rev.chars().rev().collect()
    };
    if !word.is_empty() {
        return match word.to_ascii_lowercase().as_str() {
            "epic" | "task" => Ctx::Board,
            "review" => Ctx::Review,
            "bundle" => Ctx::Bundle,
            "change" => Ctx::Change,
            _ => Ctx::Other,
        };
    }
    if b.ends_with("レビュー") {
        return Ctx::Review;
    }
    if OTHER_JA.iter().any(|w| b.ends_with(w)) {
        return Ctx::Other;
    }
    Ctx::Board
}

/// 前の番号と同じものを指す続き（`#33, #34`）とみなす、間の文字。
fn is_separator(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 8
        && s.chars()
            .all(|c| matches!(c, ',' | '、' | '，' | '・' | '/' | ' ' | '\u{3000}'))
}

/// `#` の直前にあるとリンクにしない文字（`a#1`・URL の `/#1`・`&#123;` など）。
fn blocks_before(c: char) -> bool {
    c.is_ascii_alphanumeric() || "_#&/=?:.-\\".contains(c)
}

/// 数字の並び（9 桁まで）の長さ。
fn digits(s: &str) -> usize {
    let n = s.bytes().take_while(u8::is_ascii_digit).count();
    if n > 9 { 0 } else { n }
}

/// 文の中の番号の言及を探す（範囲は `#` から番号の終わりまで）。`known` が false のものは除く。
pub fn find(text: &str, known: &dyn Fn(Ref) -> bool) -> Vec<(Range<usize>, Ref)> {
    let mut out = vec![];
    // 直前に見つけた番号（実在しなくても・リンクにしないものでも）の終わりと、指すもの
    let mut last: Option<(usize, Ctx)> = None;
    let mut i = 0;
    while let Some(p) = text[i..].find('#') {
        let at = i + p;
        i = at + 1;
        if text[..at].chars().next_back().is_some_and(blocks_before) {
            continue;
        }
        let rest = &text[at + 1..];
        let n1 = digits(rest);
        if n1 == 0 {
            continue;
        }
        let mut end = at + 1 + n1;
        let mut second = None;
        if let Some(r) = text[end..].strip_prefix('.') {
            let n2 = digits(r);
            if n2 > 0 {
                second = Some(&r[..n2]);
                end += 1 + n2;
            }
        }
        // 後ろに英数字や続きの番号（`#1a`・`#1.2.3`）が付くものは別のもの
        let tail = &text[end..];
        if tail
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphanumeric() || c == '_')
            || (tail.starts_with('.') && digits(&tail[1..]) > 0)
        {
            i = end;
            continue;
        }
        let ctx = match last {
            Some((e, c)) if is_separator(&text[e..at]) => c,
            _ => context(&text[..at]),
        };
        last = Some((end, ctx));
        i = end;
        let Ok(a) = rest[..n1].parse::<i64>() else {
            continue;
        };
        let r = match (ctx, second) {
            (Ctx::Board, None) => Ref::Epic(a),
            (Ctx::Board, Some(b)) => match b.parse() {
                Ok(b) => Ref::Task(a, b),
                Err(_) => continue,
            },
            (Ctx::Review, None) => Ref::Review(a),
            (Ctx::Bundle, None) => Ref::Bundle(a),
            (Ctx::Change, None) => Ref::Change(a),
            _ => continue,
        };
        if known(r) {
            out.push((at..end, r));
        }
    }
    out
}

/// 飾りの付いた文に、番号のリンクを足す。コード・既にあるリンクにかかる所は除く。
pub fn linkify(rich: &mut Rich, known: &dyn Fn(Ref) -> bool) {
    let found = find(&rich.text, known);
    if found.is_empty() {
        return;
    }
    let style_ranges: Vec<(Range<usize>, Style)> = {
        let mut at = 0;
        rich.runs
            .iter()
            .map(|(n, s)| {
                let r = at..at + n;
                at += n;
                (r, *s)
            })
            .collect()
    };
    let overlaps = |a: &Range<usize>, b: &Range<usize>| a.start < b.end && b.start < a.end;
    let mut added = vec![];
    for (r, target) in found {
        let blocked = style_ranges
            .iter()
            .any(|(sr, st)| (st.code || st.link) && overlaps(sr, &r))
            || rich.links.iter().any(|(lr, _)| overlaps(lr, &r));
        if !blocked {
            added.push((r, target));
        }
    }
    if added.is_empty() {
        return;
    }
    // 飾りの並びを、リンクの範囲で切り直す
    let mut runs: Vec<(usize, Style)> = vec![];
    let mut push = |n: usize, st: Style| {
        if n == 0 {
            return;
        }
        match runs.last_mut() {
            Some((len, s)) if *s == st => *len += n,
            _ => runs.push((n, st)),
        }
    };
    for (sr, st) in &style_ranges {
        let mut cuts = vec![sr.start, sr.end];
        for (r, _) in &added {
            for c in [r.start, r.end] {
                if sr.start < c && c < sr.end {
                    cuts.push(c);
                }
            }
        }
        cuts.sort_unstable();
        for w in cuts.windows(2) {
            let in_link = added.iter().any(|(r, _)| r.start <= w[0] && w[0] < r.end);
            push(
                w[1] - w[0],
                Style {
                    link: st.link || in_link,
                    ..*st
                },
            );
        }
    }
    rich.runs = runs;
    for (r, target) in added {
        rich.links.push((r, target.url()));
    }
    rich.links.sort_by_key(|(r, _)| r.start);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::markdown::inline;

    /// Epic 1〜50・Task 42.1〜42.3・レビュー 1〜5・Bundle 3・Change 33・34 があることにする。
    fn known(r: Ref) -> bool {
        match r {
            Ref::Epic(n) => (1..=50).contains(&n),
            Ref::Task(e, n) => e == 42 && (1..=3).contains(&n),
            Ref::Review(n) => (1..=5).contains(&n),
            Ref::Bundle(n) => n == 3,
            Ref::Change(n) => n == 33 || n == 34,
        }
    }

    fn refs(text: &str) -> Vec<(String, Ref)> {
        find(text, &known)
            .into_iter()
            .map(|(r, x)| (text[r].to_string(), x))
            .collect()
    }

    #[test]
    fn finds_epics_tasks_and_reviews() {
        assert_eq!(
            refs("#42 を見て。Task #42.2 は済み、レビュー #2 を待つ"),
            vec![
                ("#42".into(), Ref::Epic(42)),
                ("#42.2".into(), Ref::Task(42, 2)),
                ("#2".into(), Ref::Review(2)),
            ]
        );
        assert_eq!(
            refs("Epic #7（#42.1）"),
            vec![
                ("#7".into(), Ref::Epic(7)),
                ("#42.1".into(), Ref::Task(42, 1)),
            ]
        );
        assert_eq!(refs("review #3"), vec![("#3".into(), Ref::Review(3))]);
        assert_eq!(refs("レビュー#4"), vec![("#4".into(), Ref::Review(4))]);
        // 文の終わりの「.」は Task の番号にしない
        assert_eq!(refs("#42."), vec![("#42".into(), Ref::Epic(42))]);
    }

    #[test]
    fn bundles_and_changes_and_lists() {
        assert_eq!(
            refs("Bundle #3 マージ\nChange #33, #34"),
            vec![
                ("#3".into(), Ref::Bundle(3)),
                ("#33".into(), Ref::Change(33)),
                ("#34".into(), Ref::Change(34)),
            ]
        );
        // 区切りでない文字を挟めば、前の語は引き継がない
        assert_eq!(
            refs("PR #12 と関係する #7"),
            vec![("#7".into(), Ref::Epic(7))]
        );
    }

    #[test]
    fn other_things_are_not_links() {
        for s in [
            "PR #12",
            "pr#12",
            "issue #3",
            "msg #10",
            "link #4",
            "Project #2",
            "PR #12, #13",
            "メッセージ #10",
            "連携 #2",
            "a#12",
            "https://example.com/#12",
            "&#12;",
            "#12abc",
            "#1.2.3",
            "##12",
            "C#",
            "#",
        ] {
            assert_eq!(refs(s), vec![], "{s}");
        }
    }

    #[test]
    fn only_existing_targets() {
        // Epic 99・Task 42.9・Task 7.1・レビュー 9・Bundle 4 は無い
        assert_eq!(
            refs("#99 #42.9 #7.1 レビュー #9 Bundle #4 Change #35"),
            vec![]
        );
        // 番号の種類が合わないもの（レビューに Task の形）
        assert_eq!(refs("レビュー #1.1"), vec![]);
    }

    #[test]
    fn urls_round_trip() {
        for r in [
            Ref::Epic(4),
            Ref::Task(4, 2),
            Ref::Review(1),
            Ref::Bundle(2),
            Ref::Change(3),
        ] {
            assert_eq!(Ref::parse_url(&r.url()), Some(r));
        }
        assert_eq!(Ref::parse_url("https://example.com"), None);
        assert_eq!(Ref::parse_url("ccc2:task:4"), None);
    }

    #[test]
    fn linkify_skips_code_and_existing_links_and_keeps_text() {
        let src = "**#42** と `#42` と [#43](https://x.dev) と https://x.dev/#44 と #45";
        let mut r = inline(src);
        let before = r.text.clone();
        linkify(&mut r, &known);
        // 文字は変えない（コピーした文字は元のまま）
        assert_eq!(r.text, before);
        let ours: Vec<(&str, &str)> = r
            .links
            .iter()
            .filter(|(_, u)| u.starts_with(SCHEME))
            .map(|(rg, u)| (&r.text[rg.clone()], u.as_str()))
            .collect();
        assert_eq!(ours, vec![("#42", "ccc2:epic:42"), ("#45", "ccc2:epic:45")]);
        // 太字のままリンクの飾りが付く
        let mut at = 0;
        let mut styles = vec![];
        for (n, st) in &r.runs {
            styles.push((&r.text[at..at + n], *st));
            at += n;
        }
        assert!(
            styles
                .iter()
                .any(|(t, st)| *t == "#42" && st.bold && st.link)
        );
        assert!(
            styles
                .iter()
                .any(|(t, st)| *t == "#42" && st.code && !st.link)
        );
        assert_eq!(at, r.text.len());
        // 元からあるリンクはそのまま
        assert!(r.links.iter().any(|(_, u)| u == "https://x.dev"));
    }
}

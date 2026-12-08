//! Main session に送った入力の訂正（docs/ccc2-correct-input.md）。
//!
//! - まだ渡していない入力（送信待ちの猶予の間）は、「取り消す」で送信待ちから外して入力欄に戻す（`restore`）。
//!   送ると、直したものだけを送る（印は付けない）
//! - 渡した入力の訂正は、作業中なら止めてから、どの入力の訂正かが分かる印を付けて送る（この文の形をここで決める）
//! - 会話の欄では、訂正の文の印から元の発言を探し、元の発言に訂正済みの印を付ける（`links`）
//!
//! 印の形: `[Project: X] 【訂正】先ほどの入力「<元の文の頭>」を次のように訂正します（元の入力の指示は取り消してください）:`
//! の後に空行と直した文。Project の札は元の入力のものを保つ。

use std::collections::HashMap;

/// 人間が入力欄から Main session に送った入力が、まだ猶予の間か（渡さずに待つか）。
/// 「今すぐ渡す」を押したもの・ccc2 が送るもの・Main 以外への入力は待たない。
pub fn in_grace(item: &ccc2_board::OutboxItem, grace_ms: i64, now: i64) -> bool {
    item.target == crate::launch::MAIN
        && item.human
        && !item.urgent
        && now < item.created_at + grace_ms
}

/// 猶予の残り（秒。切り上げ）。待たないものは None。画面の残り時間に使う。
pub fn grace_left_secs(item: &ccc2_board::OutboxItem, grace_ms: i64, now: i64) -> Option<i64> {
    in_grace(item, grace_ms, now).then(|| (item.created_at + grace_ms - now + 999) / 1000)
}

/// 送信待ちの「取り消す」で入力欄に戻す中身。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Restored {
    /// 入力欄に入れる文（書きかけの文があれば、戻した文の後ろに空行を挟んで残す）
    pub input: String,
    /// 元の入力の Project の札の名前
    pub tag: Option<String>,
    /// 戻した入力の文（札を外したもの）
    pub original: String,
    /// 押したときにはもう Main に渡っていた（競合）。送ると、渡した入力の訂正として送る
    pub delivered: bool,
}

/// 送信待ちの「取り消す」の結果から、入力欄に戻す中身を決める。
/// `cancelled` は送信待ちから外せた入力の文、`before` は押す前に送信待ちにあった入力の文（外せなかったときに使う）、
/// `draft` は入力欄の書きかけの文。どちらも無ければ（もう渡っていて文も分からない）None。
pub fn restore(cancelled: Option<&str>, before: Option<&str>, draft: &str) -> Option<Restored> {
    let (text, delivered) = match (cancelled, before) {
        (Some(t), _) => (t, false),
        (None, Some(t)) => (t, true),
        (None, None) => return None,
    };
    let original = ccc2_board::topic::strip_tag(text).trim().to_string();
    let tag = ccc2_board::topic::input_tag(text).map(str::to_string);
    let draft = draft.trim();
    let input = if draft.is_empty() {
        original.clone()
    } else {
        format!("{original}\n\n{draft}")
    };
    Some(Restored {
        input,
        tag,
        original,
        delivered,
    })
}

/// 訂正の文の頭の印。
pub const MARK: &str = "【訂正】";
const OPEN: &str = "先ほどの入力「";
const CLOSE: &str = "」を次のように訂正します";
/// 元の文の頭として引く文字数。
const SNIPPET_CHARS: usize = 40;

/// 元の入力の頭（空白・改行をまとめ、長ければ切って「…」を付ける）。訂正の文に引き、元の発言を探す鍵にする。
/// 訂正の文なら、その直した文の部分の頭を引く（訂正をさらに訂正したとき、印が入れ子にならないように）。
pub fn snippet(shown: &str) -> String {
    let flat: String = body(shown).split_whitespace().collect::<Vec<_>>().join(" ");
    let mut out: String = flat.chars().take(SNIPPET_CHARS).collect();
    if flat.chars().count() > SNIPPET_CHARS {
        out.push('…');
    }
    out
}

/// 渡した入力の訂正として Main session に送る文。
/// `original` は元の入力の文（札と貼り付けの包みを外したもの）、`tag` は元の入力の Project の札の名前。
/// `stopped` は、訂正のために Main の作業を Esc で止めたか（止める前に呼んでいた道具は済んでいることがあるので、
/// 確かめるよう添える。docs/ccc2-correct-input.md 5 章）。
pub fn compose(original: &str, tag: Option<&str>, new_text: &str, stopped: bool) -> String {
    let head = tag
        .map(|p| format!("{} ", ccc2_board::topic::tag(p)))
        .unwrap_or_default();
    let note = if stopped {
        format!("。{STOPPED_NOTE}")
    } else {
        String::new()
    };
    format!(
        "{head}{MARK}{OPEN}{}{CLOSE}（元の入力の指示は取り消してください）{note}:\n\n{}",
        snippet(original),
        new_text.trim()
    )
}

/// 作業を止めてから訂正を送るときに添える文。
const STOPPED_NOTE: &str = "訂正のため、作業を途中で止めました。止める前に呼んでいた道具（epic_create など）は済んでいることがあるので、Task Board で確かめてから続けてください";

/// 直した文に、元の入力の Project の札を付け直す（まだ渡していない入力を直したとき。印は付けない）。
pub fn retag(tag: Option<&str>, new_text: &str) -> String {
    match tag {
        Some(p) => format!("{} {}", ccc2_board::topic::tag(p), new_text.trim()),
        None => new_text.trim().to_string(),
    }
}

/// 訂正の文（札を外したもの）なら、引いている元の文の頭。
pub fn quoted(shown: &str) -> Option<&str> {
    let rest = shown.trim_start().strip_prefix(MARK)?.strip_prefix(OPEN)?;
    let end = rest.find(CLOSE)?;
    Some(&rest[..end])
}

/// 訂正の文なら直した文の部分、そうでなければ文のまま。
pub fn body(shown: &str) -> &str {
    if quoted(shown).is_none() {
        return shown;
    }
    shown.split_once(":\n\n").map_or(shown, |(_, b)| b)
}

/// 会話の発言の、訂正のつながり。
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Links {
    /// 元の発言 → それを訂正した発言
    pub corrected_by: HashMap<i64, i64>,
    /// 訂正の発言 → 元の発言（見つからなければ入らない）
    pub corrects: HashMap<i64, i64>,
}

/// 人間の発言（古い順。id と、札と貼り付けの包みを外した文）から、訂正のつながりを作る。
/// 訂正の文が引いている頭と同じ頭を持つ、それより前の発言のうち最も新しいもの（まだ訂正されていないもの）を元とする。
pub fn links<'a>(human: impl IntoIterator<Item = (i64, &'a str)>) -> Links {
    let all: Vec<(i64, &str)> = human.into_iter().collect();
    let mut out = Links::default();
    for (i, (id, text)) in all.iter().enumerate() {
        let Some(q) = quoted(text) else { continue };
        let found = all[..i]
            .iter()
            .rev()
            .find(|(o, t)| !out.corrected_by.contains_key(o) && snippet(t) == q);
        if let Some((o, _)) = found {
            out.corrected_by.insert(*o, *id);
            out.corrects.insert(*id, *o);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(target: &str, human: bool, urgent: bool, at: i64) -> ccc2_board::OutboxItem {
        ccc2_board::OutboxItem {
            id: 1,
            target: target.into(),
            text: "x".into(),
            attempts: 0,
            last_error: None,
            created_at: at,
            human,
            urgent,
            late_noticed_at: None,
        }
    }

    /// 猶予の間だけ待つ。今すぐ渡す・ccc2 の送るもの・Main 以外・猶予 0 は待たない
    #[test]
    fn grace_applies_only_to_human_inputs_for_main() {
        let main = crate::launch::MAIN;
        let i = item(main, true, false, 1_000);
        assert!(in_grace(&i, 10_000, 1_000));
        assert_eq!(grace_left_secs(&i, 10_000, 1_000), Some(10));
        assert_eq!(grace_left_secs(&i, 10_000, 10_500), Some(1));
        assert!(!in_grace(&i, 10_000, 11_000), "過ぎたら渡す");
        assert!(!in_grace(&i, 0, 1_000), "0 ならすぐ渡す");
        assert!(!in_grace(&item(main, true, true, 1_000), 10_000, 1_000));
        assert!(!in_grace(&item(main, false, false, 1_000), 10_000, 1_000));
        assert!(!in_grace(
            &item("epic-1", true, false, 1_000),
            10_000,
            1_000
        ));
        assert_eq!(
            grace_left_secs(&item(main, false, false, 1_000), 10_000, 1_000),
            None
        );
    }

    #[test]
    fn compose_keeps_the_project_tag_and_quotes_the_head() {
        let s = compose(
            "README を直して\nください",
            Some("web"),
            " やっぱり docs も ",
            false,
        );
        assert_eq!(
            s,
            "[Project: web] 【訂正】先ほどの入力「README を直して ください」を次のように訂正します（元の入力の指示は取り消してください）:\n\nやっぱり docs も"
        );
        // 札は入力の頭の札として読める（会話の欄の Project の絞り込みに入る）
        assert_eq!(ccc2_board::topic::input_tag(&s), Some("web"));
        let shown = ccc2_board::topic::strip_tag(&s);
        assert_eq!(quoted(&shown), Some("README を直して ください"));
        assert!(compose("a", None, "b", false).starts_with(MARK));
        let stopped = compose("a", None, "b", true);
        assert!(stopped.contains("Task Board で確かめてから"));
        assert_eq!(quoted(&stopped), Some("a"));
        assert_eq!(body(&stopped), "b");
        assert_eq!(retag(Some("web"), "b "), "[Project: web] b");
        assert_eq!(retag(None, " b"), "b");
    }

    #[test]
    fn long_heads_are_clipped() {
        let long = "あ".repeat(50);
        let s = snippet(&long);
        assert_eq!(s.chars().count(), SNIPPET_CHARS + 1);
        assert!(s.ends_with('…'));
        let c = compose(&long, None, "x", true);
        assert_eq!(quoted(&c), Some(s.as_str()));
    }

    #[test]
    fn links_find_the_latest_matching_original() {
        let c1 = compose("同じ文", None, "直し 1", false);
        let c2 = compose("同じ文", None, "直し 2", true);
        let msgs = vec![
            (1, "同じ文"),
            (2, "別の文"),
            (3, "同じ文"),
            (4, c1.as_str()),
            (5, c2.as_str()),
            (
                6,
                "【訂正】先ほどの入力「無い文」を次のように訂正します:\n\nx",
            ),
        ];
        let l = links(msgs);
        // 新しい方から、まだ訂正されていないものを元にする
        assert_eq!(l.corrects.get(&4), Some(&3));
        assert_eq!(l.corrects.get(&5), Some(&1));
        assert_eq!(l.corrected_by.get(&3), Some(&4));
        assert!(!l.corrects.contains_key(&6), "元が見つからない");
        assert!(!l.corrected_by.contains_key(&2));
    }

    #[test]
    fn a_correction_can_be_corrected_again() {
        let c1 = compose("最初", None, "二度目", true);
        let c2 = compose(&c1, None, "三度目", false);
        let l = links(vec![(1, "最初"), (2, c1.as_str()), (3, c2.as_str())]);
        assert_eq!(l.corrects.get(&2), Some(&1));
        assert_eq!(l.corrects.get(&3), Some(&2));
    }

    /// 「取り消す」: 外せた文を札を外して入力欄に戻す。書きかけの文は後ろに残す。渡っていたら訂正の扱い
    #[test]
    fn restore_puts_the_pending_input_back() {
        let tagged = format!("{} README を直して", ccc2_board::topic::tag("web"));
        let r = restore(Some(&tagged), Some(&tagged), "").unwrap();
        assert_eq!(r.input, "README を直して");
        assert_eq!(r.original, "README を直して");
        assert_eq!(r.tag.as_deref(), Some("web"));
        assert!(!r.delivered);
        let r = restore(Some("a"), None, "  書きかけ \n").unwrap();
        assert_eq!(r.input, "a\n\n書きかけ", "書きかけの文は捨てない");
        assert_eq!(r.tag, None);
        let r = restore(None, Some("a"), "").unwrap();
        assert!(r.delivered, "押したときにはもう渡っていた");
        assert_eq!(r.input, "a");
        assert_eq!(restore(None, None, "x"), None);
    }
}

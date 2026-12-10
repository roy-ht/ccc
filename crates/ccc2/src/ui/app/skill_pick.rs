//! 入力欄の「/skill:名前」と「skill」ボタン（docs/ccc2-profile-skills-design.md 4.3。D1）。
//!
//! - 読み込み方が「呼んだときだけ」の plugin の skill（`plugins::on_demand_skills`）を候補にする。claude の一覧には何も出さない
//! - 入力欄の末尾が `/skill:<途中の名前>` なら、その下に候補を出す。「skill」ボタンを押すと全部の候補を出す
//! - 候補を押すと、入力欄の `/skill:…`（無ければ末尾）を「手順は 〈パス〉/SKILL.md …」の文に置き換える（送る前に人間が見られる）
//! - 送るときに残っている `/skill:名前` も置き換える。見つからない名前はそのまま送り、画面に知らせる
//!
//! ```text
//! [Main session に話しかける /skill:dec          ] [skill]
//! skill: [acme-docs:deck  スライドを作る…] [acme-docs:decode …]
//! ```

use super::*;
use ccc2_board::plugins::{SkillEntry, Target, expand_skill_refs, on_demand_skills};

/// 候補を出す入力欄。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum SkillBox {
    /// Main session の入力欄
    Main,
    /// Epic Agent に直接話す欄
    Agent,
    /// Epic の詳細の「担当の Epic Agent に指示」の欄
    Instr,
}

impl SkillBox {
    /// この欄から渡る先に出す skill か（出す先 main / worker / both）。
    fn wants(self, to: Target) -> bool {
        match self {
            SkillBox::Main => matches!(to, Target::Main | Target::Both),
            SkillBox::Agent | SkillBox::Instr => matches!(to, Target::Worker | Target::Both),
        }
    }
}

/// 候補の数の上限。
const MAX: usize = 8;

/// 入力の末尾の `/skill:<途中の名前>`（`/` の位置と途中の名前）。名前に使える文字は英数字・`-`・`_`・`:`。
pub(super) fn trailing_ref(text: &str) -> Option<(usize, &str)> {
    let at = text.rfind("/skill:")?;
    let rest = &text[at + "/skill:".len()..];
    if !rest
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | ':'))
    {
        return None;
    }
    // 前が ASCII の英数字や記号（パス・URL の中）なら合言葉ではない
    if text[..at]
        .chars()
        .next_back()
        .is_some_and(|c| c.is_ascii_alphanumeric() || "/._-:~".contains(c))
    {
        return None;
    }
    Some((at, rest))
}

/// 途中の名前で絞る（名前の先頭に一致 → 名前に含む → 説明に含む の順。大文字小文字は問わない）。
pub(super) fn filter<'a>(index: &'a [SkillEntry], q: &str) -> Vec<&'a SkillEntry> {
    let q = q.to_lowercase();
    let mut scored: Vec<(u8, &SkillEntry)> = index
        .iter()
        .filter_map(|e| {
            let name = e.name.to_lowercase();
            let qual = e.qualified().to_lowercase();
            let rank = if q.is_empty() || name.starts_with(&q) || qual.starts_with(&q) {
                0
            } else if name.contains(&q) || qual.contains(&q) {
                1
            } else if e.description.to_lowercase().contains(&q) {
                2
            } else {
                return None;
            };
            Some((rank, e))
        })
        .collect();
    scored.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.name.cmp(&b.1.name)));
    scored.into_iter().take(MAX).map(|(_, e)| e).collect()
}

/// 選んだ skill で、入力の末尾の `/skill:…` を置き換える（無ければ末尾に足す）。
pub(super) fn insert_choice(text: &str, e: &SkillEntry) -> String {
    let body = ccc2_board::plugins::skill_invocation_text(e);
    match trailing_ref(text) {
        Some((at, _)) => format!("{}{body}\n", &text[..at]),
        None if text.trim().is_empty() => format!("{body}\n"),
        None => format!("{}\n{body}\n", text.trim_end()),
    }
}

impl BoardApp {
    /// このアカウントの「呼んだときだけ」の skill（`which` の欄から渡る先のもの）。
    fn skill_index(&self, which: SkillBox) -> Vec<SkillEntry> {
        let level = crate::levels::level_of(&self.account.id).unwrap_or(self.account.level);
        on_demand_skills(&crate::config::root(), &self.paths_dir, level)
            .unwrap_or_default()
            .into_iter()
            .filter(|e| which.wants(e.to))
            .collect()
    }

    fn skill_input(&self, which: SkillBox) -> Entity<TextInput> {
        match which {
            SkillBox::Main => self.main_input.clone(),
            SkillBox::Agent => self.agent_input.clone(),
            SkillBox::Instr => self.instr_input.clone(),
        }
    }

    /// 送る前に、文の中の `/skill:名前` を置き換える。見つからない名前は知らせる。
    pub(super) fn expand_skills(&mut self, which: SkillBox, text: String) -> String {
        if !text.contains("/skill:") {
            return text;
        }
        let (out, missing) = expand_skill_refs(&text, &self.skill_index(which));
        if !missing.is_empty() {
            self.flash(format!(
                "skill {} は見つかりません（呼んだときだけの skill だけを置き換えます。設定 → plugin の「読み込み方」で選びます）",
                missing.join("・")
            ));
        }
        out
    }

    /// 入力欄の横の「skill」ボタン。
    pub(super) fn skill_button(&self, which: SkillBox, cx: &mut Context<Self>) -> AnyElement {
        let open = self.skill_open == Some(which);
        button(
            &format!("skill-open-{which:?}"),
            "skill",
            if open { theme::accent() } else { theme::dim() },
            cx.listener(move |this, _, _, cx| {
                this.skill_open = if this.skill_open == Some(which) {
                    None
                } else {
                    Some(which)
                };
                cx.notify();
            }),
        )
        .into_any_element()
    }

    /// 入力欄の下の候補（末尾が `/skill:…` のときか、「skill」ボタンで開いたとき）。出すものが無ければ空。
    pub(super) fn skill_suggest(&self, which: SkillBox, cx: &mut Context<Self>) -> AnyElement {
        let input = self.skill_input(which);
        let text = input.read(cx).text();
        let open = self.skill_open == Some(which);
        let q = match trailing_ref(&text) {
            Some((_, q)) => q.to_string(),
            None if open => String::new(),
            None => return div().into_any_element(),
        };
        let index = self.skill_index(which);
        let hits = filter(&index, &q);
        let mut row = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_1()
            .text_xs()
            .child(div().text_color(theme::dim()).child("skill:"));
        if hits.is_empty() {
            row = row.child(div().text_color(theme::muted()).child(if index.is_empty() {
                "呼んだときだけの skill はありません（設定 → plugin の「読み込み方」で選びます）"
            } else {
                "一致するものはありません"
            }));
        }
        for (n, e) in hits.into_iter().enumerate() {
            let e2 = e.clone();
            let input = input.clone();
            let desc: String = e.description.chars().take(40).collect();
            row = row.child(
                div()
                    .id(gpui::SharedString::from(format!(
                        "skill-pick-{which:?}-{n}"
                    )))
                    .flex()
                    .gap_1()
                    .px(px(6.))
                    .py(px(1.))
                    .rounded_md()
                    .border_1()
                    .border_color(theme::border())
                    .cursor_pointer()
                    .hover(|d| d.bg(theme::card_selected()))
                    .child(div().font_family(theme::mono()).child(e.qualified()))
                    .child(div().text_color(theme::dim()).child(desc))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let t = input.read(cx).text();
                        let next = insert_choice(&t, &e2);
                        input.update(cx, |i, cx| i.set_text(&next, cx));
                        this.skill_open = None;
                        cx.notify();
                    })),
            );
        }
        row.into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn entry(name: &str, desc: &str) -> SkillEntry {
        SkillEntry {
            name: name.into(),
            plugin: "acme-docs".into(),
            plugin_id: "acme-docs@acme-market".into(),
            version: "1.0.0".into(),
            dir: PathBuf::from(format!("/x/acme-docs/skills/{name}")),
            description: desc.into(),
            to: Target::Both,
        }
    }

    #[test]
    fn finds_the_trailing_ref() {
        assert_eq!(
            trailing_ref("作って /skill:de"),
            Some(("作って ".len(), "de"))
        );
        assert_eq!(trailing_ref("/skill:"), Some((0, "")));
        assert_eq!(
            trailing_ref("作って。/skill:acme-docs:de"),
            Some((12, "acme-docs:de"))
        );
        // 名前の後に文が続いていれば、末尾の途中の名前ではない
        assert_eq!(trailing_ref("/skill:deck を使う"), None);
        // パス・URL の中
        assert_eq!(trailing_ref("a/skill:x"), None);
        assert_eq!(trailing_ref("話す"), None);
    }

    #[test]
    fn filters_and_inserts() {
        let idx = vec![
            entry("deck", "スライドを作る"),
            entry("notes", "メモをまとめる"),
            entry("redeck", "作り直す"),
        ];
        let names = |v: Vec<&SkillEntry>| v.iter().map(|e| e.name.clone()).collect::<Vec<_>>();
        assert_eq!(names(filter(&idx, "de")), vec!["deck", "redeck"]);
        assert_eq!(names(filter(&idx, "メモ")), vec!["notes"]);
        assert_eq!(filter(&idx, "").len(), 3);
        let t = insert_choice("資料を作って /skill:de", &idx[0]);
        assert!(t.starts_with("資料を作って [skill deck"));
        assert!(t.contains("/x/acme-docs/skills/deck/SKILL.md"));
        assert!(!t.contains("/skill:de"));
        let t = insert_choice("資料を作って", &idx[0]);
        assert!(t.starts_with("資料を作って\n[skill deck"));
    }
}

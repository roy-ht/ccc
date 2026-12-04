//! アカウントをまたぐ連携の表示（Epic の詳細・カード・左のパネル）。自分から見える範囲だけを出す。

use super::text_select::{LINE, TextArea};
use super::*;

impl BoardApp {
    /// アカウントの表示（名前とレベル）。レベルは起動時に固定したもの。
    pub(super) fn account_label(&self, id: &str) -> String {
        let a = self.accounts.iter().find(|a| a.id == id);
        let name = a
            .map(|a| a.label().to_string())
            .unwrap_or_else(|| id.to_string());
        let level = crate::levels::level_of(id)
            .or(a.map(|a| a.level))
            .map(|l| l.label())
            .unwrap_or("?");
        format!("{name}（{level}）")
    }

    /// この Epic に結び付いた連携（受けた側・頼んだ側のどちらでも）。
    pub(super) fn links_for_epic(&self, epic_id: i64) -> Vec<&Link> {
        let me = &self.account.id;
        self.links
            .iter()
            .filter(|l| {
                (l.worker_account == *me && l.worker_epic_id == Some(epic_id))
                    || (l.source_account == *me && l.source_epic_id == Some(epic_id))
            })
            .collect()
    }

    /// 連携 1 件の表示（自分から見える範囲だけ）。文字は置いた欄（`area`）で選べる（text_select.rs）。
    pub(super) fn link_row(&self, l: &Link, area: TextArea) -> AnyElement {
        let sel = self.selection_of(area);
        let text =
            |s: String, sep: &'static str| sel.auto(&crate::ui::markdown::Rich::plain(&s), sep);
        let v = LinkView::of(l, &self.account.id);
        let incoming = v.incoming;
        let (dir, other, epics, title) = (v.dir, v.other, v.epics, v.title);
        let color = match l.state.as_str() {
            "requested" | "needs_decision" => theme::warn(),
            "running" | "pending" => theme::accent(),
            "done" => theme::ok(),
            _ => theme::dim(),
        };
        div()
            .flex()
            .flex_col()
            .gap_1()
            .p_2()
            .rounded_md()
            .bg(theme::card())
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .text_xs()
                    .child(
                        div()
                            .text_color(theme::muted())
                            .child(text(format!("link #{}", l.id), "\n")),
                    )
                    .child(chip(l.state_label(), color))
                    .child(div().text_color(theme::dim()).child(text(dir.into(), "\t")))
                    .child(div().child(text(self.account_label(&other), "\t")))
                    .child(div().flex_1())
                    .child(
                        div()
                            .text_color(theme::muted())
                            .child(text(ago(l.updated_at), "\t")),
                    ),
            )
            .when_some(title, |d, t| d.child(div().child(text(t, "\n"))))
            .when(!epics.is_empty(), |d| {
                d.child(
                    div()
                        .text_xs()
                        .text_color(theme::dim())
                        .child(text(epics, "\n")),
                )
            })
            .when(!incoming, |d| {
                d.child(div().text_xs().text_color(theme::muted()).child(text(
                    "相手の作業の内容は見えません（状態だけが届きます）".into(),
                    "\n",
                )))
            })
            .into_any_element()
    }

    /// 左のパネル: アカウントをまたぐ連携。
    pub(super) fn links_panel(&self, cx: &mut Context<Self>) -> AnyElement {
        let mut d = div().flex().flex_col().gap_2();
        let my_level = crate::levels::level_of(&self.account.id)
            .unwrap_or(self.account.level)
            .label();
        d = d.child(div().text_xs().text_color(theme::dim()).child(self.side_text(format!(
            "このアカウントは権限レベル {my_level} です。自分以下のレベルの Task Board は Main session が読め、自分以上のレベルへは引き継げます（返ってくるのは状態だけです。頼むときは Main session に「この Epic を〇〇のアカウントに引き継いで」と話しかけてください）。"
        ), LINE, false)));
        if self.links.is_empty() {
            d = d.child(div().text_color(theme::dim()).child(self.side_text(
                "まだありません",
                LINE,
                false,
            )));
        }
        for l in &self.links {
            d = d.child(self.link_row(l, TextArea::Side));
        }
        self.side_frame("アカウント連携", d.into_any_element(), cx)
    }
}

/// 連携 1 件を、自分（`me`）の側から見たときの表示の中身。
#[derive(Debug, PartialEq)]
pub(super) struct LinkView {
    /// 自分が受けた側か（受けた側は相手の依頼の内容まで見られる）
    pub incoming: bool,
    pub dir: &'static str,
    /// 相手のアカウント
    pub other: String,
    /// 関係する Epic の番号
    pub epics: String,
    /// 依頼のタイトル（頼んだ側が書いたもの。請け負いには無い）
    pub title: Option<String>,
}

impl LinkView {
    pub(super) fn of(l: &Link, me: &str) -> LinkView {
        let incoming = l.worker_account == me;
        let dir = match (incoming, l.origin) {
            (true, LinkOrigin::Handoff) => "← 引き継ぎを受けた",
            (true, LinkOrigin::Take) => "← 請け負った",
            (false, LinkOrigin::Handoff) => "→ 引き継ぎを頼んだ",
            (false, LinkOrigin::Take) => "→ 請け負われた",
        };
        let other = if incoming {
            l.source_account.clone()
        } else {
            l.worker_account.clone()
        };
        let epics = if incoming {
            format!(
                "{}{}",
                l.source_epic_id
                    .map(|t| format!("相手の #{t}"))
                    .unwrap_or_default(),
                l.worker_epic_id
                    .map(|t| format!(" → 自分の #{t}"))
                    .unwrap_or_default()
            )
        } else {
            // 頼んだ側は相手の Epic の番号を出さない（相手の Task Board の情報なので）
            l.source_epic_id
                .map(|t| format!("自分の #{t}"))
                .unwrap_or_default()
        };
        LinkView {
            incoming,
            dir,
            other,
            epics,
            title: (l.origin == LinkOrigin::Handoff).then(|| l.title.clone()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ccc2_board::{Exchange, Level};

    #[test]
    fn each_side_sees_its_own_view() {
        let x = Exchange::open_in_memory().unwrap();
        let l = x
            .request_handoff("lo", Level::B, Some(3), "up", Level::A, "依頼", "本文")
            .unwrap();
        let l = x.accept(l.id, "up", 7, "pending").unwrap();
        let up = LinkView::of(&l, "up");
        assert!(up.incoming && up.other == "lo" && up.dir.contains("受けた"));
        assert_eq!(up.epics, "相手の #3 → 自分の #7");
        let lo = LinkView::of(&l, "lo");
        assert!(!lo.incoming && lo.other == "up" && lo.dir.contains("頼んだ"));
        assert_eq!(lo.epics, "自分の #3", "相手の Epic の番号は出さない");
        assert_eq!(lo.title.as_deref(), Some("依頼"));

        let t = x
            .record_take("lo", Level::B, 3, "up", Level::A, 8, "running")
            .unwrap();
        assert!(LinkView::of(&t, "lo").title.is_none());
        assert!(LinkView::of(&t, "lo").dir.contains("請け負われた"));
    }
}

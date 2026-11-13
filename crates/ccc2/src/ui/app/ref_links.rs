//! 文の中の Epic・Task・レビュー・Bundle・Change の番号のリンク（見つけ方は ui/refs.rs）。
//! 実在の判定に使う索引と、押したときに開く処理、Markdown でない文を描く部品。

use super::*;
use crate::ui::refs::{self, Ref};
use gpui::{HighlightStyle, InteractiveText, StyledText, UnderlineStyle};

/// このアカウントの Task Board にある、リンクにしてよい番号（reload で作り直す）。
#[derive(Default)]
pub(super) struct RefIndex {
    epics: HashSet<i64>,
    tasks: HashSet<(i64, i64)>,
    /// レビューの番号 → (Epic の番号, Diff か)
    reviews: HashMap<i64, (i64, bool)>,
    bundles: HashSet<i64>,
    changes: HashSet<i64>,
}

impl RefIndex {
    pub(super) fn build(
        epics: &[Epic],
        subtasks: &HashMap<i64, Vec<Task>>,
        reviews: &[Review],
        stacks: &[RepoStack],
    ) -> RefIndex {
        RefIndex {
            epics: epics.iter().map(|e| e.id).collect(),
            tasks: subtasks
                .values()
                .flatten()
                .map(|t| (t.epic_id, t.seq))
                .collect(),
            reviews: reviews
                .iter()
                .map(|r| (r.id, (r.epic_id, r.kind == ReviewKind::Diff)))
                .collect(),
            bundles: stacks
                .iter()
                .flat_map(|s| s.bundles.iter().map(|b| b.id))
                .collect(),
            changes: stacks
                .iter()
                .flat_map(|s| s.changes.iter().map(|c| c.id))
                .collect(),
        }
    }

    pub(super) fn known(&self, r: Ref) -> bool {
        match r {
            Ref::Epic(n) => self.epics.contains(&n),
            Ref::Task(e, n) => self.tasks.contains(&(e, n)),
            Ref::Review(n) => self.reviews.contains_key(&n),
            Ref::Bundle(n) => self.bundles.contains(&n),
            Ref::Change(n) => self.changes.contains(&n),
        }
    }
}

impl BoardApp {
    /// 番号のリンクを押したとき: その Epic・Task・レビュー・Bundle・Change を開く
    /// （通知を押したときと同じく、表示を切り替えてから選ぶ）。
    pub(super) fn open_ref(&mut self, r: Ref, cx: &mut Context<Self>) {
        if !self.refs.known(r) {
            self.flash("見つかりません（消えたか、このアカウントの Task Board にありません）");
            return;
        }
        match r {
            Ref::Epic(n) => {
                self.view = View::Board;
                self.select(Sel::Epic(n), cx);
            }
            Ref::Task(e, n) => {
                self.view = View::Board;
                self.select(Sel::Task(e, n), cx);
            }
            Ref::Review(n) => {
                // 依頼の画面は Epic の詳細の「レビュー依頼」。Diff ならその窓も開く
                let Some(&(epic, diff)) = self.refs.reviews.get(&n) else {
                    return;
                };
                self.view = View::Board;
                self.select(Sel::Epic(epic), cx);
                if diff {
                    self.open_diff_review(n, cx);
                }
            }
            Ref::Bundle(n) => {
                self.view = View::Stack;
                self.select(Sel::Bundle(n), cx);
            }
            Ref::Change(n) => {
                self.view = View::Stack;
                self.select(Sel::Change(n), cx);
            }
        }
        cx.notify();
    }

    /// 会話の欄などのリンク（`Rich.links` の行き先）を押したとき。画面の中の行き先なら移り、
    /// それ以外は http(s) の URL としてブラウザで開く。
    pub(super) fn follow_link(&mut self, url: &str, cx: &mut Context<Self>) {
        match Ref::parse_url(url) {
            Some(r) => self.open_ref(r, cx),
            None => self.open_review_url(url),
        }
    }

    /// 実在の判定（`refs::find` などに渡す）。
    pub(super) fn ref_known(&self) -> impl Fn(Ref) -> bool + '_ {
        |r| self.refs.known(r)
    }

    /// 飾りの無い文（エージェントの文）を、番号のリンク付きで描く。リンクが無ければ文字のまま。
    pub(super) fn ref_text(
        &self,
        id: impl Into<SharedString>,
        text: &str,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let found = refs::find(text, &self.ref_known());
        if found.is_empty() {
            return div().child(text.to_string()).into_any_element();
        }
        let color = theme::accent();
        let highlights: Vec<_> = found
            .iter()
            .map(|(r, _)| {
                (
                    r.clone(),
                    HighlightStyle {
                        color: Some(color.into()),
                        underline: Some(UnderlineStyle {
                            color: Some(color.into()),
                            thickness: px(1.),
                            wavy: false,
                        }),
                        ..Default::default()
                    },
                )
            })
            .collect();
        let ranges: Vec<_> = found.iter().map(|(r, _)| r.clone()).collect();
        let targets: Vec<Ref> = found.into_iter().map(|(_, t)| t).collect();
        let app = cx.entity().downgrade();
        let id: SharedString = id.into();
        div()
            .child(
                InteractiveText::new(
                    id,
                    StyledText::new(text.to_string()).with_highlights(highlights),
                )
                .on_click(ranges, move |ix, _, cx| {
                    // 行全体を押したとき（最近の動きの行など）の動きより先に、リンクの行き先へ移る
                    cx.stop_propagation();
                    if let Some(&r) = targets.get(ix) {
                        let _ = app.update(cx, |this, cx| this.open_ref(r, cx));
                    }
                }),
            )
            .into_any_element()
    }
}

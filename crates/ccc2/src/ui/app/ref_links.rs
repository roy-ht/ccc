//! 文の中の Epic・Task・レビュー・Bundle・Change の番号のリンク（見つけ方は ui/refs.rs）。
//! 実在の判定に使う索引と、押したときに開く処理（Markdown でない文の描き方は text_select.rs）。

use super::*;
use crate::ui::refs::Ref;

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
        if let Some(r) = Ref::parse_url(url) {
            return self.open_ref(r, cx);
        }
        // 会話の欄の画像のファイルへのリンクは、読んでよい場所の中なら原寸の窓で開く
        if crate::ui::image_view::is_image_path(url)
            && let Some(ctx) = self.side_agent().and_then(|a| self.chat_images(&a))
            && let Some(p) = ctx.resolve(url)
        {
            crate::ui::image_view::open(p, cx);
            return;
        }
        self.open_review_url(url)
    }

    /// 実在の判定（`refs::find` などに渡す）。
    pub(super) fn ref_known(&self) -> impl Fn(Ref) -> bool + '_ {
        |r| self.refs.known(r)
    }
}

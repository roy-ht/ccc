//! ブランチの画面（Project ごとの幹とフィーチャーブランチの木と、それぞれを当て先とする Change）と、
//! Change の詳細（specs/ccc2/feature-branches.md 8 章）。

use super::text_select::{CELL, LINE, TextArea};
use super::*;
use ccc2_mcp::features;

/// 「フィーチャーブランチを作る…」の欄。
pub(super) struct FeatureForm {
    pub project_id: i64,
    /// 分岐元（None は default ブランチ）
    pub parent: Option<i64>,
    pub error: Option<String>,
}

/// 確かめてから行う、フィーチャーブランチへの操作。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum FeatureAsk {
    /// 取り下げ
    Abandon(i64),
    /// PR がマージされた（後継のブランチの名前〔None は子が 1 つならその子〕と、手元の分岐元に
    /// まだ入っていなくてもマージ済みにするか）
    Merged {
        id: i64,
        successor: Option<String>,
        force: bool,
    },
    /// 分岐元を付け替える（新しい分岐元の名前。None はまだ選んでいない）
    Reparent { id: i64, parent: Option<String> },
    /// 登録を外す（git に無いブランチ。古い default の記録など）
    Forget(i64),
}

impl FeatureAsk {
    pub(super) fn id(&self) -> i64 {
        match self {
            FeatureAsk::Abandon(id)
            | FeatureAsk::Forget(id)
            | FeatureAsk::Merged { id, .. }
            | FeatureAsk::Reparent { id, .. } => *id,
        }
    }
}

/// 確かめの欄（と、行ってみて断られたときの文）。
#[derive(Debug, Clone)]
pub(super) struct FeatureConfirm {
    pub ask: FeatureAsk,
    pub error: Option<String>,
}

/// すぐに行う、フィーチャーブランチへの操作。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum FeatureOp {
    /// PR にする（GitHub 連携の「PR の作成」を入れた Project なら、PR を作る欄・承認の窓を開く。github.rs）
    Pr,
    /// 分岐元の今の先頭へ載せ替える
    Restack,
}

impl FeatureOp {
    /// 開発用の命令（`feature <操作> <名前>`）で使う名前。
    pub(super) fn parse(s: &str) -> Option<FeatureOp> {
        match s {
            "pr" => Some(FeatureOp::Pr),
            "restack" => Some(FeatureOp::Restack),
            _ => None,
        }
    }
}

/// ブランチの画面の「使い方」に出す流れの説明。
const STACK_FLOW_HELP: &str = "フィーチャーブランチを作り、Epic の対象ブランチにします（Epic を閉じると自動でマージします）。「PR を作成」で PR を出し（Project の編集で GitHub 連携の「PR の作成」を ON にすると、ccc2 が push して PR を作ります）、PR がマージされたら手元の main を git pull してください。ccc2 が 1 分ごとに気づいて確定し、上に積んだブランチを main の上にリベースします（すぐ確かめるときは「今すぐ確かめる」）。";

impl BoardApp {
    pub(super) fn stack_view(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let groups = stack_groups(&self.stacks, &self.epics, &self.projects);
        // ブランチ名・コミット・PR の番号などを、マウスで選んで ⌘C でコピーできるようにする（text_select.rs）
        let mut root = self
            .selectable_frame(
                TextArea::Main,
                div()
                    .id("stack")
                    .flex()
                    .flex_col()
                    .size_full()
                    .p_3()
                    .gap_4()
                    .overflow_y_scroll(),
                cx,
            )
            .child(self.stack_filter_bar(cx))
            .children(self.ghtkn_bar(cx))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    // 流れの説明は長いので、ふだんはたたんで「使い方」から開く
                    .child(
                        div()
                            .id("stack-help")
                            .flex_shrink_0()
                            .text_xs()
                            .text_color(theme::accent())
                            .cursor_pointer()
                            .hover(|d| d.underline())
                            .child(if self.stack_help_open {
                                "▾ 使い方をたたむ"
                            } else {
                                "▸ 使い方を見る"
                            })
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.stack_help_open = !this.stack_help_open;
                                cx.notify();
                            })),
                    )
                    .child(div().flex_1())
                    .child(button(
                        "stack-refresh",
                        "今すぐ確かめる",
                        theme::dim(),
                        cx.listener(|this, _, _, _| {
                            let _ = this.tx.send(Cmd::RefreshStack);
                        }),
                    )),
            )
            .when(self.stack_help_open, |d| {
                d.child(
                    div()
                        .p_3()
                        .rounded_md()
                        .bg(theme::card())
                        .text_xs()
                        .text_color(theme::dim())
                        .child(STACK_FLOW_HELP),
                )
            });
        let mut ps: Vec<&Project> = self
            .projects
            .iter()
            .filter(|p| !p.is_remote())
            .filter(|p| self.stack_project.is_none_or(|id| id == p.id))
            .collect();
        ps.sort_by(|a, b| a.name.cmp(&b.name).then(a.id.cmp(&b.id)));
        if ps.is_empty() && self.stacks.is_empty() {
            root = root.child(
                div()
                    .p_4()
                    .rounded_lg()
                    .border_1()
                    .border_color(theme::border())
                    .text_color(theme::dim())
                    .child("ブランチはまだありません。Project を作ると、その default ブランチとフィーチャーブランチをここで管理でき、閉じた Epic の成果は Change として対象ブランチへ自動でマージされます。"),
            );
        }
        for p in ps {
            let changes: Vec<&Change> = groups
                .iter()
                .filter(|(pids, _)| pids.contains(&p.id))
                .flat_map(|(_, idx)| idx.iter().flat_map(|i| self.stacks[*i].changes.iter()))
                .collect();
            root = root.child(self.project_branches(p, &changes, cx));
        }
        // どの Project にも当たらないリポジトリの Change（リポジトリごと）
        if self.stack_project.is_none() {
            let repos: Vec<(&RepoStack, Vec<&Change>)> = groups
                .iter()
                .filter(|(pids, _)| pids.is_empty())
                .flat_map(|(_, idx)| idx.iter().map(|i| &self.stacks[*i]))
                .map(|rs| {
                    let shown = rs
                        .changes
                        .iter()
                        .filter(|c| self.stack_filter.shows_change(c))
                        .collect::<Vec<_>>();
                    (rs, shown)
                })
                .filter(|(_, v)| !v.is_empty())
                .collect();
            if !repos.is_empty() {
                let mut list = div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .p_3()
                    .rounded_lg()
                    .bg(theme::panel())
                    .border_1()
                    .border_color(theme::border())
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_size(px(15.))
                            .child("Project なし"),
                    );
                for (rs, shown) in repos {
                    list = list.child(div().mt_1().text_xs().text_color(theme::dim()).child(
                        self.main_text(
                            format!(
                                "リポジトリ {}（対象ブランチ {}）",
                                short_path(&rs.repo),
                                if rs.bases.is_empty() {
                                    "?".to_string()
                                } else {
                                    rs.bases.join("・")
                                }
                            ),
                            LINE,
                        ),
                    ));
                    for c in shown {
                        list = list.child(self.change_row(c, "orphan", true, cx));
                    }
                }
                root = root.child(list);
            }
        }
        root
    }

    /// 一番上の、状態による絞り込みの欄。
    /// 項目ごとにチェックボックスと件数（フィーチャーブランチ・Change）を出し、隠れている件数を右に出す。
    fn stack_filter_bar(&self, cx: &mut Context<Self>) -> AnyElement {
        let f = self.stack_filter;
        let counts = stack_filter::counts(
            self.stacks_in_view()
                .into_iter()
                .flat_map(|rs| rs.changes.iter()),
            self.features_in_view(),
        );
        let hidden: usize = stack_filter::Kind::ALL
            .iter()
            .zip(counts.iter())
            .filter(|(k, _)| !f.shows(**k))
            .map(|(_, n)| n.total())
            .sum();
        let mut bar = div()
            .flex()
            .flex_shrink_0()
            .flex_wrap()
            .items_center()
            .gap_2()
            .px_3()
            .py_2()
            .rounded_lg()
            .bg(theme::panel())
            .border_1()
            .border_color(theme::border())
            .child(
                div()
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme::dim())
                    .child("表示する状態"),
            );
        for (k, n) in stack_filter::Kind::ALL.into_iter().zip(counts) {
            let on = f.shows(k);
            let detail = format!("ブランチ {}・Change {}", n.features, n.changes);
            bar = bar.child(
                div()
                    .id(("stack-filter", k as u64))
                    .flex()
                    .items_center()
                    .gap_1()
                    .px_2()
                    .py(px(2.))
                    .rounded_full()
                    .border_1()
                    .border_color(if on { theme::accent() } else { theme::border() })
                    .when(on, |d| d.bg(theme::card_selected()))
                    .cursor_pointer()
                    .hover(|d| d.bg(theme::card_hover()))
                    .on_click(cx.listener(move |this, _, _, cx| this.toggle_stack_filter(k, cx)))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_center()
                            .size(px(14.))
                            .rounded_sm()
                            .border_1()
                            .border_color(if on { theme::accent() } else { theme::dim() })
                            .when(on, |d| d.bg(theme::accent()).text_color(theme::card()))
                            .text_xs()
                            .child(if on { "✓" } else { "" }),
                    )
                    .child(div().text_sm().child(k.label()))
                    .child(
                        div()
                            .text_xs()
                            .text_color(if n.total() == 0 {
                                theme::muted()
                            } else {
                                theme::dim().into()
                            })
                            .child(detail),
                    ),
            );
        }
        bar = bar.child(div().flex_1());
        if let Some(p) = self.stack_project.and_then(|id| self.project(id)) {
            bar = bar.child(
                div()
                    .id("stack-project")
                    .flex()
                    .items_center()
                    .gap_1()
                    .px_2()
                    .py(px(2.))
                    .rounded_full()
                    .border_1()
                    .border_color(theme::accent())
                    .bg(theme::card_selected())
                    .cursor_pointer()
                    .hover(|d| d.bg(theme::card_hover()))
                    .child(div().w(px(8.)).h(px(8.)).rounded_full().bg(rgb(p.color)))
                    .child(div().text_sm().child(format!("Project {} だけ", p.name)))
                    .child(div().text_xs().text_color(theme::dim()).child("✕ 解除"))
                    .on_click(cx.listener(|this, _, _, cx| this.open_stack_for(None, cx))),
            );
        }
        if hidden > 0 {
            bar = bar.child(
                div()
                    .text_xs()
                    .text_color(theme::warn())
                    .child(format!("{hidden} 件が隠れています")),
            );
        }
        if !f.is_default() {
            bar = bar.child(button(
                "stack-filter-reset",
                "既定に戻す",
                theme::dim(),
                cx.listener(|this, _, _, cx| this.reset_stack_filter(cx)),
            ));
        }
        bar.into_any_element()
    }

    /// 画面に出すリポジトリ（Project で絞り込んでいればその Project のものだけ）。
    pub(super) fn stacks_in_view(&self) -> Vec<&RepoStack> {
        let Some(pid) = self.stack_project else {
            return self.stacks.iter().collect();
        };
        stack_groups(&self.stacks, &self.epics, &self.projects)
            .into_iter()
            .filter(|(pids, _)| pids.contains(&pid))
            .flat_map(|(_, idx)| idx)
            .map(|i| &self.stacks[i])
            .collect()
    }

    /// 画面に出すブランチ（Project で絞り込んでいればその Project のものだけ）。
    pub(super) fn features_in_view(&self) -> Vec<&Feature> {
        self.features
            .iter()
            .filter(|f| {
                f.project_id.is_some_and(|id| {
                    self.stack_project.is_none_or(|p| p == id)
                        && self.project(id).is_some_and(|p| !p.is_remote())
                })
            })
            .collect()
    }

    /// 1 つの Project の枠: 見出し（幹・直接のマージ・作る欄）と、ブランチの木と、木に当たらない Change。
    fn project_branches(
        &self,
        p: &Project,
        changes: &[&Change],
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let pid = p.id;
        let feats: Vec<&Feature> = self
            .features
            .iter()
            .filter(|f| f.project_id == Some(pid))
            .collect();
        let mut roots: Vec<&Feature> = feats
            .iter()
            .copied()
            .filter(|f| {
                f.parent_id
                    .is_none_or(|parent| !feats.iter().any(|x| x.id == parent))
            })
            .collect();
        roots.sort_by_key(|f| (!f.is_trunk(), f.id));
        let mut rows: Vec<AnyElement> = vec![];
        for r in roots {
            self.feature_tree(p, &feats, changes, r, 0, &mut rows, cx);
        }
        // 管理しているブランチに当たらない Change（当て先ごと）
        let claimed = |c: &Change| {
            feats
                .iter()
                .any(|f| f.repo == c.repo && f.name == c.base_branch)
        };
        let mut others: Vec<&Change> = changes
            .iter()
            .copied()
            .filter(|c| !claimed(c) && self.stack_filter.shows_change(c))
            .collect();
        others.sort_by(|a, b| a.base_branch.cmp(&b.base_branch).then(a.id.cmp(&b.id)));
        let mut last: Option<&str> = None;
        for c in others {
            if last != Some(c.base_branch.as_str()) {
                last = Some(c.base_branch.as_str());
                let name = if c.base_branch.is_empty() {
                    "（分からない）".to_string()
                } else {
                    c.base_branch.clone()
                };
                let what = if p.trunk.as_deref() == Some(c.base_branch.as_str()) {
                    "default"
                } else {
                    "管理していないブランチ"
                };
                rows.push(
                    div()
                        .mt_1()
                        .text_xs()
                        .text_color(theme::dim())
                        .child(self.main_text(format!("対象ブランチ {name}（{what}）"), LINE))
                        .into_any_element(),
                );
            }
            rows.push(self.change_row(c, &format!("p{pid}"), true, cx));
        }
        if rows.is_empty() {
            rows.push(
                div()
                    .text_xs()
                    .text_color(theme::dim())
                    .child(if feats.is_empty() {
                        "ブランチの記録はまだありません（フィーチャーブランチを作るか、Epic を作ると default ブランチを記録します）"
                    } else {
                        "絞り込みで見せる状態のものはありません"
                    })
                    .into_any_element(),
            );
        }
        let form = self
            .feature_form
            .as_ref()
            .filter(|f| f.project_id == pid)
            .map(|f| self.feature_form_view(p, &feats, f, cx));
        div()
            .flex()
            .flex_col()
            .gap_2()
            .p_3()
            .rounded_lg()
            .bg(theme::panel())
            .border_1()
            .border_color(theme::border())
            .child(self.project_branch_head(p, form.is_some(), cx))
            .children(form)
            .child(div().flex().flex_col().gap_1().children(rows))
            .into_any_element()
    }

    /// Project の見出し（ボードの Project の見出しと同じ色の印と名前・幹と直接のマージ・ボタン）。
    fn project_branch_head(
        &self,
        p: &Project,
        form_open: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let pid = p.id;
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .child(div().w(px(4.)).h(px(18.)).rounded_sm().bg(rgb(p.color)))
            .child(
                div()
                    .min_w_0()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_size(px(15.))
                    .child(self.main_text(&p.name, LINE)),
            )
            .child(self.main_chip(
                format!(
                    "default {}",
                    p.trunk.as_deref().unwrap_or("（まだ決めていません）")
                ),
                theme::dim(),
            ))
            .child(chip(
                if p.trunk_merge {
                    "default ブランチへの直接マージ: 許可"
                } else {
                    "default ブランチへの直接マージ: 禁止"
                },
                if p.trunk_merge {
                    theme::dim()
                } else {
                    theme::warn()
                },
            ))
            .child(chip(
                &format!("PR のマージの方式 {}", p.pr_merge_method.label()),
                theme::dim(),
            ))
            .child(div().flex_1())
            .child(button(
                &format!("feature-form-{pid}"),
                if form_open {
                    "作成をキャンセル"
                } else {
                    "フィーチャーブランチを作る…"
                },
                theme::accent(),
                cx.listener(move |this, _, _, cx| {
                    let open = this
                        .feature_form
                        .as_ref()
                        .is_some_and(|f| f.project_id == pid);
                    this.open_feature_form((!open).then_some(pid), cx)
                }),
            ))
            .child(button(
                &format!("feature-project-{pid}"),
                "Project の設定…",
                theme::dim(),
                cx.listener(move |this, _, _, cx| this.open_project_form(Some(pid), cx)),
            ))
            .into_any_element()
    }

    /// ブランチの木を、`node` から下へ行にして `out` に足す。
    /// 絞り込みで隠れたブランチの子は、隠れたブランチの深さのまま出す。
    #[allow(clippy::too_many_arguments)]
    fn feature_tree(
        &self,
        p: &Project,
        feats: &[&Feature],
        changes: &[&Change],
        node: &Feature,
        depth: usize,
        out: &mut Vec<AnyElement>,
        cx: &mut Context<Self>,
    ) {
        let mine: Vec<&Change> = changes
            .iter()
            .copied()
            .filter(|c| c.repo == node.repo && c.base_branch == node.name)
            .collect();
        let shown: Vec<&Change> = mine
            .iter()
            .copied()
            .filter(|c| self.stack_filter.shows_change(c))
            .collect();
        let visible = self.stack_filter.shows_feature(node) || !shown.is_empty();
        if visible {
            out.push(self.feature_block(p, feats, node, &mine, &shown, depth, cx));
        }
        // 分岐元が輪になった記録でも止まるように、深さに上限を置く
        if depth > 16 {
            return;
        }
        let next = if visible { depth + 1 } else { depth };
        for k in feats.iter().filter(|x| x.parent_id == Some(node.id)) {
            self.feature_tree(p, feats, changes, k, next, out, cx);
        }
    }

    /// ブランチの行と、その下の確かめの欄と、それを当て先とする Change。
    #[allow(clippy::too_many_arguments)]
    fn feature_block(
        &self,
        p: &Project,
        feats: &[&Feature],
        f: &Feature,
        mine: &[&Change],
        shown: &[&Change],
        depth: usize,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = f.id;
        let trunk = f.is_trunk();
        let open_changes = mine.iter().filter(|c| c.state.is_open()).count();
        let epics: Vec<i64> = self
            .epics
            .iter()
            .filter(|e| f.targeted_by_epic(e))
            .map(|e| e.id)
            .collect();
        // マージされたと分かったのに、自動で確定できなかった（後継が決まらない）
        let hint = !f.state.is_finished() && f.merged_hint.is_some();
        // 今の default でない幹の記録（default を変えた後に残った古い登録）
        let stale = trunk && p.trunk.as_deref() != Some(f.name.as_str());
        let state_chip = if stale {
            chip("古い default の登録", theme::warn())
        } else if trunk {
            chip("default", feature_color(f))
        } else if ccc2_mcp::github::merge_pending(&self.board, f) {
            // マージされたと分かっていて確定していない間は「レビュー待ち」と出さない
            chip("マージ済み（確定待ち）", theme::warn())
        } else {
            chip(f.state.label(), feature_color(f))
        };
        let mut row = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .px_3()
            .py(px(6.))
            .rounded_md()
            .border_1()
            .border_color(if f.conflict.is_some() {
                theme::danger()
            } else if hint {
                theme::warn()
            } else {
                theme::border()
            })
            .bg(theme::card())
            .when(depth > 0, |d| {
                d.child(div().text_color(theme::muted()).child("└"))
            })
            .child(
                div()
                    .min_w_0()
                    .font_weight(FontWeight::SEMIBOLD)
                    .when(f.state.is_finished(), |d| d.text_color(theme::dim()))
                    .child(self.main_text(&f.name, LINE)),
            )
            .child(state_chip)
            .when_some(f.pr_number, |d, n| {
                d.child(self.main_chip(format!("PR #{n}"), theme::dim()))
            })
            .when(f.pr_number.is_none() && f.pr_url.is_some(), |d| {
                d.child(chip("PR", theme::dim()))
            })
            .when(hint, |d| {
                d.child(chip(
                    "マージされたようです（確定には後継の選択が要る）",
                    theme::warn(),
                ))
            })
            .when(f.conflict.is_some(), |d| {
                d.child(chip("リベースで衝突", theme::danger()))
            });
        for e in epics.iter().take(5).copied() {
            row = row.child(
                div()
                    .id(SharedString::from(format!("feature-{id}-epic-{e}")))
                    .cursor_pointer()
                    .hover(|d| d.opacity(0.75))
                    .child(self.main_chip(format!("Epic #{e}"), theme::accent()))
                    .on_click(cx.listener(move |this, ev: &gpui::ClickEvent, _, cx| {
                        // なぞって文字を選んだときは開かない
                        if !this.press_taken(TextArea::Main, ev.position()) {
                            this.select(Sel::Epic(e), cx)
                        }
                    })),
            );
        }
        if epics.len() > 5 {
            row = row.child(
                div()
                    .text_xs()
                    .text_color(theme::dim())
                    .child(format!("ほか Epic {} 件", epics.len() - 5)),
            );
        }
        if open_changes > 0 {
            row = row.child(chip(
                &format!("未マージの Change {open_changes}"),
                theme::accent(),
            ));
        }
        row = row.child(div().flex_1());
        let key = |s: &str| format!("feature-{s}-{id}");
        let op = |s: &str, label: &str, color: Rgba, op: FeatureOp| {
            button(
                &key(s),
                label,
                color,
                cx.listener(move |this, _, _, cx| this.feature_op(id, op, cx)),
            )
            .into_any_element()
        };
        let mut buttons: Vec<AnyElement> = vec![];
        if !trunk {
            if f.state == FeatureState::Open {
                // GitHub 連携の「PR の作成」を入れた Project なら PR を作る欄を開く（入れていなければ案内だけ）
                buttons.push(op("pr", "PR を作成", theme::accent(), FeatureOp::Pr));
            }
            // 自動で確定できなかった（後継が決まらない）ときだけ出す
            if hint {
                buttons.push(
                    button(
                        &key("merged"),
                        "マージを確定…",
                        theme::warn(),
                        cx.listener(move |this, _, _, cx| {
                            this.ask_feature(
                                Some(FeatureAsk::Merged {
                                    id,
                                    successor: None,
                                    force: false,
                                }),
                                cx,
                            )
                        }),
                    )
                    .into_any_element(),
                );
            }
            // 分岐元が進んでいるときだけ（マージの後の載せ替えは自動）
            if f.state == FeatureState::Open
                && (self.features_behind.contains(&id) || f.conflict.is_some())
            {
                let parent = f
                    .parent_id
                    .and_then(|pid| feats.iter().find(|x| x.id == pid))
                    .map(|x| x.name.clone())
                    .unwrap_or_else(|| "分岐元".into());
                buttons.push(op(
                    "restack",
                    &format!("{parent} の最新を取り込む"),
                    theme::dim(),
                    FeatureOp::Restack,
                ));
            }
            if f.state == FeatureState::Open {
                buttons.push(
                    button(
                        &key("abandon"),
                        "削除（アーカイブ）…",
                        theme::danger(),
                        cx.listener(move |this, _, _, cx| {
                            this.ask_feature(Some(FeatureAsk::Abandon(id)), cx)
                        }),
                    )
                    .into_any_element(),
                );
            }
        }
        if !trunk && !f.state.is_finished() {
            buttons.push(
                button(
                    &key("reparent"),
                    "ベースブランチを変更…",
                    theme::dim(),
                    cx.listener(move |this, _, _, cx| {
                        this.ask_feature(Some(FeatureAsk::Reparent { id, parent: None }), cx)
                    }),
                )
                .into_any_element(),
            );
        }
        // 先頭のコミットを読むだけで Explorer で開く（ブランチが git に無ければ、押したときにわけを出す）
        buttons.push(
            button(
                &key("explorer"),
                "Explorer",
                theme::dim(),
                cx.listener(move |this, _, _, cx| this.open_branch_explorer(id, cx)),
            )
            .into_any_element(),
        );
        if stale {
            buttons.push(
                button(
                    &key("forget"),
                    "登録を解除…",
                    theme::warn(),
                    cx.listener(move |this, _, _, cx| {
                        this.ask_feature(Some(FeatureAsk::Forget(id)), cx)
                    }),
                )
                .into_any_element(),
            );
        }
        row = row.children(buttons);
        let mut block = div()
            .flex()
            .flex_col()
            .gap_1()
            .pl(px(depth as f32 * 24.))
            .child(row);
        if let Some(c) = &f.conflict {
            block = block.child(div().pl_3().text_xs().text_color(theme::danger()).child(
                self.notice(
                    &format!("feature-conflict-{id}"),
                    &format!("リベースで衝突しました: {c}（ccc2 が解消の Epic を自動作成します）"),
                    cx,
                ),
            ));
        }
        if let Some(pr) = self.pr_section(f, cx) {
            block = block.child(pr);
        }
        if let Some(confirm) = self.feature_confirm.as_ref().filter(|c| c.ask.id() == id) {
            block = block.child(self.feature_confirm_view(p, feats, f, confirm, cx));
        }
        if !shown.is_empty() {
            let mut list = div().flex().flex_col().gap_1().pl_4();
            for c in shown {
                list = list.child(self.change_row(c, &format!("f{id}"), false, cx));
            }
            block = block.child(list);
        }
        block.into_any_element()
    }

    /// 「使わない（取り下げ）…」「マージを確定…」の確かめの欄。
    fn feature_confirm_view(
        &self,
        p: &Project,
        feats: &[&Feature],
        f: &Feature,
        confirm: &FeatureConfirm,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = f.id;
        let mut panel = div()
            .flex()
            .flex_col()
            .gap_2()
            .ml_4()
            .p_3()
            .rounded_lg()
            .border_1();
        let error = confirm.error.clone();
        match &confirm.ask {
            FeatureAsk::Abandon(_) => {
                panel = panel
                    .border_color(theme::danger())
                    .child(div().font_weight(FontWeight::SEMIBOLD).child(format!(
                        "{} を削除します。よろしいですか？",
                        f.name
                    )))
                    .child(div().text_xs().text_color(theme::dim()).child(
                        "※ git ブランチ自体は消えず、canceled/<元の名前> にリネームされます（同じ名前があれば末尾に番号を付けます）。当たっている終わっていない Epic か、未完了の Change があると削除できません（先にベースブランチを変更するか、中止・取り下げしてください）。",
                    ));
            }
            FeatureAsk::Forget(_) => {
                panel = panel
                    .border_color(theme::warn())
                    .child(div().font_weight(FontWeight::SEMIBOLD).child(format!(
                        "{} の登録を解除します。よろしいですか？",
                        f.name
                    )))
                    .child(help_text(
                        "git に無いブランチの記録だけを解除できます（git のブランチは触りません）。子のフィーチャーブランチのベースブランチは default ブランチに変更します。当たっている Epic・未完了の Change があると解除できません。ほかのアカウントの ccc2 にも、共有の印を通して伝わります。",
                    ));
            }
            FeatureAsk::Reparent { parent: chosen, .. } => {
                let cur = f
                    .parent_id
                    .and_then(|pid| feats.iter().find(|x| x.id == pid))
                    .map_or("（分からない）".to_string(), |x| x.name.clone());
                // 選べるもの: 終わっていない、自分と子孫でないブランチ（今の default を先に。古い default の登録は除く）
                let below = |x: &Feature| {
                    let mut cur = x.parent_id;
                    let mut n = 0;
                    while let Some(pid) = cur {
                        if pid == id {
                            return true;
                        }
                        n += 1;
                        if n > 64 {
                            break;
                        }
                        cur = feats.iter().find(|y| y.id == pid).and_then(|y| y.parent_id);
                    }
                    false
                };
                let mut cands: Vec<&Feature> = feats
                    .iter()
                    .copied()
                    .filter(|x| {
                        x.id != id
                            && !x.state.is_finished()
                            && !below(x)
                            && (!x.is_trunk() || p.trunk.as_deref() == Some(x.name.as_str()))
                    })
                    .collect();
                cands.sort_by_key(|x| !x.is_trunk());
                let mut pick = div().flex().flex_wrap().items_center().gap_2().child(
                    div()
                        .text_xs()
                        .text_color(theme::dim())
                        .child("新しい分岐元"),
                );
                for (i, c) in cands.iter().enumerate() {
                    let on = chosen.as_deref() == Some(c.name.as_str());
                    let name = c.name.clone();
                    pick = pick.child(button(
                        &format!("reparent-{id}-{i}"),
                        &format!("{}{}", if on { "● " } else { "○ " }, c.name),
                        if on { theme::ok() } else { theme::dim() },
                        cx.listener(move |this, _, _, cx| {
                            this.set_reparent_choice(name.clone(), cx)
                        }),
                    ));
                }
                panel = panel
                    .border_color(theme::accent())
                    .child(div().font_weight(FontWeight::SEMIBOLD).child(format!(
                        "{} のベースブランチ（分岐元）を変更します（今は {cur}）",
                        f.name
                    )))
                    .child(help_text(
                        "記録の分岐元と分岐の時点（新しい分岐元との merge-base）だけを変えます。ブランチの中身は変えません（リベースしたいときは、変更した後に「最新を取り込む」）。ほかのアカウントの ccc2 にも、共有の印を通して伝わります。",
                    ))
                    .child(pick);
            }
            FeatureAsk::Merged {
                successor, force, ..
            } => {
                let parent = f
                    .parent_id
                    .and_then(|pid| feats.iter().find(|x| x.id == pid))
                    .map_or("（分からない）".to_string(), |x| x.name.clone());
                let kids: Vec<&Feature> = feats
                    .iter()
                    .copied()
                    .filter(|x| x.parent_id == Some(id) && !x.state.is_finished())
                    .collect();
                let epics: Vec<String> = self
                    .epics
                    .iter()
                    .filter(|e| f.targeted_by_epic(e))
                    .map(|e| format!("Epic #{}", e.id))
                    .collect();
                let changes: Vec<String> = self
                    .stacks
                    .iter()
                    .flat_map(|rs| rs.changes.iter())
                    .filter(|c| f.targeted_by_change(c, &self.epics))
                    .map(|c| format!("Change #{}", c.id))
                    .collect();
                let leftovers: Vec<String> = epics.into_iter().chain(changes).collect();
                let auto = (kids.len() == 1).then(|| kids[0].name.clone());
                let chosen = successor.clone().or(auto.clone());
                // 後継に選べるもの: 子を先に、ほかの終わっていないブランチ（幹は直接のマージを許すときだけ）
                let mut cands: Vec<&Feature> = kids.clone();
                cands.extend(feats.iter().copied().filter(|x| {
                    x.id != id
                        && !x.state.is_finished()
                        && !kids.iter().any(|k| k.id == x.id)
                        && (!x.is_trunk() || p.trunk_merge)
                }));
                let force = *force;
                let mut pick = div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme::dim())
                            .child("後継のブランチ"),
                    )
                    .child(button(
                        &format!("merged-succ-auto-{id}"),
                        &format!(
                            "{}自動（子が 1 つならその子{}）",
                            if successor.is_none() { "● " } else { "○ " },
                            auto.as_ref().map_or(String::new(), |a| format!(": {a}"))
                        ),
                        if successor.is_none() {
                            theme::ok()
                        } else {
                            theme::dim()
                        },
                        cx.listener(move |this, _, _, cx| this.set_merge_successor(None, cx)),
                    ));
                for (i, c) in cands.iter().enumerate() {
                    let on = successor.as_deref() == Some(c.name.as_str());
                    let name = c.name.clone();
                    pick = pick.child(button(
                        &format!("merged-succ-{id}-{i}"),
                        &format!("{}{}", if on { "● " } else { "○ " }, c.name),
                        if on { theme::ok() } else { theme::dim() },
                        cx.listener(move |this, _, _, cx| {
                            this.set_merge_successor(Some(name.clone()), cx)
                        }),
                    ));
                }
                panel = panel
                    .border_color(theme::warn())
                    .child(div().font_weight(FontWeight::SEMIBOLD).child(format!(
                        "{} の PR がマージされたことを確かめます",
                        f.name
                    )))
                    .child(help_text(&format!(
                        "分岐元 {parent}。手元の {parent} にマージの内容が入っているかを見てからマージ済みにします（このパネルでは ccc2 は fetch しません。古ければ先に git pull してください。GitHub 連携を ON にした Project では、ccc2 がマージに気づくと自分で分岐元を取ってきて確定します）。ブランチは削除しません。"
                    )))
                    .child(self.plain_row(
                        "リベース対象の子ブランチ",
                        if kids.is_empty() {
                            "無し".to_string()
                        } else {
                            kids.iter().map(|k| k.name.clone()).collect::<Vec<_>>().join("・")
                        },
                    ))
                    .child(self.plain_row(
                        "ベースブランチを変更するもの",
                        if leftovers.is_empty() {
                            "無し".to_string()
                        } else {
                            leftovers.join("・")
                        },
                    ))
                    .child(self.plain_row(
                        "新しいベースブランチ",
                        match (&chosen, leftovers.is_empty()) {
                            (Some(s), _) => s.clone(),
                            (None, true) => "（ベースブランチを変更するものが無いので要りません）".into(),
                            (None, false) => "決まっていません。後継のブランチを選んでください".into(),
                        },
                    ))
                    .child(pick)
                    .child(div().flex().child(button(
                        &format!("merged-force-{id}"),
                        &format!(
                            "{} 手元の {parent} にまだ入っていなくてもマージ済みにする（子はリベースしない）",
                            if force { "☑" } else { "☐" }
                        ),
                        if force { theme::warn() } else { theme::dim() },
                        cx.listener(|this, _, _, cx| this.toggle_merge_force(cx)),
                    )));
            }
        }
        if let Some(e) = error {
            panel = panel.child(
                div()
                    .p_2()
                    .rounded_md()
                    .border_1()
                    .border_color(theme::danger())
                    .text_xs()
                    .text_color(theme::danger())
                    .child(self.notice(&format!("feature-confirm-error-{id}"), &e, cx)),
            );
        }
        let (label, color) = match confirm.ask {
            FeatureAsk::Abandon(_) => ("削除する", theme::danger()),
            FeatureAsk::Forget(_) => ("登録を解除", theme::warn()),
            FeatureAsk::Reparent { .. } => ("ベースブランチを変更", theme::accent()),
            FeatureAsk::Merged { .. } => ("マージ済みにする", theme::ok()),
        };
        panel
            .child(
                div()
                    .flex()
                    .gap_2()
                    .child(button(
                        &format!("feature-confirm-{id}"),
                        label,
                        color,
                        cx.listener(|this, _, _, cx| this.confirm_feature(cx)),
                    ))
                    .child(button(
                        &format!("feature-confirm-cancel-{id}"),
                        "キャンセル",
                        theme::dim(),
                        cx.listener(|this, _, _, cx| this.ask_feature(None, cx)),
                    )),
            )
            .into_any_element()
    }

    /// 確かめの欄の 1 行（左に項目名、右に値）。
    fn plain_row(&self, label: &str, value: String) -> AnyElement {
        div()
            .flex()
            .gap_2()
            .text_xs()
            .child(
                div()
                    .w(px(90.))
                    .flex_shrink_0()
                    .text_color(theme::dim())
                    .child(label.to_string()),
            )
            .child(div().flex_1().min_w_0().child(value))
            .into_any_element()
    }

    /// 「フィーチャーブランチを作る…」の欄（名前・分岐元・既定の当て先にするか）。保存・やめるは下に置く。
    fn feature_form_view(
        &self,
        p: &Project,
        feats: &[&Feature],
        form: &FeatureForm,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let trunk_name = feats
            .iter()
            .find(|f| f.is_trunk())
            .map(|f| f.name.clone())
            .or_else(|| p.trunk.clone())
            .unwrap_or_else(|| "（ccc2 が決めます）".into());
        let mut parents = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .child(
                div()
                    .w(px(90.))
                    .flex_shrink_0()
                    .text_color(theme::dim())
                    .child("分岐元"),
            )
            .child(button(
                "feature-parent-trunk",
                &format!(
                    "{}default {trunk_name}",
                    if form.parent.is_none() {
                        "● "
                    } else {
                        "○ "
                    }
                ),
                if form.parent.is_none() {
                    theme::ok()
                } else {
                    theme::dim()
                },
                cx.listener(|this, _, _, cx| this.set_feature_parent(None, cx)),
            ));
        for f in feats
            .iter()
            .filter(|f| !f.is_trunk() && !f.state.is_finished())
        {
            let fid = f.id;
            let on = form.parent == Some(fid);
            parents = parents.child(button(
                &format!("feature-parent-{fid}"),
                &format!(
                    "{}{}（{}）",
                    if on { "● " } else { "○ " },
                    f.name,
                    f.state.label()
                ),
                if on { theme::ok() } else { theme::dim() },
                cx.listener(move |this, _, _, cx| this.set_feature_parent(Some(fid), cx)),
            ));
        }
        div()
            .flex()
            .flex_col()
            .gap_2()
            .p_3()
            .rounded_lg()
            .border_1()
            .border_color(theme::accent())
            .child(section_title(&format!(
                "Project {} にフィーチャーブランチを作る",
                p.name
            )))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .w(px(90.))
                            .flex_shrink_0()
                            .text_color(theme::dim())
                            .child("名前"),
                    )
                    .child(div().flex_1().flex().child(self.feature_name.clone())),
            )
            .child(parents)
            .child(help_text(
                "手元のリポジトリに、分岐元の今の先頭からブランチを作ります（push はしません）。同じ名前のブランチがすでにあれば、それを管理に追加します。レビュー待ちのブランチから分けると、その PR の中身の上に積めます（マージされた後にリベースします）。",
            ))
            .when_some(form.error.clone(), |d, e| {
                d.child(
                    div()
                        .text_xs()
                        .text_color(theme::danger())
                        .child(self.notice("feature-form-error", &e, cx)),
                )
            })
            .child(
                div()
                    .flex()
                    .gap_2()
                    .child(button(
                        "feature-create",
                        "作る",
                        theme::accent(),
                        cx.listener(|this, _, _, cx| this.create_feature_from_form(cx)),
                    ))
                    .child(button(
                        "feature-form-cancel",
                        "キャンセル",
                        theme::dim(),
                        cx.listener(|this, _, _, cx| this.open_feature_form(None, cx)),
                    )),
            )
            .into_any_element()
    }

    /// Change の行。`key` は要素の id を分けるための頭（同じ Change が 2 つの Project の枠に出ることがある）。
    /// `with_base` なら当て先の名前も出す（ブランチの木の下でない一覧）。
    fn change_row(
        &self,
        c: &Change,
        key: &str,
        with_base: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = c.id;
        let selected = self.sel == Sel::Change(id);
        let held = c.state == ChangeState::Held;
        let row = div()
            .id(SharedString::from(format!("change-{key}-{id}")))
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .px_3()
            .py(px(4.))
            .rounded_md()
            .border_1()
            .border_color(if selected {
                theme::accent()
            } else {
                theme::border()
            })
            .bg(theme::card())
            .text_sm()
            .cursor_pointer()
            .hover(|d| d.bg(theme::card_hover()))
            .on_click(cx.listener(move |this, e: &gpui::ClickEvent, _, cx| {
                // なぞって文字を選んだときは、行を開かない
                if !this.press_taken(TextArea::Main, e.position()) {
                    this.select(Sel::Change(id), cx)
                }
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, e: &MouseDownEvent, _, cx| {
                    this.open_menu(Sel::Change(id), e.position, cx)
                }),
            )
            .child(
                div()
                    .text_color(theme::dim())
                    .child(self.main_text(format!("Change #{id}"), LINE)),
            )
            .child(chip(c.state.label(), change_color(c.state)))
            .child(
                div()
                    .flex_1()
                    .min_w(px(80.))
                    .truncate()
                    .child(self.main_text(&c.title, CELL)),
            )
            .when(with_base && !c.base_branch.is_empty(), |d| {
                d.child(
                    div()
                        .min_w_0()
                        .text_xs()
                        .text_color(theme::dim())
                        .child(self.main_text(format!("→ {}", c.base_branch), CELL)),
                )
            })
            .when_some(c.epic_id, |d, t| {
                d.child(
                    div()
                        .text_xs()
                        .text_color(theme::dim())
                        .child(self.main_text(format!("Epic #{t}"), CELL)),
                )
            })
            .when(c.conflict.is_some(), |d| {
                d.child(chip("衝突", theme::danger()))
            })
            .when(c.blocked.is_some(), |d| {
                d.child(chip("待っています", theme::warn()))
            })
            .when(held, |d| {
                d.child(button(
                    &format!("change-approve-{key}-{id}"),
                    "マージする",
                    theme::ok(),
                    cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.approve_held_change(id, cx)
                    }),
                ))
                .child(button(
                    &format!("change-drop-{key}-{id}"),
                    "取り下げる…",
                    theme::danger(),
                    cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.open_drop(id, cx)
                    }),
                ))
            });
        let mut col = div().flex().flex_col().gap_1().child(row);
        if let Some(why) = &c.blocked {
            col = col.child(
                div()
                    .pl_3()
                    .text_xs()
                    .text_color(theme::warn())
                    .child(self.notice(
                        &format!("change-blocked-{key}-{id}"),
                        &format!("マージを待っている理由: {why}"),
                        cx,
                    )),
            );
        }
        col.into_any_element()
    }

    // ---- 操作 ------------------------------------------------------------

    /// 「フィーチャーブランチを作る…」の欄を開く（None で閉じる）。
    pub(super) fn open_feature_form(&mut self, pid: Option<i64>, cx: &mut Context<Self>) {
        self.feature_form = pid.map(|project_id| FeatureForm {
            project_id,
            parent: None,
            error: None,
        });
        if pid.is_none() {
            self.feature_name.update(cx, |i, cx| i.clear(cx));
        }
        cx.notify();
    }

    pub(super) fn set_feature_parent(&mut self, parent: Option<i64>, cx: &mut Context<Self>) {
        if let Some(f) = self.feature_form.as_mut() {
            f.parent = parent;
        }
        cx.notify();
    }

    /// 欄に書いた名前・分岐元でフィーチャーブランチを作る（`features::create_feature`）。
    pub(super) fn create_feature_from_form(&mut self, cx: &mut Context<Self>) {
        let Some(form) = self.feature_form.as_ref() else {
            return;
        };
        let Some(p) = self.project(form.project_id).cloned() else {
            self.feature_form = None;
            cx.notify();
            return;
        };
        let parent = form
            .parent
            .and_then(|id| self.features.iter().find(|f| f.id == id))
            .map(|f| f.name.clone());
        let name = self.feature_name.read(cx).text();
        if name.trim().is_empty() {
            if let Some(f) = self.feature_form.as_mut() {
                f.error = Some("ブランチの名前を書いてください（例: feat/chat-ui）".into());
            }
            cx.notify();
            return;
        }
        match features::create_feature(&self.board, &p, &name, parent.as_deref()) {
            Ok((f, text)) => {
                self.tell_main(None, format!("feature:{}", f.id), &text);
                self.flash(text);
                self.feature_form = None;
                self.feature_name.update(cx, |i, cx| i.clear(cx));
            }
            Err(e) => {
                if let Some(f) = self.feature_form.as_mut() {
                    f.error = Some(e);
                }
            }
        }
        self.reload();
        cx.notify();
    }

    /// フィーチャーブランチへの、確かめずに行う操作（PR にする・分岐元の最新を取り込む）。
    pub(super) fn feature_op(&mut self, id: i64, op: FeatureOp, cx: &mut Context<Self>) {
        let Ok(f) = self.board.get_feature(id) else {
            self.flash(format!("ブランチ #{id} が見つかりません"));
            return;
        };
        let res = match op {
            FeatureOp::Pr => {
                self.open_pr_form(&f, cx);
                return;
            }
            FeatureOp::Restack => features::request_restack(&self.board, &f, "human"),
        };
        match res {
            Ok(text) => {
                self.tell_main(None, format!("feature:{id}"), &text);
                self.flash(text);
                let _ = self.tx.send(Cmd::RefreshStack);
            }
            Err(e) => self.flash(e),
        }
        self.reload();
        cx.notify();
    }

    /// 確かめの欄を開く（None で閉じる）。
    pub(super) fn ask_feature(&mut self, ask: Option<FeatureAsk>, cx: &mut Context<Self>) {
        self.feature_confirm = ask.map(|ask| FeatureConfirm { ask, error: None });
        cx.notify();
    }

    pub(super) fn set_merge_successor(&mut self, s: Option<String>, cx: &mut Context<Self>) {
        if let Some(FeatureConfirm {
            ask: FeatureAsk::Merged { successor, .. },
            error,
        }) = self.feature_confirm.as_mut()
        {
            *successor = s;
            *error = None;
        }
        cx.notify();
    }

    pub(super) fn set_reparent_choice(&mut self, name: String, cx: &mut Context<Self>) {
        if let Some(FeatureConfirm {
            ask: FeatureAsk::Reparent { parent, .. },
            error,
        }) = self.feature_confirm.as_mut()
        {
            *parent = Some(name);
            *error = None;
        }
        cx.notify();
    }

    pub(super) fn toggle_merge_force(&mut self, cx: &mut Context<Self>) {
        if let Some(FeatureConfirm {
            ask: FeatureAsk::Merged { force, .. },
            error,
        }) = self.feature_confirm.as_mut()
        {
            *force = !*force;
            *error = None;
        }
        cx.notify();
    }

    /// 確かめた操作を行う。断られたら、その文を確かめの欄に出す。
    pub(super) fn confirm_feature(&mut self, cx: &mut Context<Self>) {
        let Some(confirm) = self.feature_confirm.clone() else {
            return;
        };
        let id = confirm.ask.id();
        let found = self.board.get_feature(id).ok().and_then(|f| {
            let p = f.project_id.and_then(|pid| self.project(pid)).cloned()?;
            Some((f, p))
        });
        let Some((f, p)) = found else {
            self.feature_confirm = None;
            self.flash(format!("ブランチ #{id} が見つかりません"));
            cx.notify();
            return;
        };
        let res = match &confirm.ask {
            FeatureAsk::Abandon(_) => features::abandon(&self.board, &f).inspect(|text| {
                self.tell_main(None, format!("feature:{id}"), text);
            }),
            FeatureAsk::Forget(_) => features::forget(&self.board, &p, &f).inspect(|text| {
                self.tell_main(None, format!("feature:{id}"), text);
            }),
            FeatureAsk::Reparent { parent: None, .. } => {
                Err("新しい分岐元を選んでください".to_string())
            }
            FeatureAsk::Reparent {
                parent: Some(to), ..
            } => features::reparent(&self.board, &p, &f, to).inspect(|text| {
                self.tell_main(None, format!("feature:{id}"), text);
            }),
            // confirm_merged は中でやり取りに記録して Main session に知らせる（重ねて書かない）
            FeatureAsk::Merged {
                successor, force, ..
            } => {
                features::confirm_merged(&self.board, &p, &f, successor.as_deref(), *force, "human")
                    .inspect(|_| {
                        let _ = self.tx.send(Cmd::RefreshStack);
                    })
            }
        };
        match res {
            Ok(text) => {
                self.flash(text);
                self.feature_confirm = None;
            }
            Err(e) => {
                if let Some(c) = self.feature_confirm.as_mut() {
                    c.error = Some(e);
                }
            }
        }
        self.reload();
        cx.notify();
    }

    /// マージの確認待ちの Change を「マージする」（人間の判断。`approve_change` が Main session に知らせる）。
    pub(super) fn approve_held_change(&mut self, id: i64, cx: &mut Context<Self>) {
        match self.board.approve_change(id, "human") {
            Ok(c) => self.flash(format!(
                "Change #{id} をマージ待ちにしました（ccc2 が {} へ自動でマージします）",
                c.base_branch
            )),
            Err(e) => self.flash(format!("マージできません: {e}")),
        }
        self.reload();
        cx.notify();
    }

    /// Change を選び、詳細の取り下げの欄を開く。
    pub(super) fn open_drop(&mut self, id: i64, cx: &mut Context<Self>) {
        self.select(Sel::Change(id), cx);
        self.drop_form = Some((id, None));
        cx.notify();
    }

    /// 名前からブランチを探す（同じ名前があれば終わっていないものを先に）。
    pub(super) fn feature_named(&self, name: &str) -> Option<&Feature> {
        let name = name.trim();
        self.features
            .iter()
            .filter(|f| f.name == name)
            .min_by_key(|f| f.state.is_finished())
    }

    /// Epic の「閉じたら確かめてからマージする」（hold）を切り替える（人間が決めるもの）。
    pub(super) fn toggle_epic_hold(&mut self, id: i64, cx: &mut Context<Self>) {
        let Some(hold) = self.epic(id).map(|e| !e.hold) else {
            return;
        };
        match self.board.set_epic_hold(id, hold) {
            Ok(()) => {
                let text = if hold {
                    format!("Epic #{id} は、閉じても自動でマージせず、マージの確認待ちにします")
                } else {
                    format!(
                        "Epic #{id} は、閉じたら自動でマージします（自動マージを ON にしました）"
                    )
                };
                self.tell_main(Some(id), format!("epic:{id}"), &text);
                self.flash(text);
            }
            Err(e) => self.flash(format!("Epic #{id} の自動マージを切り替えられません: {e}")),
        }
        self.reload();
        cx.notify();
    }

    /// このアカウントが workspace を使う設定か（Epic の「workspace を使う」の切り替えを出すか）。
    pub(super) fn account_has_workspace(&self) -> bool {
        self.account.workspace.as_ref().is_some_and(|w| w.enabled)
    }

    /// Epic の「アカウントの workspace を使う」を切り替える（人間が決めるもの。次に Epic Agent を起動するときから効く）。
    pub(super) fn toggle_epic_workspace(&mut self, id: i64, cx: &mut Context<Self>) {
        let Some(on) = self.epic(id).map(|e| !e.workspace) else {
            return;
        };
        match self.board.set_epic_workspace(id, on) {
            Ok(()) => {
                let text = if on {
                    format!(
                        "Epic #{id} は、アカウントの workspace を使います（次に Epic Agent を起動するときから）"
                    )
                } else {
                    format!(
                        "Epic #{id} は、アカウントの workspace を使いません（次に Epic Agent を起動するときから）"
                    )
                };
                self.tell_main(Some(id), format!("epic:{id}"), &text);
                self.flash(text);
            }
            Err(e) => self.flash(format!(
                "Epic #{id} の workspace の設定を切り替えられません: {e}"
            )),
        }
        self.reload();
        cx.notify();
    }

    /// 人間の操作を、Main session に知らせる記録として残す。
    pub(super) fn tell_main(&self, epic: Option<i64>, reference: String, text: &str) {
        let _ = self.board.add_message(
            &human_msg(epic, MessageKind::Judgment, format!("（画面で）{text}"))
                .reference(reference)
                .notify(true),
        );
    }

    // ---- 右側 ------------------------------------------------------------

    pub(super) fn change_detail(&self, c: &Change, cx: &mut Context<Self>) -> AnyElement {
        let stat = self.diff_stats.get(&c.id).cloned().unwrap_or_default();
        let repo = c.repo.clone();
        let epic = c.epic_id;
        let id = c.id;
        // 取り下げられるのは片付いていない（マージ待ち・マージの確認待ちの）Change だけ
        let droppable = c.state.is_open();
        let held = c.state == ChangeState::Held;
        let form = self
            .drop_form
            .as_ref()
            .filter(|(open, _)| *open == id && droppable)
            .map(|(_, r)| r.clone());
        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .flex()
                    .items_center()
                    .flex_wrap()
                    .gap_2()
                    .child(
                        div()
                            .text_color(theme::dim())
                            .child(self.sel_text(format!("Change #{}", c.id))),
                    )
                    .child(chip(c.state.label(), change_color(c.state)))
                    .child(div().flex_1())
                    .when(held, |d| {
                        d.child(button(
                            "approve-change",
                            "マージする",
                            theme::ok(),
                            cx.listener(move |this, _, _, cx| this.approve_held_change(id, cx)),
                        ))
                    })
                    .when(droppable, |d| {
                        d.child(button(
                            "drop-change",
                            if form.is_some() {
                                "取り下げをキャンセル"
                            } else {
                                "取り下げる…"
                            },
                            theme::danger(),
                            cx.listener(move |this, _, _, cx| this.toggle_drop_form(id, cx)),
                        ))
                    })
                    .child(button(
                        "explorer",
                        "Explorer",
                        theme::dim(),
                        cx.listener(move |this, _, _, cx| this.open_explorer(repo.clone(), cx)),
                    ))
                    .when_some(epic, |d, t| {
                        d.child(button(
                            "goto-epic",
                            &format!("Epic #{t}"),
                            theme::accent(),
                            cx.listener(move |this, _, _, cx| this.select(Sel::Epic(t), cx)),
                        ))
                    }),
            )
            .child(
                div()
                    .text_size(px(16.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(self.sel_text(&c.title)),
            )
            .child(self.meta_row("リポジトリ", short_path(&c.repo)))
            .child(self.meta_row("ブランチ", c.branch.clone()))
            .child(self.meta_row(
                "対象ブランチ",
                if c.base_branch.is_empty() {
                    "（分からない）".to_string()
                } else {
                    format!("{}（マージする先）", c.base_branch)
                },
            ))
            .child(self.meta_row(
                "範囲",
                format!(
                    "{}..{}",
                    &c.base_rev[..c.base_rev.len().min(8)],
                    &c.head_rev[..c.head_rev.len().min(8)]
                ),
            ))
            .when(c.attempts > 0, |d| {
                d.child(self.meta_row("解消の失敗", format!("{} 回", c.attempts)))
            })
            .when(held, |d| {
                d.child(
                    div()
                        .text_xs()
                        .text_color(theme::dim())
                        .child(self.sel_text("自動マージ OFF（hold）の Epic の成果です。「マージする」で対象ブランチへ自動でマージし、「取り下げる…」でマージせずに取り下げます。")),
                )
            })
            .when_some(c.blocked.clone(), |d, why| {
                d.child(
                    div()
                        .p_3()
                        .rounded_lg()
                        .border_1()
                        .border_color(theme::warn())
                        .child(self.sel_text(format!("マージを待っています: {why}"))),
                )
            })
            .when_some(c.conflict.clone(), |d, f| {
                d.child(
                    div()
                        .p_3()
                        .rounded_lg()
                        .border_1()
                        .border_color(theme::danger())
                        .child(self.sel_text(format!("対象ブランチと衝突しています: {f}（ccc2 が解消の Epic を自動作成します。自動作成しなかったときは、Main session に頼むとやり直せます）"))),
                )
            })
            .when(c.state == ChangeState::Dropped, |d| {
                d.child(
                    div()
                        .text_xs()
                        .text_color(theme::dim())
                        .child(self.sel_text("取り下げた Change です。対象ブランチにはマージせず、ブランチは残してあります（理由はやり取りの記録にあります）。")),
                )
            })
            .when_some(form, |d, reason| {
                d.child(self.drop_section(id, reason, cx))
            })
            .child(self.sel_title("変更の量"))
            .child(screen_box(&stat, 30))
            .child(self.sel_title("質問と回答"))
            .child(self.timeline())
            .into_any_element()
    }

    /// 取り下げの欄。理由を書いたら、確認してから取り下げる。
    fn drop_section(&self, id: i64, reason: Option<String>, cx: &mut Context<Self>) -> AnyElement {
        let mut d = div()
            .flex()
            .flex_col()
            .gap_2()
            .p_3()
            .rounded_lg()
            .border_1()
            .border_color(theme::danger())
            .child(self.sel_title("取り下げる"))
            .child(
                div()
                    .text_xs()
                    .text_color(theme::dim())
                    .child(self.sel_text(
                    "取り下げた Change は対象ブランチにマージしません。ブランチは削除しません。",
                )),
            );
        match reason {
            None => {
                d = d
                    .child(div().flex().child(self.drop_input.clone()))
                    .child(div().flex().child(button(
                        "drop-next",
                        "確認へ",
                        theme::danger(),
                        cx.listener(move |this, _, _, cx| {
                            let r = this.drop_input.read(cx).text();
                            this.ask_drop(id, r, cx)
                        }),
                    )));
            }
            Some(r) => {
                d = d
                    .child(div().font_weight(FontWeight::SEMIBOLD).child(
                        self.sel_text(format!("Change #{id} を取り下げます。よろしいですか？")),
                    ))
                    .child(self.meta_row("理由", r))
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .child(button(
                                "drop-confirm",
                                "取り下げる",
                                theme::danger(),
                                cx.listener(|this, _, _, cx| this.confirm_drop(cx)),
                            ))
                            .child(button(
                                "drop-back",
                                "理由を書き直す",
                                theme::dim(),
                                cx.listener(move |this, _, _, cx| {
                                    this.drop_form = Some((id, None));
                                    cx.notify();
                                }),
                            )),
                    );
            }
        }
        d.into_any_element()
    }
}

fn change_color(s: ChangeState) -> Rgba {
    match s {
        ChangeState::Stacked => theme::accent(),
        ChangeState::Held => theme::warn(),
        ChangeState::Merged => theme::ok(),
        ChangeState::Dropped => theme::dim(),
    }
}

/// ブランチの状態の色（作業中は青・レビュー待ちは黄・マージ済みと取り下げは灰・載せ替えの衝突は赤）。
/// 分岐元が分岐の時点より進んでいる（作業中・レビュー待ちの）フィーチャーブランチ。
/// GitHub から取ってきた base より遅れている（`base_sync` の状態）ものも含める。
pub(super) fn features_behind(board: &Board, feats: &[Feature]) -> std::collections::HashSet<i64> {
    let mut out = std::collections::HashSet::new();
    for f in feats
        .iter()
        .filter(|f| !f.is_trunk() && !f.state.is_finished())
    {
        if ccc2_mcp::base_sync::load(board, f.id).is_some_and(|s| s.behind > 0) {
            out.insert(f.id);
        }
    }
    for f in feats
        .iter()
        .filter(|f| !f.is_trunk() && !f.state.is_finished())
    {
        let (Some(pid), Some(fork)) = (f.parent_id, f.fork_rev.as_deref()) else {
            continue;
        };
        let Some(parent) = feats.iter().find(|x| x.id == pid) else {
            continue;
        };
        let repo = ccc2_stack::Repo {
            root: std::path::PathBuf::from(&f.repo),
        };
        if repo
            .try_rev(&format!("refs/heads/{}", parent.name))
            .is_some_and(|h| h != fork)
        {
            out.insert(f.id);
        }
    }
    out
}

pub(super) fn feature_color(f: &Feature) -> Rgba {
    if f.conflict.is_some() {
        return theme::danger();
    }
    match f.state {
        FeatureState::Open => theme::accent(),
        FeatureState::InReview => theme::warn(),
        FeatureState::Merged | FeatureState::Abandoned => theme::dim(),
    }
}

/// Change のリポジトリを Project でまとめる。返すのは（Project の id の並び, そのまとまりに入る stacks の添字）。
///
/// - リポジトリの Project は、その Change を作った Epic の Project で決める（複数あればすべて。名前の順）
/// - Change から Project が分からないときは、Project のディレクトリがリポジトリと同じものを使う
/// - どちらでも決まらないリポジトリは、最後の「Project なし」（空の並び）にまとめる
/// - まとまりの順は Project の名前の順
pub(super) fn stack_groups(
    stacks: &[RepoStack],
    epics: &[Epic],
    projects: &[Project],
) -> Vec<(Vec<i64>, Vec<usize>)> {
    let name = |id: i64| {
        projects
            .iter()
            .find(|p| p.id == id)
            .map(|p| p.name.clone())
            .unwrap_or_default()
    };
    let trim = |s: &str| s.trim_end_matches('/').to_string();
    let mut groups: Vec<(Vec<i64>, Vec<usize>)> = vec![];
    for (i, rs) in stacks.iter().enumerate() {
        let mut ids: Vec<i64> = rs
            .changes
            .iter()
            .filter_map(|c| c.epic_id)
            .filter_map(|e| epics.iter().find(|t| t.id == e))
            .filter_map(|t| t.project_id)
            .filter(|id| projects.iter().any(|p| p.id == *id))
            .collect();
        if ids.is_empty() {
            ids = projects
                .iter()
                .filter(|p| !p.is_remote() && trim(&p.dir) == trim(&rs.repo))
                .map(|p| p.id)
                .collect();
        }
        ids.sort_by_key(|id| (name(*id), *id));
        ids.dedup();
        match groups.iter_mut().find(|g| g.0 == ids) {
            Some(g) => g.1.push(i),
            None => groups.push((ids, vec![i])),
        }
    }
    groups.sort_by_key(|(ids, _)| {
        (
            ids.is_empty(),
            ids.iter().map(|id| name(*id)).collect::<Vec<_>>(),
        )
    });
    groups
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    pub(in super::super) fn project(id: i64, name: &str, dir: &str) -> Project {
        Project {
            id,
            name: name.into(),
            host: None,
            dir: dir.into(),
            color: 0,
            created_at: 0,
            updated_at: 0,
            shared: vec![],
            copied: vec![],
            cleanup: vec![],
            instructions: String::new(),
            auto_cleanup_off: false,
            keepalive_off: false,
            notify_title_off: false,
            created_by: "human".into(),
            trunk: Some("main".into()),
            trunk_merge: true,
            pr_merge_method: PrMergeMethod::Squash,
            merge_test: String::new(),
        }
    }

    fn change(id: i64, repo: &str, state: ChangeState) -> Change {
        Change {
            repo: repo.into(),
            ..stack_filter::tests::change(id, state)
        }
    }

    #[test]
    fn stacks_are_grouped_by_project_name() {
        let projects = vec![
            project(1, "zeta", "/z"),
            project(2, "alpha", "/a"),
            project(3, "beta", "/b/"),
        ];
        let b = Board::open_in_memory().unwrap();
        let epic = |id: i64, pid: i64| {
            let mut t = b.create_epic(&NewEpic::new("t", "g")).unwrap();
            t.id = id;
            t.project_id = Some(pid);
            t
        };
        let epics = vec![epic(10, 1), epic(11, 2), epic(12, 1)];
        let with = |repo: &str, eids: &[i64]| RepoStack {
            repo: repo.into(),
            bases: vec!["main".into()],
            changes: eids
                .iter()
                .map(|e| Change {
                    epic_id: Some(*e),
                    ..change(*e, repo, ChangeState::Stacked)
                })
                .collect(),
        };
        let stacks = vec![
            with("/z", &[10]),          // zeta
            with("/shared", &[10, 11]), // zeta と alpha が使う
            with("/other", &[]),        // どれにも当たらない
            with("/b", &[]),            // Change からは分からないが、ディレクトリが beta と同じ
            with("/z2", &[12]),         // zeta（2 つ目のリポジトリ）
        ];
        let g = stack_groups(&stacks, &epics, &projects);
        assert_eq!(
            g,
            vec![
                (vec![2, 1], vec![1]),
                (vec![3], vec![3]),
                (vec![1], vec![0, 4]),
                (vec![], vec![2]),
            ]
        );
    }

    #[test]
    fn feature_colors_follow_the_state() {
        use stack_filter::tests::feature;
        assert_eq!(
            feature_color(&feature(1, "a", FeatureState::Open)),
            theme::accent()
        );
        assert_eq!(
            feature_color(&feature(2, "b", FeatureState::InReview)),
            theme::warn()
        );
        assert_eq!(
            feature_color(&feature(3, "c", FeatureState::Merged)),
            theme::dim()
        );
        assert_eq!(
            feature_color(&feature(4, "d", FeatureState::Abandoned)),
            theme::dim()
        );
        // 載せ替えの衝突は状態より先に赤
        let mut x = feature(5, "e", FeatureState::InReview);
        x.conflict = Some("a.rs".into());
        assert_eq!(feature_color(&x), theme::danger());
    }

    #[test]
    fn feature_ops_parse() {
        assert_eq!(FeatureOp::parse("pr"), Some(FeatureOp::Pr));
        assert_eq!(
            FeatureOp::parse("review"),
            None,
            "凍結を手で切り替える入口は無い"
        );
        assert_eq!(FeatureOp::parse("restack"), Some(FeatureOp::Restack));
        assert_eq!(FeatureOp::parse("x"), None);
        assert_eq!(
            FeatureAsk::Merged {
                id: 3,
                successor: None,
                force: false
            }
            .id(),
            3
        );
    }
}

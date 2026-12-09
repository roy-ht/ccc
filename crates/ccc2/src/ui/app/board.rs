//! Task Board のボード（Project ごとに、状態の見出しで分けた 1 行 1 Epic のリスト）・
//! サマリー（Project ごとの Epic を最大 5 件）・履歴。

use super::text_select::{CELL, LINE, TextArea};
use super::*;

impl BoardApp {
    pub(super) fn board_view(&self, cx: &mut Context<Self>) -> impl IntoElement {
        // 状態のまとまり 1 つ: 見出し（色の印・名前・まとまり全体の件数）と、その下に 1 行 1 Epic の行
        let section = |title: &str,
                       color: Rgba,
                       epics: Vec<&Epic>,
                       count: usize,
                       id: &str,
                       cx: &mut Context<Self>| {
            let rows: Vec<AnyElement> = epics
                .into_iter()
                .map(|t| self.epic_row(t, cx).into_any_element())
                .collect();
            div()
                .id(SharedString::from(format!("section-{id}")))
                .flex()
                .flex_col()
                .gap(px(2.))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .px_2()
                        .pb_1()
                        .mb_1()
                        .border_b_1()
                        .border_color(theme::border())
                        .whitespace_nowrap()
                        .child(div().w(px(8.)).h(px(8.)).rounded_full().bg(color))
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_sm()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(color)
                                .child(title.to_string()),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme::dim())
                                .child(count.to_string()),
                        ),
                )
                .children(rows)
        };
        // 誰かの判断を待っているもの（要判断・完了を報告して閉じられるのを待つ確認待ち・人間へのレビュー依頼）
        let needs_someone = |t: &Epic| {
            matches!(t.state, EpicState::NeedsDecision | EpicState::Reported)
                || (!t.state.is_finished() && self.open_review_count(t.id) > 0)
        };
        let scoped: Vec<&Epic> = self.epics.iter().filter(|t| self.in_scope(t)).collect();
        let empty = scoped.is_empty();
        // 人の手が要るものを上に置く。どのまとまりの中も番号の大きい順。終わったものも全部出し、20 件ずつページに分ける
        let groups = board_groups(&scoped, needs_someone);
        let total: usize = groups.iter().map(Vec::len).sum();
        let (page, pages) = page_range(total, self.board_page, BOARD_PAGE_SIZE);
        let (from, to) = (
            page * BOARD_PAGE_SIZE,
            ((page + 1) * BOARD_PAGE_SIZE).min(total),
        );
        let meta = [
            ("要対応", theme::warn(), "decide"),
            ("実行中", theme::accent(), "running"),
            ("待機", theme::dim(), "pending"),
            // 失敗・中止も入るので、成功の色（緑）にしない
            ("終了済み", theme::muted().into(), "finished"),
        ];
        let mut sections: Vec<AnyElement> = vec![];
        let mut at = 0;
        for (epics, (title, color, id)) in groups.into_iter().zip(meta) {
            let count = epics.len();
            let start = from.clamp(at, at + count) - at;
            let end = to.clamp(at, at + count) - at;
            at += count;
            if start < end {
                let shown = epics[start..end].to_vec();
                sections.push(section(title, color, shown, count, id, cx).into_any_element());
            }
        }
        div()
            .flex()
            .flex_col()
            .size_full()
            .children(self.scope_header(cx))
            .when(empty, |d| {
                d.child(
                    div()
                        .m_4()
                        .p_4()
                        .rounded_lg()
                        .border_1()
                        .border_color(theme::border())
                        .text_color(theme::dim())
                        .child(match self.scope.project_name(self) {
                            Some(n) => format!("{n} の Epic はまだありません。左の Main session に「{n} の〇〇を直して」のように話しかけると、Main session が Epic に分けて Epic Agent に任せ、ここに並びます。"),
                            None => "Epic はありません。".to_string(),
                        }),
                )
            })
            .child(
                self.selectable_frame(
                    TextArea::Main,
                    div()
                        .id("board-list")
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_h_0()
                        .p_2()
                        .gap_4()
                        .overflow_y_scroll(),
                    cx,
                )
                .children(sections),
            )
            .when(pages > 1, |d| {
                d.child(self.board_pager(page, pages, (from, to, total), cx))
            })
    }

    /// Project のページのページ送り（前へ・何件目か・次へ）。`range` は（最初の位置, 終わりの位置, 全体の件数）。
    fn board_pager(
        &self,
        page: usize,
        pages: usize,
        (from, to, total): (usize, usize, usize),
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let step = |id: &str, label: &str, to_page: Option<usize>, cx: &mut Context<Self>| {
            match to_page {
                Some(n) => button(
                    id,
                    label,
                    theme::accent(),
                    cx.listener(move |this, _, _, cx| {
                        this.board_page = n;
                        cx.notify();
                    }),
                )
                .into_any_element(),
                // 端のページでは押せない（薄く出すだけ）
                None => div()
                    .flex_shrink_0()
                    .px_2()
                    .py(px(3.))
                    .text_xs()
                    .text_color(theme::muted())
                    .child(label.to_string())
                    .into_any_element(),
            }
        };
        div()
            .flex()
            .items_center()
            .justify_center()
            .gap_3()
            .px_2()
            .py_2()
            .border_t_1()
            .border_color(theme::border())
            .child(step("board-page-prev", "‹ 前へ", page.checked_sub(1), cx))
            .child(div().text_xs().text_color(theme::dim()).child(format!(
                "{}–{to} 件目 / 全 {total} 件（{} / {pages} ページ）",
                from + 1,
                page + 1
            )))
            .child(step(
                "board-page-next",
                "次へ ›",
                (page + 1 < pages).then_some(page + 1),
                cx,
            ))
    }

    /// Epic 1 つを 1 行で表す（ボードとサマリーで使う）。
    /// 左端の展開アイコンを押すと、行の下に Epic の中の Task の一覧を開く・閉じる（アコーディオン）。
    /// 行のほかの部分の操作（クリックで詳細・右クリックでメニュー）は変わらない。
    pub(super) fn epic_row(&self, t: &Epic, cx: &mut Context<Self>) -> impl IntoElement {
        let id = t.id;
        let open = self.expanded.contains(&id);
        div()
            .flex()
            .flex_col()
            .gap(px(1.))
            .child(self.epic_line(t, open, cx))
            .when(open, |d| d.child(self.task_rows(t, cx)))
    }

    /// 展開した Epic の下に並べる Task の行。押すと右に Task の詳細を開く。
    fn task_rows(&self, e: &Epic, cx: &mut Context<Self>) -> AnyElement {
        let tasks = self.subtasks.get(&e.id).cloned().unwrap_or_default();
        let mut d = div()
            .id(("epic-tasks", e.id as u64))
            .flex()
            .flex_col()
            .gap(px(1.))
            // 展開アイコンの幅だけ字下げし、どの Epic の Task かを見て分かるようにする
            .ml(px(22.))
            .pl_2()
            .border_l_1()
            .border_color(theme::border());
        if tasks.is_empty() {
            return d
                .child(
                    div()
                        .px_2()
                        .py_1()
                        .text_xs()
                        .text_color(theme::dim())
                        .child("Task はまだありません（Epic Agent が作業を分けると並びます）"),
                )
                .into_any_element();
        }
        for t in tasks {
            let (e_id, n) = (t.epic_id, t.seq);
            let selected = self.sel == Sel::Task(e_id, n);
            let dropped = t.state == TaskState::Dropped;
            d = d.child(
                div()
                    .id(SharedString::from(format!("board-task-{e_id}-{n}")))
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_2()
                    .py(px(3.))
                    .rounded_md()
                    .border_1()
                    .border_color(if selected {
                        theme::accent().into()
                    } else {
                        gpui::transparent_black()
                    })
                    .when(selected, |d| d.bg(theme::card_selected()))
                    .hover(|d| d.bg(theme::card_hover()))
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .cursor_pointer()
                    .on_click(
                        cx.listener(move |this, _, _, cx| this.select(Sel::Task(e_id, n), cx)),
                    )
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                            this.open_menu(Sel::Task(e_id, n), ev.position, cx)
                        }),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .w(px(44.))
                            .text_xs()
                            .text_color(theme::dim())
                            .child(t.label()),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .w(px(56.))
                            .flex()
                            .child(chip(t.state.label(), task_color(t.state))),
                    )
                    .child(
                        // 欄が狭いときはタイトルも縮める（縮めないと担当が右へはみ出す）
                        div()
                            .flex_shrink(1.)
                            .max_w(px(320.))
                            .min_w(px(60.))
                            .truncate()
                            .text_sm()
                            .when(dropped, |d| d.text_color(theme::dim()))
                            .child(t.title.clone()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_xs()
                            .text_color(if t.state == TaskState::Waiting {
                                theme::warn()
                            } else {
                                theme::dim()
                            })
                            .child(if !t.wait_reason.is_empty() {
                                format!("待っているもの: {}", t.wait_reason)
                            } else if !t.goal.is_empty() {
                                format!("完了条件: {}", t.goal)
                            } else {
                                String::new()
                            }),
                    )
                    .when(!t.assignee.is_empty(), |d| {
                        d.child(
                            div()
                                .flex_shrink(1.)
                                .min_w(px(40.))
                                .max_w(px(140.))
                                .truncate()
                                .text_xs()
                                .text_color(theme::muted())
                                .child(t.assignee.clone()),
                        )
                    }),
            );
        }
        d.into_any_element()
    }

    /// Epic の行そのもの。左端に展開アイコン、続けて色の帯と状態の文字で状態を、
    /// 番号・タイトル・今していること・印・場所・更新を並べる。クリックで右に詳細を開き、右クリックでメニューを出す。
    fn epic_line(&self, t: &Epic, open: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let id = t.id;
        let selected = self.sel == Sel::Epic(id);
        let agent = self.agents.get(&t.agent_name());
        let held = self.held.contains_key(&t.agent_name());
        let activity = agent_activity(agent, t, held);
        // 裏の作業待ちは、入力待ちと見分けられるよう色を変える
        let activity_color = match agent {
            Some(a) if a.live && agent_state(a, held).0 == BG_WAIT => theme::teal(),
            _ => theme::dim(),
        };
        let open_q = self
            .thread_counts(id)
            .filter(|n| *n > 0)
            .map(|n| chip(&format!("質問 {n}"), theme::violet()).into_any_element());
        let reviews = self.open_review_count(id);
        div()
            .id(("epic", id as u64))
            .flex()
            .items_start()
            .gap_2()
            .pl_1()
            .pr_2()
            .py(px(4.))
            .rounded_md()
            .border_1()
            .border_color(if selected {
                theme::accent().into()
            } else {
                gpui::transparent_black()
            })
            .when(selected, |d| d.bg(theme::card_selected()))
            .hover(|d| d.bg(theme::card_hover()))
            .overflow_hidden()
            .cursor_pointer()
            // 見切れたタイトルも読めるよう、少し間を置いて全文を吹き出しで出す
            .tooltip(text_tip(t.display_title()))
            .on_click(cx.listener(move |this, e: &gpui::ClickEvent, _, cx| {
                // なぞって文字を選んだときは、詳細を開かない
                if !this.press_taken(TextArea::Main, e.position()) {
                    this.select(Sel::Epic(id), cx)
                }
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, e: &MouseDownEvent, _, cx| {
                    this.open_menu(Sel::Epic(id), e.position, cx)
                }),
            )
            // 展開アイコン: ここを押したときだけ Task の一覧を開く・閉じる（行の詳細は開かない）
            .child(
                div()
                    .id(("epic-expand", id as u64))
                    .flex_shrink_0()
                    .w(px(18.))
                    .h(px(18.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded_sm()
                    .text_xs()
                    .text_color(theme::dim())
                    .hover(|d| d.bg(theme::card_hover()).text_color(theme::text()))
                    .child(if open { "▾" } else { "▸" })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.toggle_expanded(id, cx)
                    })),
            )
            // 1 行目: 状態・番号・タイトル（幅をいちばん取る）・費用・更新の時刻。
            // 2 行目: 今していること・対象ブランチ・条件・Task などの印と場所（狭いときは右から切り詰める）
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .gap(px(2.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .h(px(20.))
                            .whitespace_nowrap()
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .w(px(3.))
                                    .h(px(18.))
                                    .rounded_sm()
                                    .bg(state_color(t.state)),
                            )
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .w(px(36.))
                                    .text_color(theme::dim())
                                    .text_xs()
                                    .child(self.main_text(format!("#{id}"), LINE)),
                            )
                            // 状態の文字の幅をそろえ、タイトルの書き出しを縦に並べる
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .w(px(64.))
                                    .flex()
                                    .child(chip(t.state.label(), state_color(t.state))),
                            )
                            // 手動の Epic（人間が作って Epic Agent と対話で進める）の印
                            .when(t.manual, |d| {
                                d.child(div().flex_shrink_0().child(chip("手動", theme::violet())))
                            })
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(80.))
                                    .truncate()
                                    .font_weight(FontWeight::MEDIUM)
                                    .when(t.title.trim().is_empty(), |d| d.text_color(theme::dim()))
                                    .child(self.main_text(t.display_title(), CELL)),
                            )
                            .children(self.usage.get(&id).filter(|u| u.cost_usd > 0.0).map(|u| {
                                div()
                                    .flex_shrink_0()
                                    .text_color(theme::muted())
                                    .text_xs()
                                    .child(format!("${:.2}", u.cost_usd))
                            }))
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .w(px(64.))
                                    .text_right()
                                    .text_color(theme::dim())
                                    .text_xs()
                                    .child(ago(t.updated_at)),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .pl(px(55.))
                            .min_w_0()
                            .whitespace_nowrap()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .when_some(activity, |d, a| {
                                        d.child(
                                            div()
                                                .flex_shrink_0()
                                                .max_w(px(260.))
                                                .truncate()
                                                .text_xs()
                                                .text_color(activity_color)
                                                .child(a),
                                        )
                                    })
                                    .when(reviews > 0, |d| {
                                        d.child(chip(&format!("レビュー {reviews}"), theme::warn()))
                                    })
                                    // 当て先（閉じたらマージするブランチ）と、確かめてからマージする印
                                    .when_some(t.known_base_branch(), |d, b| {
                                        d.child(self.main_chip(format!("→ {b}"), theme::dim()))
                                    })
                                    .when(t.hold, |d| {
                                        d.child(chip("自動マージ OFF", theme::warn()))
                                    })
                                    .when(t.priority != Priority::Normal, |d| {
                                        d.child(chip(
                                            &format!("優先 {}", t.priority.label()),
                                            if t.priority == Priority::High {
                                                theme::warn()
                                            } else {
                                                theme::dim()
                                            },
                                        ))
                                    })
                                    // 報告に残った人間が決めること（残っている間は閉じられない）
                                    .when(
                                        !t.state.is_finished() && self.open_decision_count(id) > 0,
                                        |d| {
                                            d.child(chip(
                                                &format!(
                                                    "決めること {}",
                                                    self.open_decision_count(id)
                                                ),
                                                theme::warn(),
                                            ))
                                        },
                                    )
                                    .children(self.criteria.get(&id).filter(|v| !v.is_empty()).map(
                                        |v| {
                                            let met = v.iter().filter(|c| c.settled()).count();
                                            chip(&format!("条件 {met}/{}", v.len()), theme::dim())
                                                .into_any_element()
                                        },
                                    ))
                                    .children(self.subtasks.get(&id).filter(|v| !v.is_empty()).map(
                                        |v| {
                                            let done =
                                                v.iter().filter(|x| x.state.is_closed()).count();
                                            chip(&format!("Task {done}/{}", v.len()), theme::dim())
                                                .into_any_element()
                                        },
                                    ))
                                    .children(open_q)
                                    .children(self.links_for_epic(id).first().map(|l| {
                                        let other = if l.worker_account == self.account.id {
                                            &l.source_account
                                        } else {
                                            &l.worker_account
                                        };
                                        chip(
                                            &format!(
                                                "⇄ {} {}",
                                                self.account_label(other),
                                                l.state_label()
                                            ),
                                            theme::violet(),
                                        )
                                        .into_any_element()
                                    }))
                                    .child(
                                        div()
                                            .min_w_0()
                                            .max_w(px(180.))
                                            .truncate()
                                            .text_xs()
                                            .text_color(theme::muted())
                                            .child(self.main_text(short_path(&t.cwd), CELL)),
                                    ),
                            ),
                    ),
            )
    }

    /// 報告に残った人間が決めることのうち、答えも見送る理由も付いていないものの数。
    pub(super) fn open_decision_count(&self, epic_id: i64) -> usize {
        self.decisions
            .get(&epic_id)
            .map_or(0, |v| v.iter().filter(|x| x.is_open()).count())
    }

    pub(super) fn thread_counts(&self, epic_id: i64) -> Option<usize> {
        // 人間の質問のうち、まだ答えが無いもの
        let qs: Vec<&Message> = self
            .recent
            .iter()
            .filter(|m| m.epic_id == Some(epic_id) && m.kind == MessageKind::Question)
            .collect();
        if qs.is_empty() {
            return None;
        }
        let answered = |q: &Message| {
            self.recent.iter().any(|m| {
                m.kind == MessageKind::Answer
                    && m.reference.as_deref() == Some(&format!("msg:{}", q.id))
            })
        };
        Some(qs.into_iter().filter(|q| !answered(q)).count())
    }

    /// サマリー: Project ごとに、Epic を最大 5 件（人の手が要るもの・実行中・待機・終わったものの順）並べる。
    pub(super) fn summary_view(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let mut root = self.selectable_frame(
            TextArea::Main,
            div()
                .id("summary")
                .flex()
                .flex_col()
                .size_full()
                .p_3()
                .gap_4()
                .overflow_y_scroll(),
            cx,
        );
        if self.projects.is_empty() {
            root = root.child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .p_4()
                    .rounded_lg()
                    .border_1()
                    .border_color(theme::border())
                    .child(div().font_weight(FontWeight::SEMIBOLD).child("まず Project を作ってください"))
                    .child(div().text_color(theme::dim()).child(
                        "Project は作業の対象です（ローカルのディレクトリ、またはリモートの接続先＋ディレクトリ）。Main session は Epic を Project の中に作ります。",
                    ))
                    .child(div().flex().child(button(
                        "summary-new",
                        "＋ Project を作る",
                        theme::accent(),
                        cx.listener(|this, _, _, cx| this.open_project_form(None, cx)),
                    ))),
            );
        }
        let focus = self.focus.as_ref().map(|(p, _)| p.id);
        // 見出しの「未完了だけ」がオンなら、完了・中止を除いてから数え・並べる（失敗はやり直し待ちとして残す）
        let only = self.layout.summary_unfinished_only();
        let mut groups: Vec<(Option<&Project>, Vec<&Epic>)> = self
            .projects
            .iter()
            .map(|p| {
                (
                    Some(p),
                    self.epics
                        .iter()
                        .filter(|t| t.project_id == Some(p.id) && shown_in_summary(t, only))
                        .collect(),
                )
            })
            .collect();
        let loose: Vec<&Epic> = self
            .epics
            .iter()
            .filter(|t| t.project_id.is_none() && shown_in_summary(t, only))
            .collect();
        if !loose.is_empty() {
            groups.push((None, loose));
        }
        for (p, epics) in groups {
            let total = epics.len();
            let epics = summary_epics(epics, |t| self.open_review_count(t.id) > 0);
            let scope = p.map_or(Scope::Unassigned, |p| Scope::Project(p.id));
            let gid = p.map_or(0, |p| p.id);
            // 名前とパスの部分を押すと Board を開く。Explorer は右端のボタンを押したときだけ開く
            let name = div()
                .id(("summary-open", gid as u64))
                .flex()
                .items_center()
                .gap_2()
                .min_w_0()
                .px_1()
                .rounded_md()
                .cursor_pointer()
                .hover(|d| d.bg(theme::card_hover()))
                .child(
                    div()
                        .flex_shrink_0()
                        .max_w(px(240.))
                        .truncate()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(p.map_or("Project なし".to_string(), |p| p.name.clone())),
                )
                .when_some(p, |d, p| {
                    d.child(
                        div()
                            .min_w_0()
                            .text_xs()
                            .text_color(theme::dim())
                            .truncate()
                            .child(p.location()),
                    )
                })
                .on_click(cx.listener(move |this, _, _, cx| this.set_scope(scope, cx)));
            let head = div()
                .flex()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .flex_shrink_0()
                        .w(px(4.))
                        .h(px(18.))
                        .rounded_sm()
                        .bg(p.map_or(theme::dim(), |p| rgb(p.color))),
                )
                .child(name)
                .when(p.is_some_and(|p| focus == Some(p.id)), |d| {
                    d.child(chip("💬 Main session の対象", theme::violet()))
                })
                .children(p.and_then(|p| self.pending_mark(p.id, "summary-pending", cx)))
                .child(div().flex_1())
                .when_some(p.filter(|p| !p.is_remote()).map(|p| p.id), |d, pid| {
                    d.child(button(
                        &format!("summary-explorer-{pid}"),
                        "Explorer",
                        theme::dim(),
                        cx.listener(move |this, _, _, cx| this.open_project_explorer(pid, cx)),
                    ))
                });
            let body = if epics.is_empty() {
                div()
                    .text_xs()
                    .text_color(theme::dim())
                    .child(if only {
                        "未完了の Epic はありません"
                    } else {
                        "Epic はまだありません"
                    })
                    .into_any_element()
            } else {
                // 出しきれないときは、Project のページ（全部をページに分けて出す）へ移れるようにする
                let more = (total > epics.len()).then(|| {
                    div()
                        .id(("summary-more", gid as u64))
                        .px_2()
                        .py(px(2.))
                        .text_xs()
                        .text_color(theme::accent())
                        .cursor_pointer()
                        .hover(|d| d.underline())
                        .child(if only {
                            format!("もっと見る（未完了 {total} 件）→")
                        } else {
                            format!("もっと見る（全 {total} 件）→")
                        })
                        .on_click(cx.listener(move |this, _, _, cx| this.set_scope(scope, cx)))
                });
                div()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .children(
                        epics
                            .into_iter()
                            .map(|t| self.epic_row(t, cx).into_any_element()),
                    )
                    .children(more)
                    .into_any_element()
            };
            root = root.child(div().flex().flex_col().gap_2().child(head).child(body));
        }
        // 上に「サマリー」の見出し（Project を開いたときの見出しと同じ見た目）を置き、その下をスクロールさせる
        div()
            .flex()
            .flex_col()
            .size_full()
            .children(self.scope_header(cx))
            .child(div().flex_1().min_h_0().child(root))
    }

    pub(super) fn history_view(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let rows: Vec<AnyElement> = self
            .epics
            .iter()
            .filter(|t| self.in_scope(t))
            .map(|t| {
                let id = t.id;
                let selected = self.sel == Sel::Epic(id);
                let pname = self
                    .epic_project(t)
                    .map_or_else(|| "Project なし".to_string(), |p| p.name.clone());
                div()
                    .id(("hist", id as u64))
                    .flex()
                    .items_center()
                    .gap_3()
                    .px_3()
                    .py_2()
                    .rounded_md()
                    .cursor_pointer()
                    .when(selected, |d| d.bg(theme::card_selected()))
                    .hover(|d| d.bg(theme::card_hover()))
                    .tooltip(text_tip(t.display_title()))
                    .on_click(cx.listener(move |this, e: &gpui::ClickEvent, _, cx| {
                        if !this.press_taken(TextArea::Main, e.position()) {
                            this.select(Sel::Epic(id), cx)
                        }
                    }))
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |this, e: &MouseDownEvent, _, cx| {
                            this.open_menu(Sel::Epic(id), e.position, cx)
                        }),
                    )
                    .child(
                        div()
                            .w(px(44.))
                            .text_color(theme::dim())
                            .child(self.main_text(format!("#{id}"), LINE)),
                    )
                    // 全 Project の横断のときは、Epic の番号の隣にどの Project のものかを出す
                    .when(self.scope == Scope::Summary, |d| {
                        d.child(
                            div()
                                .w(px(110.))
                                .flex_shrink_0()
                                .truncate()
                                .text_color(theme::dim())
                                .child(pname),
                        )
                    })
                    .child(
                        div()
                            .w(px(64.))
                            .child(chip(t.state.label(), state_color(t.state))),
                    )
                    .child(div().w(px(260.)).truncate().child(self.main_text(
                        if t.manual {
                            format!("［手動］{}", t.display_title())
                        } else {
                            t.title.clone()
                        },
                        CELL,
                    )))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_color(theme::dim())
                            .child(
                                t.summary
                                    .clone()
                                    .unwrap_or_default()
                                    .lines()
                                    .next()
                                    .unwrap_or("")
                                    .to_string(),
                            ),
                    )
                    .child(
                        div()
                            .w(px(80.))
                            .text_xs()
                            .text_color(theme::dim())
                            .child(ago(t.updated_at)),
                    )
                    .into_any_element()
            })
            .collect();
        self.selectable_frame(
            TextArea::Main,
            div()
                .id("history")
                .flex()
                .flex_col()
                .size_full()
                .p_2()
                .gap_1()
                .overflow_y_scroll(),
            cx,
        )
        // 見出し: 何の一覧か（今の範囲の Epic を、新しく作ったものから）
        .child(
            div()
                .px_3()
                .pt_1()
                .pb_1()
                .flex()
                .items_baseline()
                .gap_2()
                .child(div().font_weight(gpui::FontWeight::SEMIBOLD).child("履歴"))
                .child(div().text_xs().text_color(theme::dim()).child(format!(
                    "Epic {} 件（作った順の新しいものから。閉じたものも含む）",
                    rows.len()
                ))),
        )
        .when(rows.is_empty(), |d| {
            d.child(
                div()
                    .p_4()
                    .text_color(theme::dim())
                    .child("履歴はまだありません"),
            )
        })
        .children(rows)
    }
}

/// サマリーに Project ごとに出す Epic の数（それより多いときは Project のページへ移れる）。
pub(super) const SUMMARY_LIMIT: usize = 5;
/// Project のページ（ボード）の 1 ページの Epic の数。
pub(super) const BOARD_PAGE_SIZE: usize = 20;

/// サマリーに出す Epic: 人の手が要るもの（要判断・確認待ち・レビュー依頼）・実行中・待機・終わったものの順、
/// 同じ順位の中は Epic の番号の大きい（新しく作った）順にし、先頭の [`SUMMARY_LIMIT`] 件。
/// 更新の時刻では並べない（ブランチの自動の片付けなどの記録で、閉じた古い Epic が上に来ないように）。
/// `in_review` はレビュー依頼が開いているか。
pub(super) fn summary_epics(
    mut epics: Vec<&Epic>,
    in_review: impl Fn(&Epic) -> bool,
) -> Vec<&Epic> {
    epics.sort_by_key(|t| {
        (
            match t.state {
                s if s.is_finished() => 3,
                _ if in_review(t) => 0,
                EpicState::NeedsDecision | EpicState::Reported => 0,
                EpicState::Running => 1,
                _ => 2,
            },
            std::cmp::Reverse(t.id),
        )
    });
    epics.truncate(SUMMARY_LIMIT);
    epics
}

/// サマリーに出す対象か。`unfinished_only`（見出しの「未完了だけ」）がオンなら、終わっていない Epic
/// （待機・実行中・要判断・確認待ち。[`EpicState::is_finished`] が偽のもの）と、やり直し待ちの失敗だけ。
/// 完了・中止は出さない。並びは [`summary_epics`] のまま（切り替えても行の順は変えず、消えるものだけ消える。
/// 失敗は終わったものの順位なので、待機の後に来る）。
pub(super) fn shown_in_summary(t: &Epic, unfinished_only: bool) -> bool {
    !unfinished_only || !t.state.is_finished() || t.state == EpicState::Failed
}

/// Project のページのまとまり（人の手が要るもの・実行中・待機・終わったもの）。どのまとまりの中も
/// Epic の番号の大きい順（更新の時刻では並べない。[`summary_epics`] と同じ）。
/// 終わったものは期間で切らず全部入れる。`needs_someone` は人の手が要るか。
pub(super) fn board_groups<'a>(
    epics: &[&'a Epic],
    needs_someone: impl Fn(&Epic) -> bool,
) -> [Vec<&'a Epic>; 4] {
    let mut g: [Vec<&'a Epic>; 4] = Default::default();
    for &t in epics {
        let i = if t.state.is_finished() {
            3
        } else if needs_someone(t) {
            0
        } else if t.state == EpicState::Running {
            1
        } else if t.state == EpicState::Pending {
            2
        } else {
            continue; // ほかの状態（あれば）は今までどおり出さない
        };
        g[i].push(t);
    }
    for v in &mut g {
        v.sort_by_key(|t| std::cmp::Reverse(t.id));
    }
    g
}

/// `total` 件を `size` 件ずつに分けたときの、範囲に収めたページ番号とページの数（0 件でも 1 ページ）。
pub(super) fn page_range(total: usize, page: usize, size: usize) -> (usize, usize) {
    let pages = total.div_ceil(size).max(1);
    (page.min(pages - 1), pages)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn epic(id: i64, state: EpicState, updated_at: i64) -> Epic {
        let b = Board::open_in_memory().unwrap();
        let mut e = b.create_epic(&NewEpic::new("e", "g")).unwrap();
        e.id = id;
        e.state = state;
        e.updated_at = updated_at;
        e
    }

    /// サマリーは終わったものも入れて最大 5 件。人の手が要るもの・実行中・待機・終わったものの順で、
    /// 同じ順位は番号の大きい順（更新の時刻には左右されない）
    #[test]
    fn summary_shows_up_to_five_including_finished() {
        let v = [
            epic(1, EpicState::Done, 100),
            epic(2, EpicState::Running, 10),
            epic(3, EpicState::Done, 300),
            epic(4, EpicState::Pending, 50),
            epic(5, EpicState::Reported, 1),
            epic(6, EpicState::Failed, 200),
            epic(7, EpicState::Cancelled, 50),
        ];
        let got: Vec<i64> = summary_epics(v.iter().collect(), |_| false)
            .iter()
            .map(|e| e.id)
            .collect();
        assert_eq!(got, vec![5, 2, 4, 7, 6]);
        // 5 件以下なら全部
        let got = summary_epics(v[..2].iter().collect(), |_| false);
        assert_eq!(got.len(), 2);
    }

    /// 「未完了だけ」をオンにすると、待機・実行中・要判断・確認待ちと、やり直し待ちの失敗が残り、
    /// 完了・中止は出ない。オフならすべて出る
    #[test]
    fn summary_unfinished_only_keeps_open_states() {
        let v: Vec<Epic> = EpicState::ALL
            .iter()
            .enumerate()
            .map(|(i, &s)| epic(i as i64 + 1, s, 0))
            .collect();
        let shown = |on: bool| -> Vec<EpicState> {
            v.iter()
                .filter(|t| shown_in_summary(t, on))
                .map(|t| t.state)
                .collect()
        };
        assert_eq!(
            shown(true),
            vec![
                EpicState::Pending,
                EpicState::Running,
                EpicState::NeedsDecision,
                EpicState::Reported,
                EpicState::Failed
            ]
        );
        assert_eq!(shown(false).len(), EpicState::ALL.len());
        // 絞った後に並べても、人の手が要るもの・実行中・待機・失敗の順は変わらない（失敗は待機の後）
        let refs: Vec<&Epic> = v.iter().filter(|t| shown_in_summary(t, true)).collect();
        let got: Vec<i64> = summary_epics(refs, |_| false)
            .iter()
            .map(|e| e.id)
            .collect();
        assert_eq!(got, vec![4, 3, 2, 1, 6]);
    }

    /// Project のページは終わったものを期間で切らずに全部入れ、20 件ずつのページに分ける
    #[test]
    fn board_lists_all_finished_and_pages_by_twenty() {
        let v: Vec<Epic> = (1..=45)
            .map(|i| {
                let s = match i % 3 {
                    0 => EpicState::Done,
                    1 => EpicState::Running,
                    _ => EpicState::Pending,
                };
                epic(i, s, i)
            })
            .collect();
        let refs: Vec<&Epic> = v.iter().collect();
        let g = board_groups(&refs, |t| t.id == 44);
        assert_eq!(g[0].iter().map(|e| e.id).collect::<Vec<_>>(), vec![44]);
        assert_eq!(g.iter().map(Vec::len).sum::<usize>(), 45);
        assert_eq!(g[3].len(), 15, "終わったものは全部");
        assert_eq!(g[3][0].id, 45, "番号の大きい順");
        assert_eq!(page_range(45, 0, BOARD_PAGE_SIZE), (0, 3));
        assert_eq!(page_range(45, 9, BOARD_PAGE_SIZE), (2, 3), "範囲に収める");
        assert_eq!(page_range(0, 0, BOARD_PAGE_SIZE), (0, 1));
        assert_eq!(page_range(20, 1, BOARD_PAGE_SIZE), (0, 1));
    }

    /// ブランチ・worktree の自動の片付けの記録（Epic のやり取りに残る知らせ）で、閉じた古い Epic の更新の時刻が
    /// 新しくなっても、サマリー・Project のページの並びは動かない
    #[test]
    fn branch_cleanup_record_does_not_move_closed_epics() {
        let b = Board::open_in_memory().unwrap();
        let ids: Vec<i64> = (1..=4)
            .map(|i| {
                b.create_epic(&NewEpic::new(format!("e{i}"), "g"))
                    .unwrap()
                    .id
            })
            .collect();
        for &id in &ids[..3] {
            b.set_epic_state(id, EpicState::Done).unwrap();
        }
        b.set_epic_state(ids[3], EpicState::Running).unwrap();
        let order = |b: &Board| {
            let epics = b.list_epics().unwrap();
            let refs: Vec<&Epic> = epics.iter().collect();
            let summary: Vec<i64> = summary_epics(refs.clone(), |_| false)
                .iter()
                .map(|e| e.id)
                .collect();
            let groups: Vec<Vec<i64>> = board_groups(&refs, |_| false)
                .iter()
                .map(|g| g.iter().map(|e| e.id).collect())
                .collect();
            (summary, groups)
        };
        let before = order(&b);
        assert_eq!(before.0, vec![ids[3], ids[2], ids[1], ids[0]]);
        // いちばん古い閉じた Epic のブランチを片付けたことにして、見回りの記録を書く
        std::thread::sleep(std::time::Duration::from_millis(5));
        let out = crate::branch_cleanup::Outcome {
            removed: vec![crate::branch_cleanup::Removed {
                epic_id: Some(ids[0]),
                title: "e1".into(),
                repo: "/repo".into(),
                branch: "ccc/x/epic-1".into(),
                head: "0123abc".into(),
                worktree: Some("/wt/epic-1".into()),
                cleaned: vec![],
            }],
            ..Default::default()
        };
        crate::branch_cleanup::record(&b, &out);
        b.set_branch_removed(ids[0], "0123abc").unwrap();
        let after = b.list_epics().unwrap();
        let e1 = after.iter().find(|e| e.id == ids[0]).unwrap();
        assert!(
            after
                .iter()
                .all(|e| e.id == ids[0] || e.updated_at <= e1.updated_at),
            "記録で更新の時刻が新しくなる（それでも並びは動かないことを確かめる）"
        );
        assert_eq!(order(&b), before);
    }
}

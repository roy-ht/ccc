//! Task Board のボード（Project ごとに、状態の見出しで分けた 1 行 1 Epic のリスト）・
//! サマリー（Project ごとの動いている Epic）・履歴。

use super::*;

impl BoardApp {
    pub(super) fn board_view(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let day = 24 * 3600 * 1000;
        let now = now_ms();
        // 状態のまとまり 1 つ: 見出し（色の印・名前・件数）と、その下に 1 行 1 Epic の行
        let section =
            |title: &str, color: Rgba, mut epics: Vec<&Epic>, id: &str, cx: &mut Context<Self>| {
                epics.sort_by_key(|t| std::cmp::Reverse(t.updated_at));
                let count = epics.len();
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
        let by = |s: EpicState| {
            self.epics
                .iter()
                .filter(move |t| t.state == s && self.in_scope(t) && !needs_someone(t))
                .collect::<Vec<_>>()
        };
        let waiting: Vec<&Epic> = self
            .epics
            .iter()
            .filter(|t| needs_someone(t) && self.in_scope(t))
            .collect();
        let finished: Vec<&Epic> = self
            .epics
            .iter()
            .filter(|t| {
                self.in_scope(t)
                    && t.state.is_finished()
                    && t.finished_at.unwrap_or(t.updated_at) > now - day
            })
            .collect();
        let empty = !self.epics.iter().any(|t| self.in_scope(t));
        // 人の手が要るものを上に置く。空のまとまりは見出しごと出さない（表示領域を使わないため）
        let groups = [
            ("要判断・確認・レビュー", theme::warn(), waiting, "decide"),
            ("実行中", theme::accent(), by(EpicState::Running), "running"),
            ("待機", theme::dim(), by(EpicState::Pending), "pending"),
            ("終わったもの（24 時間）", theme::ok(), finished, "finished"),
        ];
        let shown = groups.iter().any(|g| !g.2.is_empty());
        let sections: Vec<AnyElement> = groups
            .into_iter()
            .filter(|g| !g.2.is_empty())
            .map(|(title, color, epics, id)| {
                section(title, color, epics, id, cx).into_any_element()
            })
            .collect();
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
                            Some(n) => format!("{n} の Epic はまだありません。左の Main session に「{n} の〇〇を直して」のように話しかけてください。Main session が Epic に分けて Epic Agent に任せ、ここに並びます。"),
                            None => "Epic はありません。".to_string(),
                        }),
                )
            })
            .when(!empty && !shown, |d| {
                d.child(
                    div()
                        .m_4()
                        .text_color(theme::dim())
                        .child("動いている Epic はありません。24 時間より前に終わったものは「履歴」にあります。"),
                )
            })
            .child(
                div()
                    .id("board-list")
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .p_2()
                    .gap_4()
                    .overflow_y_scroll()
                    .children(sections),
            )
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
                        div()
                            .flex_shrink_0()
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
                                .flex_shrink_0()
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
            .items_center()
            .gap_2()
            .pl_1()
            .pr_2()
            .py(px(5.))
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
            .on_click(cx.listener(move |this, _, _, cx| this.select(Sel::Epic(id), cx)))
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
                    .child(format!("#{id}")),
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
                    .child(t.display_title()),
            )
            // 今していること・印・場所。狭いときはここを右から切り詰め、タイトルと更新の時刻を残す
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
                                .min_w_0()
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
                        d.child(chip(&format!("→ {b}"), theme::dim()))
                    })
                    .when(t.hold, |d| {
                        d.child(chip("確かめてからマージ", theme::warn()))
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
                    .children(self.criteria.get(&id).filter(|v| !v.is_empty()).map(|v| {
                        let met = v.iter().filter(|c| c.settled()).count();
                        chip(&format!("条件 {met}/{}", v.len()), theme::dim()).into_any_element()
                    }))
                    .children(self.subtasks.get(&id).filter(|v| !v.is_empty()).map(|v| {
                        let done = v.iter().filter(|x| x.state.is_closed()).count();
                        chip(&format!("Task {done}/{}", v.len()), theme::dim()).into_any_element()
                    }))
                    .children(open_q)
                    .children(self.links_for_epic(id).first().map(|l| {
                        let other = if l.worker_account == self.account.id {
                            &l.source_account
                        } else {
                            &l.worker_account
                        };
                        chip(
                            &format!("⇄ {} {}", self.account_label(other), l.state_label()),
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
                            .child(short_path(&t.cwd)),
                    ),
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
            )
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

    /// サマリー: Project ごとに、終わっていない Epic を並べる。
    pub(super) fn summary_view(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let mut root = div()
            .id("summary")
            .flex()
            .flex_col()
            .size_full()
            .p_3()
            .gap_4()
            .overflow_y_scroll();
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
        let mut groups: Vec<(Option<&Project>, Vec<&Epic>)> = self
            .projects
            .iter()
            .map(|p| {
                (
                    Some(p),
                    self.epics
                        .iter()
                        .filter(|t| t.project_id == Some(p.id) && !t.state.is_finished())
                        .collect(),
                )
            })
            .collect();
        let loose: Vec<&Epic> = self
            .epics
            .iter()
            .filter(|t| t.project_id.is_none() && !t.state.is_finished())
            .collect();
        if !loose.is_empty() {
            groups.push((None, loose));
        }
        for (p, mut epics) in groups {
            epics.sort_by_key(|t| {
                (
                    match t.state {
                        _ if self.open_review_count(t.id) > 0 => 0,
                        EpicState::NeedsDecision | EpicState::Reported => 0,
                        EpicState::Running => 1,
                        _ => 2,
                    },
                    std::cmp::Reverse(t.updated_at),
                )
            });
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
                    .child("動いている Epic はありません")
                    .into_any_element()
            } else {
                div()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .children(
                        epics
                            .into_iter()
                            .map(|t| self.epic_row(t, cx).into_any_element()),
                    )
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
                    .map(|p| p.name.clone())
                    .unwrap_or_default();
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
                    .on_click(cx.listener(move |this, _, _, cx| this.select(Sel::Epic(id), cx)))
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
                            .child(format!("#{id}")),
                    )
                    .child(
                        div()
                            .w(px(64.))
                            .child(chip(t.state.label(), state_color(t.state))),
                    )
                    .when(self.scope == Scope::Summary, |d| {
                        d.child(
                            div()
                                .w(px(90.))
                                .truncate()
                                .text_color(theme::dim())
                                .child(pname),
                        )
                    })
                    .child(div().w(px(260.)).truncate().child(if t.manual {
                        format!("［手動］{}", t.display_title())
                    } else {
                        t.title.clone()
                    }))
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
        div()
            .id("history")
            .flex()
            .flex_col()
            .size_full()
            .p_2()
            .gap_1()
            .overflow_y_scroll()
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

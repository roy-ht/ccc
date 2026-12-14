//! 右側の、選んだ要素の詳細（Epic）と、やり取りのタイムライン。

use super::text_select::{CELL, LINE, TextArea};
use super::*;
use gpui::Div;

impl BoardApp {
    /// 選んだ要素の詳細。選んでいない（または消えた）ときは None。
    pub(super) fn detail(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        match self.sel {
            Sel::None | Sel::Project(_) => None,
            Sel::Epic(id) => self.epic(id).map(|t| self.epic_detail(t, cx)),
            // Task の詳細（消えていれば Epic の詳細）
            Sel::Task(id, n) => {
                let e = self.epic(id)?;
                Some(
                    match self
                        .subtasks
                        .get(&id)
                        .and_then(|v| v.iter().find(|t| t.seq == n))
                    {
                        Some(t) => self.task_detail(e, t, cx),
                        None => self.epic_detail(e, cx),
                    },
                )
            }
            Sel::Change(id) => self
                .board
                .get_change(id)
                .ok()
                .map(|c| self.change_detail(&c, cx)),
        }
    }

    pub(super) fn epic_detail(&self, t: &Epic, cx: &mut Context<Self>) -> AnyElement {
        let id = t.id;
        let agent_name = t.agent_name();
        let agent = self.agents.get(&agent_name).cloned();
        let blocked = agent
            .as_ref()
            .and_then(|a| a.status.as_ref())
            .filter(|s| s.state == "blocked")
            .cloned();
        let live = agent.as_ref().is_some_and(|a| a.live);
        let mut d = div()
            .flex()
            .flex_col()
            .gap_3()
            .child(self.epic_header(t, cx));
        d = self.epic_meta_rows(d, t, agent.as_ref(), cx);

        if blocked.is_some()
            && let Some(card) = self.prompt_card(&agent_name, Some(id), "detail", cx)
        {
            let max_h = self.prompt_max_h();
            d = d
                .child(div().flex().flex_col().max_h(max_h).child(card))
                .child(div().flex().child(button(
                    "peek",
                    "会話と画面を見る（直接話す）",
                    theme::dim(),
                    cx.listener(move |this, _, window, cx| {
                        this.talk_to_agent(id, None, window, cx)
                    }),
                )));
        }

        // 人間の番のもの（レビュー依頼）は、目的より上に出す
        if let Some(r) = self.reviews_section(t, cx) {
            d = d.child(r);
        }
        // 他の人の PR のレビュー用の Epic なら、PR とレビューの下書きの欄
        if let Some(r) = self.pr_review_section(t, cx) {
            d = d.child(r);
        }
        d = d
            .child(self.sel_title("目的"))
            .child(
                div()
                    .text_color(theme::text())
                    .child(self.sel_text(&t.goal)),
            )
            .child(self.criteria_section(t));
        if let Some(x) = self.decisions_section(t) {
            d = d.child(x);
        }
        if let Some(s) = &t.summary {
            d = d.child(self.sel_title("結果")).child(self.sel_ref(s, LINE));
            if let Some(p) = &t.result_path {
                d = d.child(self.meta_row("詳細", short_path(p)));
            }
        }
        d = d.child(self.tasks_section(t, cx));
        d = self.artifacts_section(d, id);
        if !t.handoff.is_empty() {
            d = d
                .child(self.sel_title("引き継ぎメモ（Epic Agent 記録）"))
                .child(self.handoff_view(&t.handoff));
        }
        d = self.runs_section(d);
        let links = self.links_for_epic(id);
        if !links.is_empty() {
            d = d.child(self.sel_title("アカウント連携"));
            for l in links {
                d = d.child(self.link_row(l, TextArea::Detail));
            }
        }
        d = self.thread_section(d, cx);
        if t.state == EpicState::Done {
            d = d
                .child(self.sel_title("開き直す"))
                .child(div().flex().child(self.reopen_input.clone()));
        }
        if matches!(t.state, EpicState::Failed | EpicState::Cancelled) {
            d = d
                .child(self.sel_title("やり直す（理由・追加の指示は任意）"))
                // 入力欄のすぐ横にも「やり直す」を置く（先頭の行のボタンと同じ動き）
                .child(
                    div()
                        .flex()
                        .items_start()
                        .gap_2()
                        .child(div().flex_1().min_w_0().child(self.retry_input.clone()))
                        .child(div().flex_none().child(button(
                            "retry-below",
                            "やり直す",
                            theme::accent(),
                            cx.listener(move |this, _, _, cx| {
                                let reason = this.retry_input.read(cx).text();
                                this.retry_epic(id, reason, cx)
                            }),
                        ))),
                );
        }
        if !t.state.is_finished() {
            d = d
                .child(self.sel_title("担当の Epic Agent に指示"))
                .child(self.input_bar(skill_pick::SkillBox::Instr, None, cx))
                .child(self.instr_input.clone());
        }

        // Epic Agent に直接話す（左のパネルがその Epic Agent の画面になる）
        if live || agent.as_ref().is_some_and(|a| a.screen.is_some()) {
            d = d.child(div().flex().child(button(
                "talk-agent",
                "Epic Agent と直接チャット（画面を左に出す）",
                theme::accent(),
                cx.listener(move |this, _, window, cx| this.talk_to_agent(id, None, window, cx)),
            )));
        }
        d.into_any_element()
    }

    /// Epic の詳細の先頭の行（番号・状態・Explorer・中止・やり直す）。
    fn epic_header(&self, t: &Epic, cx: &mut Context<Self>) -> Div {
        let id = t.id;
        let dir = t.effective_dir().to_string();
        div()
            .flex()
            .items_center()
            .gap_2()
            .child(
                div()
                    .text_color(theme::dim())
                    .child(self.sel_text(format!("Epic #{id}"))),
            )
            .child(chip(t.state.label(), state_color(t.state)))
            .when(t.hold, |d| d.child(chip("自動マージ OFF", theme::warn())))
            .child(div().flex_1())
            .child(button(
                "explorer",
                "Explorer",
                theme::dim(),
                cx.listener(move |this, _, _, cx| this.open_explorer(dir.clone(), cx)),
            ))
            .when(!t.state.is_finished(), |d| {
                d.child(button(
                    "cancel",
                    "中止",
                    theme::danger(),
                    cx.listener(move |this, _, _, cx| this.cancel_epic(id, cx)),
                ))
            })
            .when(
                matches!(t.state, EpicState::Failed | EpicState::Cancelled),
                |d| {
                    d.child(button(
                        "retry",
                        "やり直す",
                        theme::accent(),
                        cx.listener(move |this, _, _, cx| {
                            let reason = this.retry_input.read(cx).text();
                            this.retry_epic(id, reason, cx)
                        }),
                    ))
                },
            )
    }

    /// Epic の詳細のタイトルと、項目の行（優先度・Project・作業場所・担当・利用量など）。
    fn epic_meta_rows(
        &self,
        d: Div,
        t: &Epic,
        agent: Option<&AgentView>,
        cx: &mut Context<Self>,
    ) -> Div {
        let id = t.id;
        let agent_name = t.agent_name();
        let review_pr = self.board.pr_review_target(id).ok().flatten().is_some();
        d.child(
            div()
                .text_size(px(16.))
                .font_weight(FontWeight::SEMIBOLD)
                .child(self.sel_text(t.display_title())),
        )
        .when(t.manual, |d| {
            d.child(self.meta_row(
                "種類",
                "手動の Epic（Epic Agent と対話して進める。目的・完了条件は対話で決まる）".into(),
            ))
        })
        .child(self.meta_row("優先度", t.priority.label().to_string()))
        .when_some(t.origin.clone(), |d, o| {
            d.child(self.meta_row(
                "出どころ",
                format!(
                    "{}{} からの依頼（link #{}）",
                    self.account_label(&o.account),
                    o.epic_id.map(|n| format!(" の #{n}")).unwrap_or_default(),
                    o.link_id
                ),
            ))
        })
        .child(
            self.meta_row(
                "Project",
                self.epic_project(t)
                    .map(|p| p.name.clone())
                    .unwrap_or_else(|| "なし".into()),
            ),
        )
        .child(self.meta_row(
            "作業場所",
            match &t.machine {
                Some(h) => format!("{h}:{}", t.cwd),
                None => short_path(&t.cwd),
            },
        ))
        .when_some(t.workdir.clone(), |d, w| {
            let exists = std::path::Path::new(&w).is_dir();
            let finished = t.state.is_finished();
            d.child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().flex_1().min_w_0().child(self.meta_row(
                        "worktree",
                        if exists {
                            short_path(&w)
                        } else {
                            format!("{}（削除済み）", short_path(&w))
                        },
                    )))
                    .when(exists && finished, |d| {
                        d.child(button(
                            "worktree-cleanup",
                            "worktree を削除",
                            theme::dim(),
                            cx.listener(move |this, _, _, cx| this.cleanup_worktree(id, cx)),
                        ))
                    }),
            )
        })
        .when_some(t.known_base_branch().map(str::to_string), |d, b| {
            d.child(self.meta_row(
                "対象ブランチ",
                format!(
                    "{b}{}",
                    if t.review_fix {
                        "（レビュー対応）"
                    } else {
                        ""
                    }
                ),
            ))
        })
        // 他の人の PR のレビュー用の Epic はどこにもマージしないので、自動マージの行を出さない
        .when(review_pr, |d| {
            d.child(self.meta_row(
                "マージ",
                "しない（他の人の PR のレビュー用の Epic）".to_string(),
            ))
        })
        .when(!review_pr, |d| {
            if t.state.is_finished() {
                d.child(self.meta_row("自動マージ", if t.hold { "OFF" } else { "ON" }.to_string()))
            } else {
                // トグルスイッチ: 押すと ON / OFF が入れ替わる
                d.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .text_xs()
                        .child(
                            div()
                                .w(px(70.))
                                .flex_shrink_0()
                                .text_color(theme::dim())
                                .child(self.sel_text("自動マージ")),
                        )
                        .child(toggle(
                            "epic-hold",
                            "",
                            !t.hold,
                            cx.listener(move |this, _, _, cx| this.toggle_epic_hold(id, cx)),
                        )),
                )
            }
        })
        // アカウントの workspace を使う Epic か（workspace を使う設定のアカウントだけ出す。docs/ccc2-workspace.md）
        .when(self.account_has_workspace(), |d| {
            if t.state.is_finished() {
                d.child(self.meta_row(
                    "workspace",
                    if t.workspace { "使う" } else { "使わない" }.to_string(),
                ))
            } else {
                d.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .text_xs()
                        .child(
                            div()
                                .w(px(70.))
                                .flex_shrink_0()
                                .text_color(theme::dim())
                                .child(self.sel_text("workspace")),
                        )
                        .child(toggle(
                            "epic-workspace",
                            "",
                            t.workspace,
                            cx.listener(move |this, _, _, cx| this.toggle_epic_workspace(id, cx)),
                        ))
                        .child(div().text_color(theme::dim()).child(self.sel_text(
                            "ON の Epic の Agent だけが workspace を読み書きできる（次に起動するときから）",
                        ))),
                )
            }
        })
        .when_some(t.branch_removed.clone(), |d, h| {
            d.child(self.meta_row(
                "クリーンアップ",
                format!(
                    "取り込みが済んだので、ブランチと worktree を自動で削除しました（先頭 {}）",
                    &h[..h.len().min(12)]
                ),
            ))
        })
        .when(t.auto_resumed > 0, |d| {
            d.child(self.meta_row(
                "自動の起こし直し",
                format!(
                    "{} 回（実行基盤ごと止まったため。次に止まったときは失敗にします）",
                    t.auto_resumed
                ),
            ))
        })
        .when_some(t.branch.clone(), |d, b| {
            d.child(self.meta_row("一時ブランチ", b))
        })
        .when(!t.depends_on.is_empty(), |d| {
            d.child(
                self.meta_row(
                    "依存",
                    t.depends_on
                        .iter()
                        .map(|x| format!("#{x}"))
                        .collect::<Vec<_>>()
                        .join(" "),
                ),
            )
        })
        .child(self.meta_row(
            "担当",
            match agent {
                Some(a) if a.live => format!(
                    "{agent_name}（{}）",
                    agent_activity(Some(a), t, self.held.contains_key(&t.agent_name()))
                        .unwrap_or_else(|| "起動中".into())
                ),
                Some(_) => format!("{agent_name}（終了）"),
                None => "まだ起動していません".into(),
            },
        ))
        .when_some(
            agent.filter(|a| a.live && !a.background.is_empty()),
            |mut d, a| {
                let now = ccc2_board::now_ms();
                for b in &a.background {
                    d = d.child(self.meta_row("バックグラウンド処理", background_line(b, now)));
                }
                d
            },
        )
        .child(self.meta_row("作成", format!("{}（{}）", ago(t.created_at), t.created_by)))
        .when_some(agent.and_then(|a| a.info.clone()), |d, i| {
            d.child(self.meta_row("状態", i.summary()))
                .when_some(i.branch.filter(|_| t.branch.is_none()), |d, b| {
                    d.child(self.meta_row("一時ブランチ", b))
                })
        })
        .when_some(self.usage.get(&id).cloned(), |d, u| {
            d.child(self.meta_row("利用量", usage_text(&u)))
        })
    }

    /// 成果物の一覧（無ければ何も足さない）。
    fn artifacts_section(&self, mut d: Div, id: i64) -> Div {
        if !self.sel_artifacts.is_empty() {
            d = d.child(self.sel_title(&format!("成果物（{}）", self.sel_artifacts.len())));
            for a in &self.sel_artifacts {
                d = d.child(self.artifact_row(a, Some(id)));
            }
        }
        d
    }

    /// 起動ごとの利用量（2 回以上起動したときだけ）。
    fn runs_section(&self, mut d: Div) -> Div {
        if self.sel_runs.len() > 1 {
            d = d.child(self.sel_title("起動ごとの利用量"));
            for (i, r) in self.sel_runs.iter().enumerate() {
                d = d.child(
                    div()
                        .text_xs()
                        .text_color(theme::dim())
                        .child(self.sel_text(format!(
                            "{}. {}{} — ${:.2}・{}{}",
                            i + 1,
                            ago(r.started_at),
                            if r.ended_at.is_none() { "（動作中）" } else { "" },
                            r.cost_usd,
                            crate::statusline::duration(r.duration_ms.max(0) as u64),
                            r.context_max_pct
                                .map(|p| format!("・コンテキスト最大 {p:.0}%"))
                                .unwrap_or_default()
                        ))),
                );
            }
        }
        d
    }

    /// 「やり取り」の見出し（人間が関わったものだけに絞るボタン）とタイムライン。
    fn thread_section(&self, d: Div, cx: &mut Context<Self>) -> Div {
        let human_only = self.human_only;
        d.child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(self.sel_title("やり取り"))
                .child(div().flex_1())
                .child(button(
                    "thread-filter",
                    if human_only {
                        "すべて表示"
                    } else {
                        "人間が関わったものだけ"
                    },
                    theme::dim(),
                    cx.listener(move |this, _, _, cx| {
                        this.human_only = !human_only;
                        cx.notify();
                    }),
                )),
        )
        .child(self.timeline())
    }

    /// Epic の中の Task の一覧。右クリックで、その Task について質問・Epic Agent に直接言う。
    fn tasks_section(&self, e: &Epic, cx: &mut Context<Self>) -> AnyElement {
        let tasks = self.subtasks.get(&e.id).cloned().unwrap_or_default();
        let closed = tasks.iter().filter(|t| t.state.is_closed()).count();
        let mut d = div()
            .flex()
            .flex_col()
            .gap_1()
            .child(self.sel_title(&format!("Task（{closed}/{}）", tasks.len())));
        if tasks.is_empty() {
            d = d.child(
                div()
                    .text_xs()
                    .text_color(theme::dim())
                    .child(self.sel_text("まだありません（Epic Agent が作業を分けると並びます）")),
            );
        }
        for t in tasks {
            let (e_id, n) = (t.epic_id, t.seq);
            let color = task_color(t.state);
            d = d.child(
                div()
                    .id(SharedString::from(format!("task-{e_id}-{n}")))
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .px_2()
                    .py_1()
                    .rounded_md()
                    .bg(theme::card())
                    .hover(|d| d.bg(theme::card_hover()))
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, e: &gpui::ClickEvent, _, cx| {
                        // なぞって文字を選んだとき・番号のリンクを押したときは、行を開かない
                        if !this.press_taken(TextArea::Detail, e.position()) {
                            this.select(Sel::Task(e_id, n), cx)
                        }
                    }))
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                            this.open_menu(Sel::Task(e_id, n), ev.position, cx)
                        }),
                    )
                    // 番号・状態・タイトル・担当の行。タイトルは長くても折り返し、担当は長ければ幅を限って切る
                    .child(
                        div()
                            .flex()
                            .items_start()
                            .gap_2()
                            .child(
                                div()
                                    .flex_none()
                                    .pt(px(2.))
                                    .text_xs()
                                    .text_color(theme::dim())
                                    .child(self.sel_text(t.label())),
                            )
                            .child(chip(t.state.label(), color))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .when(t.state == TaskState::Dropped, |d| {
                                        d.text_color(theme::dim())
                                    })
                                    .child(self.sel_cell(&t.title)),
                            )
                            .when(!t.assignee.is_empty(), |d| {
                                d.child(
                                    div()
                                        .flex_shrink_0()
                                        .max_w(px(110.))
                                        .pt(px(2.))
                                        .truncate()
                                        .text_xs()
                                        .text_color(theme::muted())
                                        .child(self.sel_cell(&t.assignee)),
                                )
                            }),
                    )
                    .when(!t.goal.is_empty(), |d| {
                        d.child(
                            div()
                                .text_xs()
                                .text_color(theme::dim())
                                .child(self.sel_text(format!("完了条件: {}", t.goal))),
                        )
                    })
                    .when(!t.wait_reason.is_empty(), |d| {
                        d.child(div().text_xs().text_color(theme::warn()).child(
                            self.sel_ref(&format!("待っているもの: {}", t.wait_reason), LINE),
                        ))
                    })
                    .when(!t.handoff.is_empty(), |d| {
                        d.child(self.handoff_view(&t.handoff))
                    }),
            );
        }
        d.into_any_element()
    }

    /// Task の詳細（タイトル・状態・完了条件・満たす Epic の完了条件・結果・再開の情報・成果物・やり取り）。
    pub(super) fn task_detail(&self, e: &Epic, t: &Task, cx: &mut Context<Self>) -> AnyElement {
        let (eid, n) = (e.id, t.seq);
        let criteria = self.criteria.get(&eid).cloned().unwrap_or_default();
        let text_or = |s: &str, none: &str| {
            if s.trim().is_empty() {
                div().text_color(theme::dim()).child(self.sel_text(none))
            } else {
                div().text_color(theme::text()).child(self.sel_text(s))
            }
        };
        let mut d = div()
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
                            .child(self.sel_text(format!("Task {}", t.label()))),
                    )
                    .child(chip(t.state.label(), task_color(t.state)))
                    .child(div().flex_1())
                    .child(button(
                        "task-open-epic",
                        &format!("Epic #{eid} を開く"),
                        theme::dim(),
                        cx.listener(move |this, _, _, cx| this.select(Sel::Epic(eid), cx)),
                    ))
                    .when(!e.state.is_finished(), |d| {
                        d.child(button(
                            "task-talk",
                            "Epic Agent に指示する",
                            theme::accent(),
                            cx.listener(move |this, _, window, cx| {
                                this.talk_to_agent(eid, Some(n), window, cx)
                            }),
                        ))
                    }),
            )
            .child(
                div()
                    .text_size(px(16.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(self.sel_text(&t.title)),
            )
            .child(self.meta_row("Epic", format!("#{eid} {}", e.title)))
            .when(!t.assignee.is_empty(), |d| {
                d.child(self.meta_row("担当", t.assignee.clone()))
            })
            .child(self.meta_row("作成", format!("{}（{}）", ago(t.created_at), t.created_by)))
            .child(self.meta_row("更新", ago(t.updated_at)))
            .when(!t.wait_reason.is_empty(), |d| {
                d.child(
                    div()
                        .p_2()
                        .rounded_md()
                        .border_1()
                        .border_color(theme::warn())
                        .text_color(theme::warn())
                        .child(self.sel_ref(&format!("待っているもの: {}", t.wait_reason), LINE)),
                )
            })
            .child(self.sel_title("完了条件"))
            .child(text_or(&t.goal, "設定されていません"));
        if !t.covers.is_empty() {
            d = d.child(self.sel_title("この Task で満たす Epic の完了条件"));
            for seq in &t.covers {
                let c = criteria.iter().find(|c| c.seq == *seq);
                d = d.child(
                    div()
                        .flex()
                        .items_start()
                        .gap_2()
                        .child(div().flex_1().min_w_0().child(self.sel_text(format!(
                            "{seq}. {}",
                            c.map(|c| c.text.as_str()).unwrap_or("（見つかりません）")
                        ))))
                        .when_some(c.filter(|c| c.state != CriterionState::Open), |d, c| {
                            d.child(chip(
                                c.state.label(),
                                match c.state {
                                    CriterionState::Met => theme::ok(),
                                    CriterionState::Unmet => theme::danger(),
                                    _ => theme::warn(),
                                },
                            ))
                        }),
                );
            }
        }
        d = d
            .child(self.sel_title(if t.state == TaskState::Dropped {
                "取り下げた理由"
            } else {
                "結果（完了条件を確かめた結果）"
            }))
            .child(if t.result.trim().is_empty() {
                text_or(&t.result, "まだありません")
            } else {
                div()
                    .text_color(theme::text())
                    .child(self.sel_ref(&t.result, LINE))
            });
        if !t.detail.trim().is_empty() {
            d = d
                .child(self.sel_title("内容"))
                .child(self.sel_ref(&t.detail, LINE));
        }
        if !t.handoff.is_empty() {
            d = d
                .child(self.sel_title("引き継ぎメモ"))
                .child(self.handoff_view(&t.handoff));
        }
        let arts: Vec<&Artifact> = self
            .sel_artifacts
            .iter()
            .filter(|a| a.task_seq == Some(n))
            .collect();
        if !arts.is_empty() {
            d = d.child(self.sel_title(&format!("成果物（{}）", arts.len())));
            for a in arts {
                d = d.child(self.artifact_row(a, None));
            }
        }
        let reviews: Vec<&Review> = self
            .sel_reviews
            .iter()
            .filter(|r| r.task_seq == n)
            .collect();
        if !reviews.is_empty() {
            d = d.child(self.sel_title("レビュー依頼"));
            for r in reviews {
                d = d.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .text_xs()
                        .child(chip(r.state.label(), theme::warn()))
                        .child(div().flex_1().min_w_0().child(self.sel_text(r.target())))
                        .child(
                            div()
                                .text_color(theme::muted())
                                .child(self.sel_cell(ago(r.created_at))),
                        ),
                );
            }
        }
        // やり取りのうち、この Task を指したもの
        let reference = format!("task:{eid}.{n}");
        let msgs: Vec<&Message> = self
            .thread
            .iter()
            .filter(|m| m.reference.as_deref() == Some(reference.as_str()))
            .collect();
        d = d.child(self.sel_title("この Task についてのやり取り"));
        if msgs.is_empty() {
            d = d.child(
                div()
                    .text_xs()
                    .text_color(theme::dim())
                    .child(self.sel_text("まだありません")),
            );
        }
        for m in msgs {
            d = d.child(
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
                            .child(chip(m.kind.label(), kind_color(m.kind)))
                            .child(
                                div()
                                    .text_color(theme::dim())
                                    .child(self.sel_text(&m.author)),
                            )
                            .child(div().flex_1())
                            .child(
                                div()
                                    .text_color(theme::muted())
                                    .child(self.sel_cell(ago(m.created_at))),
                            ),
                    )
                    .child(self.sel_ref(&m.body, LINE)),
            );
        }
        d.into_any_element()
    }

    /// 人間が書いたもの、または人間の質問への答え。
    fn involves_human(&self, m: &Message) -> bool {
        m.by_human()
            || m.reference
                .as_deref()
                .and_then(|r| r.strip_prefix("msg:"))
                .and_then(|n| n.parse::<i64>().ok())
                .and_then(|n| self.thread.iter().find(|q| q.id == n))
                .is_some_and(Message::by_human)
    }

    /// 完了条件のチェックリスト。
    fn criteria_section(&self, t: &Epic) -> AnyElement {
        let list = self.criteria.get(&t.id).cloned().unwrap_or_default();
        let settled = list.iter().filter(|c| c.settled()).count();
        let mut d = div()
            .flex()
            .flex_col()
            .gap_1()
            .child(self.sel_title(&format!("完了条件（{settled}/{}）", list.len())));
        if list.is_empty() {
            d = d.child(
                div()
                    .text_xs()
                    .text_color(theme::dim())
                    .child(self.sel_text("ありません")),
            );
        }
        for c in list {
            let (mark, color) = match c.state {
                CriterionState::Open => ("○", theme::dim()),
                CriterionState::Met => ("✓", theme::ok()),
                CriterionState::Unmet => ("✗", theme::danger()),
                CriterionState::Waived => ("−", theme::warn()),
            };
            d = d.child(
                div()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .flex()
                            .items_start()
                            .gap_2()
                            .child(
                                div()
                                    .flex_none()
                                    .text_color(color)
                                    .child(self.sel_text(mark)),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .child(self.sel_cell(format!("{}. {}", c.seq, c.text))),
                            )
                            .when(c.state != CriterionState::Open, |d| {
                                d.child(chip(c.state.label(), color))
                            }),
                    )
                    .when(!c.note.is_empty(), |d| {
                        d.child(
                            div()
                                .pl_5()
                                .text_xs()
                                .text_color(theme::dim())
                                .child(self.sel_text(&c.note)),
                        )
                    }),
            );
        }
        d.into_any_element()
    }

    /// 完了の報告で Epic Agent が残した「人間が決めること」。無ければ None。
    fn decisions_section(&self, t: &Epic) -> Option<AnyElement> {
        let list = self.decisions.get(&t.id).filter(|v| !v.is_empty())?;
        let open = list.iter().filter(|x| x.is_open()).count();
        let mut d = div()
            .flex()
            .flex_col()
            .gap_1()
            .child(self.sel_title(&format!("要判断事項（残り {open}/{}）", list.len())));
        if open > 0 && !t.state.is_finished() {
            d = d.child(
                div()
                    .text_xs()
                    .text_color(theme::warn())
                    .child(self.sel_text(
                        "残っている間は閉じられません。Main session がフォームで確認します（答えは Main session に話しても届きます）",
                    )),
            );
        }
        for x in list {
            let (mark, color) = match x.state {
                DecisionState::Open => ("?", theme::warn()),
                DecisionState::Answered => ("✓", theme::ok()),
                DecisionState::Waived => ("−", theme::dim()),
            };
            let mut sub = vec![];
            if !x.options.is_empty() {
                sub.push(format!("選択肢: {}", x.options));
            }
            if !x.recommend.is_empty() {
                sub.push(format!("推奨: {}", x.recommend));
            }
            if !x.refs.is_empty() {
                sub.push(format!("関わるもの: {}", x.refs));
            }
            if !x.is_open() {
                sub.push(format!("{}: {}", x.state.label(), x.resolution));
            }
            d = d.child(
                div()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .flex()
                            .items_start()
                            .gap_2()
                            .child(
                                div()
                                    .flex_none()
                                    .text_color(color)
                                    .child(self.sel_text(mark)),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .child(self.sel_ref(&format!("D{}. {}", x.seq, x.text), CELL)),
                            )
                            .when(x.kind == DecisionKind::Unverified, |d| {
                                d.child(
                                    div()
                                        .flex_shrink_0()
                                        .child(chip("未確認の直し", theme::warn())),
                                )
                            }),
                    )
                    .when(!sub.is_empty(), |d| {
                        d.child(
                            div()
                                .pl_5()
                                .text_xs()
                                .text_color(theme::dim())
                                .child(self.sel_ref(&sub.join("\n"), LINE)),
                        )
                    }),
            );
        }
        Some(d.into_any_element())
    }

    pub(super) fn timeline(&self) -> AnyElement {
        let mut d = div().flex().flex_col().gap_2();
        let thread: Vec<&Message> = self
            .thread
            .iter()
            .filter(|m| !self.human_only || self.involves_human(m))
            .collect();
        if thread.is_empty() {
            d = d.child(
                div()
                    .text_xs()
                    .text_color(theme::dim())
                    .child(self.sel_text("まだありません")),
            );
        }
        for m in thread {
            let who = match m.author.as_str() {
                "human" => "あなた".to_string(),
                "main" => "Main".to_string(),
                "ccc" => "ccc2".to_string(),
                a => a.to_string(),
            };
            d = d.child(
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
                            .child(chip(m.kind.label(), kind_color(m.kind)))
                            .child(div().text_color(theme::dim()).child(self.sel_text(who)))
                            .child(
                                div()
                                    .text_color(theme::muted())
                                    .child(self.sel_cell(format!("msg #{}", m.id))),
                            )
                            .child(div().flex_1())
                            .child(
                                div()
                                    .text_color(theme::muted())
                                    .child(self.sel_cell(ago(m.created_at))),
                            ),
                    )
                    .child(self.sel_ref(&m.body, LINE)),
            );
        }
        d.into_any_element()
    }
}

impl BoardApp {
    /// 成果物の 1 行（種類・場所・Task の番号。説明は下の行）。場所はパス・URL が長くても折り返す。
    /// `epic` を渡すと Task の番号（#<Epic>.<n>）を出す（Task の詳細では出さない）。
    fn artifact_row(&self, a: &Artifact, epic: Option<i64>) -> Div {
        div()
            .flex()
            .flex_col()
            .gap(px(2.))
            .text_xs()
            .child(
                div()
                    .flex()
                    .items_start()
                    .gap_2()
                    .child(chip(a.kind.label(), theme::dim()))
                    .child(div().flex_1().min_w_0().child(self.sel_text(&a.location)))
                    .when_some(epic.zip(a.task_seq), |d, (id, n)| {
                        d.child(
                            div()
                                .flex_none()
                                .text_color(theme::muted())
                                .child(self.sel_cell(format!("#{id}.{n}"))),
                        )
                    }),
            )
            .when(!a.note.is_empty(), |d| {
                d.child(
                    div()
                        .pl_2()
                        .min_w_0()
                        .text_color(theme::dim())
                        .child(self.sel_ref(&a.note, LINE)),
                )
            })
    }

    /// 再開の情報（書かれている欄だけ）。
    fn handoff_view(&self, h: &Handoff) -> AnyElement {
        let mut d = div().flex().flex_col().gap(px(2.)).text_xs();
        for (k, v) in h.fields() {
            if v.trim().is_empty() {
                continue;
            }
            d = d.child(
                div()
                    .flex()
                    .gap_2()
                    .child(
                        div()
                            .w(px(84.))
                            .flex_none()
                            .text_color(theme::muted())
                            .child(self.sel_text(k)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_color(theme::dim())
                            .child(self.sel_ref(v.trim(), CELL)),
                    ),
            );
        }
        d.into_any_element()
    }
}

/// 利用量の 1 行（「$1.23・12 分・起動 2 回」）。
pub(super) fn usage_text(u: &UsageTotal) -> String {
    let mut s = format!(
        "${:.2}・{}",
        u.cost_usd,
        crate::statusline::duration(u.duration_ms.max(0) as u64)
    );
    let t = &u.tokens;
    if t.input + t.output > 0 {
        s.push_str(&format!(
            "・入力 {}・出力 {}",
            tokens(t.input + t.cache_read + t.cache_write),
            tokens(t.output)
        ));
    }
    if u.runs > 1 {
        s.push_str(&format!("・起動 {} 回", u.runs));
    }
    s
}

fn tokens(n: i64) -> String {
    if n >= 1_000_000 {
        format!("{:.1}M", n as f64 / 1e6)
    } else if n >= 1000 {
        format!("{:.1}k", n as f64 / 1e3)
    } else {
        n.to_string()
    }
}
